//! Radio's shared state and actions. The three views arrange the same station, buffer,
//! capture history, and directory search without owning any playback state.

use std::sync::{Arc, Mutex};

mod bar;
mod on_air;
mod stations;
mod tape;

pub(super) use bar::bar;

use std::time::Duration;

use egui::{Color32, Rect, RichText, Sense, Ui, pos2, vec2};

use super::widgets::{self, pill};
use super::{Action, App, Page};
use crate::library_db::{RadioCapture, RadioStation};
use crate::model::{Link, Thumb, Track};
use crate::radio::{CaptureProblem, Health, Live, Snapshot, Station, go_back_point};
use crate::theme::{self, icon};

/// How much the buffer can hold.
const HOLDS_MS: i64 = crate::radio::BUFFER_MAX_AGE.as_millis() as i64;
/// Nearer live than this is live.
const LIVE_MS: i64 = 8_000;

type Found = Arc<Mutex<Option<Result<Vec<Station>, String>>>>;

#[derive(Default)]
pub struct RadioUi {
    query: String,
    searching: bool,
    found: Found,
    results: Option<Result<Vec<Station>, String>>,
    url: String,
    name: String,
    added: Vec<RadioStation>,
    history: CaptureHistory,
    /// `Radio::captures_changed` when the lists were read.
    seen: Option<u64>,
    /// The timeline being dragged: where to, in ms since the epoch.
    scrub: Option<i64>,
    /// The gain last given to the radio's player.
    gain: Option<f32>,
    /// The song player was playing last frame.
    song_playing: bool,
    /// The station is what's in front: it was played after the last song started, so the
    /// player bar is the radio's while it's on (see `on_bar`).
    front: bool,
    /// A new tuning, even to the same URL, supersedes any pending handoff acknowledgment.
    generation: u64,
    /// What the OS's media controls were last told about the station: title and artist.
    media_shown: Option<(String, String)>,
    view: View,
    /// The search / add-stream panel is open.
    finding: bool,
    sample: Option<Sample>,
}

/// Every frame, wherever the app is: the radio and the song player take turns, and the
/// radio follows the volume slider.
pub(super) fn logic(app: &mut App) {
    let song = app.playing();
    let started = song && !app.radio_ui.song_playing;
    app.radio_ui.song_playing = song;
    let snap = snapshot(app);
    let station_playing = snap.station.is_some() && !snap.paused;
    if started && station_playing {
        // A song was started: the radio pauses, keeping its place (and its recording).
        pause_station(app);
    }
    let was = app.radio_ui.front;
    app.radio_ui.front = in_front(was, started, song, station_playing);
    // Now playing is the song's, with no way back to it from the radio's bar.
    if app.radio_ui.front && !was && app.np_open {
        app.actions.push(Action::OpenNowPlaying(false));
    }
    let gain = app.audio.slider_gain();
    if app.radio_ui.gain != Some(gain) {
        app.radio_ui.gain = Some(gain);
        app.radio.set_volume(gain);
    }
}

/// Whether the station is in front of the songs, from whether it was: a song starting puts
/// the songs in front, and the station playing with no song playing puts it back. Either
/// paused, the one last in front stays there.
fn in_front(was: bool, song_started: bool, song_playing: bool, station_playing: bool) -> bool {
    if song_started {
        false
    } else if station_playing && !song_playing {
        true
    } else {
        was
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub(super) enum View {
    #[default]
    OnAir,
    Stations,
    Tape,
}

impl RadioUi {
    pub(super) fn enter(&mut self) {
        self.view = View::default();
        self.scrub = None;
    }
}

/// Keep the tabs at the top even when a view's contents scroll.
pub(super) fn tabs(app: &mut App, ui: &mut Ui) -> View {
    centered(ui, |ui| {
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            heading(ui, crate::tr!("radio-title"));
            ui.add_space(12.0);
            for (view, label) in [
                (View::OnAir, crate::tr!("radio-view-on-air")),
                (View::Stations, crate::tr!("radio-view-stations")),
                (View::Tape, crate::tr!("radio-view-tape")),
            ] {
                if widgets::chip(ui, label, app.radio_ui.view == view).clicked() {
                    app.radio_ui.view = view;
                    app.radio_ui.scrub = None;
                }
            }
        });
        ui.add_space(8.0);
    });
    app.radio_ui.view
}

fn centered(ui: &mut Ui, body: impl FnOnce(&mut Ui)) {
    let avail = ui.available_width();
    let w = avail.min(1160.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space((avail - w) / 2.0);
        ui.vertical(|ui| {
            ui.set_width(w);
            body(ui);
        });
    });
}

pub(super) fn prepare(app: &mut App, ui: &Ui) -> Snapshot {
    refresh(app);
    let snap = snapshot(app);
    if snap.station.is_some() || app.radio_ui.searching {
        ui.ctx().request_repaint_after(Duration::from_millis(250));
    }
    snap
}

pub(super) fn page(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
    centered(ui, |ui| match app.radio_ui.view {
        View::OnAir => on_air::page(app, ui, snap),
        View::Stations => stations::page(app, ui, snap),
        View::Tape => tape::page(app, ui, snap),
    });
}

/// The station, while the player bar is the radio's: it's on, and in front of the songs.
pub(super) fn on_bar(app: &mut App) -> Option<Snapshot> {
    if !app.radio_ui.front || app.playing() {
        return None;
    }
    let snap = snapshot(app);
    snap.station.is_some().then_some(snap)
}

/// Play or pause, from the keyboard, the tray or the OS: whichever the player bar shows.
pub(super) fn toggle_front(app: &mut App) {
    if super::handoff::remote_toggle(app) { return; }
    match on_bar(app) {
        Some(snap) => toggle_pause(app, &snap),
        None => app.toggle(),
    }
}

