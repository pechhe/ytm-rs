//! Connect the paired device to the same queue, audio, and radio owners as the bar.
use std::{sync::atomic::Ordering, time::Duration};

use ytm_core::handoff::{Command, Effect, Event, Radio, State, Track, TransferFailure};

use super::{Action, App, Repeat, radio};
use crate::{audio::AudioCmd, handoff::now_ms, model};

/// Playback Handoff (remote player control / transfer) is paused for now while
/// keeping all code intact and keeping silent encrypted LibraryDelta sync running.
pub(super) const PLAYBACK_HANDOFF_ENABLED: bool = false;

#[derive(Default)]
pub(super) struct Playback {
    initialized: bool,
    pending: Option<PendingStart>,
    remote_front: bool,
    seek_revision: u64,
}

struct PendingStart {
    id: String,
    generation: u64,
    radio: bool,
    playing: bool,
    deadline: u64,
}

pub(super) fn tick(app: &mut App, ctx: &egui::Context) {
    if !app.handoff_playback.initialized {
        app.handoff_playback.initialized = true;
        if cfg!(target_os = "macos") {
            let audio = app.audio.clone();
            app.device_handoff = crate::handoff::Mac::new(&app.backend, ctx, move || {
                audio.claim_playback();
            })
            .ok();
        }
    }
    if let Some(mac) = &mut app.device_handoff
        && mac.pairing()
        && !app.settings_open
    {
        mac.cancel_pair();
    }
    if !app.device_handoff.as_ref().is_some_and(crate::handoff::Mac::active) {
        if let Some(pending) = app.handoff_playback.pending.take() {
            cancel_start(app, &pending);
        }
        app.handoff_playback.remote_front = false;
        return;
    }
    ctx.request_repaint_after(Duration::from_millis(250));
    sync_start(app);
    publish(app);
    let tick = app.device_handoff.as_mut().map(|mac| mac.tick()).unwrap_or_default();
    apply(app, tick);
    // Bound work per frame even if several LAN connections fill the inbox.
    for _ in 0..16 {
        let Some(effects) = app.device_handoff.as_mut().and_then(|mac| mac.poll(&app.backend)) else {
            break;
        };
        apply(app, effects);
        publish(app);
    }
    update_front(app);
}

fn publish(app: &mut App) {
    let Some(device) = app.device_handoff.as_ref().filter(|mac| mac.peer().is_some()).map(|mac| mac.local.clone()) else {
        return;
    };
    let (state, generation) = local_state(app, device);
    let Some(mac) = &mut app.device_handoff else { return };
    let seek_revision = app.audio.status.seek_revision.load(Ordering::Acquire);
    if app.handoff_playback.seek_revision != seek_revision {
        app.handoff_playback.seek_revision = seek_revision;
        mac.position_changed();
    }
    let effects = mac.publish(state, generation);
    apply(app, effects);
}

fn bounded(text: &str, bytes: usize) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .scan(0, |len, c| {
            *len += c.len_utf8();
            (*len <= bytes).then_some(c)
        })
        .collect()
}

fn wire_track(track: &model::Track) -> Track {
    Track {
        video_id: bounded(&track.id, 64),
        title: bounded(&track.title, 256),
        artists: track.artists.iter().take(3).map(|link| bounded(&link.name, 128)).collect(),
        album: track.album.as_ref().map(|link| bounded(&link.name, 128)),
        artwork_url: crate::backend::art_url(track).filter(|url| url.len() <= 512),
        duration_ms: u64::from(track.duration.unwrap_or(0)) * 1000,
        artist_id: track.first_artist_id().map(str::to_owned),
        first_artist: track.first_artist_name().map(|name| bounded(name, 128)).filter(|name| !name.trim().is_empty()),
    }
}

/// The station on the bar as sent: live as its own bar says it (`Snapshot::at_live`), else
/// how far behind live it plays.
fn wire_radio(station: &crate::radio::Station, snap: &crate::radio::Snapshot) -> Radio {
    Radio {
        station_id: station.url.clone(),
        station_name: bounded(&station.name, 256),
        live: snap.at_live,
        // Its logo, for the other device to draw: one it can fetch, or none.
        logo: ytm_core::handoff::logo_url(station.logo.as_deref()).map(str::to_owned),
        behind_ms: (!snap.at_live).then(|| snap.behind().as_millis() as u64),
    }
}

fn wire_repeat(repeat: Repeat) -> ytm_core::handoff::Repeat {
    use ytm_core::handoff::Repeat as R;
    match repeat {
        Repeat::Off => R::Off,
        Repeat::One => R::One,
        Repeat::All => R::All,
    }
}

