//! The Radio page: stations to tune in to (presets, your own, and a directory search), the
//! one playing with its rewind timeline, and the songs song capture has heard.

use std::sync::{Arc, Mutex};

use egui::{RichText, Sense, Ui, pos2, vec2};

use super::pages::settings_card;
use super::widgets::{self, pill};
use super::{Action, App, Page};
use crate::library_db::{RadioCapture, RadioStation};
use crate::model::Track;
use crate::radio::{CaptureProblem, Health, Snapshot, Station, go_back_point};
use crate::theme::{self, icon};

mod options;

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
    captures: Vec<RadioCapture>,
    /// `Radio::captures_changed` when the list was read (`u64::MAX`: never).
    seen: Option<u64>,
    /// The timeline being dragged: where to, in ms since the epoch.
    scrub: Option<i64>,
    /// The gain last given to the radio's player.
    gain: Option<f32>,
    /// The song player was playing last frame.
    song_playing: bool,
    /// The design options' own state (`YTM_RADIO_LAYOUT`).
    opt: options::State,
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

/// Over the page, outside its scrolling: the design option with a live bar draws it.
pub(super) fn overlay(app: &mut App, ctx: &egui::Context, area: egui::Rect) {
    options::overlay(app, ctx, area);
}

/// The radio takes over from the song player.
fn hush_songs(app: &mut App) {
    if app.playing() {
        app.audio.send(crate::audio::AudioCmd::Pause);
    }
}

fn tune(app: &mut App, station: Station) {
    hush_songs(app);
    app.radio.play(station);
}

