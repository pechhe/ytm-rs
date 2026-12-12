//! Radio's shared state and actions. On air is the one page of live radio: the station on
//! and its tape, the stations, and the songs heard; NTS's mixtapes and episodes are the
//! other. Neither owns any playback state.

use std::sync::{Arc, Mutex, OnceLock};

mod bar;
mod follow;
mod nts;
pub(super) use follow::when as show_when;
mod on_air;
mod shows;
mod shows_hub;
mod stations;
mod tape;
mod timeline;

pub(super) use bar::bar;
pub(super) use nts::show as show_nts;

use std::time::Duration;

use egui::{Color32, Rect, RichText, Sense, Ui, pos2, vec2};

use super::widgets::{self, pill};
use super::{Action, App, Page};
use crate::library_db::{RadioCapture, RadioLogoWanted, RadioStation};
use crate::model::{Link, Thumb, Track};
use crate::radio::{CaptureProblem, Health, Live, Snapshot, Station, go_back_point};
use crate::theme::{self, icon};

/// How much the buffer can hold.
const HOLDS_MS: i64 = crate::radio::BUFFER_MAX_AGE.as_millis() as i64;
/// Nearer live than this is live (and, once live, a little further: see `Snapshot::at_live`).
use ytm_core::radio::LIVE_MS;

type Found = Arc<Mutex<Option<Result<Vec<Station>, String>>>>;
/// Logos looked for, for the user's stations, to keep: the station looked for, and its
/// logo's address (empty for none).
type Logos = Arc<Mutex<Vec<(RadioLogoWanted, String)>>>;

#[derive(Default)]
pub struct RadioUi {
    query: String,
    searching: bool,
    found: Found,
    results: Option<Result<Vec<Station>, String>>,
    url: String,
    name: String,
    added: Vec<RadioStation>,
    logos: Logos,
    /// Stations (address and generation) whose logo is being looked for, or was this run.
    logos_asked: std::collections::HashSet<(String, i64)>,
    history: CaptureHistory,
    /// `Radio::captures_changed` when the lists were read.
    seen: Option<u64>,
    /// The timeline being dragged: where to, in ms since the epoch.
    scrub: Option<i64>,
    /// Which rewind is being dragged (the bar's, Live's or the tape's): only it ends or
    /// drops the drag, while the others draw where it's dragged to.
    scrub_by: Option<egui::Id>,
    /// Live's full tape is open, as chosen this run; else open by default only off macOS,
    /// where a compact rewind sits in the card instead (see `tape_open`).
    tape_open: Option<bool>,
    /// Where the rewind bars draw the playhead and what's held, steadied.
    timeline: timeline::Timeline,
    /// The playhead or live state was moved during this pass (see `pass_ends`).
    moved: bool,
    /// The gain last given to the radio's player.
    gain: Option<f32>,
    /// The song player was playing last frame.
    song_playing: bool,
    /// The station is what's in front: it was played after the last song started, so the
    /// player bar is the radio's while it's on (see `on_bar`).
    pub(super) front: bool,
    /// A new tuning, even to the same URL, supersedes any pending handoff acknowledgment.
    generation: u64,
    view: View,
    /// The view shown when Radio is next opened, else On air.
    next_view: Option<View>,
    /// NTS's mixtapes and episodes.
    nts: nts::NtsUi,
    /// On-demand radio episode browser (BBC 6 Music) and stream resolver (NTS + BBC 6).
    on_demand: crate::radio::on_demand::OnDemand,
    bbc6_query: String,
    /// Finding a station (the search and a stream's address) is open under Your stations.
    finding: bool,
    sample: Option<Sample>,
    pending_capture: Option<PendingCapture>,
    /// The picture fetched for the OS's media controls, where the OS can't fetch it itself.
    media_cover: Option<MediaCover>,
    /// A followed show's notification 5 minutes before it starts, as well as at its start.
    pub(super) heads_up: bool,
    /// The stations picked in the welcome, by address, in the order picked: they come
    /// first wherever stations are listed (see `picked_first`). Kept on this device only.
    pub(super) picked: Vec<String>,
}

struct PendingCapture {
    track: Track,
    epoch: u64,
    // One reply slot per click: completion of an older request can't affect this one.
    resumed: Arc<OnceLock<bool>>,
}

impl PendingCapture {
    fn take_retry(pending: &mut Option<Self>, audio: &crate::audio::AudioHandle) -> Option<Track> {
        Self::drop_superseded(pending, audio);
        Self::take_refused(pending)?.claim_retry(audio)
    }

    /// Forgets a request something newer has claimed playback from, without waiting for
    /// the engine's answer. Only a shortcut: [`Self::claim_retry`] decides.
    fn drop_superseded(pending: &mut Option<Self>, audio: &crate::audio::AudioHandle) {
        pending.take_if(|p| !audio.owns_playback(p.epoch));
    }

    /// The request, once the engine has answered it: only if it refused. The engine's
    /// answer is read before ownership, so a claim made meanwhile is still seen.
    fn take_refused(pending: &mut Option<Self>) -> Option<Self> {
        pending.take_if(|p| p.resumed.get().is_some()).filter(|p| p.resumed.get() == Some(&false))
    }

    /// The capture to load again, claiming playback for it in the same step as checking
    /// that nothing newer (a click, a media key, the tray) has claimed it since the request.
    fn claim_retry(self, audio: &crate::audio::AudioHandle) -> Option<Track> {
        audio.claim_playback_from(self.epoch).then_some(self.track)
    }
}

/// Every frame, wherever the app is: the radio and the song player take turns, and the
/// radio follows the volume slider.
pub(super) fn logic(app: &mut App) {
    shows_hub::poll_ready(app);
    let song = app.playing();
    let started = song && !app.radio_ui.song_playing;
    app.radio_ui.song_playing = song;
    let snap = snapshot(app);
    if let Some(station) = &snap.station {
        shows::want(app, [station.url.as_str()]);
    }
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
    follow::logic(app);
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
    CatchUp,
    Following,
    Nts,
    Bbc6,
    /// Every song "What's this song?" has named, on every station.
    History,
}

impl RadioUi {
    /// With the settings as saved: `picked` is [`RadioUi::picked_saved`]'s, or none.
    pub(super) fn new(heads_up: bool, picked: Option<&str>) -> Self {
        let picked = picked.and_then(|p| serde_json::from_str(p).ok()).unwrap_or_default();
        Self { heads_up, picked, ..Default::default() }
    }

    /// The picked stations, as saved in the settings.
    pub(super) fn picked_saved(&self) -> String {
        serde_json::to_string(&self.picked).unwrap_or_default()
    }

    pub(super) fn enter(&mut self) {
        self.view = self.next_view.take().unwrap_or_default();
        self.scrub = None;
    }

    pub(super) fn cancel_capture_resume(&mut self, audio: &crate::audio::AudioHandle) -> u64 {
        let epoch = audio.claim_playback();
        self.pending_capture = None;
        epoch
    }

    pub(super) fn capture_resume_pending(&self) -> bool {
        self.pending_capture.is_some()
    }
}

/// Keep the tabs at the top even when a view's contents scroll.
pub(super) fn tabs(app: &mut App, ui: &mut Ui) -> View {
    centered(ui, |ui| {
        ui.add_space(6.0);
        // On macOS the window's toolbar names the page.
        if !cfg!(target_os = "macos") {
            if super::comet::titles(app) {
                super::comet::mark(ui, super::comet::Mark::Radio, crate::tr!("radio-title"), 50.);
            } else {
                heading(ui, crate::tr!("radio-title"));
            }
        }
        let view = app.radio_ui.view;
        let archive = matches!(view, View::CatchUp | View::Nts | View::Bbc6);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 22.;
            for (dest, name, selected) in [
                (View::OnAir, crate::tr!("radio-view-on-air"), view == View::OnAir),
                (View::CatchUp, crate::tr!("radio-view-catch-up"), archive),
                (View::Following, crate::tr!("radio-view-following"), view == View::Following),
                (View::History, crate::tr!("radio-view-history"), view == View::History),
            ] {
                if widgets::text_tab(ui, name, None, selected).clicked() {
                    app.radio_ui.view = dest;
                    app.radio_ui.scrub = None;
                }
            }
        });
        if archive {
            ui.horizontal_wrapped(|ui| {
                for (dest, name) in [
                    (View::CatchUp, crate::tr!("radio-all")),
                    (View::Nts, crate::tr!("radio-view-nts")),
                    (View::Bbc6, crate::tr!("radio-view-bbc6")),
                ] {
                    if widgets::chip(ui, name, view == dest).clicked() {
                        app.radio_ui.view = dest;
                    }
                }
            });
        }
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
    let stations = all_stations(app);
    shows::want(app, stations.iter().map(|s| s.url.as_str()));
    let snap = snapshot(app);
    if snap.station.is_some() || app.radio_ui.searching {
        ui.ctx().request_repaint_after(Duration::from_millis(250));
    }
    snap
}