fn local_state(app: &mut App, device: ytm_core::handoff::Device) -> (State, u64) {
    let mut state = State {
        device,
        playing: false,
        position_ms: 0,
        sent_at_ms: now_ms(),
        duration_ms: 0,
        track: None,
        upcoming: Vec::new(),
        current_index: None,
        context_name: None,
        repeat: Default::default(),
        shuffle: false,
        dj_mode: false,
        radio: None,
        idle: true,
    };
    if app.jam.guest() {
        return (state, app.generation);
    }
    if let Some(snap) = radio::on_bar(app)
        && let Some(station) = &snap.station
    {
        state.idle = false;
        state.playing = !snap.paused && snap.position_ms.is_some();
        state.radio = Some(wire_radio(station, &snap));
        return (state, radio::generation(app));
    }
    if let Some(track) = app.playing_track().or(app.current()) {
        let mut track = wire_track(track);
        let duration = app.audio.status.duration().map(|d| d.as_millis() as u64).unwrap_or(track.duration_ms);
        track.duration_ms = duration;
        state.idle = false;
        state.track = Some(track);
        state.playing = app.audio.status.started(app.generation) && !app.ended;
        state.duration_ms = duration;
        state.position_ms = app.resume_at.unwrap_or_else(|| app.audio.status.position()).as_millis() as u64;
        state.current_index = app.queue.index.and_then(|i| u32::try_from(i).ok());
        state.repeat = wire_repeat(app.queue.repeat);
        state.shuffle = app.queue.shuffled();
        state.dj_mode = app.dj_on();
        // Carry a bounded prefix of the effective order. Cap metadata too so
        // even heavily escaped strings still fit inside a Handoff envelope.
        if let Some(i) = app.queue.index {
            let wrap = if app.queue.repeat == Repeat::All && app.queue.fill.is_none() {
                &app.queue.entries[..i]
            } else {
                &[]
            };
            state.upcoming = app.queue.entries.iter().skip(i + 1).chain(wrap).take(16).map(|e| wire_track(&e.track)).collect();
            fit(&mut state);
        }
    }
    (state, app.generation)
}

/// The most JSON a State may take, as the iPhone bounds its own: the State and a handover
/// carrying it then fit a frame (`MAX_FRAME_BYTES`) with their envelope.
const STATE_BYTES: usize = 60_000;

/// Fit the State to [`STATE_BYTES`] by its encoded size, trimming the queue from its tail:
/// the caps per field still leave escape-heavy text (an artwork address of control
/// characters escapes to six times its length) too big for a frame across 17 songs.
fn fit(state: &mut State) {
    fn encoded(value: &impl serde::Serialize) -> usize {
        serde_json::to_vec(value).map_or(0, |json| json.len())
    }
    let mut size = encoded(&*state);
    while size > STATE_BYTES
        && let Some(track) = state.upcoming.pop()
    {
        // The song and the comma before it, if any song is left before it.
        size -= encoded(&track) + usize::from(!state.upcoming.is_empty());
    }
}

fn local_generation(app: &mut App) -> u64 {
    if radio::on_bar(app).is_some() { radio::generation(app) } else { app.generation }
}

pub(super) fn push_library_delta(app: &mut App) {
    if app.device_handoff.is_none() {
        return;
    }
    if let Ok(snap) = app.library_db.export_light_sync_snapshot()
        && let Ok(json) = serde_json::to_string(&snap)
        && json.len() <= 48 * 1024
    {
        send(app, Event::SendLibraryDelta(json));
    }
}

fn push_library_delta_if_due(app: &mut App) {
    use std::sync::atomic::{AtomicI64, Ordering};
    static LAST_SYNC: AtomicI64 = AtomicI64::new(0);
    let now = crate::library_db::now_unix();
    let prev = LAST_SYNC.load(Ordering::Relaxed);
    if now - prev >= 15 {
        LAST_SYNC.store(now, Ordering::Relaxed);
        push_library_delta(app);
    }
}

fn send(app: &mut App, event: Event) {
    publish(app);
    if let Some(mac) = &mut app.device_handoff {
        mac.event(event);
    }
}

