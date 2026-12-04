//! Radio's shared state and actions. The three views arrange the same station, buffer,
//! capture history, and directory search without owning any playback state.

use std::sync::{Arc, Mutex, OnceLock};

mod on_air;
mod stations;
mod tape;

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
    view: View,
    /// The search / add-stream panel is open.
    finding: bool,
    sample: Option<Sample>,
    pending_capture: Option<PendingCapture>,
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
    let song = app.playing();
    let started = song && !app.radio_ui.song_playing;
    app.radio_ui.song_playing = song;
    if started && app.radio.playing() {
        // A song was started: the radio pauses, keeping its place.
        app.radio.set_paused(true);
    }
    let gain = app.audio.slider_gain();
    if app.radio_ui.gain != Some(gain) {
        app.radio_ui.gain = Some(gain);
        app.radio.set_volume(gain);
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

pub(super) fn stations_bar_top(app: &mut App, ui: &Ui, snap: &Snapshot) -> Option<f32> {
    (app.radio_ui.view == View::Stations && snap.station.is_some()).then(|| {
        stations::live_bar(app, ui.ctx(), ui.available_rect_before_wrap(), snap).top()
    })
}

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
    app.radio_ui.cancel_capture_resume(&app.audio);
    if let Some(s) = &mut app.radio_ui.sample {
        s.seek(at, now_ms());
        return;
    }
    hush_songs(app);
    app.radio.seek_to(at);
}

fn go_live(app: &mut App) {
    app.radio_ui.cancel_capture_resume(&app.audio);
    if let Some(s) = &mut app.radio_ui.sample {
        s.behind_ms = 0;
        s.paused_at = None;
        return;
    }
    hush_songs(app);
    app.radio.go_live();
}

fn toggle_pause(app: &mut App, snap: &Snapshot) {
    app.radio_ui.cancel_capture_resume(&app.audio);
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

fn capture_toggle(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
    if widgets::chip(ui, crate::tr!("radio-capture"), snap.capturing).clicked() {
        if let Some(sample) = &mut app.radio_ui.sample {
            sample.capturing = !snap.capturing;
        } else {
            app.radio.set_capture(!snap.capturing);
        }
    }
}

fn rewind_30(app: &mut App, snap: &Snapshot) {
    if let Some(at) = snap.position_ms {
        seek(app, at - 30_000);
    }
}

fn ask(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
    if ui.add_enabled_ui(!snap.asking && snap.span.is_some(), |ui| pill(ui, crate::tr!("radio-whats-this"), Some(icon::MIC_VOCAL), true)).inner.clicked() {
        if let Some(s) = &mut app.radio_ui.sample {
            s.asking_since = Some(now_ms());
        } else {
            app.radio.identify_now();
        }
    }
}

fn tune(app: &mut App, station: Station) {
    app.radio_ui.cancel_capture_resume(&app.audio);
    if let Some(s) = &mut app.radio_ui.sample {
        let now = now_ms();
        s.show = station.about.clone();
        s.station = station;
        s.stopped = false;
        s.from_ms = now - 4 * 60_000;
        s.behind_ms = 0;
        s.paused_at = None;
        return;
    }
    hush_songs(app);
    app.radio.play(station);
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

fn pause_station_for_capture(app: &mut App) {
    if let Some(s) = &mut app.radio_ui.sample {
        s.paused_at.get_or_insert(now_ms() - s.behind_ms);
    } else {
        app.radio.set_paused(true);
    }
}

pub(super) fn open_capture(app: &mut App, track: Track) {
    pause_station_for_capture(app);
    let epoch = app.drop_pending_play();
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
    let Some(track) = PendingCapture::take_retry(&mut app.radio_ui.pending_capture, &app.audio) else { return false };
    app.play_list(vec![track], 0);
    true
}

fn apply(app: &mut App, act: Act) {
    match act {
        Act::Play(t) => {
            pause_station_for_capture(app);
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

/// Behind live, as "14:05 behind live", or that it's live.
fn behind_label(ms: i64) -> String {
    if ms < LIVE_MS { crate::tr!("radio-live").to_owned() } else { crate::tr!("radio-behind", time = mmss(ms)) }
}

#[cfg(test)]
mod tests {
    use super::*;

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
