//! Design options for the Radio page, to choose one from. `YTM_RADIO_LAYOUT=a|b|c` lays
//! the page out as that option; `YTM_RADIO_SAMPLE=1` fills it with a sample station, a
//! part-held rewind buffer and some captured songs, without playing anything.
//!
//! - a, "On air": what's playing first, with a big rewind bar under it.
//! - b, "Dial": stations first, as a grid, with a live bar that stays at the bottom.
//! - c, "Tape": the three-hour buffer is the page, with captured songs pinned on it.
//!
//! Temporary: the option chosen becomes the page, and this goes.

mod a;
mod b;
mod c;

use std::time::Duration;

use egui::{Color32, Rect, RichText, Sense, Ui, pos2, vec2};

use super::super::widgets::{self, pill};
use super::super::{Action, App, Page};
use super::{clock, host_of, hush_songs, mmss, on_air_worth_showing};
use crate::library_db::{RadioCapture, RadioStation};
use crate::model::{Link, Thumb, Track};
use crate::radio::{CaptureProblem, Health, Live, Snapshot, Station, go_back_point};
use crate::theme::{self, icon};

/// How much the buffer can hold.
const HOLDS_MS: i64 = 3 * 60 * 60 * 1000;
/// Nearer live than this is live.
const LIVE_MS: i64 = 8_000;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Layout {
    A,
    B,
    C,
}

pub(super) fn layout() -> Option<Layout> {
    match super::super::dev_var("YTM_RADIO_LAYOUT")? {
        "a" => Some(Layout::A),
        "b" => Some(Layout::B),
        "c" => Some(Layout::C),
        _ => None,
    }
}

fn sampling() -> bool {
    super::super::dev_var("YTM_RADIO_SAMPLE") == Some("1")
}