/// The OS's media keys while the bar is the radio's: play and pause the station, Next goes
/// live and Previous back 30 seconds, as the bar's own buttons. Whether it was the radio's.
pub(super) fn media_key(app: &mut App, ev: &souvlaki::MediaControlEvent) -> bool {
    let Some(snap) = on_bar(app) else { return false };
    let Some(key) = RadioKey::of(ev, snap.paused) else { return false };
    match key {
        RadioKey::Toggle => toggle_pause(app, &snap),
        RadioKey::Live => go_live(app),
        RadioKey::Back => rewind_30(app, &snap),
        RadioKey::Nothing => {}
    }
    true
}

/// What one of the OS's media keys does to the station.
#[derive(Debug, PartialEq)]
enum RadioKey {
    /// Play or pause, as the bar's middle button.
    Toggle,
    Live,
    /// Back 30 seconds.
    Back,
    /// Already as asked (play while playing): the station's still, but the songs keep out.
    Nothing,
}

impl RadioKey {
    /// None: not the station's (a seek, the volume), for the song player as before.
    fn of(ev: &souvlaki::MediaControlEvent, paused: bool) -> Option<Self> {
        use souvlaki::MediaControlEvent as E;
        Some(match ev {
            E::Toggle => Self::Toggle,
            E::Play if paused => Self::Toggle,
            E::Pause | E::Stop if !paused => Self::Toggle,
            E::Play | E::Pause | E::Stop => Self::Nothing,
            E::Next => Self::Live,
            E::Previous => Self::Back,
            _ => return None,
        })
    }
}

/// The OS's media controls follow the bar: the station while it's the radio's, and back to
/// the song after. Whether they show the station.
pub(super) fn sync_media(app: &mut App) -> bool {
    let Some(snap) = on_bar(app) else {
        if app.radio_ui.media_shown.take().is_some()
            && let Some(t) = app.playing_track().or(app.current()).cloned()
        {
            app.show_in_media(&t);
        }
        return false;
    };
    let shown = (station_name(&snap), media_line(app, &snap));
    let Some(m) = &mut app.media else { return true };
    if app.radio_ui.media_shown.as_ref() != Some(&shown) {
        m.set_track(&shown.0, &shown.1, None, None, None);
        app.radio_ui.media_shown = Some(shown);
    }
    // Play and pause come here, for the station, rather than straight to the song player.
    m.set_direct(false);
    let into = snap.position_ms.zip(snap.span).map_or(0, |(p, (from, _))| (p - from).max(0));
    m.sync(!snap.paused, false, Duration::from_millis(into as u64));
    true
}

/// The OS's line under the station's name: the song captured at what's being heard, or
/// live, or what's on.
fn media_line(app: &App, snap: &Snapshot) -> String {
    match (heard_now(app, snap), snap.position_ms) {
        (Some(song), _) => song,
        (None, Some(pos)) if behind_ms(snap, pos) < LIVE_MS => crate::tr!("radio-live").to_owned(),
        _ => on_air(snap),
    }
}

/// The song captured at what's being heard, as "Title · Artist": one heard on this station
/// in the few minutes before it.
fn heard_now(app: &App, snap: &Snapshot) -> Option<String> {
    let pos = snap.position_ms?;
    let station = &snap.station.as_ref()?.name;
    let c = app.radio_ui.history.rows.iter().find(|c| c.raw.station == *station && (pos - HEARD_FOR_MS..=pos).contains(&c.raw.heard_at_ms))?;
    Some(format!("{} · {}", c.raw.title, c.raw.artist))
}

/// How long a captured song is taken to go on for, a song's usual length.
const HEARD_FOR_MS: i64 = 4 * 60_000;

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Debug screenshots can exercise the views without streaming a live station.
fn snapshot(app: &mut App) -> Snapshot {
    if cfg!(debug_assertions) && super::dev_var("YTM_RADIO_SAMPLE") == Some("1") {
        let now = now_ms();
        let radio = &mut app.radio_ui;
        let s = radio.sample.get_or_insert_with(|| Sample::new(now, &mut radio.history));
        if s.asking_since.is_some_and(|t| now - t > 2_600) {
            s.asking_since = None;
            radio.history.rows.insert(0, s.hear(now).into());
            radio.history.index_pins();
        }
        radio.added.clone_from(&s.added);
        s.snapshot(now)
    } else {
        app.radio.snapshot()
    }
}

fn refresh(app: &mut App) {
    let changed = app.radio.captures_changed.load(std::sync::atomic::Ordering::Relaxed);
    if app.radio_ui.sample.is_none() && app.radio_ui.seen != Some(changed) {
        app.radio_ui.seen = Some(changed);
        app.radio_ui.history = CaptureHistory::new(app.library_db.radio_captures(300).unwrap_or_default());
        app.radio_ui.added = app.library_db.radio_stations().unwrap_or_default();
    }
    if app.radio_ui.searching
        && let Some(r) = app.radio_ui.found.lock().unwrap().take()
    {
        app.radio_ui.results = Some(r);
        app.radio_ui.searching = false;
    }
}

/// The radio takes over from the song player.
fn hush_songs(app: &mut App) {
    if app.playing() {
        app.audio.send(crate::audio::AudioCmd::Pause);
    }
}

fn clock(ms: i64) -> String {
    use chrono::TimeZone;
    let Some(t) = chrono::Local.timestamp_millis_opt(ms).single() else { return String::new() };
    let today = chrono::Local::now().date_naive();
    if t.date_naive() == today { t.format("%H:%M").to_string() } else { t.format("%a %-d %b, %H:%M").to_string() }
}