pub(super) fn page(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
    centered(ui, |ui| match app.radio_ui.view {
        View::OnAir => on_air::page(app, ui, snap),
        View::CatchUp => shows_hub::latest(app, ui),
        View::Following => shows_hub::following_page(app, ui),
        View::Nts => nts::page(app, ui, snap),
        View::Bbc6 => shows_hub::bbc6_page(app, ui),
        View::History => on_air::history(app, ui, snap),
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

/// Play, pause, next and previous from outside the bar: the keyboard, the tray, a shortcut
/// or the OS's media keys.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Transport {
    Toggle,
    Play,
    Pause,
    Next,
    Prev,
}

impl Transport {
    /// None: not one of these (a seek, the volume), for the song player as before.
    fn of_media(ev: &souvlaki::MediaControlEvent) -> Option<Self> {
        use souvlaki::MediaControlEvent as E;
        Some(match ev {
            E::Toggle => Self::Toggle,
            E::Play => Self::Play,
            E::Pause | E::Stop => Self::Pause,
            E::Next => Self::Next,
            E::Previous => Self::Prev,
            _ => return None,
        })
    }
}

/// `cmd` for whatever the player bar shows: the station while it's the radio's (see
/// `to_station`), the song player otherwise.
pub(super) fn front(app: &mut App, cmd: Transport) {
    // The bar showing the paired device's playback: play or pause goes to it.
    if cmd == Transport::Toggle && super::handoff::remote_toggle(app) {
        return;
    }
    if to_station(app, cmd) {
        return;
    }
    match cmd {
        Transport::Next => app.next(),
        Transport::Prev => app.prev(),
        Transport::Toggle | Transport::Play | Transport::Pause => app.toggle(),
    }
}

/// The OS's media keys while the bar is the radio's. Whether it was the radio's.
pub(super) fn media_key(app: &mut App, ev: &souvlaki::MediaControlEvent) -> bool {
    Transport::of_media(ev).is_some_and(|cmd| to_station(app, cmd))
}

fn websocket_skip_command(cmd: &crate::remote::Cmd) -> Option<Transport> {
    match cmd {
        crate::remote::Cmd::Next => Some(Transport::Next),
        crate::remote::Cmd::Prev => Some(Transport::Prev),
        _ => None,
    }
}

/// The WebSocket has already claimed playback on arrival. Its skips go to the bar owner,
/// like the media keys, but the other WebSocket commands keep their existing behavior.
pub(super) fn websocket_skip(app: &mut App, cmd: &crate::remote::Cmd) -> bool {
    websocket_skip_command(cmd).is_some_and(|cmd| to_station(app, cmd))
}

/// `cmd` while the bar is the radio's, as the bar's own buttons: play or pause (or try
/// again, once the stream has failed), Next goes live and Previous back 30 seconds.
/// Whether it was the radio's.
fn to_station(app: &mut App, cmd: Transport) -> bool {
    let Some(snap) = on_bar(app) else { return false };
    match RadioKey::of(cmd, playing(&snap)) {
        RadioKey::Toggle => toggle_pause(app, &snap),
        RadioKey::Live => go_live(app),
        RadioKey::Back => rewind_30(app, &snap),
        RadioKey::Nothing => {}
    }
    true
}

/// What a transport command does to the station.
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
    fn of(cmd: Transport, playing: bool) -> Self {
        match cmd {
            Transport::Toggle => Self::Toggle,
            Transport::Play if !playing => Self::Toggle,
            Transport::Pause if playing => Self::Toggle,
            Transport::Play | Transport::Pause => Self::Nothing,
            Transport::Next => Self::Live,
            Transport::Prev => Self::Back,
        }
    }
}

/// What has the player bar, for the OS's media controls.
pub(super) fn media_owner(app: &mut App) -> crate::media::Owner {
    use crate::media::Owner;
    if on_bar(app).is_some() {
        Owner::Station
    } else if app.current().is_some() {
        Owner::Song
    } else {
        Owner::Nobody
    }
}

/// The OS's media controls while the bar is the radio's: the station, playing or not.
pub(super) fn sync_media(app: &mut App) {
    let Some(snap) = on_bar(app) else { return };
    let (name, line) = (station_name(&snap), media_line(app, &snap));
    let song = heard_capture(app, &snap).and_then(|c| c.track.as_ref()).and_then(crate::backend::art_url);
    let art = media_art(song, shows::heard(&snap).and_then(|s| s.image.clone()), snap.station.as_ref());
    let cover = media_cover(app, art.as_deref());
    let Some(m) = &mut app.media else { return };
    m.set_station(&name, &line, cover.as_deref());
    // Play and pause come here, for the station, rather than straight to the song player.
    m.set_direct(false);
    let into = snap.position_ms.zip(snap.span).map_or(0, |(p, (from, _))| (p - from).max(0));
    m.sync(playing(&snap), false, Duration::from_millis(into as u64));
}

/// A station is on the bar and to be heard, for the app icon's sound bars.
pub(super) fn heard(app: &mut App) -> bool {
    on_bar(app).is_some_and(|snap| playing(&snap))
}

/// The picture for the OS's media controls: its address, or where the OS fetches
/// only through its own proxy setting (as for a song, see `show_in_media`), the file it's
/// downloaded to, once it is.
fn media_cover(app: &mut App, image: Option<&str>) -> Option<String> {
    let url = image?;
    if matches!(crate::proxy::active(), crate::proxy::Setting::System) {
        return Some(url.to_owned());
    }
    let now = std::time::Instant::now();
    match MediaCover::next(&mut app.radio_ui.media_cover, url, now, cover_file_there) {
        CoverStep::Use(file) => Some(file),
        CoverStep::Fetch(key) => {
            app.fetch_media_cover(key, url.to_owned());
            None
        }
        CoverStep::Wait => None,
    }
}

/// A picture `media_cover` asked for has been downloaded to `file`, or failed (None):
/// whether it was its.
pub(super) fn media_cover_fetched(app: &mut App, key: &str, file: Option<&str>) -> bool {
    MediaCover::fetched(&mut app.radio_ui.media_cover, key, file, std::time::Instant::now())
}

/// Whether a cover's `file://` file is still there.
fn cover_file_there(file: &str) -> bool {
    file.strip_prefix("file://").is_some_and(|p| std::path::Path::new(p).is_file())
}

/// A picture for the OS's media controls, downloaded through the app's own client: its
/// address, the short key its file is named by (a long signed address is too long for a
/// file name), and the file once there. One song's cover replaces another's in their
/// folder, so a file kept is checked before it's handed over again, and fetched again if
/// it's gone. A download that failed, or never answered, is tried again a little later, a
/// few times in all.
struct MediaCover {
    url: String,
    key: String,
    file: Option<String>,
    /// When its download began, while it's under way. One overtaken by another cover's is
    /// dropped and says nothing, so past its deadline it's taken to have failed.
    fetching: Option<std::time::Instant>,
    failures: u32,
    retry_at: Option<std::time::Instant>,
}

#[derive(Debug, PartialEq, Eq)]
enum CoverStep {
    /// Hand this file to the OS.
    Use(String),
    /// Download the picture, into a file named by this key.
    Fetch(String),
    /// None to hand over yet: downloading, waiting to try again, or given up.
    Wait,
}

impl MediaCover {
    /// Downloads of one picture tried before giving up on it (until it's asked for again
    /// after another).
    const TRIES: u32 = 4;
    /// How long a download is waited for before it's taken to have failed: past its own
    /// deadline (a station logo's, see `integrations::COVER_DEADLINE`), so it has ended.
    const FETCH_WAIT: Duration = Duration::from_secs(ytm_core::radio::logo::DEADLINE_SECS + 5);

    /// The short key for a picture's address: `radio-` and its SHA-256.
    fn key(url: &str) -> String {
        use sha2::{Digest, Sha256};
        format!("radio-{:x}", Sha256::digest(url.as_bytes()))
    }

    /// What to do for `url` now, given which files are still there (`exists`).
    fn next(slot: &mut Option<Self>, url: &str, now: std::time::Instant, exists: impl Fn(&str) -> bool) -> CoverStep {
        let cover = match slot {
            Some(c) if c.url == url => c,
            _ => slot.insert(Self { url: url.to_owned(), key: Self::key(url), file: None, fetching: None, failures: 0, retry_at: None }),
        };
        if let Some(file) = &cover.file {
            if exists(file) {
                return CoverStep::Use(file.clone());
            }
            // Gone (another cover took its folder): fetched again.
            cover.file = None;
        }
        if let Some(since) = cover.fetching {
            if now < since + Self::FETCH_WAIT {
                return CoverStep::Wait;
            }
            // No answer: a try that failed.
            cover.failed(now);
        }
        if cover.failures >= Self::TRIES || cover.retry_at.is_some_and(|at| now < at) {
            return CoverStep::Wait;
        }
        cover.fetching = Some(now);
        CoverStep::Fetch(cover.key.clone())
    }

    /// The download for `key` ended: in `file`, or failed (None). Whether it was this one's.
    fn fetched(slot: &mut Option<Self>, key: &str, file: Option<&str>, now: std::time::Instant) -> bool {
        let Some(cover) = slot.as_mut().filter(|c| c.key == key) else { return false };
        match file {
            Some(file) => {
                cover.fetching = None;
                cover.file = Some(file.to_owned());
                cover.failures = 0;
                cover.retry_at = None;
            }
            None => cover.failed(now),
        }
        true
    }

    /// Its download failed: tried again after 4, 8, then 16 s.
    fn failed(&mut self, now: std::time::Instant) {
        self.fetching = None;
        self.failures += 1;
        self.retry_at = Some(now + Duration::from_secs(2 << self.failures.min(4)));
    }
}

/// The station is to be heard: it's not paused, and there's still something to play.
fn playing(snap: &Snapshot) -> bool {
    !snap.paused && !failed(snap)
}

/// The stream gave up, and there's nothing left to play: nothing was held, or playback has
/// reached the end of what was. Play tries again. Until then what's held plays on, paused
/// and played as ever, with what went wrong under the station's name.
fn failed(snap: &Snapshot) -> bool {
    stream_failed(snap) && (snap.span.is_none() || snap.played_out)
}

fn stream_failed(snap: &Snapshot) -> bool {
    matches!(snap.live.health, Health::Failed(_))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlaybackBadge {
    Live,
    Behind,
}

/// Whether playback is live: the one live the badge, Go live, the bars and song capture go
/// by (`Snapshot::at_live`). While the rewind is dragged, whether it will be where it's let
/// go: a move by hand is live only if it's near live.
fn is_live(app: &App, snap: &Snapshot) -> bool {
    match app.radio_ui.scrub {
        Some(at) => !snap.paused && behind_ms(snap, at) < LIVE_MS,
        None => snap.at_live,
    }
}

/// Live or behind it, as `live` says (see `is_live`). At the end of a failed stream there's
/// no live edge to catch up to.
fn playback_badge(snap: &Snapshot, live: bool) -> Option<PlaybackBadge> {
    snap.span?;
    if failed(snap) {
        None
    } else if !live {
        Some(PlaybackBadge::Behind)
    } else if stream_failed(snap) {
        None
    } else {
        Some(PlaybackBadge::Live)
    }
}

fn behind_label(snap: &Snapshot, behind: i64, pos: Option<i64>) -> String {
    match pos {
        Some(pos) if !stream_failed(snap) => crate::tr!("radio-behind-at", time = mmss(behind), at = clock(pos)),
        _ => crate::tr!("radio-behind-short", time = mmss(behind)),
    }
}

/// The OS's line under the station's name: the song captured at what's being heard, or
/// the show being heard, or live, or what's on.
fn media_line(app: &App, snap: &Snapshot) -> String {
    if let Some(song) = heard_now(app, snap) {
        return song;
    }
    if let Some(show) = shows::heard(snap) {
        return shows::title(show);
    }
    match snap.position_ms {
        Some(_) if playback_badge(snap, snap.at_live) == Some(PlaybackBadge::Live) => crate::tr!("radio-live").to_owned(),
        _ => on_air(snap),
    }
}

/// The song captured at what's being heard, as "Title · Artist": one heard on this station
/// in the few minutes before it.
fn heard_now(app: &App, snap: &Snapshot) -> Option<String> {
    heard_capture(app, snap).map(|c| format!("{} · {}", c.raw.title, c.raw.artist))
}

/// The song captured at what's being heard.
fn heard_capture<'a>(app: &'a App, snap: &Snapshot) -> Option<&'a Capture> {
    let pos = snap.position_ms?;
    let station = &snap.station.as_ref()?.name;
    app.radio_ui.history.rows.iter().find(|c| c.raw.station == *station && (pos - HEARD_FOR_MS..=pos).contains(&c.raw.heard_at_ms))
}