pub fn page(app: &mut App, ui: &mut Ui) {
    let changed = app.radio.captures_changed.load(std::sync::atomic::Ordering::Relaxed);
    if app.radio_ui.seen != Some(changed) {
        app.radio_ui.seen = Some(changed);
        app.radio_ui.captures = app.library_db.radio_captures(300).unwrap_or_default();
        app.radio_ui.added = app.library_db.radio_stations().unwrap_or_default();
    }
    if app.radio_ui.searching
        && let Some(r) = app.radio_ui.found.lock().unwrap().take()
    {
        app.radio_ui.results = Some(r);
        app.radio_ui.searching = false;
    }
    let snap = options::snapshot(app, ui);
    if let Some(layout) = options::layout() {
        options::page(app, ui, &snap, layout);
        return;
    }
    if snap.station.is_some() || app.radio_ui.searching {
        // The timeline moves and the stream's state changes by itself.
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
    }

    let avail = ui.available_width();
    let w = avail.min(1120.0);
    ui.horizontal(|ui| {
        ui.add_space(((avail - w) / 2.0).max(0.0));
        ui.vertical(|ui| {
            ui.set_width(w);
            ui.add_space(6.0);
            ui.label(RichText::new(crate::tr!("radio-title")).font(theme::bold(30.0)).color(theme::text()));
            ui.label(RichText::new(crate::tr!("radio-subtitle")).font(theme::regular(13.5)).color(theme::text_dim()));
            ui.add_space(14.0);
            if snap.station.is_some() {
                now_playing(app, ui, &snap);
                ui.add_space(18.0);
            }
            stations(app, ui, &snap);
            ui.add_space(18.0);
            captures(app, ui, &snap);
            ui.add_space(18.0);
            find(app, ui);
            ui.add_space(24.0);
        });
    });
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

fn now_playing(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
    let Some(station) = &snap.station else { return };
    let accent = app.accent_color();
    settings_card(ui, |ui| {
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                let name = snap.live.station_name.as_deref().filter(|n| n.len() < 40 && !n.trim().is_empty()).unwrap_or(&station.name);
                ui.label(RichText::new(name).font(theme::bold(20.0)).color(theme::text()));
                let state = match &snap.live.health {
                    Health::Connecting => crate::tr!("radio-connecting").to_owned(),
                    Health::Reconnecting => crate::tr!("radio-reconnecting").to_owned(),
                    Health::Failed(why) => crate::tr!("radio-failed", why = why.as_str()),
                    Health::Live => match snap.live.on_air.as_deref().filter(|t| on_air_worth_showing(t)) {
                        Some(t) => t.to_owned(),
                        None => station.about.clone(),
                    },
                };
                ui.label(RichText::new(state).font(theme::regular(13.5)).color(theme::text_dim()));
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if pill(ui, crate::tr!("radio-stop"), Some(icon::X), false).clicked() {
                    app.radio.stop();
                }
                ui.add_space(6.0);
                let (label, glyph) = if snap.paused { (crate::tr!("ui-play"), icon::PLAY) } else { (crate::tr!("radio-pause"), icon::PAUSE) };
                if pill(ui, label, Some(glyph), true).clicked() {
                    if snap.paused {
                        hush_songs(app);
                    }
                    app.radio.set_paused(!snap.paused);
                }
            });
        });
        ui.add_space(12.0);
        timeline(app, ui, snap, accent);
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            let behind = snap.behind();
            if let Some(p) = snap.position_ms
                && pill(ui, crate::tr!("radio-back-30"), Some(icon::HISTORY), false).clicked()
            {
                app.radio.seek_to(p - 30_000);
            }
            ui.add_space(6.0);
            if behind.as_secs() >= 8 && pill(ui, crate::tr!("radio-go-live"), Some(icon::SKIP_FORWARD), false).clicked() {
                hush_songs(app);
                app.radio.go_live();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mut on = snap.capturing;
                if widgets::chip(ui, crate::tr!("radio-capture"), on).clicked() {
                    on = !on;
                    app.radio.set_capture(on);
                }
                ui.add_space(6.0);
                if pill(ui, crate::tr!("radio-whats-this"), Some(icon::MIC_VOCAL), false).clicked() && !snap.asking {
                    app.radio.identify_now();
                }
                ui.add_space(8.0);
                let status = match (&snap.problem, snap.asking, snap.capturing) {
                    (_, true, _) => Some(crate::tr!("radio-listening").to_owned()),
                    (Some(CaptureProblem::RateLimited), ..) => Some(crate::tr!("radio-shazam-busy").to_owned()),
                    (Some(CaptureProblem::Offline), ..) => Some(crate::tr!("radio-shazam-offline").to_owned()),
                    (Some(CaptureProblem::NoAnswer), ..) => Some(crate::tr!("radio-shazam-no-answer").to_owned()),
                    (None, false, true) => Some(crate::tr!("radio-capturing").to_owned()),
                    _ => None,
                };
                if let Some(s) = status {
                    ui.label(RichText::new(s).font(theme::regular(12.5)).color(theme::text_dim()));
                }
            });
        });
        ui.add_space(10.0);
    });
}

/// Stations put placeholders here ("-", "Now Playing info goes here").
fn on_air_worth_showing(t: &str) -> bool {
    t.chars().any(char::is_alphanumeric) && !t.to_ascii_lowercase().contains("info goes here")
}