fn mmss(ms: i64) -> String {
    let s = ms.max(0) / 1000;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

/// Stations put placeholders here ("-", "Now Playing info goes here").
fn on_air_worth_showing(t: &str) -> bool {
    t.chars().any(char::is_alphanumeric) && !t.to_ascii_lowercase().contains("info goes here")
}

fn host_of(url: &str) -> String {
    reqwest::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_default()
}

// ---- The sample ------------------------------------------------------------------------

struct Sample {
    station: Station,
    stopped: bool,
    show: String,
    /// The oldest moment held.
    from_ms: i64,
    behind_ms: i64,
    /// Where it was paused.
    paused_at: Option<i64>,
    asking_since: Option<i64>,
    added: Vec<RadioStation>,
    identified: Option<String>,
    capturing: bool,
    /// Songs "What's this song?" names next.
    next: Vec<(&'static str, &'static str, &'static str, &'static str)>,
}

/// Real songs and their covers, as the iPhone app's screenshot mode has them.
const SONGS: [(&str, &str, &str, &str); 8] = [
    ("lXc8EHmFXOM", "Glue", "Bicep", "z1XbjaEeIeXgmAsR3HuBZa9euPyg6LfqxsXhBRTCMWnqTJ7cj8-5kkztsnlfXFHllFdF_RUZP5Kxc7ZK"),
    ("JFaNw765L2E", "10% (feat. Kali Uchis)", "KAYTRANADA", "2N3HPOLUebBuocb-Qb-yx7VxPEg20RyFmOtA7pgoHJVxIyWbIkea5P5R1N5rIhLPg0ZeBxGOb7_TBOMGOQ"),
    ("VNg3MxYKSi0", "Latch (feat. Sam Smith)", "Disclosure", "G05aLusDwl3E2LE3jVnIQ_GERNgkzhhyUDU9tViR9Ajbl_QyQcg-2ucWf_EsibIV8z3ST7Y4OoijiZL9"),
    ("Q6MhT4n9nKI", "Delilah (pull me out of this)", "Fred again.. & Delilah Montagu", "-Z36hDM3qPoz7zOQN0npbjGB1tAhuSNqmuKSGq_LmX7hzcqPOwf7HZTGfFq0dH4jevzJ5pL_GxwzfcbX"),
    ("wU26xVT_vBU", "One More Time", "Daft Punk", "_pY9BvNbeIpT2PUw_hQszOM3PZzmBRdi5uGNL8U6ZVE8AvApw7WqgMotzoGg7kk_ip8yj9VBkAJlgwv7_A"),
    ("NMRhx71bGo4", "Let It Happen", "Tame Impala", "J67cuSWAzGMlj8d9orcAZjPHsl8RWcXIXkT1d8mGmx9jmXPvXkYpFzuLnucmaqJwVMqxPlSq1GbqPeQy"),
    ("J7p4bzqLvCw", "Blinding Lights", "The Weeknd", "R_cjQK3wwLPEzri1jerx-79zgzGocoKvwGU3NMONaTsaMM0Idd641pfB8r5jgfpn6I8JAoFtf9RBIcI"),
    ("NSTUVHsb9xw", "Happier Than Ever", "Billie Eilish", "pWO2rD8Q-ewDGhzt6_WU4ML9IVEdSxys8ENJMKr1msKrGC1PDIFycSNbwhoT9zoDdTp4X7ioo2T42S0"),
];

fn sample_track(id: &str, title: &str, artist: &str, art: &str) -> Track {
    Track {
        id: id.to_owned(),
        title: title.to_owned(),
        artists: vec![Link { name: artist.to_owned(), id: None }],
        thumbs: vec![Thumb { url: format!("https://yt3.googleusercontent.com/{art}=w120-h120-l90-rj"), width: 120, height: 120 }],
        ..Default::default()
    }
}

fn sample_capture(station: &str, at: i64, song: (&str, &str, &str, &str), sure: bool) -> RadioCapture {
    let (id, title, artist, art) = song;
    let track = sample_track(id, title, artist, art);
    RadioCapture {
        id: format!("sample-{id}-{at}"),
        station: station.to_owned(),
        heard_at_ms: at,
        title: title.to_owned(),
        artist: artist.to_owned(),
        track_json: serde_json::to_string(&track).ok(),
        sure,
    }
}

impl Sample {
    fn new(now: i64, history: &mut CaptureHistory) -> Self {
        let min = 60_000;
        let rinse = crate::radio::stations::presets().into_iter().next().unwrap();
        let behind = 14 * min + 5_000;
        let mut captures = vec![
            sample_capture("Rinse FM", now - behind - 10_000, SONGS[0], true),
            sample_capture("Rinse FM", now - 27 * min, SONGS[1], true),
            sample_capture("Rinse FM", now - 41 * min, SONGS[2], true),
            sample_capture("Rinse FM", now - 58 * min, SONGS[3], false),
        ];
        // Heard, but not on YouTube Music.
        captures.push(RadioCapture {
            id: "sample-unmatched".into(),
            station: "Rinse FM".into(),
            heard_at_ms: now - 72 * min,
            title: "Brixton Bounce (dub)".into(),
            artist: "Unknown".into(),
            track_json: None,
            sure: false,
        });
        captures.push(sample_capture("Rinse FM", now - 91 * min, SONGS[4], true));
        captures.push(sample_capture("NTS 1", now - 20 * 60 * min, SONGS[5], true));
        let identified = captures.first().map(|c| c.id.clone());
        *history = CaptureHistory::new(captures);
        Self {
            station: rinse,
            stopped: false,
            show: "Afters with Nadia".into(),
            from_ms: now - (107 * min),
            behind_ms: behind,
            paused_at: None,
            asking_since: None,
            identified,
            capturing: true,
            added: vec![
                RadioStation { url: "https://kioskradio.example/stream".into(), name: "Kiosk Radio".into(), added_at: 0 },
                RadioStation { url: "https://dublab.example/stream".into(), name: "Dublab".into(), added_at: 0 },
            ],
            next: vec![SONGS[6], SONGS[7]],
        }
    }

    fn position(&self, now: i64) -> i64 {
        self.paused_at.unwrap_or(now - self.behind_ms).max(self.from_ms)
    }

    fn snapshot(&self, now: i64) -> Snapshot {
        if self.stopped {
            return Snapshot { capturing: self.capturing, ..Default::default() };
        }
        Snapshot {
            station: Some(self.station.clone()),
            live: Live { health: Health::Live, station_name: None, on_air: Some(self.show.clone()) },
            position_ms: Some(self.position(now)),
            span: Some((self.from_ms, now)),
            paused: self.paused_at.is_some(),
            output_ready: true,
            capturing: self.capturing,
            identified: self.identified.clone(),
            asking: self.asking_since.is_some(),
            problem: None,
        }
    }

    fn seek(&mut self, at: i64, now: i64) {
        let at = at.clamp(self.from_ms, now);
        match &mut self.paused_at {
            Some(p) => *p = at,
            None => self.behind_ms = now - at,
        }
    }

    /// "What's this song?" names a song: saved at the moment being heard.
    fn hear(&mut self, now: i64) -> RadioCapture {
        let song = if self.next.is_empty() { SONGS[0] } else { self.next.remove(0) };
        let c = sample_capture(&self.station.name, self.position(now), song, true);
        self.identified = Some(c.id.clone());
        c
    }
}

// ---- What the options do, to the radio or the sample -----------------------------------

fn seek(app: &mut App, at: i64) {
    if let Some(s) = &mut app.radio_ui.sample {
        s.seek(at, now_ms());
        return;
    }
    hush_songs(app);
    app.radio.seek_to(at);
}

fn go_live(app: &mut App) {
    if let Some(s) = &mut app.radio_ui.sample {
        s.behind_ms = 0;
        s.paused_at = None;
        return;
    }
    hush_songs(app);
    app.radio.go_live();
}

fn toggle_pause(app: &mut App, snap: &Snapshot) {
    set_paused(app, !snap.paused);
}

fn set_paused(app: &mut App, paused: bool) {
    if let Some(s) = &mut app.radio_ui.sample {
        let now = now_ms();
        if paused {
            if s.paused_at.is_none() {
                s.paused_at = Some(s.position(now));
            }
        } else if let Some(p) = s.paused_at.take() {
            s.behind_ms = now - p;
        }
        return;
    }
    if !paused {
        hush_songs(app);
    }
    app.radio.set_paused(paused);
}

fn capture_toggle(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
    if widgets::chip(ui, crate::tr!("radio-capture"), snap.capturing).clicked() {
        set_capture(app, !snap.capturing);
    }
}

fn set_capture(app: &mut App, on: bool) {
    if let Some(sample) = &mut app.radio_ui.sample {
        sample.capturing = on;
    } else {
        app.radio.set_capture(on);
    }
}

fn rewind_30(app: &mut App, snap: &Snapshot) {
    if let Some(at) = snap.position_ms {
        seek(app, at - 30_000);
    }
}

fn ask(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
    if ui.add_enabled_ui(!snap.asking && snap.span.is_some(), |ui| pill(ui, crate::tr!("radio-whats-this"), Some(icon::MIC_VOCAL), true)).inner.clicked() {
        identify(app);
    }
}

/// "What's this song?": what's on at the moment being heard.
fn identify(app: &mut App) {
    if let Some(s) = &mut app.radio_ui.sample {
        s.asking_since = Some(now_ms());
    } else {
        app.radio.identify_now();
    }
}

pub(super) fn tune(app: &mut App, station: Station) {
    tune_mode(app, station, false);
}

fn tune_mode(app: &mut App, station: Station, paused: bool) {
    app.radio_ui.generation = app.alloc_generation();
    app.radio_ui.front = true;
    if let Some(s) = &mut app.radio_ui.sample {
        let now = now_ms();
        s.show = station.about.clone();
        s.station = station;
        s.stopped = false;
        s.from_ms = now - 4 * 60_000;
        s.behind_ms = 0;
        s.paused_at = paused.then_some(now);
        return;
    }
    hush_songs(app);
    app.radio.play(station, paused);
}

pub(super) fn generation(app: &App) -> u64 { app.radio_ui.generation }

pub(super) fn handoff_command(app: &mut App, command: &ytm_core::handoff::Command) -> bool {
    use ytm_core::handoff::Command;
    let Some(snap) = on_bar(app) else { return false };
    match command {
        Command::Pause | Command::Resume => set_paused(app, *command == Command::Pause),
        Command::Next => go_live(app),
        Command::Prev => rewind_30(app, &snap),
        _ => (),
    }
    true
}

pub(super) fn start_handoff(app: &mut App, radio: &ytm_core::handoff::Radio, playing: bool) -> Option<u64> {
    let url = url::Url::parse(&radio.station_id).ok()?;
    if !matches!(url.scheme(), "http" | "https") || !url.has_host() || !url.username().is_empty() || url.password().is_some()
        || radio.station_id.len() > 2048 || radio.station_name.trim().is_empty() {
        return None;
    }
    if app.buffering {
        app.generation = app.alloc_generation();
        app.audio.status.wanted_gen.store(app.generation, std::sync::atomic::Ordering::Release);
        app.audio.send(crate::audio::AudioCmd::Stop);
        app.buffering = false;
    }
    refresh(app);
    let station = all_stations(app).into_iter().find(|station| station.url == radio.station_id).unwrap_or_else(|| Station {
        url: radio.station_id.clone(), name: radio.station_name.clone(), about: String::new(), added: false,
    });
    tune_mode(app, station, !playing);
    Some(generation(app))
}

pub(super) fn handoff_ready(app: &mut App, expected: u64, playing: bool) -> Option<Result<(), ytm_core::handoff::TransferFailure>> {
    use ytm_core::handoff::TransferFailure;
    if generation(app) != expected || !app.radio_ui.front {
        return Some(Err(TransferFailure::Canceled));
    }
    let snap = snapshot(app);
    if snap.station.is_none() || matches!(snap.live.health, Health::Failed(_)) {
        return Some(Err(TransferFailure::StartFailed));
    }
    (snap.output_ready && snap.span.is_some() && if playing { !snap.paused && snap.position_ms.is_some() } else { snap.paused }).then_some(Ok(()))
}

pub(super) fn cancel_handoff(app: &mut App, expected: u64) {
    if generation(app) == expected && app.radio_ui.front { stop(app); }
}

/// A station's tile was pressed: tune in, or pause and carry on if it's the one on.
fn pick_station(app: &mut App, snap: &Snapshot, s: Station) {
    if snap.station.as_ref().is_some_and(|on| on.url == s.url) {
        toggle_pause(app, snap);
    } else {
        tune(app, s);
    }
}

fn stop(app: &mut App) {
    if let Some(s) = &mut app.radio_ui.sample {
        s.stopped = true;
        return;
    }
    app.radio.stop();
}

fn remove_station(app: &mut App, url: &str) {
    if let Some(s) = &mut app.radio_ui.sample {
        s.added.retain(|a| a.url != url);
        return;
    }
    let _ = app.library_db.remove_radio_station(url);
    app.radio_ui.seen = None;
}

fn add_station(app: &mut App, url: String, name: String) {
    if let Some(s) = &mut app.radio_ui.sample {
        s.added.push(RadioStation { url, name, added_at: now_ms() });
        return;
    }
    let _ = app.library_db.add_radio_station(&url, &name);
    app.radio_ui.seen = None;
}

/// What a captured song's buttons ask for.
enum Act {
    Play(Track),
    Like(Track, u64),
    AddTo(Track),
    Search(String),
    GoBack(i64),
    Remove(String),
}

/// A song takes over: the station pauses where it is, still recording, and the bar is the
/// song's.
pub(super) fn pause_station(app: &mut App) {
    app.radio_ui.front = false;
    if let Some(s) = &mut app.radio_ui.sample {
        s.paused_at.get_or_insert(now_ms() - s.behind_ms);
    } else {
        app.radio.set_paused(true);
    }
}

pub(super) fn open_capture(app: &mut App, track: Track) {
    pause_station(app);
    // A failed load leaves its song in the queue but nothing in the player to resume.
    if app.audio.status.paused(app.generation) && app.playing_song().is(&track.id) {
        app.toggle();
    } else {
        app.play_list(vec![track], 0);
    }
}

fn apply(app: &mut App, act: Act) {
    match act {
        Act::Play(t) => {
            pause_station(app);
            app.play_list(vec![t], 0);
        }
        Act::Like(t, epoch) => {
            if !app.liked.contains(&t.id) {
                let id = t.id.clone();
                app.apply(Action::Like(t, true, epoch));
                if app.liked.contains(&id) {
                    app.toast(crate::tr!("radio-liked"));
                }
            }
        }
        Act::AddTo(t) => app.actions.push(Action::AddToPlaylist(vec![t])),
        Act::Search(q) => app.actions.push(Action::Go(Page::Search(q))),
        Act::GoBack(at) => seek(app, at),
        Act::Remove(id) => {
            if app.radio_ui.sample.is_some() {
                app.radio_ui.history.rows.retain(|c| c.raw.id != id);
                app.radio_ui.history.index_pins();
            } else {
                let _ = app.library_db.remove_radio_capture(&id);
                app.radio_ui.seen = None;
            }
        }
    }
}

// ---- Shared reading of the state --------------------------------------------------------

struct Capture {
    raw: RadioCapture,
    track: Option<Track>,
}

impl From<RadioCapture> for Capture {
    fn from(mut raw: RadioCapture) -> Self {
        let track = raw.track_json.take().and_then(|j| serde_json::from_str(&j).ok());
        Self { raw, track }
    }
}

#[derive(Default)]
struct CaptureHistory {
    rows: Vec<Capture>,
    /// Oldest first so tape pins can be staggered left to right without sorting each frame.
    pin_order: Vec<usize>,
}

impl CaptureHistory {
    fn new(captures: Vec<RadioCapture>) -> Self {
        let mut history = Self { rows: captures.into_iter().map(Capture::from).collect(), pin_order: Vec::new() };
        history.index_pins();
        history
    }

    fn index_pins(&mut self) {
        self.pin_order.clear();
        self.pin_order.extend(0..self.rows.len());
        self.pin_order.sort_by_key(|&i| self.rows[i].raw.heard_at_ms);
    }

    fn pins<'a>(&'a self, snap: &'a Snapshot) -> impl Iterator<Item = &'a Capture> {
        self.pin_order.iter().map(|&i| &self.rows[i]).filter(|c| {
            snap.station.as_ref().is_some_and(|s| s.name == c.raw.station)
                && snap.span.is_some_and(|(from, to)| (from..=to).contains(&c.raw.heard_at_ms))
        })
    }
}

/// Every station to pick from: the presets, then the user's own.
fn all_stations(app: &App) -> Vec<Station> {
    let mut all = crate::radio::stations::presets();
    all.extend(app.radio_ui.added.iter().map(|a| Station { name: a.name.clone(), url: a.url.clone(), about: host_of(&a.url), added: true }));
    all
}

/// The station's name as the stream gives it, or as it was listed.
fn station_name(snap: &Snapshot) -> String {
    let Some(station) = &snap.station else { return String::new() };
    snap.live.station_name.as_deref().filter(|n| n.len() < 40 && !n.trim().is_empty()).unwrap_or(&station.name).to_owned()
}

/// What's on, as the station says, or how the stream is doing.
fn on_air(snap: &Snapshot) -> String {
    let Some(station) = &snap.station else { return String::new() };
    match &snap.live.health {
        Health::Connecting => crate::tr!("radio-connecting").to_owned(),
        Health::Reconnecting => crate::tr!("radio-reconnecting").to_owned(),
        Health::Failed(why) => crate::tr!("radio-failed", why = why.as_str()),
        Health::Live => snap.live.on_air.clone().filter(|t| on_air_worth_showing(t)).unwrap_or_else(|| station.about.clone()),
    }
}

/// How far behind live `pos` is.
fn behind_ms(snap: &Snapshot, pos: i64) -> i64 {
    snap.span.map_or(0, |(_, live)| (live - pos).max(0))
}

/// Song capture's state, when there's something to say.
fn capture_status(snap: &Snapshot) -> Option<String> {
    match (&snap.problem, snap.asking) {
        (_, true) => Some(crate::tr!("radio-listening").to_owned()),
        (Some(CaptureProblem::RateLimited), _) => Some(crate::tr!("radio-shazam-busy").to_owned()),
        (Some(CaptureProblem::Offline), _) => Some(crate::tr!("radio-shazam-offline").to_owned()),
        (Some(CaptureProblem::NoAnswer), _) => Some(crate::tr!("radio-shazam-no-answer").to_owned()),
        (None, false) if snap.capturing => Some(crate::tr!("radio-capturing").to_owned()),
        _ => None,
    }
}

fn has_capture_point(snap: &Snapshot, capture: &RadioCapture, at: i64) -> bool {
    snap.station.as_ref().is_some_and(|s| s.name == capture.station) && snap.holds(at)
}

fn result_capture<'a>(app: &'a App, snap: &Snapshot) -> Option<&'a Capture> {
    let id = snap.identified.as_ref()?;
    app.radio_ui.history.rows.iter().find(|c| &c.raw.id == id)
}