/// The song "What's this song?" named last, while it's of the station on: heard on it since
/// it was tuned in (in what's held of it). Not once another station's on (the engine keeps
/// its last answer across stations), nor after Stop, nor once a song it named is removed.
fn just_identified<'a>(history: &'a CaptureHistory, snap: &Snapshot) -> Option<&'a Capture> {
    let id = snap.identified.as_deref()?;
    let station = &snap.station.as_ref()?.name;
    let (from, live) = snap.span?;
    history.rows.iter().find(|c| c.raw.id == id).filter(|c| c.raw.station == *station && (from..=live).contains(&c.raw.heard_at_ms))
}

/// How long a captured song is taken to go on for, a song's usual length.
const HEARD_FOR_MS: i64 = 4 * 60_000;

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// A pass begins: what was done before it (a media key, a remote) is drawn by it as it is.
pub(super) fn pass_begins(radio: &mut RadioUi) {
    radio.moved = false;
}

/// A pass ends. If the playhead or live state moved during it (Back 30 s, a seek, Go live,
/// pause or play), whatever was drawn before that (the bar's "Live", drawn ahead of its
/// buttons) is out of date: the pass is drawn again before it's shown.
pub(super) fn pass_ends(radio: &mut RadioUi, ctx: &egui::Context) {
    if std::mem::take(&mut radio.moved) {
        ctx.request_discard("radio: the playhead moved mid-pass");
    }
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
        let mut snap = s.snapshot(now);
        snap.shows = snap.station.as_ref().and_then(|st| app.radio.shows.lineup(&st.url));
        snap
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
        find_logos(app);
    }
    for (wanted, logo) in std::mem::take(&mut *app.radio_ui.logos.lock().unwrap()) {
        // Not if the station was removed (or removed and added again) while it was looked for.
        if !app.library_db.set_radio_station_logo(&wanted, &logo).unwrap_or(false) {
            continue;
        }
        if !logo.is_empty() {
            app.radio.set_logo(&wanted.url, &logo);
        }
        if let Some(s) = app.radio_ui.added.iter_mut().find(|s| s.url == wanted.url) {
            s.logo = Some(logo);
        }
    }
    if app.radio_ui.searching
        && let Some(r) = app.radio_ui.found.lock().unwrap().take()
    {
        app.radio_ui.results = Some(r);
        app.radio_ui.searching = false;
    }
}

/// Looks for the logos of the user's stations that have none yet, off the UI thread. A look
/// that couldn't tell (offline, say) is tried again a little later, then next launch.
fn find_logos(app: &mut App) {
    for wanted in app.library_db.radio_logos_wanted().unwrap_or_default() {
        if !app.radio_ui.logos_asked.insert((wanted.url.clone(), wanted.generation)) {
            continue;
        }
        let (slot, backend, dir) = (app.radio_ui.logos.clone(), app.backend.clone(), crate::radio::logos::dir(&app.backend));
        app.backend.spawn(async move {
            for attempt in 1.. {
                if let Ok(found) = crate::radio::logos::find(&dir, &wanted.url, &wanted.name).await {
                    slot.lock().unwrap().push((wanted, found.unwrap_or_default()));
                    backend.wake();
                    return;
                }
                let Some(wait) = ytm_core::radio::logo::retry_after(attempt) else { break };
                log::info!("radio: no answer about {}'s logo yet; asking again in {wait} s", wanted.name);
                tokio::time::sleep(Duration::from_secs(wait)).await;
            }
            log::info!("radio: no answer about {}'s logo; asking again next launch", wanted.name);
        });
    }
}

/// The radio takes over from the song player.
fn hush_songs(app: &mut App) {
    if app.playing() {
        // A resume can have committed just before this takeover but not reached
        // logic() yet. Don't mistake it for a new play after tuning the station.
        app.radio_ui.song_playing = true;
        app.audio.send(crate::audio::AudioCmd::Pause);
    }
}

fn clock(ms: i64) -> String {
    use chrono::TimeZone;
    let Some(t) = chrono::Local.timestamp_millis_opt(ms).single() else { return String::new() };
    let today = chrono::Local::now().date_naive();
    if t.date_naive() == today { t.format("%H:%M").to_string() } else { t.format("%a %-d %b, %H:%M").to_string() }
}

pub(super) fn mmss(ms: i64) -> String {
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
            capturing: false,
            added: vec![
                RadioStation { url: "https://kioskradio.example/stream".into(), name: "Kiosk Radio".into(), added_at: 0, logo: Some(String::new()) },
                RadioStation { url: "https://dublab.example/stream".into(), name: "Dublab".into(), added_at: 0, logo: Some(String::new()) },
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
            at_live: self.paused_at.is_none() && now - self.position(now) < ytm_core::radio::LIVE_MS,
            played_out: false,
            paused: self.paused_at.is_some(),
            output_ready: true,
            capturing: self.capturing,
            identified: self.identified.clone(),
            asking: self.asking_since.is_some(),
            problem: None,
            shows: None,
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
    app.radio_ui.moved = true;
    app.radio_ui.cancel_capture_resume(&app.audio);
    app.radio_ui.timeline.jump(Some(at));
    if let Some(s) = &mut app.radio_ui.sample {
        s.seek(at, now_ms());
        return;
    }
    hush_songs(app);
    app.radio.seek_to(at);
}

fn go_live(app: &mut App) {
    app.radio_ui.moved = true;
    app.radio_ui.cancel_capture_resume(&app.audio);
    app.radio_ui.timeline.jump(None);
    if let Some(s) = &mut app.radio_ui.sample {
        s.behind_ms = 0;
        s.paused_at = None;
        return;
    }
    hush_songs(app);
    app.radio.go_live();
}

fn toggle_pause(app: &mut App, snap: &Snapshot) {
    app.radio_ui.moved = true;
    app.radio_ui.cancel_capture_resume(&app.audio);
    if failed(snap) {
        // Tuned in afresh: what was held ended with the stream.
        if let Some(station) = snap.station.clone() {
            tune(app, station);
        }
        return;
    }
    if let Some(s) = &mut app.radio_ui.sample {
        let now = now_ms();
        match s.paused_at.take() {
            Some(p) => s.behind_ms = now - p,
            None => s.paused_at = Some(s.position(now)),
        }
        return;
    }
    if snap.paused {
        hush_songs(app);
    }
    app.radio.set_paused(!snap.paused);
}

/// "What's this song?" on or off: song capture, one switch wherever it's shown.
fn set_capture(app: &mut App, on: bool) {
    if let Some(sample) = &mut app.radio_ui.sample {
        sample.capturing = on;
        // Names a song as it would on switching on: at once, after a listen.
        sample.asking_since = on.then(now_ms);
    } else {
        app.radio.set_capture(on);
    }
}

fn rewind_30(app: &mut App, snap: &Snapshot) {
    if let Some(at) = snap.position_ms {
        seek(app, at - 30_000);
    }
}

/// "What's this song?" as a switch: on, it's filled, says it's identifying songs, and has
/// a dot under it, as the player bar's switches do, that pulses while it listens.
fn ask(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
    let on = snap.capturing;
    let resp = pill(ui, ask_label(on), Some(icon::MIC_VOCAL), on);
    if on {
        listening_dot(ui, pos2(resp.rect.center().x, resp.rect.bottom() + 6.0), snap, app.accent_color());
    }
    if resp.on_hover_text(ask_tip(snap)).clicked() {
        set_capture(app, !on);
    }
}

fn ask_label(on: bool) -> &'static str {
    if on { crate::tr!("radio-identifying") } else { crate::tr!("radio-whats-this") }
}