#[derive(Default)]
pub(super) struct State {
    sample: Option<Sample>,
    /// The capture "What's this song?" came back with, shown until the next.
    result: Option<String>,
    /// Asked, and waiting for a new capture: the newest one's id when asked.
    awaiting: Option<Option<String>>,
    /// The stream address fields are open (in c, the whole find panel).
    finding: bool,
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// What the page shows of the radio: the real one, or with `YTM_RADIO_SAMPLE=1` the sample.
pub(super) fn snapshot(app: &mut App, ui: &Ui) -> Snapshot {
    let st = &mut app.radio_ui.opt;
    if !sampling() {
        if let Some(before) = &st.awaiting {
            let newest = app.radio_ui.captures.first().map(|c| c.id.clone());
            if newest != *before {
                st.result = newest;
                st.awaiting = None;
            }
        }
        return app.radio.snapshot();
    }
    let now = now_ms();
    if st.sample.is_none() {
        let s = Sample::new(now);
        st.result = s.captures.first().map(|c| c.id.clone());
        st.sample = Some(s);
    }
    let s = st.sample.as_mut().unwrap();
    if s.asking_since.is_some_and(|t| now - t > 2_600) {
        s.asking_since = None;
        st.result = Some(s.hear(now));
    }
    app.radio_ui.captures = s.captures.clone();
    app.radio_ui.added = s.added.clone();
    ui.ctx().request_repaint_after(Duration::from_millis(250));
    s.snapshot(now)
}

pub(super) fn page(app: &mut App, ui: &mut Ui, snap: &Snapshot, layout: Layout) {
    if snap.station.is_some() || app.radio_ui.searching {
        ui.ctx().request_repaint_after(Duration::from_millis(250));
    }
    let avail = ui.available_width();
    let w = avail.min(1160.0);
    ui.horizontal(|ui| {
        ui.add_space(((avail - w) / 2.0).max(0.0));
        ui.vertical(|ui| {
            ui.set_width(w);
            match layout {
                Layout::A => a::page(app, ui, snap),
                Layout::B => b::page(app, ui, snap),
                Layout::C => c::page(app, ui, snap),
            }
        });
    });
}

pub(super) fn overlay(app: &mut App, ctx: &egui::Context, area: Rect) {
    if layout() == Some(Layout::B) {
        let snap = if sampling() && let Some(s) = &app.radio_ui.opt.sample { s.snapshot(now_ms()) } else { app.radio.snapshot() };
        b::live_bar(app, ctx, area, &snap);
    }
}

// ---- The sample ------------------------------------------------------------------------

struct Sample {
    station: Station,
    show: String,
    /// The oldest moment held.
    from_ms: i64,
    behind_ms: i64,
    /// Where it was paused.
    paused_at: Option<i64>,
    asking_since: Option<i64>,
    captures: Vec<RadioCapture>,
    added: Vec<RadioStation>,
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
    fn new(now: i64) -> Self {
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
        Self {
            station: rinse,
            show: "Afters with Nadia".into(),
            from_ms: now - (107 * min),
            behind_ms: behind,
            paused_at: None,
            asking_since: None,
            captures,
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
        Snapshot {
            station: Some(self.station.clone()),
            live: Live { health: Health::Live, station_name: None, on_air: Some(self.show.clone()) },
            position_ms: Some(self.position(now)),
            span: Some((self.from_ms, now)),
            paused: self.paused_at.is_some(),
            capturing: true,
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
    fn hear(&mut self, now: i64) -> String {
        let song = if self.next.is_empty() { SONGS[0] } else { self.next.remove(0) };
        let c = sample_capture(&self.station.name, self.position(now), song, true);
        let id = c.id.clone();
        self.captures.insert(0, c);
        id
    }
}

// ---- What the options do, to the radio or the sample -----------------------------------

fn seek(app: &mut App, at: i64) {
    if let Some(s) = &mut app.radio_ui.opt.sample {
        s.seek(at, now_ms());
        return;
    }
    hush_songs(app);
    app.radio.seek_to(at);
}

fn go_live(app: &mut App) {
    if let Some(s) = &mut app.radio_ui.opt.sample {
        s.behind_ms = 0;
        s.paused_at = None;
        return;
    }
    hush_songs(app);
    app.radio.go_live();
}

fn toggle_pause(app: &mut App, snap: &Snapshot) {
    if let Some(s) = &mut app.radio_ui.opt.sample {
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

fn identify(app: &mut App, snap: &Snapshot) {
    if snap.asking {
        return;
    }
    if let Some(s) = &mut app.radio_ui.opt.sample {
        s.asking_since = Some(now_ms());
        return;
    }
    app.radio_ui.opt.awaiting = Some(app.radio_ui.captures.first().map(|c| c.id.clone()));
    app.radio.identify_now();
}

fn tune(app: &mut App, station: Station) {
    if let Some(s) = &mut app.radio_ui.opt.sample {
        let now = now_ms();
        s.show = station.about.clone();
        s.station = station;
        s.from_ms = now - 4 * 60_000;
        s.behind_ms = 0;
        s.paused_at = None;
        return;
    }
    super::tune(app, station);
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
    if sampling() {
        return;
    }
    app.radio.stop();
}

fn remove_station(app: &mut App, url: &str) {
    if let Some(s) = &mut app.radio_ui.opt.sample {
        s.added.retain(|a| a.url != url);
        return;
    }
    let _ = app.library_db.remove_radio_station(url);
    app.radio_ui.seen = None;
}

fn add_station(app: &mut App, url: String, name: String) {
    if let Some(s) = &mut app.radio_ui.opt.sample {
        s.added.push(RadioStation { url, name, added_at: now_ms() });
        return;
    }
    let _ = app.library_db.add_radio_station(&url, &name);
    app.radio_ui.seen = None;
}

/// What a captured song's buttons ask for.
enum Act {
    Play(Track),
    Like(Track),
    AddTo(Track),
    Search(String),
    GoBack(i64),
    Remove(String),
}

fn apply(app: &mut App, act: Act) {
    match act {
        Act::Play(t) => {
            if let Some(s) = &mut app.radio_ui.opt.sample {
                s.paused_at.get_or_insert(now_ms() - s.behind_ms);
            } else {
                app.radio.set_paused(true);
            }
            app.play_list(vec![t], 0);
        }
        Act::Like(t) => {
            let on = !app.liked.contains(&t.id);
            app.set_liked(&[t], on);
            if on {
                app.toast(crate::tr!("radio-liked"));
            }
        }
        Act::AddTo(t) => app.actions.push(Action::AddToPlaylist(vec![t])),
        Act::Search(q) => app.actions.push(Action::Go(Page::Search(q))),
        Act::GoBack(at) => seek(app, at),
        Act::Remove(id) => {
            if let Some(s) = &mut app.radio_ui.opt.sample {
                s.captures.retain(|c| c.id != id);
            } else {
                let _ = app.library_db.remove_radio_capture(&id);
                app.radio_ui.seen = None;
            }
        }
    }
}

// ---- Shared reading of the state --------------------------------------------------------

fn track_of(c: &RadioCapture) -> Option<Track> {
    c.track_json.as_deref().and_then(|j| serde_json::from_str(j).ok())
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
        (_, true) => Some(crate::tr!("radio-opt-listening").to_owned()),
        (Some(CaptureProblem::RateLimited), _) => Some(crate::tr!("radio-shazam-busy").to_owned()),
        (Some(CaptureProblem::Offline), _) => Some(crate::tr!("radio-shazam-offline").to_owned()),
        (Some(CaptureProblem::NoAnswer), _) => Some(crate::tr!("radio-shazam-no-answer").to_owned()),
        _ => None,
    }
}

fn result_capture(app: &App) -> Option<RadioCapture> {
    let id = app.radio_ui.opt.result.as_ref()?;
    app.radio_ui.captures.iter().find(|c| &c.id == id).cloned()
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

/// A row of a song capture heard: its time, cover, title and artist, and what can be done.
fn capture_row(ui: &mut Ui, c: &RadioCapture, snap: &Snapshot, highlight: bool, liked: bool, acts: &mut Vec<Act>) {
    let track = track_of(c);
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 56.0), Sense::click());
    widgets::right_click_menu(&resp).show(|ui| {
        widgets::menu_body(ui, 180.0);
        if widgets::menu_action(ui, Some(icon::X), crate::tr!("radio-remove")) {
            acts.push(Act::Remove(c.id.clone()));
        }
    });
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
    let fill = if highlight { 0.07 } else { 0.0 } + 0.05 * h;
    if fill > 0.0 {
        ui.painter().rect_filled(rect, 10.0, theme::glass(fill));
    }
    let mut x = rect.left() + 10.0;
    aired_at(ui, pos2(x, 0.0), rect.center().y, c.heard_at_ms);
    x += 54.0;
    let cover = Rect::from_min_size(pos2(x, rect.top() + 8.0), vec2(40.0, 40.0));
    match &track {
        Some(t) => widgets::paint_cover(ui, cover, &t.thumbs, theme::thumb_radius(), 1.0),
        None => {
            ui.painter().rect_filled(cover, theme::thumb_radius(), theme::glass(0.06));
            widgets::icon_at(ui, cover.center(), icon::MUSIC, 16.0, theme::text_dim());
        }
    }
    x = cover.right() + 14.0;
    let buttons = 172.0;
    let tw = (rect.right() - buttons - x).max(60.0);
    widgets::text_at(ui, pos2(x, rect.top() + 9.0), &c.title, theme::semibold(14.0), theme::text(), tw);
    let mut meta = format!("{}  ·  {}", c.artist, c.station);
    if track.is_some() && !c.sure {
        meta = format!("{}  ·  {}", c.artist, crate::tr!("radio-unsure-match"));
    }
    widgets::text_at(ui, pos2(x, rect.top() + 30.0), &meta, theme::regular(12.5), theme::text_dim(), tw);
    let mut row = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(pos2(rect.right() - buttons, rect.top()), rect.max - vec2(6.0, 0.0))).layout(egui::Layout::right_to_left(egui::Align::Center)));
    row.spacing_mut().item_spacing.x = 2.0;
    match &track {
        Some(t) => {
            if widgets::icon_button(&mut row, icon::LIST_PLUS, 16.0, crate::tr!("ui-add-playlist"), false).clicked() {
                acts.push(Act::AddTo(t.clone()));
            }
            let heart = widgets::icon_button(&mut row, icon::HEART, 16.0, crate::tr!("radio-like"), liked);
            if heart.clicked() {
                acts.push(Act::Like(t.clone()));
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
    if snap.station.as_ref().is_some_and(|s| s.name == c.station) && snap.holds(back) && widgets::icon_button(&mut row, icon::HISTORY, 16.0, crate::tr!("radio-go-back"), false).clicked() {
        acts.push(Act::GoBack(back));
    }
}

/// The list of songs heard, newest first.
fn capture_list(app: &mut App, ui: &mut Ui, snap: &Snapshot, limit: usize) {
    if app.radio_ui.captures.is_empty() {
        ui.label(RichText::new(crate::tr!("radio-captured-none")).font(theme::regular(13.5)).color(theme::text_dim()));
        return;
    }
    let mut acts = Vec::new();
    let highlight = app.radio_ui.opt.result.clone();
    for c in app.radio_ui.captures.iter().take(limit) {
        let liked = track_of(c).is_some_and(|t| app.liked.contains(&t.id));
        capture_row(ui, c, snap, highlight.as_deref() == Some(c.id.as_str()), liked, &mut acts);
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
    {
        let edit = ui.add(egui::TextEdit::singleline(&mut app.radio_ui.query).desired_width(width).min_size(vec2(width, 36.0)).align(egui::Align2::LEFT_CENTER).hint_text(crate::tr!("radio-opt-search-hint")));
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
            for s in list.iter().take(12) {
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
                if !saved && widgets::icon_button(&mut row, icon::LIST_PLUS, 16.0, crate::tr!("radio-opt-save"), false).clicked() {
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
    ui.add(egui::TextEdit::singleline(&mut app.radio_ui.url).desired_width(w).hint_text("https://…/stream"));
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
    if m >= 60 { crate::tr!("radio-opt-hours", h = m / 60, m = m % 60) } else { crate::tr!("radio-opt-minutes", m = m) }
}

/// Behind live, as "14:05 behind live", or that it's live.
fn behind_label(ms: i64) -> String {
    if ms < LIVE_MS { crate::tr!("radio-opt-live").to_owned() } else { crate::tr!("radio-opt-behind", time = mmss(ms)) }
}