// ---- Shared drawing ---------------------------------------------------------------------

/// The station's mark, for stations with no art of their own: its short name on a tile,
/// in the accent while it's the one on.
fn station_art(ui: &Ui, rect: Rect, name: &str, on: bool, accent: Color32) {
    let radius = (rect.width() * 0.14).clamp(6.0, 22.0);
    let fill = if on { accent } else { theme::glass(0.09) };
    widgets::fill_rounded(ui, rect, radius, fill);
    let mark = name.trim_start_matches("BBC Radio ").trim_end_matches(" FM").trim_end_matches(" Radio");
    let ink = if on { theme::on_fill(accent) } else { theme::text() };
    let mut size = rect.height() * 0.26;
    let mut g = widgets::galley(ui, mark, theme::bold(size), ink, f32::INFINITY);
    if g.size().x > rect.width() * 0.8 {
        size *= rect.width() * 0.8 / g.size().x;
        g = widgets::galley(ui, mark, theme::bold(size), ink, f32::INFINITY);
    }
    ui.painter().galley(rect.center() - g.size() / 2.0, g, ink);
}

/// The time a song aired, for a list's time column: today's as a time, older ones with
/// their day above.
fn aired_at(ui: &Ui, left: egui::Pos2, mid_y: f32, ms: i64) {
    use chrono::TimeZone;
    let Some(t) = chrono::Local.timestamp_millis_opt(ms).single() else { return };
    let time = t.format("%H:%M").to_string();
    if t.date_naive() == chrono::Local::now().date_naive() {
        widgets::text_at(ui, pos2(left.x, mid_y - 9.0), &time, theme::semibold(13.0), theme::text_dim(), 60.0);
    } else {
        widgets::text_at(ui, pos2(left.x, mid_y - 16.0), &t.format("%a").to_string(), theme::regular(11.5), theme::text_dim(), 60.0);
        widgets::text_at(ui, pos2(left.x, mid_y - 1.0), &time, theme::semibold(13.0), theme::text_dim(), 60.0);
    }
}