/// The buffer from its oldest moment to live, with where playback is, to drag along.
fn timeline(app: &mut App, ui: &mut Ui, snap: &Snapshot, accent: egui::Color32) {
    let Some((from, to)) = snap.span else {
        ui.label(RichText::new(crate::tr!("radio-connecting")).font(theme::regular(12.5)).color(theme::text_dim()));
        return;
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::click_and_drag());
    let bar = egui::Rect::from_center_size(rect.center(), vec2(rect.width(), 6.0));
    let span = (to - from).max(1) as f32;
    let x_of = |ms: i64| bar.left() + bar.width() * ((ms - from) as f32 / span).clamp(0.0, 1.0);
    let ms_at = |x: f32| from + (((x - bar.left()) / bar.width()).clamp(0.0, 1.0) * span) as i64;
    let painter = ui.painter();
    painter.rect_filled(bar, 3.0, theme::glass(0.12));
    // Captured songs, as ticks.
    for c in app.radio_ui.captures.iter().filter(|c| c.heard_at_ms >= from && c.heard_at_ms <= to) {
        let x = x_of(c.heard_at_ms);
        painter.line_segment([pos2(x, bar.top() - 5.0), pos2(x, bar.bottom() + 5.0)], egui::Stroke::new(2.0, theme::text_dim()));
    }
    let pos = app.radio_ui.scrub.or(snap.position_ms).unwrap_or(to);
    let px = x_of(pos);
    painter.rect_filled(egui::Rect::from_min_max(bar.min, pos2(px, bar.bottom())), 3.0, accent);
    painter.circle_filled(pos2(px, bar.center().y), if resp.hovered() || resp.dragged() { 7.0 } else { 5.0 }, accent);
    if let Some(p) = resp.interact_pointer_pos() {
        app.radio_ui.scrub = Some(ms_at(p.x));
    }
    if (resp.drag_stopped() || resp.clicked()) && let Some(at) = app.radio_ui.scrub.take() {
        hush_songs(app);
        app.radio.seek_to(at);
    }
    if !resp.dragged() && !resp.is_pointer_button_down_on() {
        app.radio_ui.scrub = None;
    }
    ui.horizontal(|ui| {
        ui.label(RichText::new(clock(from)).font(theme::regular(12.0)).color(theme::text_dim()));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let behind = to - pos;
            let text = if behind < 8_000 { crate::tr!("radio-live").to_owned() } else { crate::tr!("radio-behind", time = mmss(behind), at = clock(pos)) };
            ui.label(RichText::new(text).font(theme::semibold(12.0)).color(if behind < 8_000 { accent } else { theme::text_dim() }));
        });
    });
}

fn station_card(ui: &mut Ui, s: &Station, playing: bool, width: f32) -> (egui::Response, bool) {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 62.0), Sense::click());
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
    ui.painter().rect_filled(rect, 10.0, theme::glass(0.05 + 0.05 * h + if playing { 0.06 } else { 0.0 }));
    widgets::icon_at(ui, pos2(rect.left() + 22.0, rect.center().y), if playing { icon::PAUSE } else { icon::RADIO }, 18.0, theme::text());
    let x = rect.left() + 42.0;
    let tw = rect.width() - 50.0 - if s.added { 22.0 } else { 0.0 };
    widgets::text_at(ui, pos2(x, rect.top() + 12.0), &s.name, theme::semibold(14.0), theme::text(), tw);
    widgets::text_at(ui, pos2(x, rect.top() + 33.0), &s.about, theme::regular(12.0), theme::text_dim(), tw);
    let mut remove = false;
    if s.added && resp.hovered() {
        let r = egui::Rect::from_center_size(pos2(rect.right() - 16.0, rect.center().y), vec2(20.0, 20.0));
        widgets::icon_at(ui, r.center(), icon::X, 13.0, theme::text_dim());
        remove = ui.input(|i| i.pointer.primary_clicked()) && ui.input(|i| i.pointer.interact_pos()).is_some_and(|p| r.contains(p));
    }
    (resp, remove)
}

fn stations(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
    ui.label(RichText::new(crate::tr!("radio-stations")).font(theme::bold(18.0)).color(theme::text()));
    ui.add_space(8.0);
    let mut all = crate::radio::stations::presets();
    all.extend(app.radio_ui.added.iter().map(|a| Station { name: a.name.clone(), url: a.url.clone(), about: host_of(&a.url), added: true }));
    let cols = ((ui.available_width() + 10.0) / 260.0).floor().max(1.0) as usize;
    let width = (ui.available_width() - 10.0 * (cols as f32 - 1.0)) / cols as f32;
    let playing_url = snap.station.as_ref().map(|s| s.url.clone());
    let mut pick = None;
    let mut remove = None;
    for row in all.chunks(cols) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            for s in row {
                let on = playing_url.as_deref() == Some(&s.url);
                let (resp, rm) = station_card(ui, s, on && !snap.paused, width);
                if rm {
                    remove = Some(s.url.clone());
                } else if resp.clicked() {
                    pick = Some((s.clone(), on));
                }
            }
        });
        ui.add_space(10.0);
    }
    if let Some(url) = remove {
        let _ = app.library_db.remove_radio_station(&url);
        app.radio_ui.seen = None;
    } else if let Some((s, on)) = pick {
        if on {
            if !snap.paused {
                app.radio.set_paused(true);
            } else {
                hush_songs(app);
                app.radio.set_paused(false);
            }
        } else {
            tune(app, s);
        }
    }
}