fn apply(app: &mut App, effects: Vec<Effect>) {
    for effect in effects {
        if !PLAYBACK_HANDOFF_ENABLED {
            match effect {
                Effect::PeerStateChanged(_) => push_library_delta_if_due(app),
                Effect::ApplyLibraryDelta(json) => {
                    if let Ok(snap) = serde_json::from_str::<crate::library_db::SyncSnapshot>(&json)
                        && app.library_db.merge_sync_snapshot(&snap).is_ok()
                    {
                        app.listen_later.mark_dirty();
                        app.listen_later.refresh_if_dirty(&app.library_db);
                        crate::display_meta::sync_from_db(&app.library_db);
                        app.folders_cache = app.library_db.list_folders().unwrap_or_default();
                        if let Ok(layout) = app.library_db.get_library_layout() {
                            app.pinned = layout.pinned_ids.clone();
                            for pid in &layout.dj_playlists {
                                app.dj_sync_playlist(pid, true);
                            }
                            app.library_layout = layout;
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        match effect {
            Effect::ApplyCommand(command) => {
                if !app.jam.guest() && !radio::handoff_command(app, &command) {
                    match command {
                        Command::Pause | Command::Resume => app.handoff_set_playing(command == Command::Resume),
                        Command::Next => app.next(),
                        Command::Prev => app.prev(),
                        Command::SeekTo(ms) => {
                            if let Some(duration) = app.audio.status.duration() {
                                app.apply(Action::Seek(Duration::from_millis(ms).min(duration).as_secs_f32()));
                            }
                        }
                        Command::PlayTrack { track } => {
                            let t = display_track(&track);
                            app.apply(Action::Play(vec![t], 0));
                        }
                        Command::QueueNext { track } => {
                            let t = display_track(&track);
                            app.apply(Action::PlayNext(t));
                        }
                        Command::QueueLast { track } => {
                            let t = display_track(&track);
                            app.apply(Action::Enqueue(t));
                        }
                        _ => (),
                    }
                }
            }
            Effect::PauseLocal { playback_generation } => {
                if local_generation(app) == playback_generation && !app.jam.guest() && !radio::handoff_command(app, &Command::Pause) {
                    app.audio.send(AudioCmd::PauseFor(playback_generation));
                }
            }
            Effect::StartFromSnapshot {
                snapshot,
                transfer_id,
                deadline_ms,
            } => match start(app, &snapshot) {
                Ok(generation) => {
                    app.handoff_playback.pending = Some(PendingStart {
                        id: transfer_id,
                        generation,
                        radio: snapshot.radio.is_some(),
                        playing: snapshot.playing,
                        deadline: deadline_ms,
                    })
                }
                Err(reason) => send(app, Event::StartFailed { transfer_id, reason }),
            },
            Effect::TransferFailed { transfer_id, .. } => {
                if app.handoff_playback.pending.as_ref().is_some_and(|pending| pending.id == transfer_id)
                    && let Some(pending) = app.handoff_playback.pending.take()
                {
                    cancel_start(app, &pending);
                }
                app.toast(crate::tr!("handoff-transfer-failed"));
            }
            Effect::PeerStateChanged(_) => {
                update_front(app);
                push_library_delta_if_due(app);
            }
            Effect::PeerGone => update_front(app),
            Effect::ApplyLibraryDelta(json) => {
                if let Ok(snap) = serde_json::from_str::<crate::library_db::SyncSnapshot>(&json)
                    && app.library_db.merge_sync_snapshot(&snap).is_ok()
                {
                    app.listen_later.mark_dirty();
                    app.listen_later.refresh_if_dirty(&app.library_db);
                    crate::display_meta::sync_from_db(&app.library_db);
                    app.folders_cache = app.library_db.list_folders().unwrap_or_default();
                    if let Ok(layout) = app.library_db.get_library_layout() {
                        app.pinned = layout.pinned_ids.clone();
                        app.library_layout = layout;
                    }
                }
            }
        }
    }
}

fn acceptable_art(url: &str) -> bool {
    // Handoff artwork is a YouTube thumbnail, not an arbitrary request from a peer.
    url::Url::parse(url).ok().is_some_and(|url| {
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && url
                .host_str()
                .is_some_and(|host| host == "i.ytimg.com" || host.ends_with(".googleusercontent.com") || host.ends_with(".ggpht.com"))
    })
}

fn display_track(track: &Track) -> model::Track {
    model::Track {
        id: track.video_id.clone(),
        title: track.title.clone(),
        // The id is the first artist's: the others' names stand alone.
        artists: track
            .artists
            .iter()
            .enumerate()
            .map(|(i, name)| model::Link { id: track.artist_id.clone().filter(|_| i == 0), name: name.clone() })
            .collect(),
        album: track.album.as_ref().map(|name| model::Link { id: None, name: name.clone() }),
        duration: u32::try_from(track.duration_ms / 1000).ok().filter(|s| *s > 0),
        thumbs: track
            .artwork_url
            .as_ref()
            .filter(|url| acceptable_art(url))
            .map(|url| model::Thumb {
                url: url.clone(),
                width: 0,
                height: 0,
            })
            .into_iter()
            .collect(),
        first_artist: track.first_artist.clone(),
        ..Default::default()
    }
}

fn playable(track: &Track) -> Option<model::Track> {
    let id = &track.video_id;
    (id.len() == 11 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')).then(|| display_track(track))
}

fn start(app: &mut App, snapshot: &State) -> Result<u64, TransferFailure> {
    if app.jam.active() {
        return Err(TransferFailure::Busy);
    }
    if let Some(station) = &snapshot.radio {
        return radio::start_handoff(app, station, snapshot.playing).ok_or(TransferFailure::UnsupportedMedia);
    }
    let Some(track) = snapshot.track.as_ref().and_then(playable) else {
        return Err(TransferFailure::UnsupportedMedia);
    };
    let mut tracks = vec![track];
    tracks.extend(snapshot.upcoming.iter().take(16).filter_map(playable));
    let repeat = match snapshot.repeat {
        ytm_core::handoff::Repeat::Off => Repeat::Off,
        ytm_core::handoff::Repeat::One => Repeat::One,
        ytm_core::handoff::Repeat::All => Repeat::All,
    };
    let at = Duration::from_millis(snapshot.position_at(now_ms()));
    app.start_handoff_tracks(tracks, at, snapshot.playing, repeat)
        .then_some(app.generation)
        .ok_or(TransferFailure::StartFailed)
}

fn sync_start(app: &mut App) {
    let Some(pending) = &app.handoff_playback.pending else { return };
    let (generation, radio, playing) = (pending.generation, pending.radio, pending.playing);
    let result = if now_ms() >= pending.deadline {
        Some(Err(TransferFailure::Timeout))
    } else if radio {
        radio::handoff_ready(app, generation, playing)
    } else if app.generation != generation || radio::on_bar(app).is_some() {
        Some(Err(TransferFailure::Canceled))
    } else if playing && app.audio.status.started(generation) || !playing && app.audio.status.paused_and_resumable(generation) {
        Some(Ok(()))
    } else {
        None
    };
    if let Some(result) = result
        && let Some(pending) = app.handoff_playback.pending.take()
    {
        match result {
            Ok(()) => {
                if !pending.radio && !pending.playing {
                    app.buffering = false;
                }
                send(app, Event::Started { transfer_id: pending.id });
            }
            Err(reason) => {
                cancel_start(app, &pending);
                send(app, Event::StartFailed { transfer_id: pending.id, reason });
            }
        }
    }
}

/// Called before the normal playback-failure path can skip to an unrelated track.
pub(super) fn song_failed(app: &mut App, generation: u64) -> bool {
    if !app
        .handoff_playback
        .pending
        .as_ref()
        .is_some_and(|p| !p.radio && p.generation == generation && app.generation == generation)
    {
        return false;
    }
    let pending = app.handoff_playback.pending.take().expect("checked pending transfer");
    cancel_start(app, &pending);
    send(
        app,
        Event::StartFailed {
            transfer_id: pending.id,
            reason: TransferFailure::StartFailed,
        },
    );
    app.toast(crate::tr!("handoff-transfer-failed"));
    true
}

fn cancel_start(app: &mut App, pending: &PendingStart) {
    if pending.radio {
        radio::cancel_handoff(app, pending.generation);
    } else if app.generation == pending.generation {
        let new_generation = app.alloc_generation();
        app.generation = new_generation;
        app.audio.status.wanted_gen.store(new_generation, Ordering::Release);
        app.audio.send(AudioCmd::Stop);
        app.buffering = false;
        app.resume_at = Some(app.audio.status.position());
    }
}

fn update_front(app: &mut App) {
    let previous = app.handoff_playback.remote_front;
    let local_radio = radio::on_bar(app);
    let active_local = app.playing() || app.buffering || local_radio.as_ref().is_some_and(|snap| !snap.paused);
    let idle_local = local_radio.is_none() && app.playing_track().or(app.current()).is_none();
    let remote = app.device_handoff.as_ref().filter(|mac| mac.peer_transport().is_some()).and_then(|mac| mac.peer_state());
    app.handoff_playback.remote_front = !active_local && remote.is_some_and(|s| show_remote(s, previous, idle_local));
    if previous != app.handoff_playback.remote_front {
        app.seek_drag = None;
    }
}

fn show_remote(state: &State, previous: bool, idle_local: bool) -> bool {
    remote_media(state) && (state.playing || previous || idle_local)
}

fn remote_media(state: &State) -> bool {
    !state.idle && (state.track.is_some() || state.radio.is_some())
}

#[test]
fn paused_remote_track_is_eligible_with_play_available() {
    let mut state = State {
        device: ytm_core::handoff::Device { id: "iphone".into(), name: "iPhone".into(), kind: ytm_core::handoff::DeviceKind::Iphone },
        playing: false,
        position_ms: 0,
        sent_at_ms: 0,
        duration_ms: 0,
        track: None,
        upcoming: Vec::new(),
        current_index: None,
        context_name: None,
        repeat: Default::default(),
        shuffle: false,
        dj_mode: false,
        radio: None,
        idle: true,
    };
    assert!(!remote_media(&state));
    state.track = Some(Track {
        video_id: "dQw4w9WgXcQ".into(), title: "Paused fixture".into(), artists: Vec::new(), album: None, artwork_url: None, duration_ms: 0, artist_id: None, first_artist: None,
    });
    state.idle = false;
    assert!(show_remote(&state, false, true));
    assert!(!show_remote(&state, false, false));
    assert_eq!(play_command(state.playing), Command::Resume);
}

/// Long, escape-heavy titles and artwork addresses: each field within its cap, the queue
/// would still overflow a frame. The tail goes, and the State and a handover fit.
#[test]
fn an_escape_heavy_queue_is_trimmed_from_its_tail_to_fit_a_frame() {
    use ytm_core::handoff::{MAX_FRAME_BYTES, Message};
    let song = |n: usize| {
        wire_track(&model::Track {
            id: format!("song{n:07}"),
            title: "\"\\".repeat(200),
            artists: (0..3).map(|_| model::Link { name: "\"".repeat(200), id: None }).collect(),
            album: Some(model::Link { name: "\\".repeat(200), id: None }),
            thumbs: vec![model::Thumb { url: format!("https://example.com/{}", "\u{1}".repeat(492)), width: 544, height: 544 }],
            ..Default::default()
        })
    };
    let first = song(0);
    assert_eq!(first.artwork_url.as_ref().map(String::len), Some(512), "the artwork address is within its cap");
    let queue: Vec<Track> = (1..=16).map(song).collect();
    let mut state = State {
        device: ytm_core::handoff::Device { id: "mac".into(), name: "Mac".into(), kind: ytm_core::handoff::DeviceKind::Mac },
        playing: true,
        position_ms: 0,
        sent_at_ms: 0,
        duration_ms: 0,
        track: Some(first),
        upcoming: queue.clone(),
        current_index: Some(0),
        context_name: None,
        repeat: Default::default(),
        shuffle: false,
        dj_mode: false,
        radio: None,
        idle: false,
    };
    assert!(serde_json::to_vec(&state).unwrap().len() > MAX_FRAME_BYTES, "the fixture overflows a frame untrimmed");
    fit(&mut state);
    let size = serde_json::to_vec(&state).unwrap().len();
    assert!(size <= STATE_BYTES, "{size} bytes");
    assert!(!state.upcoming.is_empty() && state.upcoming.len() < queue.len());
    assert_eq!(state.upcoming[..], queue[..state.upcoming.len()], "the queue keeps its head");
    // One song more would not have fit: only what had to go went.
    let mut more = state.clone();
    more.upcoming.push(queue[state.upcoming.len()].clone());
    assert!(serde_json::to_vec(&more).unwrap().len() > STATE_BYTES);
    // A handover carries the State with room for its envelope, the frame header and tag.
    let handover = Message::Handoff { snapshot: state.clone(), transfer_id: "f".repeat(64), deadline_ms: u64::MAX, requested: true };
    assert!(serde_json::to_vec(&handover).unwrap().len() + 512 <= MAX_FRAME_BYTES);
    assert!(serde_json::to_vec(&Message::State(state)).unwrap().len() + 512 <= MAX_FRAME_BYTES);
}

pub(super) fn remote_on_bar(app: &App) -> Option<&State> {
    if !PLAYBACK_HANDOFF_ENABLED || !app.handoff_playback.remote_front || app.playing() || app.buffering {
        return None;
    }
    let mac = app.device_handoff.as_ref()?;
    mac.peer_transport()?;
    mac.peer_state().filter(|s| remote_media(s))
}

pub(super) fn remote_toggle(app: &mut App) -> bool {
    if let Some(state) = remote_on_bar(app) {
        let command = play_command(state.playing);
        send(app, Event::SendCommand(command));
        true
    } else {
        false
    }
}

/// A song handed over keeps its first artist's page, and only theirs: a later artist's id
/// never stands in for the first's ("DJ Fresh & Diplo" with only Diplo linked).
#[test]
fn a_handed_over_song_keeps_its_first_artists_id() {
    let song = |links: [Option<&str>; 2]| model::Track {
        id: "dQw4w9WgXcQ".into(),
        title: "Earthquake".into(),
        artists: ["DJ Fresh", "Diplo"].into_iter().zip(links).map(|(name, id)| model::Link { name: name.into(), id: id.map(Into::into) }).collect(),
        ..Default::default()
    };
    let there = |t: &model::Track| {
        let json = serde_json::to_string(&wire_track(t)).unwrap();
        playable(&serde_json::from_str(&json).unwrap()).unwrap().artists.into_iter().map(|l| (l.name, l.id)).collect::<Vec<_>>()
    };
    assert_eq!(there(&song([Some("UCfresh"), Some("UCdiplo")])), [("DJ Fresh".into(), Some("UCfresh".into())), ("Diplo".into(), None)]);
    assert_eq!(there(&song([None, Some("UCdiplo")])), [("DJ Fresh".into(), None), ("Diplo".into(), None)]);
}

/// A song's credit goes across as shown, and its first artist's name beside it: the Mac
/// sends the first link's, and reads the iPhone's credit whole ("Diplo & DJ Fresh", not
/// "Diplo, DJ Fresh") and looks up the name sent with it. An older peer's song, without
/// it, reads as before.
#[test]
fn a_handed_over_song_keeps_its_credit_and_its_first_artists_name() {
    use crate::ui::{Action, Page};
    let mac = model::Track {
        id: "dQw4w9WgXcQ".into(),
        title: "Earthquake".into(),
        artists: vec![model::Link { name: "DJ Fresh".into(), id: None }, model::Link { name: "Diplo".into(), id: Some("UCdiplo".into()) }],
        ..Default::default()
    };
    let sent = wire_track(&mac);
    assert_eq!((sent.first_artist.as_deref(), sent.artist_id.as_deref()), (Some("DJ Fresh"), None));
    // A kept credit split at its commas doesn't say who's first: nothing sent.
    let kept = model::Track { artists: vec![model::Link { name: "Tyler".into(), id: None }, model::Link { name: "The Creator".into(), id: None }], ..mac.clone() };
    assert_eq!(wire_track(&kept).first_artist, None);
    for credit in ["Diplo & DJ Fresh", "Simon & Garfunkel feat. Straße", "STRASSE x Diplo"] {
        let json = format!(r#"{{"video_id":"dQw4w9WgXcQ","title":"T","artists":["{credit}"],"album":null,"artwork_url":null,"duration_ms":0,"first_artist":"Diplo"}}"#);
        let here = playable(&serde_json::from_str(&json).unwrap()).unwrap();
        assert_eq!(here.artist_line(), credit, "the credit as shown");
        assert_eq!(wire_track(&here).artists, [credit], "and sent on as shown");
    }
    let json = r#"{"video_id":"dQw4w9WgXcQ","title":"T","artists":["Diplo & DJ Fresh"],"album":null,"artwork_url":null,"duration_ms":0,"first_artist":"Diplo"}"#;
    let here = playable(&serde_json::from_str(json).unwrap()).unwrap();
    assert!(matches!(widgets::go_to_artist(&here), Some(Action::Go(Page::Search(q))) if q == "Diplo"));
    assert_eq!(wire_track(&here).first_artist.as_deref(), Some("Diplo"), "and sent on");
    // From an older peer: no name, the credit's.
    let old = r#"{"video_id":"dQw4w9WgXcQ","title":"T","artists":["Diplo & DJ Fresh"],"album":null,"artwork_url":null,"duration_ms":0}"#;
    let here = playable(&serde_json::from_str(old).unwrap()).unwrap();
    assert!(matches!(widgets::go_to_artist(&here), Some(Action::Go(Page::Search(q))) if q == "Diplo & DJ Fresh"));
    assert_eq!(wire_track(&here).first_artist, None);
}

fn play_command(playing: bool) -> Command {
    if playing { Command::Pause } else { Command::Resume }
}

use super::{Page, pages, shell, widgets};
use crate::theme::{self, icon};
use egui::{Rect, RichText, Ui, pos2, vec2};

fn status(transport: Option<ytm_core::handoff::Transport>) -> &'static str {
    use ytm_core::handoff::Transport;
    match transport {
        Some(Transport::Lan) => tr!("handoff-wifi"),
        Some(Transport::Relay) => tr!("handoff-relay"),
        None => tr!("handoff-offline"),
    }
}

fn pairing_controls(mac: &mut crate::handoff::Mac, ui: &mut Ui) {
    if let Some(code) = mac.code() {
        ui.label(RichText::new(tr!("handoff-pair-instructions")).color(theme::text_dim()));
        ui.add_space(8.0);
        ui.label(RichText::new(code).monospace().size(30.0).color(theme::text()));
    } else if !mac.lan_failed {
        ui.label(tr!("handoff-pair-starting"));
    }
    if widgets::pill(ui, tr!("handoff-pair-cancel"), None, false).clicked() {
        mac.cancel_pair();
    }
}

pub(super) fn pairing_above_settings(app: &mut App, ui: &mut Ui) -> bool {
    if let Some(mac) = &mut app.device_handoff
        && mac.pairing()
        && (pages::filtering() || app.settings_tab != pages::SettingsTab::Devices)
    {
        ui.add_space(24.0);
        pages::settings_card(ui, |ui| pairing_controls(mac, ui));
        ui.add_space(12.0);
        return true;
    }
    false
}

pub(super) fn settings(app: &mut App, ui: &mut Ui) {
    let radio = radio::on_bar(app).is_some();
    let mut push = false;
    pages::settings_section(ui, tr!("handoff-devices"), None, None, |ui| {
        let Some(mac) = &mut app.device_handoff else {
            ui.label(tr!("handoff-storage-error"));
            return;
        };
        if let Some(peer) = mac.peer() {
            let transport = mac.peer_transport();
            pages::setting_row_wide(ui, &peer.name, Some(status(transport)), if radio { 230.0 } else { 84.0 }, |ui| {
                if widgets::pill(ui, tr!("handoff-forget"), None, false).clicked() {
                    mac.forget();
                }
                if radio && transport.is_some() {
                    push = widgets::pill(ui, &tr!("handoff-play-on", device = peer.name.as_str()), None, true).clicked();
                }
            });
        } else if mac.pairing() {
            if !pages::filtering() {
                pairing_controls(mac, ui);
            }
        } else {
            let label = if mac.pair_again { tr!("handoff-pair-again") } else { tr!("handoff-pair") };
            pages::setting_row(ui, tr!("handoff-no-peer"), Some(tr!("handoff-pair-description")), |ui| {
                if widgets::pill(ui, label, None, true).clicked() {
                    mac.begin_pair(&app.backend);
                }
            });
        }
        if mac.lan_failed {
            ui.label(RichText::new(tr!("handoff-network-unavailable")).color(theme::text_dim()));
        }
        if mac.fault {
            ui.label(RichText::new(tr!("handoff-storage-error")).color(theme::text_dim()));
        }
        pages::divider(ui);
        let configured = mac.relay_configured();
        let mut on = configured && mac.use_relay;
        let note = if mac.relay_needs_pairing() {
            Some(tr!("handoff-internet-repair"))
        } else if !configured {
            Some(tr!("handoff-internet-unconfigured"))
        } else {
            None
        };
        pages::setting_row_wide(ui, tr!("handoff-internet"), note, 40.0, |ui| {
            if ui.add_enabled_ui(configured, |ui| pages::toggle(ui, &mut on, tr!("handoff-internet"))).inner.changed() {
                mac.set_relay(on);
            }
        });
    });
    if push {
        send(app, Event::Push);
    }
}

fn state_line(state: Option<&State>) -> String {
    if let Some(state) = state {
        if let Some(radio) = &state.radio {
            return tr!("handoff-listening-to", station = radio.station_name.as_str()).to_owned();
        }
        if let Some(track) = &state.track {
            return track.title.clone();
        }
    }
    tr!("handoff-nothing-playing").to_owned()
}

/// Whether the paired device can be reached: the bars light their Devices button while it can.
pub(super) fn devices_online(app: &App) -> bool {
    PLAYBACK_HANDOFF_ENABLED && app.device_handoff.as_ref().and_then(crate::handoff::Mac::peer_transport).is_some()
}

pub(super) fn devices_menu(app: &mut App, button: &egui::Response) {
    let popup = widgets::menu_popup(button)
        .align(egui::RectAlign::TOP_END)
        .align_alternatives(&[egui::RectAlign::BOTTOM_END]);
    popup.show(|ui| {
        widgets::menu_body(ui, 320.0);
        let Some(mac) = &app.device_handoff else {
            ui.label(tr!("handoff-storage-error"));
            return;
        };
        let device = mac.local.clone();
        let peer = mac.peer();
        let transport = mac.peer_transport();
        let remote = mac.peer_state().cloned();
        let (local, _) = local_state(app, device);
        let has_remote = transport.is_some() && remote.as_ref().is_some_and(|state| !state.idle);
        super::nowplaying::menu_caption(ui, tr!("handoff-this-mac"));
        ui.add(egui::Label::new(RichText::new(state_line(Some(&local))).color(theme::text_dim())).truncate());
        if has_remote && widgets::pill(ui, tr!("handoff-play-here"), None, false).clicked() {
            send(app, Event::SendCommand(Command::PullRequest));
            ui.close();
        }
        widgets::menu_divider(ui);
        if let Some(peer) = peer {
            super::nowplaying::menu_caption(ui, &peer.name);
            ui.label(RichText::new(status(transport)).color(theme::text_dim()));
            if transport.is_some() {
                ui.add(egui::Label::new(state_line(remote.as_ref())).truncate());
            }
            ui.horizontal(|ui| {
                if let Some(state) = remote.as_ref().filter(|_| has_remote) {
                    let label = if state.playing { tr!("ui-pause") } else { tr!("ui-play") };
                    if widgets::pill(ui, label, Some(if state.playing { icon::PAUSE } else { icon::PLAY }), false).clicked() {
                        send(app, Event::SendCommand(play_command(state.playing)));
                    }
                }
                if transport.is_some() && !local.idle && widgets::pill(ui, &tr!("handoff-play-on", device = peer.name.as_str()), None, true).clicked() {
                    send(app, Event::Push);
                    ui.close();
                }
            });
        } else {
            ui.label(RichText::new(tr!("handoff-no-peer")).color(theme::text_dim()));
        }
        widgets::menu_divider(ui);
        ui.horizontal(|ui| {
            for (label, tab) in [
                (tr!("handoff-device-settings"), pages::SettingsTab::Devices),
                (tr!("handoff-audio-output"), pages::SettingsTab::Sound),
            ] {
                if widgets::pill(ui, label, None, false).clicked() {
                    app.settings_tab = tab;
                    app.go(Page::Settings);
                    ui.close();
                }
            }
        });
    });
}

/// The paired device's station as its own bar says it: Live, how far behind live, or just
/// Radio when the sender didn't say (an older one).
fn radio_mark(state: &State, now_ms: u64) -> Option<String> {
    let radio = state.radio.as_ref()?;
    Some(if radio.live {
        tr!("radio-live").to_owned()
    } else if let Some(ms) = state.behind_at(now_ms) {
        tr!("radio-behind-short", time = radio::mmss(i64::try_from(ms).unwrap_or(i64::MAX)))
    } else {
        tr!("ui-radio").to_owned()
    })
}

/// Where the remote bar's parts go across it.
#[derive(Debug)]
struct RemotePlace {
    /// Play's middle, Previous and Next 55 points either side.
    center: egui::Pos2,
    cover_x: f32,
    /// Where the lines beside the cover end.
    text_end: f32,
    /// Devices in the corner, Listen together beside it: their middles.
    devices_x: f32,
    jam_x: f32,
}

fn remote_place(grid: &shell::BarGrid) -> RemotePlace {
    let center = if grid.song_middle { grid.transport } else { pos2(grid.row.center().x, grid.cy) };
    let devices_x = grid.row.right() - 18.0;
    let jam_x = devices_x - 40.0;
    RemotePlace {
        center,
        cover_x: if grid.song_middle { (center.x + 96.0).max(grid.row.left()) } else { grid.row.left() },
        text_end: if grid.song_middle { jam_x - 36.0 } else { center.x - 92.0 },
        devices_x,
        jam_x,
    }
}

pub(super) fn remote_bar(app: &mut App, ui: &mut Ui, state: &State, now: f64) {
    use egui::{Sense, Vec2};
    let full = ui.max_rect();
    let chrome = &app.look().chrome;
    let grid = shell::bar_grid(chrome, full);
    let accent = app.accent_color();
    let song = state.track.as_ref().map(display_track);
    let place = remote_place(&grid);
    let center = place.center;
    let art = Rect::from_min_size(pos2(place.cover_x, grid.cy - grid.art_side / 2.0), Vec2::splat(grid.art_side));
    let thumbs = song.as_ref().map_or(&[][..], |track| track.thumbs.as_slice());
    let radius = chrome.thumb_radius.unwrap_or_else(theme::thumb_radius);
    if thumbs.is_empty() {
        ui.painter().rect_filled(art, radius, theme::glass(0.08));
        widgets::icon_at(ui, art.center(), if state.radio.is_some() { icon::RADIO } else { icon::MUSIC }, 18.0, theme::text_dim());
    } else {
        widgets::paint_cover(ui, art, thumbs, radius, 1.0);
    }
    let x = art.right() + 12.0;
    let w = place.text_end - x;
    if w > 0.0 {
        let label = if state.playing {
            tr!("handoff-playing-on", device = state.device.name.as_str())
        } else {
            tr!("handoff-paused-on", device = state.device.name.as_str())
        };
        let byline = match &song {
            Some(song) => song.artist_line(),
            None => radio_mark(state, now_ms()).unwrap_or_default(),
        };
        let top = grid.cy - if byline.is_empty() { 17.0 } else { 25.0 };
        widgets::text_at(ui, pos2(x, top), &label, theme::regular(11.0), theme::text_dim(), w);
        widgets::text_at(ui, pos2(x, top + 15.0), &state_line(Some(state)), theme::semibold(14.0), theme::text(), w);
        if !byline.is_empty() {
            widgets::text_at(ui, pos2(x, top + 34.0), &byline, theme::regular(12.0), theme::text_dim(), w);
        }
    }
    let mut next_event = None;
    let len = state.duration_ms;
    if len > 0 && state.radio.is_none() {
        let line = Rect::from_min_size(
            pos2(full.left() + chrome.progress_inset, full.top()),
            vec2((full.width() - 2.0 * chrome.progress_inset).max(0.0), chrome.progress_px.max(2.0)),
        );
        let at = state.position_at(now_ms());
        ui.painter().rect_filled(line, chrome.progress_radius, theme::glass(chrome.progress_track));
        let width = line.width() * (at as f64 / len as f64).clamp(0.0, 1.0) as f32;
        ui.painter()
            .rect_filled(Rect::from_min_size(line.min, vec2(width, line.height())), chrome.progress_radius, accent);
        let hit = Rect::from_min_size(line.min, vec2(line.width(), 12.0));
        let resp = ui
            .interact(hit, ui.scope_id().with("remote-seek"), Sense::click_and_drag())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        resp.widget_info(|| egui::WidgetInfo::slider(true, at as f64 / 1000.0, tr!("ui-seek")));
        if (resp.clicked() || resp.drag_stopped())
            && let Some(pointer) = resp.interact_pointer_pos()
        {
            let fraction = ((pointer.x - line.left()) / line.width()).clamp(0.0, 1.0);
            next_event = Some(Command::SeekTo((f64::from(fraction) * len as f64) as u64));
        }
    }
    if shell::transport_button(
        ui,
        chrome,
        center - vec2(55.0, 0.0),
        icon::SKIP_BACK,
        tr!("ui-previous"),
        false,
        22.0,
        accent,
        full.bottom(),
    ) {
        next_event = Some(Command::Prev);
    }
    if shell::transport_button(ui, chrome, center + vec2(55.0, 0.0), icon::SKIP_FORWARD, tr!("ui-next"), false, 22.0, accent, full.bottom()) {
        next_event = Some(Command::Next);
    }
    if shell::play_button(app, ui, center, state.playing, false, now, 48.0).clicked() {
        next_event = Some(play_command(state.playing));
    }
    shell::jam_button(app, ui, pos2(place.jam_x, grid.cy), full.bottom());
    let anchor = Rect::from_center_size(pos2(place.devices_x, grid.cy), Vec2::splat(34.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(anchor));
    let button = widgets::icon_button(&mut child, icon::MONITOR_SPEAKER, 18.0, tr!("handoff-devices"), true);
    devices_menu(app, &button);
    if let Some(command) = next_event {
        send(app, Event::SendCommand(command));
    }
}

/// A station rewound behind live goes across as behind, by how far; at live, as live.
#[test]
fn a_station_goes_across_live_or_how_far_behind_it() {
    let station = crate::radio::Station { name: "Kiosk".into(), url: "https://stream.example/live".into(), about: String::new(), added: false, logo: None };
    let at = |position: i64, at_live| crate::radio::Snapshot { position_ms: Some(position), span: Some((0, 600_000)), at_live, ..Default::default() };
    let behind = wire_radio(&station, &at(505_000, false));
    assert_eq!((behind.live, behind.behind_ms), (false, Some(95_000)));
    let live = wire_radio(&station, &at(597_000, true));
    assert_eq!((live.live, live.behind_ms), (true, None));
}

/// The paired device's station shows Live, how far behind live, or Radio when it didn't
/// say; a paused one's distance grows.
#[test]
fn the_remote_station_shows_live_or_how_far_behind_it() {
    let state = |live, behind_ms, playing| State {
        device: ytm_core::handoff::Device { id: "iphone".into(), name: "iPhone".into(), kind: ytm_core::handoff::DeviceKind::Iphone },
        playing,
        position_ms: 0,
        sent_at_ms: 1_000,
        duration_ms: 0,
        track: None,
        upcoming: Vec::new(),
        current_index: None,
        context_name: None,
        repeat: Default::default(),
        shuffle: false,
        dj_mode: false,
        radio: Some(Radio { station_id: "https://stream.example/live".into(), station_name: "Kiosk".into(), live, logo: None, behind_ms }),
        idle: false,
    };
    assert_eq!(radio_mark(&state(true, None, true), 1_000).as_deref(), Some(tr!("radio-live")));
    assert_eq!(radio_mark(&state(false, Some(95_000), true), 61_000), Some(tr!("radio-behind-short", time = "1:35")));
    assert_eq!(radio_mark(&state(false, Some(3_605_000), true), 1_000), Some(tr!("radio-behind-short", time = "1:00:05")));
    assert_eq!(radio_mark(&state(false, Some(95_000), false), 61_000), Some(tr!("radio-behind-short", time = "2:35")));
    assert_eq!(radio_mark(&state(false, None, true), 1_000).as_deref(), Some(tr!("ui-radio")));
    assert_eq!(radio_mark(&State { radio: None, ..state(true, None, true) }, 1_000), None);
}

#[cfg(test)]
mod remote_bar_tests {
    use super::{remote_place, shell};
    use egui::{Pos2, Rect, vec2};

    /// In every theme, down to the narrowest window, Listen together has its place on the
    /// remote bar beside Devices, clear of Next and of the song's lines.
    #[test]
    fn listen_together_keeps_its_place_on_the_remote_bar() {
        for theme in crate::preset::all() {
            let c = &theme.chrome;
            for window in [760.0, 900.0, 1200.0] {
                let w = match c.player_bar {
                    crate::preset::PlayerBar::Floating => (window - 2.0 * c.bar_margin[0]).min(c.bar_max_px.unwrap_or(f32::INFINITY)),
                    _ if theme.app.page_card => window - 2.0 * shell::CARD_GAP,
                    _ => window,
                };
                let grid = shell::bar_grid(c, Rect::from_min_size(Pos2::ZERO, vec2(w, c.bar_height)));
                let p = remote_place(&grid);
                let at = format!("{} at {window} px", theme.id);
                let jam_left = p.jam_x - 17.0;
                assert!(p.jam_x + 17.0 <= p.devices_x - 17.0, "{at}: clear of Devices ({p:?})");
                assert!(p.center.x + 55.0 + 20.0 <= jam_left, "{at}: clear of Next ({p:?})");
                assert!(p.text_end <= jam_left, "{at}: clear of the song's lines ({p:?})");
                if grid.song_middle {
                    assert!(p.text_end - (p.cover_x + grid.art_side + 12.0) >= 70.0, "{at}: the song's lines have room ({p:?})");
                }
            }
        }
    }
}