const CAPTURE_ROW_H: f32 = 56.0;

/// A row of a song capture heard: its time, cover, title and artist, and what can be done.
fn capture_row(ui: &mut Ui, entry: &Capture, snap: &Snapshot, liked: &std::collections::HashSet<String>, acts: &mut Vec<Act>) {
    let c = &entry.raw;
    let track = &entry.track;
    let highlight = snap.identified.as_deref() == Some(c.id.as_str());
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), CAPTURE_ROW_H), Sense::hover());
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
    let fill = if highlight { 0.07 } else { 0.0 } + 0.05 * h;
    if fill > 0.0 {
        ui.painter().rect_filled(rect, 10.0, theme::glass(fill));
    }
    let mut x = rect.left() + 10.0;
    aired_at(ui, pos2(x, 0.0), rect.center().y, c.heard_at_ms);
    x += 54.0;
    let cover = Rect::from_min_size(pos2(x, rect.top() + 8.0), vec2(40.0, 40.0));
    match track {
        Some(t) => widgets::paint_cover(ui, cover, &t.thumbs, theme::thumb_radius(), 1.0),
        None => {
            ui.painter().rect_filled(cover, theme::thumb_radius(), theme::glass(0.06));
            widgets::icon_at(ui, cover.center(), icon::MUSIC, 16.0, theme::text_dim());
        }
    }
    x = cover.right() + 14.0;
    let buttons = 195.0;
    let tw = (rect.right() - buttons - x).max(60.0);
    widgets::text_at(ui, pos2(x, rect.top() + 9.0), &c.title, theme::semibold(14.0), theme::text(), tw);
    let mut meta = format!("{}  ·  {}", c.artist, c.station);
    if track.is_some() && !c.sure {
        meta = format!("{}  ·  {}", c.artist, crate::tr!("radio-unsure-match"));
    }
    widgets::text_at(ui, pos2(x, rect.top() + 30.0), &meta, theme::regular(12.5), theme::text_dim(), tw);
    let mut row = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(pos2(rect.right() - buttons, rect.top()), rect.max - vec2(6.0, 0.0))).layout(egui::Layout::right_to_left(egui::Align::Center)));
    row.spacing_mut().item_spacing.x = 2.0;
    if widgets::icon_button(&mut row, icon::X, 14.0, crate::tr!("radio-remove"), false).clicked() {
        acts.push(Act::Remove(c.id.clone()));
    }
    match track {
        Some(t) => {
            if widgets::icon_button(&mut row, icon::LIST_PLUS, 16.0, crate::tr!("ui-add-playlist"), false).clicked() {
                acts.push(Act::AddTo(t.clone()));
            }
            let heart = widgets::icon_button(&mut row, icon::HEART, 16.0, crate::tr!("radio-like"), liked.contains(&t.id));
            if heart.clicked() {
                acts.push(Act::Like(t.clone(), super::ratings::rating_epoch(ui)));
            }
            if widgets::icon_button(&mut row, icon::PLAY, 16.0, crate::tr!("radio-play-song"), false).clicked() {
                acts.push(Act::Play(t.clone()));
            }
        }
        None => {
            if widgets::icon_button(&mut row, icon::SEARCH, 16.0, crate::tr!("radio-search-song"), false).clicked() {
                acts.push(Act::Search(format!("{} {}", c.title, c.artist)));
            }
        }
    }
    let back = go_back_point(c.heard_at_ms);
    if has_capture_point(snap, c, back) && widgets::icon_button(&mut row, icon::HISTORY, 16.0, crate::tr!("radio-go-back"), false).clicked() {
        acts.push(Act::GoBack(back));
    }
}