fn host_of(url: &str) -> String {
    reqwest::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_default()
}

fn captures(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
    ui.label(RichText::new(crate::tr!("radio-captured")).font(theme::bold(18.0)).color(theme::text()));
    ui.label(RichText::new(crate::tr!("radio-captured-note")).font(theme::regular(12.5)).color(theme::text_dim()));
    ui.add_space(8.0);
    if app.radio_ui.captures.is_empty() {
        ui.label(RichText::new(crate::tr!("radio-captured-none")).font(theme::regular(13.5)).color(theme::text_dim()));
        return;
    }
    let mut go_back = None;
    let mut play = None;
    let mut like = None;
    let mut search = None;
    let mut remove = None;
    let playing_station = snap.station.as_ref().map(|s| s.name.clone());
    for c in &app.radio_ui.captures {
        let track: Option<Track> = c.track_json.as_deref().and_then(|j| serde_json::from_str(j).ok());
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 48.0), Sense::hover());
        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
        if h > 0.0 {
            ui.painter().rect_filled(rect, 8.0, theme::glass(0.06 * h));
        }
        if let Some(t) = &track {
            widgets::paint_cover(ui, egui::Rect::from_min_size(pos2(rect.left() + 6.0, rect.top() + 6.0), vec2(36.0, 36.0)), &t.thumbs, 6.0, 1.0);
        } else {
            widgets::icon_at(ui, pos2(rect.left() + 24.0, rect.center().y), icon::MUSIC, 16.0, theme::text_dim());
        }
        let x = rect.left() + 52.0;
        let buttons = 300.0;
        let tw = (rect.width() - 60.0 - buttons).max(80.0);
        widgets::text_at(ui, pos2(x, rect.top() + 6.0), &format!("{} — {}", c.title, c.artist), theme::semibold(14.0), theme::text(), tw);
        let mut meta = format!("{} · {}", clock(c.heard_at_ms), c.station);
        if track.is_some() && !c.sure {
            meta.push_str(" · ");
            meta.push_str(crate::tr!("radio-unsure-match"));
        }
        widgets::text_at(ui, pos2(x, rect.top() + 26.0), &meta, theme::regular(12.0), theme::text_dim(), tw);
        let mut row = ui.new_child(egui::UiBuilder::new().max_rect(egui::Rect::from_min_max(pos2(rect.right() - buttons, rect.top()), rect.max)).layout(egui::Layout::right_to_left(egui::Align::Center)));
        if widgets::icon_button(&mut row, icon::X, 14.0, crate::tr!("radio-remove"), false).clicked() {
            remove = Some(c.id.clone());
        }
        match &track {
            Some(t) => {
                if widgets::icon_button(&mut row, icon::HEART, 15.0, crate::tr!("radio-like"), false).clicked() {
                    like = Some(t.clone());
                }
                if pill(&mut row, crate::tr!("radio-play-song"), Some(icon::PLAY), false).clicked() {
                    play = Some(t.clone());
                }
            }
            None => {
                if pill(&mut row, crate::tr!("radio-search-song"), Some(icon::SEARCH), false).clicked() {
                    search = Some(format!("{} {}", c.title, c.artist));
                }
            }
        }
        let back = go_back_point(c.heard_at_ms);
        if playing_station.as_deref() == Some(c.station.as_str()) && snap.holds(back) && pill(&mut row, crate::tr!("radio-go-back"), Some(icon::HISTORY), false).clicked() {
            go_back = Some(back);
        }
    }
    if let Some(at) = go_back {
        hush_songs(app);
        app.radio.seek_to(at);
    }
    if let Some(t) = play {
        app.radio.set_paused(true);
        app.play_list(vec![t], 0);
    }
    if let Some(t) = like {
        app.set_liked(&[t], true);
        app.toast(crate::tr!("radio-liked"));
    }
    if let Some(q) = search {
        app.actions.push(Action::Go(Page::Search(q)));
    }
    if let Some(id) = remove {
        let _ = app.library_db.remove_radio_capture(&id);
        app.radio_ui.seen = None;
    }
}