/// What "What's this song?" does, or (on) what it's doing.
fn ask_tip(snap: &Snapshot) -> String {
    capture_status(snap).unwrap_or_else(|| crate::tr!("radio-whats-this-tip").to_owned())
}

/// Under "What's this song?" while it's on: the accent, dimmed while it has a problem, and
/// pulsing while it listens.
fn listening_dot(ui: &Ui, at: egui::Pos2, snap: &Snapshot, accent: Color32) {
    let ink = if snap.problem.is_some() { theme::text_dim() } else { accent };
    if snap.asking {
        let t = (ui.input(|i| i.time) % 1.2 / 1.2) as f32;
        ui.painter().circle_filled(at, 2.0 + 4.0 * t, theme::with_alpha(ink, 0.4 * (1.0 - t)));
        ui.ctx().request_repaint_after(Duration::from_millis(33));
    }
    ui.painter().circle_filled(at, 2.0, ink);
}

pub(super) fn tune(app: &mut App, station: Station) {
    tune_mode(app, station, false);
}

fn tune_mode(app: &mut App, station: Station, paused: bool) {
    app.radio_ui.cancel_capture_resume(&app.audio);
    app.radio_ui.generation = app.alloc_generation();
    app.radio_ui.front = true;
    app.radio_ui.timeline = Default::default();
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

/// A followed show's notification was pressed: its station is on, live. Whether one was.
pub(super) fn notification_opened(app: &mut App) -> bool {
    follow::opened(app)
}

pub(super) fn generation(app: &App) -> u64 { app.radio_ui.generation }

/// A command from the paired device while the bar is the radio's, as the media keys: play
/// and pause as asked, Next goes live and Previous back 30 seconds. Whether it was the radio's.
pub(super) fn handoff_command(app: &mut App, command: &ytm_core::handoff::Command) -> bool {
    use ytm_core::handoff::Command;
    let cmd = match command {
        Command::Pause => Transport::Pause,
        Command::Resume => Transport::Play,
        Command::Next => Transport::Next,
        Command::Prev => Transport::Prev,
        // A station has no seeking from the other device.
        _ => return on_bar(app).is_some(),
    };
    to_station(app, cmd)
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
    let station = handed_station(all_stations(app), radio);
    tune_mode(app, station, !playing);
    Some(generation(app))
}

/// The station a handoff tunes to: the one here as it's kept here, else as it was sent. Its
/// logo is the one here, else the one sent, so one kept here without a logo still shows it.
fn handed_station(here: Vec<Station>, radio: &ytm_core::handoff::Radio) -> Station {
    // One not kept here may be an NTS mixtape, known by its address.
    let mut station = here.into_iter().find(|station| station.url == radio.station_id).unwrap_or_else(|| {
        let mut station = Station { url: radio.station_id.clone(), name: radio.station_name.clone(), about: String::new(), added: false, logo: None };
        ytm_core::nts::describe(&mut station);
        station
    });
    if station.logo.as_deref().is_none_or(str::is_empty) {
        station.logo = radio.logo_url().map(str::to_owned);
    }
    station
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
    app.radio_ui.cancel_capture_resume(&app.audio);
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
        s.added.push(RadioStation { url, name, added_at: now_ms(), logo: Some(String::new()) });
        return;
    }
    let _ = app.library_db.add_radio_station(&url, &name);
    app.radio_ui.seen = None;
}

/// What a captured song's buttons ask for.
enum Act {
    App(Action),
    Like(Track, u64),
    AddTo(Track),
    Search(String),
    GoBack(i64),
    Remove(String),
}

impl Act {
    fn play(track: &Track) -> Self {
        Self::App(Action::PlayRadioCapture(track.clone()))
    }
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
    let epoch = app.drop_pending_play();
    pause_station(app);
    // A failed load leaves its song in the queue but nothing in the player to resume.
    let generation = app.generation;
    if app.audio.status.paused_and_resumable(generation) && app.playing_song().is(&track.id) {
        // Media keys must come through the UI while a fallback can still be superseded.
        if let Some(m) = &app.media {
            m.set_direct(false);
        }
        let resumed = Arc::new(OnceLock::new());
        let reply = Arc::downgrade(&resumed);
        app.radio_ui.pending_capture = Some(PendingCapture { track, epoch, resumed });
        app.audio.send(crate::audio::AudioCmd::ResumeGeneration { generation, epoch, reply });
    } else {
        app.play_list(vec![track], 0);
    }
}

/// Whether it loaded the capture again, the engine having refused to resume it.
pub(super) fn finish_capture_resume(app: &mut App) -> bool {
    let pending = &mut app.radio_ui.pending_capture;
    if pending.is_none() {
        return false;
    }
    let mut retry = || PendingCapture::take_retry(pending, &app.audio);
    let track = match &app.device_handoff {
        Some(mac) => mac.with_capture_retry(retry),
        None => retry(),
    };
    let Some(track) = track else { return false };
    app.play_list(vec![track], 0);
    true
}