/// The list of songs heard, newest first.
fn capture_list(app: &mut App, ui: &mut Ui, snap: &Snapshot, skip: usize) {
    if app.radio_ui.history.rows.is_empty() {
        ui.label(RichText::new(crate::tr!("radio-captured-none")).font(theme::regular(13.5)).color(theme::text_dim()));
        return;
    }
    let mut acts = Vec::new();
    for entry in app.radio_ui.history.rows.iter().skip(skip) {
        let rect = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), CAPTURE_ROW_H));
        if ui.is_rect_visible(rect) {
            ui.push_id(&entry.raw.id, |ui| capture_row(ui, entry, snap, &app.liked, &mut acts));
        } else {
            ui.advance_cursor_after_rect(rect);
        }
    }
    for a in acts {
        apply(app, a);
    }
}

/// The station search: a field and its button, starting a search in the directory.
fn search_field(app: &mut App, ui: &mut Ui, width: f32) {
    ui.horizontal(|ui| search_row(app, ui, width));
}

/// [`search_field`] in a row already laid out left to right.
fn search_row(app: &mut App, ui: &mut Ui, width: f32) {
    let width = width.max(60.0);
    let edit = ui.add(egui::TextEdit::singleline(&mut app.radio_ui.query).desired_width(width).min_size(vec2(width, 36.0)).align(egui::Align2::LEFT_CENTER).hint_text(crate::tr!("radio-search-hint")));
    let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    if (pill(ui, crate::tr!("radio-find-button"), Some(icon::SEARCH), false).clicked() || enter) && !app.radio_ui.query.trim().is_empty() && !app.radio_ui.searching {
        app.radio_ui.searching = true;
        let (slot, http, query, backend) = (app.radio_ui.found.clone(), app.backend.http(), app.radio_ui.query.clone(), app.backend.clone());
        app.backend.spawn(async move {
            let r = crate::radio::stations::search(&http, &query).await.map_err(|e| format!("{e:#}"));
            *slot.lock().unwrap() = Some(r);
            backend.wake();
        });
    }
    if app.radio_ui.searching {
        widgets::loader(ui);
    }
}