fn find(app: &mut App, ui: &mut Ui) {
    ui.label(RichText::new(crate::tr!("radio-find")).font(theme::bold(18.0)).color(theme::text()));
    ui.add_space(8.0);
    settings_card(ui, |ui| {
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            let edit = ui.add(egui::TextEdit::singleline(&mut app.radio_ui.query).desired_width(320.0).hint_text(crate::tr!("radio-find-hint")));
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (pill(ui, crate::tr!("radio-find-button"), Some(icon::SEARCH), true).clicked() || enter) && !app.radio_ui.query.trim().is_empty() && !app.radio_ui.searching {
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
        });
        ui.add_space(8.0);
        let mut tune_to = None;
        let mut add = None;
        match &app.radio_ui.results {
            Some(Ok(list)) if list.is_empty() => {
                ui.label(RichText::new(crate::tr!("radio-find-none")).font(theme::regular(13.0)).color(theme::text_dim()));
            }
            Some(Ok(list)) => {
                for s in list.iter().take(25) {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(RichText::new(&s.name).font(theme::semibold(13.5)).color(theme::text()));
                            ui.label(RichText::new(&s.about).font(theme::regular(12.0)).color(theme::text_dim()));
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let saved = app.radio_ui.added.iter().any(|a| a.url == s.url);
                            if !saved && pill(ui, crate::tr!("radio-add"), Some(icon::LIST_PLUS), false).clicked() {
                                add = Some((s.url.clone(), s.name.clone()));
                            }
                            ui.add_space(6.0);
                            if pill(ui, crate::tr!("ui-play"), Some(icon::PLAY), false).clicked() {
                                tune_to = Some(s.clone());
                            }
                        });
                    });
                    ui.add_space(4.0);
                }
            }
            Some(Err(e)) => {
                ui.label(RichText::new(crate::tr!("radio-find-failed", why = e.as_str())).font(theme::regular(13.0)).color(theme::text_dim()));
            }
            None => {}
        }
        ui.add_space(10.0);
        ui.label(RichText::new(crate::tr!("radio-add-url")).font(theme::semibold(13.5)).color(theme::text()));
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut app.radio_ui.url).desired_width(360.0).hint_text("https://…/stream"));
            ui.add(egui::TextEdit::singleline(&mut app.radio_ui.name).desired_width(180.0).hint_text(crate::tr!("radio-add-name")));
            let url = app.radio_ui.url.trim().to_owned();
            if pill(ui, crate::tr!("radio-add"), Some(icon::LIST_PLUS), false).clicked() && reqwest::Url::parse(&url).is_ok_and(|u| matches!(u.scheme(), "http" | "https")) {
                let name = app.radio_ui.name.trim();
                let name = if name.is_empty() { host_of(&url) } else { name.to_owned() };
                add = Some((url, name));
                app.radio_ui.url.clear();
                app.radio_ui.name.clear();
            }
        });
        ui.add_space(10.0);
        if let Some((url, name)) = add {
            let _ = app.library_db.add_radio_station(&url, &name);
            app.radio_ui.seen = None;
        }
        if let Some(s) = tune_to {
            tune(app, s);
        }
    });
}