fn apply(app: &mut App, act: Act) {
    match act {
        Act::App(action) => app.apply(action),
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

/// Every station to pick from: those picked in the welcome first, then the presets and
/// the user's own.
pub(super) fn all_stations(app: &App) -> Vec<Station> {
    picked_first(listed_stations(app), &app.radio_ui.picked)
}

/// Every station, presets then those added, without the picks put first.
pub(super) fn listed_stations(app: &App) -> Vec<Station> {
    stations_with(&app.radio_ui.added)
}

/// The presets, then the user's own `added`.
pub(super) fn stations_with(added: &[RadioStation]) -> Vec<Station> {
    let mut all = crate::radio::stations::presets();
    all.extend(added.iter().map(|a| {
        let mut station = Station { name: a.name.clone(), url: a.url.clone(), about: host_of(&a.url), added: true, logo: a.logo.clone().filter(|l| !l.is_empty()) };
        // An NTS mixtape kept says what it plays, with its artwork.
        ytm_core::nts::describe(&mut station);
        station
    }));
    all
}

/// The user's own stations read again from the library, now, for a screen that lists
/// them before Radio has been opened this run (the welcome's), and their logos looked for.
pub(super) fn read_stations(app: &mut App) {
    app.radio_ui.added = app.library_db.radio_stations().unwrap_or_default();
    find_logos(app);
}

/// The stations picked (by address) first, in the order picked, then the rest as they
/// were. A pick that's no longer a station is passed over; none picked changes nothing.
fn picked_first(mut all: Vec<Station>, picked: &[String]) -> Vec<Station> {
    // Stable, so the stations not picked keep their order.
    all.sort_by_key(|s| picked.iter().position(|p| *p == s.url).unwrap_or(usize::MAX));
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
        Health::Live => snap.live.on_air.clone().filter(|t| on_air_worth_showing(t)).or_else(|| shows::heard(snap).map(shows::title)).unwrap_or_else(|| station.about.clone()),
    }
}

/// Where the rewind goes while nothing's held: connecting, or, once the stream has failed,
/// nothing. What went wrong is then under the station's name, and the play button says Try
/// again, as on the player bar.
fn nothing_held(ui: &mut Ui, snap: &Snapshot) {
    if !failed(snap) {
        dim(ui, crate::tr!("radio-connecting"), 13.0);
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

// ---- Shared drawing ---------------------------------------------------------------------

/// The station's art, at any size, a badge's to the hero's: its logo, once that has loaded
/// and proved big enough (see [`logo_shown`]), else its short name on a tile, lit in the
/// station's colour while it's the one on. True when it's the logo.
pub(super) fn station_art(ui: &Ui, rect: Rect, name: &str, Art { logo, lit }: Art) -> bool {
    let radius = art_radius(rect);
    match logo.map(|url| logo_shown(ui, rect, radius, url)) {
        Some(Some(true)) => return true,
        // Still loading: the tile, without a name that would flash before the logo.
        Some(None) => {
            widgets::fill_rounded(ui, rect, radius, theme::glass(0.09));
            return false;
        }
        Some(Some(false)) | None => {}
    }
    widgets::fill_rounded(ui, rect, radius, lit.unwrap_or(theme::glass(0.09)));
    let mark = name.trim_start_matches("BBC Radio ").trim_end_matches(" FM").trim_end_matches(" Radio");
    let ink = lit.map_or(theme::text(), theme::on_fill);
    let mut size = rect.height() * 0.26;
    let mut g = widgets::galley(ui, mark, theme::bold(size), ink, f32::INFINITY);
    if g.size().x > rect.width() * 0.8 {
        size *= rect.width() * 0.8 / g.size().x;
        g = widgets::galley(ui, mark, theme::bold(size), ink, f32::INFINITY);
    }
    ui.painter().galley(rect.center() - g.size() / 2.0, g, ink);
    false
}

/// The picture for the OS's media controls: the song heard's cover, else the show's
/// picture, else the station's own (its logo), else none.
fn media_art(song: Option<String>, show: Option<String>, station: Option<&Station>) -> Option<String> {
    song.or(show).or_else(|| station.and_then(station_cover))
}

/// The station's own picture for the OS's media controls, where it has one: its logo.
fn station_cover(station: &Station) -> Option<String> {
    station.logo.clone().filter(|l| !l.is_empty())
}

fn art_radius(rect: Rect) -> f32 {
    (rect.width() * 0.14).clamp(6.0, 22.0)
}

/// The art for the station on: the picture of the show being heard, over the station's
/// own art, which shows while it loads and if it can't be had. Whether the show's picture
/// is there to see, so the station's goes beside it (`station_badge`): not while it loads.
fn on_air_art(ui: &Ui, rect: Rect, snap: &Snapshot, show: Option<&crate::radio::Show>) -> bool {
    station_art(ui, rect, &station_name(snap), mark_of(snap));
    show.and_then(|s| s.image.as_deref()).is_some_and(|url| show_picture(ui, rect, url))
}

/// The station's own art, small, beside a show's picture that has taken its place.
fn station_badge(ui: &Ui, rect: Rect, snap: &Snapshot) {
    station_art(ui, rect, &station_name(snap), mark_of(snap));
}

/// A show's picture, square, with the corners of the station art it goes over: whether
/// it's there, loaded (not still loading, or failed).
fn show_picture(ui: &Ui, rect: Rect, url: &str) -> bool {
    let loaded = matches!(egui::Image::new(url).load_for_size(ui.ctx(), rect.size()), Ok(egui::load::TexturePoll::Ready { .. }));
    let whole = Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0));
    widgets::paint_remote(ui, url, rect, art_radius(rect), whole, Color32::WHITE);
    loaded
}

/// A station's own colour, for its mark: the same every time, whatever song played last
/// (the accent follows the song's cover).
fn station_color(station: &Station) -> Color32 {
    const COLORS: [Color32; 8] = [
        theme::RED,
        Color32::from_rgb(255, 122, 48),
        Color32::from_rgb(242, 179, 61),
        Color32::from_rgb(46, 184, 114),
        Color32::from_rgb(32, 176, 196),
        Color32::from_rgb(58, 123, 213),
        Color32::from_rgb(132, 94, 230),
        Color32::from_rgb(226, 72, 160),
    ];
    // FNV-1a of its address, which is what tells stations apart: the same on every run.
    let hash = station.url.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    COLORS[(hash % COLORS.len() as u64) as usize]
}

/// The art of the station on: its logo, and its colour.
fn mark_of(snap: &Snapshot) -> Art<'_> {
    snap.station.as_ref().map_or_else(Art::default, |s| Art::of(s, true))
}

/// What a station's tile shows besides its name: its logo, if it has one, and its colour
/// while it's the one on (see `station_color`).
#[derive(Clone, Copy, Default)]
pub(super) struct Art<'a> {
    logo: Option<&'a str>,
    lit: Option<Color32>,
}

impl<'a> Art<'a> {
    /// A station's, lit while it's `on`.
    pub(super) fn of(station: &'a Station, on: bool) -> Self {
        Self { logo: station.logo.as_deref(), lit: on.then(|| station_color(station)) }
    }
}