/// What the search found, each to play or keep.
fn search_results(app: &mut App, ui: &mut Ui, accent: Color32) {
    let mut tune_to = None;
    let mut add = None;
    match &app.radio_ui.results {
        Some(Ok(list)) if list.is_empty() => {
            ui.label(RichText::new(crate::tr!("radio-find-none")).font(theme::regular(13.0)).color(theme::text_dim()));
        }
        Some(Ok(list)) => {
            for s in list.iter().take(25) {
                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 48.0), Sense::click());
                let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
                if h > 0.0 {
                    ui.painter().rect_filled(rect, 8.0, theme::glass(0.05 * h));
                }
                station_art(ui, Rect::from_min_size(rect.min + vec2(6.0, 6.0), vec2(36.0, 36.0)), &s.name, false, accent);
                let tw = rect.width() - 150.0;
                widgets::text_at(ui, pos2(rect.left() + 54.0, rect.top() + 7.0), &s.name, theme::semibold(13.5), theme::text(), tw);
                widgets::text_at(ui, pos2(rect.left() + 54.0, rect.top() + 26.0), &s.about, theme::regular(12.0), theme::text_dim(), tw);
                let mut row = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(pos2(rect.right() - 100.0, rect.top()), rect.max)).layout(egui::Layout::right_to_left(egui::Align::Center)));
                let saved = app.radio_ui.added.iter().any(|a| a.url == s.url);
                if !saved && widgets::icon_button(&mut row, icon::LIST_PLUS, 16.0, crate::tr!("radio-save"), false).clicked() {
                    add = Some((s.url.clone(), s.name.clone()));
                }
                if widgets::icon_button(&mut row, icon::PLAY, 16.0, crate::tr!("ui-play"), false).clicked() || resp.double_clicked() {
                    tune_to = Some(s.clone());
                }
            }
        }
        Some(Err(e)) => {
            ui.label(RichText::new(crate::tr!("radio-find-failed", why = e.as_str())).font(theme::regular(13.0)).color(theme::text_dim()));
        }
        None => {}
    }
    if let Some((url, name)) = add {
        add_station(app, url, name);
    }
    if let Some(s) = tune_to {
        tune(app, s);
    }
}

/// A stream address and a name for it, to keep as a station.
fn stream_fields(app: &mut App, ui: &mut Ui) {
    let w = ui.available_width();
    ui.add(egui::TextEdit::singleline(&mut app.radio_ui.url).desired_width(w).hint_text(crate::tr!("radio-add-url-hint")));
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(&mut app.radio_ui.name).desired_width((w - 110.0).max(80.0)).hint_text(crate::tr!("radio-add-name")));
        let url = app.radio_ui.url.trim().to_owned();
        if pill(ui, crate::tr!("radio-add"), Some(icon::LIST_PLUS), false).clicked() && reqwest::Url::parse(&url).is_ok_and(|u| matches!(u.scheme(), "http" | "https")) {
            let name = app.radio_ui.name.trim();
            let name = if name.is_empty() { host_of(&url) } else { name.to_owned() };
            add_station(app, url, name);
            app.radio_ui.url.clear();
            app.radio_ui.name.clear();
        }
    });
}

/// Dragging along a timeline: where to, while dragged, and going there on release.
/// `ms_at` maps a pointer x to a moment.
fn drag(app: &mut App, resp: &egui::Response, ms_at: impl Fn(f32) -> i64) -> Option<i64> {
    if let Some(p) = resp.interact_pointer_pos() {
        app.radio_ui.scrub = Some(ms_at(p.x));
    }
    if (resp.drag_stopped() || resp.clicked())
        && let Some(at) = app.radio_ui.scrub.take()
    {
        seek(app, at);
        return Some(at);
    }
    if !resp.dragged() && !resp.is_pointer_button_down_on() {
        app.radio_ui.scrub = None;
    }
    app.radio_ui.scrub
}

/// A small label in a rounded glass box, centred on `at`'s x and sitting on its y.
fn bubble(ui: &Ui, at: egui::Pos2, text: &str, fill: Color32, ink: Color32) -> Rect {
    let g = widgets::galley(ui, text, theme::semibold(12.0), ink, f32::INFINITY);
    let r = Rect::from_center_size(pos2(at.x, at.y - g.size().y / 2.0 - 5.0), g.size() + vec2(16.0, 8.0));
    ui.painter().rect_filled(r, r.height() / 2.0, fill);
    ui.painter().galley(r.center() - g.size() / 2.0, g, ink);
    r
}

/// A tiny dot marking live, pulsing while it plays.
fn live_dot(ui: &Ui, center: egui::Pos2, accent: Color32, pulsing: bool) {
    if pulsing {
        let t = (ui.input(|i| i.time) % 1.6 / 1.6) as f32;
        ui.painter().circle_filled(center, 4.0 + 5.0 * t, theme::with_alpha(accent, 0.35 * (1.0 - t)));
    }
    ui.painter().circle_filled(center, 4.0, accent);
}

fn heading(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).font(theme::bold(20.0)).color(theme::text()));
}

fn dim(ui: &mut Ui, text: &str, size: f32) {
    ui.label(RichText::new(text).font(theme::regular(size)).color(theme::text_dim()));
}

/// A length of the buffer, as "1 h 47 min".
fn length(ms: i64) -> String {
    let m = ms.max(0) / 60_000;
    if m >= 60 { crate::tr!("radio-hours", h = m / 60, m = m % 60) } else { crate::tr!("radio-minutes", m = m) }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_keys_play_the_station_go_live_and_go_back() {
        use souvlaki::MediaControlEvent as E;
        for paused in [false, true] {
            assert_eq!(RadioKey::of(&E::Toggle, paused), Some(RadioKey::Toggle));
            assert_eq!(RadioKey::of(&E::Next, paused), Some(RadioKey::Live));
            assert_eq!(RadioKey::of(&E::Previous, paused), Some(RadioKey::Back));
            assert_eq!(RadioKey::of(&E::SetVolume(0.5), paused), None);
        }
        assert_eq!(RadioKey::of(&E::Play, true), Some(RadioKey::Toggle));
        assert_eq!(RadioKey::of(&E::Play, false), Some(RadioKey::Nothing));
        for stop in [E::Pause, E::Stop] {
            assert_eq!(RadioKey::of(&stop, false), Some(RadioKey::Toggle));
            assert_eq!(RadioKey::of(&stop, true), Some(RadioKey::Nothing));
        }
    }

    #[test]
    fn the_bar_follows_whichever_was_played_last() {
        // (song started, song playing, station playing) each frame, and the bar's owner after.
        let frames = [
            ((false, false, true), true),  // a station is tuned in
            ((false, false, false), true), // and paused from the bar: still the radio's
            ((false, false, true), true),  // and resumed
            ((true, true, true), false),   // a capture card starts a song (the station pauses)
            ((false, true, false), false),
            ((false, false, false), false), // the song paused: still the song's
            ((false, false, true), true),  // the station resumed
            ((false, true, true), true),   // the song player still stopping
        ];
        let mut front = false;
        for (i, ((started, song, station), want)) in frames.into_iter().enumerate() {
            front = in_front(front, started, song, station);
            assert_eq!(front, want, "frame {i}");
        }
    }

    #[test]
    fn capture_history_keeps_rows_and_orders_only_pins_in_the_active_buffer() {
        let mut unmatched = sample_capture("Rinse FM", 15, SONGS[1], false);
        unmatched.track_json = Some("not a track".into());
        let history = CaptureHistory::new(vec![
            sample_capture("Rinse FM", 30, SONGS[0], true),
            sample_capture("Rinse FM", 20, SONGS[0], true),
            unmatched,
            sample_capture("NTS 1", 16, SONGS[2], true),
            sample_capture("Rinse FM", 9, SONGS[0], true),
        ]);
        let snap = Snapshot { station: crate::radio::stations::presets().into_iter().find(|s| s.name == "Rinse FM"), span: Some((10, 20)), ..Default::default() };
        assert_eq!(history.rows.len(), 5);
        assert_eq!(history.rows[0].raw.heard_at_ms, 30);
        let pins: Vec<_> = history.pins(&snap).map(|c| (c.raw.heard_at_ms, c.track.is_some())).collect();
        assert_eq!(pins, [(15, false), (20, true)]);
        assert!(history.pins(&Snapshot::default()).next().is_none());
    }
}