/// The station's logo on its tile, on white (what logos are made to sit on, so a dark one
/// with see-through parts still shows in Dark): a square one to the tile's edges, any
/// other whole and centred. None while it loads; false if it can't be had, or is too
/// small or too far from square to be a logo. Drawn from the kept copy (`radio::logos`),
/// which was checked before it was kept.
fn logo_shown(ui: &Ui, rect: Rect, radius: f32, url: &str) -> Option<bool> {
    let texture = match egui::Image::new(format!("{}{url}", crate::radio::logos::URI)).load_for_size(ui.ctx(), rect.size()) {
        Ok(egui::load::TexturePoll::Ready { texture }) => texture,
        Ok(egui::load::TexturePoll::Pending { .. }) => return None,
        Err(_) => return Some(false),
    };
    let size = texture.size;
    if !ytm_core::radio::logo::usable(size.x as u32, size.y as u32) {
        return Some(false);
    }
    // A plain rounded rectangle, even with squircle corners on: an image's corners can
    // only be round, and white mustn't show past them.
    ui.painter().rect_filled(rect, radius, Color32::WHITE);
    let square = (size.x / size.y - 1.0).abs() < 0.04;
    let (at, corners) = if square {
        (rect, radius)
    } else {
        let room = rect.shrink(rect.width() * 0.12);
        let scale = (room.width() / size.x).min(room.height() / size.y);
        (Rect::from_center_size(rect.center(), size * scale), 0.0)
    };
    egui::Image::from_texture(texture).corner_radius(corners).paint_at(ui, at);
    // Its edge, so a white logo doesn't melt into a light page.
    ui.painter().rect_stroke(rect, radius, egui::Stroke::new(1.0, Color32::from_black_alpha(20)), egui::StrokeKind::Inside);
    Some(true)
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
                acts.push(Act::play(t));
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
fn search_results(app: &mut App, ui: &mut Ui) {
    let mut tune_to = None;
    let mut add = None;
    match &app.radio_ui.results {
        Some(Ok(list)) if list.is_empty() => {
            ui.label(RichText::new(crate::tr!("radio-find-none")).font(theme::regular(13.0)).color(theme::text_dim()));
        }
        // A few at a time, scrolled in place: the stations stay just under them.
        Some(Ok(list)) => egui::ScrollArea::vertical().id_salt("stations-found").max_height(48.0 * 5.5).min_scrolled_height(48.0 * 5.5).auto_shrink([false, true]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for s in list.iter().take(25) {
                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 48.0), Sense::click());
                let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
                if h > 0.0 {
                    ui.painter().rect_filled(rect, 8.0, theme::glass(0.05 * h));
                }
                station_art(ui, Rect::from_min_size(rect.min + vec2(6.0, 6.0), vec2(36.0, 36.0)), &s.name, Art::of(s, false));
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
        }).inner,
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

/// Where the rewind bars draw what's held and the playhead this frame, steadied (see
/// `timeline`); nothing while nothing's held. What's said in words is as read.
fn drawn(app: &mut App, ui: &Ui, snap: &Snapshot) -> Option<timeline::Shown> {
    app.radio_ui.timeline.show(snap, ui.input(|i| i.time))
}

/// Dragging along a timeline: where to, while dragged, and going there on release.
/// `ms_at` maps a pointer x to a moment.
fn drag(app: &mut App, resp: &egui::Response, ms_at: impl Fn(f32) -> i64) -> Option<i64> {
    if let Some(p) = resp.interact_pointer_pos() {
        app.radio_ui.scrub = Some(ms_at(p.x));
        app.radio_ui.scrub_by = Some(resp.id);
    }
    // Another rewind's drag is left to it: the bar's and Live's are drawn in the same pass.
    if app.radio_ui.scrub_by != Some(resp.id) {
        // Unless it's over and its rewind went (a page left mid-drag) without ending it. On
        // release its own rewind still has the pointer, so it seeks even if drawn after this.
        if !resp.ctx.input(|i| i.pointer.any_down()) {
            app.radio_ui.scrub = None;
            app.radio_ui.scrub_by = None;
        }
        return app.radio_ui.scrub;
    }
    if (resp.drag_stopped() || resp.clicked())
        && let Some(at) = app.radio_ui.scrub.take()
    {
        app.radio_ui.scrub_by = None;
        seek(app, at);
        return Some(at);
    }
    if !resp.dragged() && !resp.is_pointer_button_down_on() {
        app.radio_ui.scrub = None;
        app.radio_ui.scrub_by = None;
    }
    app.radio_ui.scrub
}

/// Whether Live's full tape is open: as chosen this run, else closed on macOS (the card's
/// compact rewind instead) and open elsewhere, as it always was.
fn tape_open(app: &App) -> bool {
    app.radio_ui.tape_open.unwrap_or(!cfg!(target_os = "macos"))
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

/// A length of the buffer, as "21 s", "7 min", or "1 h 47 min".
fn length(ms: i64) -> String {
    let s = ms.max(0) / 1_000;
    let m = s / 60;
    if s < 60 {
        crate::tr!("radio-seconds", s = s)
    } else if m < 60 {
        crate::tr!("radio-minutes", m = m)
    } else {
        crate::tr!("radio-hours", h = m / 60, m = m % 60)
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    fn urls(stations: &[Station]) -> Vec<&str> {
        stations.iter().map(|s| s.url.as_str()).collect()
    }

    #[test]
    fn picked_stations_come_first_in_the_order_picked() {
        let all = crate::radio::stations::presets();
        let (a, b) = (all[3].url.clone(), all[1].url.clone());
        let got = picked_first(all.clone(), &[a.clone(), b.clone()]);
        assert_eq!(urls(&got)[..2], [a.as_str(), b.as_str()]);
        // The rest after them, as they were, and none hidden.
        let rest: Vec<&str> = urls(&all).into_iter().filter(|u| *u != a && *u != b).collect();
        assert_eq!(urls(&got)[2..], rest[..]);
    }

    #[test]
    fn no_pick_and_a_stale_pick_change_nothing() {
        let all = crate::radio::stations::presets();
        assert_eq!(urls(&picked_first(all.clone(), &[])), urls(&all));
        let gone = "https://example.com/removed-station".to_owned();
        assert_eq!(urls(&picked_first(all.clone(), &[gone])), urls(&all));
    }

    #[test]
    fn picks_are_kept_in_the_settings_and_old_settings_still_load() {
        let mut radio = RadioUi::new(false, None);
        assert!(radio.picked.is_empty());
        radio.picked = vec!["https://a/stream".into(), "https://b/stream".into()];
        let back = RadioUi::new(false, Some(&radio.picked_saved()));
        assert_eq!(back.picked, radio.picked);
        // Something unreadable is nothing picked, not a failure.
        assert!(RadioUi::new(true, Some("not json")).picked.is_empty());
    }

    /// The bar draws "Live" ahead of its buttons: a pass whose Back 30 s takes it out of
    /// live is drawn again (without acting twice) before it's shown; one that moves nothing
    /// is drawn once.
    #[test]
    fn a_pass_that_moves_the_playhead_is_drawn_again_before_it_is_shown() {
        let ctx = egui::Context::default();
        let mut radio = RadioUi::default();
        let mut live = true;
        let mut passes = Vec::new();
        let frame = |input: egui::RawInput, radio: &mut RadioUi, live: &mut bool, passes: &mut Vec<(bool, bool)>| {
            let mut out = ctx.run_ui(input, |ui| {
                pass_begins(radio);
                let badge = *live;
                if ui.input(|i| i.key_pressed(egui::Key::ArrowLeft)) {
                    // As `seek` does.
                    *live = false;
                    radio.moved = true;
                }
                passes.push((badge, *live));
                pass_ends(radio, ui.ctx());
            });
            out.textures_delta.clear();
            out.platform_output.num_completed_passes
        };
        let back_30 = egui::Event::Key { key: egui::Key::ArrowLeft, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
        let n = frame(egui::RawInput { events: vec![back_30], ..Default::default() }, &mut radio, &mut live, &mut passes);
        assert_eq!(n, 2);
        // The first pass drew "Live" over a playhead gone back; the one shown agrees.
        assert_eq!(passes, [(true, false), (false, false)]);
        passes.clear();
        assert_eq!(frame(egui::RawInput::default(), &mut radio, &mut live, &mut passes), 1);
        assert_eq!(passes, [(false, false)]);
    }

    #[test]
    fn a_picture_whose_file_went_is_fetched_again() {
        let now = std::time::Instant::now();
        let (logo, song) = ("https://kiosk.example/logo.png", "https://covers.example/song.jpg");
        let files = std::cell::RefCell::new(std::collections::HashSet::<String>::new());
        let exists = |f: &str| files.borrow().contains(f);
        let mut slot = None;
        // The logo, downloaded and handed over.
        let CoverStep::Fetch(key) = MediaCover::next(&mut slot, logo, now, exists) else { panic!("the logo is fetched") };
        assert_eq!(MediaCover::next(&mut slot, logo, now, exists), CoverStep::Wait, "one download at a time");
        files.borrow_mut().insert("file:///covers/logo.jpg".into());
        assert!(MediaCover::fetched(&mut slot, &key, Some("file:///covers/logo.jpg"), now));
        assert_eq!(MediaCover::next(&mut slot, logo, now, exists), CoverStep::Use("file:///covers/logo.jpg".into()));
        // A song's cover takes the folder: the logo's file goes.
        let CoverStep::Fetch(song_key) = MediaCover::next(&mut slot, song, now, exists) else { panic!("the cover is fetched") };
        files.borrow_mut().clear();
        files.borrow_mut().insert("file:///covers/song.jpg".into());
        assert!(MediaCover::fetched(&mut slot, &song_key, Some("file:///covers/song.jpg"), now));
        // The same logo again: fetched again, not the file that's gone.
        assert_eq!(MediaCover::next(&mut slot, logo, now, exists), CoverStep::Fetch(key.clone()));
        // A late answer for another picture changes nothing.
        assert!(!MediaCover::fetched(&mut slot, &song_key, Some("file:///covers/song.jpg"), now));
    }

    #[test]
    fn a_kept_picture_whose_file_is_deleted_is_fetched_again() {
        let dir = std::env::temp_dir().join(format!("ytm-radio-kept-cover-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("logo.jpg");
        std::fs::write(&path, b"jpg").unwrap();
        let file = format!("file://{}", path.display());
        let (now, logo) = (std::time::Instant::now(), "https://kiosk.example/logo.png");
        let mut slot = None;
        let CoverStep::Fetch(key) = MediaCover::next(&mut slot, logo, now, cover_file_there) else { panic!("the logo is fetched") };
        assert!(MediaCover::fetched(&mut slot, &key, Some(&file), now));
        assert_eq!(MediaCover::next(&mut slot, logo, now, cover_file_there), CoverStep::Use(file.clone()));
        // Deleted from outside, the same picture still asked for: fetched again.
        std::fs::remove_file(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(MediaCover::next(&mut slot, logo, now, cover_file_there), CoverStep::Fetch(key));
    }

    #[test]
    fn a_download_that_never_answers_counts_as_a_failed_try() {
        let (start, url) = (std::time::Instant::now(), "https://kiosk.example/logo.png");
        let mut slot = None;
        // An hour of asking, a second at a time, with no download ever answering.
        let fetches = (0..3600).filter(|s| matches!(MediaCover::next(&mut slot, url, start + Duration::from_secs(*s), |_| false), CoverStep::Fetch(_))).count();
        assert_eq!(fetches, MediaCover::TRIES as usize);
        assert_eq!(slot.as_ref().map(|c| c.failures), Some(MediaCover::TRIES));
    }

    #[test]
    fn a_long_signed_address_gets_a_short_file_name_and_a_failed_download_is_tried_again() {
        let signed = format!("https://cdn.example/logo.png?X-Amz-Credential={}&X-Amz-Signature={}", "A".repeat(200), "f".repeat(128));
        let key = MediaCover::key(&signed);
        assert_eq!(key.len(), "radio-".len() + 64);
        assert!(key.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'), "safe as a file name as it is");
        assert_ne!(key, MediaCover::key("https://cdn.example/logo.png"));
        // Kept in a real folder, where the address itself was too long a name.
        let dir = std::env::temp_dir().join(format!("ytm-radio-cover-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{key}.jpg")), b"jpg").unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        let now = std::time::Instant::now();
        let mut slot = None;
        let never = |_: &str| false;
        let mut at = now;
        for tried in 1..=MediaCover::TRIES {
            assert_eq!(MediaCover::next(&mut slot, &signed, at, never), CoverStep::Fetch(key.clone()), "try {tried}");
            assert!(MediaCover::fetched(&mut slot, &key, None, at));
            assert_eq!(MediaCover::next(&mut slot, &signed, at, never), CoverStep::Wait, "not again at once");
            at += Duration::from_secs(60);
        }
        assert_eq!(MediaCover::next(&mut slot, &signed, at, never), CoverStep::Wait, "given up after a few");
        // Asked for again after another picture: tried afresh.
        let _ = MediaCover::next(&mut slot, "https://kiosk.example/show.jpg", at, never);
        assert_eq!(MediaCover::next(&mut slot, &signed, at, never), CoverStep::Fetch(key));
    }

    #[test]
    fn the_media_controls_show_the_song_then_the_show_then_the_stations_logo() {
        let station = |logo: Option<&str>| Station {
            url: "https://stream.example/live".into(), name: "Kiosk".into(), about: String::new(), added: true, logo: logo.map(Into::into),
        };
        let (song, show, logo) = ("https://covers.example/song.jpg", "https://kiosk.example/show.jpg", "https://kiosk.example/logo.png");
        let kiosk = station(Some(logo));
        assert_eq!(media_art(Some(song.into()), Some(show.into()), Some(&kiosk)).as_deref(), Some(song));
        assert_eq!(media_art(None, Some(show.into()), Some(&kiosk)).as_deref(), Some(show));
        assert_eq!(media_art(None, None, Some(&kiosk)).as_deref(), Some(logo));
        assert_eq!(media_art(None, None, Some(&station(None))), None, "its name on a tile is no picture");
        assert_eq!(media_art(None, None, Some(&station(Some("")))), None, "a look that found none");
    }

    #[test]
    fn a_handed_station_kept_here_without_a_logo_takes_the_one_sent() {
        let kept = |logo: Option<&str>| Station {
            url: "https://stream.example/live".into(), name: "Kiosk (mine)".into(), about: "stream.example".into(), added: true,
            logo: logo.map(Into::into),
        };
        let sent = ytm_core::handoff::Radio {
            station_id: "https://stream.example/live".into(), station_name: "Kiosk".into(), live: true,
            logo: Some("https://kiosk.example/logo.png".into()), behind_ms: None,
        };
        let got = handed_station(vec![kept(None)], &sent);
        assert_eq!((got.name.as_str(), got.added, got.logo.as_deref()), ("Kiosk (mine)", true, Some("https://kiosk.example/logo.png")));
        assert_eq!(handed_station(vec![kept(Some(""))], &sent).logo.as_deref(), Some("https://kiosk.example/logo.png"));
        // One kept here with its own logo keeps it.
        assert_eq!(handed_station(vec![kept(Some("https://mine.example/a.png"))], &sent).logo.as_deref(), Some("https://mine.example/a.png"));
        // One not kept here comes as sent; a logo that isn't a web address isn't taken.
        let other = handed_station(vec![], &ytm_core::handoff::Radio { logo: Some("file:///etc/hosts".into()), ..sent.clone() });
        assert_eq!((other.name.as_str(), other.added, other.logo), ("Kiosk", false, None));
        // An NTS mixtape not kept here plays as the mixtape, with its artwork and line.
        let mixtape = ytm_core::handoff::Radio { station_id: "https://stream-mixtape-geo.ntslive.net/mixtape4".into(), station_name: "Poolside".into(), live: true, logo: None, behind_ms: None };
        let got = handed_station(vec![], &mixtape);
        assert!(got.about.starts_with("Balearic"), "{}", got.about);
        assert!(got.logo.as_deref().is_some_and(|l| l.contains("ntslive")));
    }

    #[test]
    fn a_failed_stream_never_has_a_live_badge() {
        let mut snap = Snapshot { span: Some((0, 10_000)), ..Snapshot::default() };
        snap.live.health = Health::Live;
        assert_eq!(playback_badge(&snap, true), Some(PlaybackBadge::Live));
        assert_eq!(playback_badge(&snap, false), Some(PlaybackBadge::Behind));

        snap.live.health = Health::Failed("ended".into());
        assert_eq!(playback_badge(&snap, false), Some(PlaybackBadge::Behind));
        assert_eq!(behind_label(&snap, LIVE_MS, Some(2_000)), crate::tr!("radio-behind-short", time = mmss(LIVE_MS)));
        assert_eq!(playback_badge(&snap, true), None);
        snap.played_out = true;
        assert_eq!(playback_badge(&snap, true), None);
        assert_eq!(playback_badge(&snap, false), None);
    }

    #[test]
    fn held_time_uses_seconds_until_a_full_minute() {
        assert_eq!(length(21_900), crate::tr!("radio-seconds", s = 21));
        assert_eq!(length(59_999), crate::tr!("radio-seconds", s = 59));
        assert_eq!(length(60_000), crate::tr!("radio-minutes", m = 1));
    }

    #[test]
    fn media_keys_play_the_station_go_live_and_go_back() {
        use souvlaki::MediaControlEvent as E;
        let key = |ev: &E, playing: bool| Transport::of_media(ev).map(|cmd| RadioKey::of(cmd, playing));
        for playing in [false, true] {
            assert_eq!(key(&E::Toggle, playing), Some(RadioKey::Toggle));
            assert_eq!(key(&E::Next, playing), Some(RadioKey::Live));
            assert_eq!(key(&E::Previous, playing), Some(RadioKey::Back));
            assert_eq!(key(&E::SetVolume(0.5), playing), None);
        }
        assert_eq!(key(&E::Play, false), Some(RadioKey::Toggle));
        assert_eq!(key(&E::Play, true), Some(RadioKey::Nothing));
        for stop in [E::Pause, E::Stop] {
            assert_eq!(key(&stop, true), Some(RadioKey::Toggle));
            assert_eq!(key(&stop, false), Some(RadioKey::Nothing));
        }
    }

    #[test]
    fn tray_and_shortcut_skips_go_live_and_back_as_the_media_keys_do() {
        // The tray and the shortcuts send these (see `front`), the media keys the same.
        for playing in [false, true] {
            assert_eq!(RadioKey::of(Transport::Next, playing), RadioKey::Live);
            assert_eq!(RadioKey::of(Transport::Prev, playing), RadioKey::Back);
            assert_eq!(RadioKey::of(Transport::Toggle, playing), RadioKey::Toggle);
        }
        use souvlaki::MediaControlEvent as E;
        assert_eq!(Transport::of_media(&E::Next), Some(Transport::Next));
        assert_eq!(Transport::of_media(&E::Previous), Some(Transport::Prev));
    }

    #[test]
    fn websocket_skips_go_live_and_back_when_the_station_owns_the_bar() {
        use crate::remote::Cmd;
        let action = |cmd, playing| websocket_skip_command(cmd).map(|cmd| RadioKey::of(cmd, playing));
        for playing in [false, true] {
            assert_eq!(action(&Cmd::Next, playing), Some(RadioKey::Live));
            assert_eq!(action(&Cmd::Prev, playing), Some(RadioKey::Back));
            assert_eq!(action(&Cmd::Toggle, playing), None);
            assert_eq!(action(&Cmd::VolumeUp, playing), None);
        }
    }

    #[test]
    fn a_failed_stream_plays_again_rather_than_pausing() {
        let station = crate::radio::stations::presets().into_iter().next();
        let failed_stream = |span: Option<(i64, i64)>, position_ms: Option<i64>| Snapshot {
            station: station.clone(),
            live: Live { health: Health::Failed("unsupported stream (application/octet-stream)".into()), ..Default::default() },
            span,
            position_ms,
            ..Default::default()
        };
        // Nothing held: not playing, so Play (and Space) try again.
        let none = failed_stream(None, None);
        assert!(failed(&none) && !playing(&none));
        assert_eq!(RadioKey::of(Transport::Play, playing(&none)), RadioKey::Toggle);
        assert_eq!(RadioKey::of(Transport::Pause, playing(&none)), RadioKey::Nothing);
        // Held, and played to its end: the same.
        let at_end = Snapshot { played_out: true, ..failed_stream(Some((0, 600_000)), Some(600_000)) };
        assert!(failed(&at_end) && !playing(&at_end));
        // Held and behind: what's held still plays, and pauses.
        let behind = failed_stream(Some((0, 600_000)), Some(300_000));
        assert!(!failed(&behind) && playing(&behind));
        assert_eq!(RadioKey::of(Transport::Toggle, playing(&behind)), RadioKey::Toggle);
        // In its last few seconds (nearer the end than live is to live), the same: Space
        // pauses rather than tuning in afresh and losing them.
        let last_seconds = failed_stream(Some((0, 32_000)), Some(29_000));
        assert!(!failed(&last_seconds) && playing(&last_seconds));
        assert_eq!(RadioKey::of(Transport::Pause, playing(&last_seconds)), RadioKey::Toggle);
        // Reconnecting isn't failed.
        let reconnecting = Snapshot { live: Live { health: Health::Reconnecting, ..Default::default() }, ..none };
        assert!(!failed(&reconnecting));
    }

    #[test]
    fn each_station_keeps_its_own_color() {
        let presets = crate::radio::stations::presets();
        let colors: Vec<_> = presets.iter().map(station_color).collect();
        assert_eq!(colors, presets.iter().map(station_color).collect::<Vec<_>>());
        // NTS 1 and Rinse FM, side by side in the list, aren't the same.
        assert_ne!(colors[0], colors[1]);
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
    fn capture_resume_failure_retries_only_the_current_request() {
        let mut ui = RadioUi::default();
        let audio = crate::audio::AudioHandle::disconnected();
        let request = |id: &str| PendingCapture {
            track: Track { id: id.into(), ..Default::default() },
            epoch: audio.claim_playback(),
            resumed: Arc::new(OnceLock::new()),
        };
        let first = request("a");
        let late_reply = first.resumed.clone(); // The engine took it before a newer click.
        ui.pending_capture = Some(first);
        ui.cancel_capture_resume(&audio);
        ui.pending_capture = Some(request("b"));
        late_reply.set(false).unwrap();
        assert!(PendingCapture::take_retry(&mut ui.pending_capture, &audio).is_none());
        ui.pending_capture.as_ref().unwrap().resumed.set(false).unwrap();
        assert_eq!(PendingCapture::take_retry(&mut ui.pending_capture, &audio).unwrap().id, "b");
        assert!(PendingCapture::take_retry(&mut ui.pending_capture, &audio).is_none());

        let resumed = request("a");
        resumed.resumed.set(true).unwrap();
        ui.pending_capture = Some(resumed);
        assert!(PendingCapture::take_retry(&mut ui.pending_capture, &audio).is_none());
        assert!(!ui.capture_resume_pending());

        let superseded = request("b");
        audio.claim_playback(); // An action routed straight to the audio handle.
        superseded.resumed.set(false).unwrap();
        ui.pending_capture = Some(superseded);
        assert!(PendingCapture::take_retry(&mut ui.pending_capture, &audio).is_none());
        assert!(!ui.capture_resume_pending());
    }

    /// A capture whose resume the engine refused (A drained while the output reopened),
    /// so the window would load it again.
    fn refused_capture(ui: &mut RadioUi, audio: &crate::audio::AudioHandle) {
        let resumed = Arc::new(OnceLock::new());
        resumed.set(false).unwrap();
        ui.pending_capture = Some(PendingCapture { track: Track { id: "a".into(), ..Default::default() }, epoch: audio.claim_playback(), resumed });
    }

    #[test]
    fn a_tray_skip_picked_before_the_capture_retry_keeps_its_queue() {
        let mut ui = RadioUi::default();
        let audio = crate::audio::AudioHandle::disconnected();
        refused_capture(&mut ui, &audio);
        // Picked on the tray's thread, applied later in the frame than the retry runs.
        let claim = || {
            audio.claim_playback();
        };
        crate::tray::push(crate::tray::Cmd::Next, &|| {}, &claim);
        assert!(PendingCapture::take_retry(&mut ui.pending_capture, &audio).is_none(), "the retry would replace the queue Next skips in");
        assert!(!ui.capture_resume_pending());
        assert!(crate::tray::take().contains(&crate::tray::Cmd::Next));
    }

    #[test]
    fn a_media_stop_after_the_event_drain_cancels_the_capture_retry() {
        use souvlaki::MediaControlEvent;
        let mut ui = RadioUi::default();
        let audio = crate::audio::AudioHandle::disconnected();
        // While a capture is pending, the window takes the media keys (not the player).
        let direct = crate::media::Direct::new(audio.clone());
        refused_capture(&mut ui, &audio);
        assert!(!direct.handle(&MediaControlEvent::SetVolume(0.5)));
        assert!(audio.owns_playback(ui.pending_capture.as_ref().unwrap().epoch), "the volume isn't playback");
        // Comes in on the OS's thread after this frame's `pump`: loading A again would
        // start it after the newer Stop.
        assert!(!direct.handle(&MediaControlEvent::Stop));
        assert!(PendingCapture::take_retry(&mut ui.pending_capture, &audio).is_none());
        assert!(!ui.capture_resume_pending());
    }

    /// The steps of `take_retry`, with a media Stop and the engine's answer landing in
    /// between: whichever step it falls before, A isn't loaded again over the newer Stop.
    #[test]
    fn a_media_stop_inside_the_retry_check_still_cancels_the_capture_retry() {
        use souvlaki::MediaControlEvent;
        let audio = crate::audio::AudioHandle::disconnected();
        let direct = crate::media::Direct::new(audio.clone());
        let request = || PendingCapture { track: Track { id: "a".into(), ..Default::default() }, epoch: audio.claim_playback(), resumed: Arc::new(OnceLock::new()) };

        // The window sees the old epoch, then a Stop claims playback, then the engine
        // refuses the resume, then the window reads the refusal.
        let mut pending = Some(request());
        let reply = pending.as_ref().unwrap().resumed.clone();
        PendingCapture::drop_superseded(&mut pending, &audio);
        assert!(pending.is_some(), "nothing newer yet");
        assert!(!direct.handle(&MediaControlEvent::Stop));
        reply.set(false).unwrap();
        let refused = PendingCapture::take_refused(&mut pending).expect("the engine refused");
        assert!(refused.claim_retry(&audio).is_none(), "the retry's Start would lift the newer Stop");

        // The window has read the refusal when the Stop comes in.
        let mut pending = Some(request());
        pending.as_ref().unwrap().resumed.set(false).unwrap();
        PendingCapture::drop_superseded(&mut pending, &audio);
        let refused = PendingCapture::take_refused(&mut pending).unwrap();
        assert!(!direct.handle(&MediaControlEvent::Stop));
        assert!(refused.claim_retry(&audio).is_none());

        // With nothing newer, the retry claims playback: a Stop after it supersedes it.
        let mut pending = Some(request());
        let epoch = pending.as_ref().unwrap().epoch;
        pending.as_ref().unwrap().resumed.set(false).unwrap();
        assert_eq!(PendingCapture::take_retry(&mut pending, &audio).unwrap().id, "a");
        assert!(!audio.owns_playback(epoch));
    }

    #[test]
    fn a_websocket_next_after_the_drain_keeps_its_queue() {
        let mut ui = RadioUi::default();
        let audio = crate::audio::AudioHandle::disconnected();
        refused_capture(&mut ui, &audio);
        let claimer = audio.clone();
        let hooks = crate::remote::Hooks {
            wake: Arc::new(|| {}),
            claim: Arc::new(move || {
                claimer.claim_playback();
            }),
        };
        let (tx, rx) = crossbeam_channel::unbounded();
        // Comes in on the server's thread after this frame's `remote.drain`, so the
        // window applies it after the retry would have replaced the queue.
        hooks.arrived(crate::remote::Cmd::Next, &tx);
        assert!(PendingCapture::take_retry(&mut ui.pending_capture, &audio).is_none(), "the retry would replace the queue Next skips in");
        assert!(!ui.capture_resume_pending());
        assert_eq!(rx.try_recv().unwrap(), crate::remote::Cmd::Next);
    }

    #[test]
    fn only_the_station_ons_latest_answer_is_shown_as_just_identified() {
        let rinse = crate::radio::stations::presets().into_iter().find(|s| s.name == "Rinse FM").unwrap();
        let nts = crate::radio::stations::presets().into_iter().find(|s| s.name == "NTS 1").unwrap();
        let named = sample_capture("Rinse FM", 1_000, SONGS[0], true);
        let id = named.id.clone();
        let history = CaptureHistory::new(vec![named, sample_capture("Rinse FM", 500, SONGS[1], true)]);
        let on = |station: &Station, from: i64| Snapshot { station: Some(station.clone()), span: Some((from, 2_000)), identified: Some(id.clone()), ..Default::default() };
        assert_eq!(just_identified(&history, &on(&rinse, 0)).map(|c| c.raw.id.as_str()), Some(id.as_str()));
        // Another station on: the engine still has Rinse's answer, which isn't this one's.
        assert!(just_identified(&history, &on(&nts, 0)).is_none(), "another station");
        // Back on Rinse, tuned in afresh after it aired.
        assert!(just_identified(&history, &on(&rinse, 1_500)).is_none(), "tuned in again since");
        // Stopped: no station, though the answer's kept.
        assert!(just_identified(&history, &Snapshot { station: None, ..on(&rinse, 0) }).is_none(), "stopped");
        // Nothing named yet, or what it named was removed from the history.
        assert!(just_identified(&history, &Snapshot { identified: None, ..on(&rinse, 0) }).is_none(), "nothing named");
        let removed = CaptureHistory::new(vec![sample_capture("Rinse FM", 500, SONGS[1], true)]);
        assert!(just_identified(&removed, &on(&rinse, 0)).is_none(), "removed");
    }

    #[test]
    fn capture_row_play_dispatches_the_resume_capable_action() {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 100.0));
        let mut entry = Capture::from(sample_capture("Rinse FM", 30, SONGS[0], true));
        entry.track = Some(Track { id: "heard".into(), ..Default::default() });
        let mut acts = Vec::new();
        let mut button = pos2(0.0, 0.0);
        for pressed in [None, Some(true), Some(false)] {
            let mut raw = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            if let Some(pressed) = pressed {
                raw.events.push(egui::Event::PointerMoved(button));
                raw.events.push(egui::Event::PointerButton {
                    pos: button, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
                });
            }
            let mut frame = ctx.run_ui(raw, |ui| {
                // The row's fourth button from the right, after Remove, Add and Like.
                if pressed.is_none() {
                    button = pos2(ui.cursor().min.x + ui.available_width() - 122.0, ui.cursor().min.y + CAPTURE_ROW_H / 2.0 - 3.0);
                }
                capture_row(ui, &entry, &Snapshot::default(), &Default::default(), &mut acts);
            });
            frame.textures_delta.clear();
        }
        assert!(matches!(acts.as_slice(), [Act::App(Action::PlayRadioCapture(track))] if track.id == "heard"));
    }

    /// Go to Artist on a song heard (the song menu's `go_to_artist` on the capture's track)
    /// looks up the first artist an iPhone's capture kept beside a whole credit, while the
    /// credit starts with them, and a Mac's by its first link.
    #[test]
    fn go_to_artist_on_a_capture_is_its_first_artist() {
        use crate::ui::{go_to_artist, Page};
        let go = |json: &str| {
            let raw = RadioCapture { track_json: Some(json.into()), ..sample_capture("Rinse FM", 1, SONGS[0], true) };
            Capture::from(raw).track.as_ref().and_then(go_to_artist)
        };
        let search = |json: &str| match go(json) {
            Some(Action::Go(Page::Search(q))) => q,
            _ => panic!("{json}: not a search"),
        };
        assert_eq!(search(r#"{"id":"earthquake1","title":"E","thumbs":[],"artists":[{"name":"Diplo & DJ Fresh"}],"first_artist":"Diplo"}"#), "Diplo", "an iPhone's, Diplo kept");
        assert_eq!(search(r#"{"id":"earthquake1","title":"E","thumbs":[],"artists":[{"name":"Someone Else"}],"first_artist":"Diplo"}"#), "Someone Else", "a name the credit drops");
        assert_eq!(search(r#"{"id":"earthquake1","title":"E","thumbs":[],"artists":[{"name":"Diplo"},{"name":"DJ Fresh","id":"UCfresh"}]}"#), "Diplo", "a Mac's, partly linked");
        let linked = go(r#"{"id":"earthquake1","title":"E","thumbs":[],"artists":[{"name":"Diplo","id":"UCdiplo"},{"name":"DJ Fresh","id":"UCfresh"}]}"#);
        assert!(matches!(linked, Some(Action::Open(crate::model::Target::Artist(id))) if id == "UCdiplo"));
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
