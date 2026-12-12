//! Live: the one page of live radio. Your stations run down the left, each with its own
//! logo, and a press on one tunes in; the station on fills the right, with the picture of
//! the show being heard, what there is to do with it and a compact rewind (the full tape
//! the buffer holds behind Timeline), then the song just identified on it and today's
//! line-up. Narrow, the stations go across the top instead. Every song heard is Song
//! history's, a view of its own (`history`).

use egui::{Rect, Sense, Ui, pos2, vec2};

use super::*;

/// Narrower than this, the stations go across the top rather than down the side.
const SIDE_BY_SIDE: f32 = 760.0;
/// Between the stations and the station on.
const GAP: f32 = 32.0;
/// The on-air card's art, and a narrow card's.
const ART: f32 = 152.0;
const ART_NARROW: f32 = 104.0;
/// A card narrower than this inside has the smaller art and title.
const CARD_NARROW: f32 = 480.0;
/// The compact rewind's row; under this wide, its buttons go on a row of their own.
const SEEK_H: f32 = 36.0;
const SEEK_STACKED: f32 = 520.0;
/// The song just identified's row, and its cover.
const IDENTIFIED_H: f32 = 64.0;
const IDENTIFIED_COVER: f32 = 44.0;
/// Narrower than this, the way to Song history is its arrow alone.
const IDENTIFIED_NARROW: f32 = 440.0;

pub(super) fn page(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
    let accent = app.accent_color();
    let w = ui.available_width();
    ui.add_space(6.0);
    if w < SIDE_BY_SIDE {
        stations::strip(app, ui, snap);
        ui.add_space(16.0);
        on_now(app, ui, snap, accent);
        followed(app, ui);
        return;
    }
    let left = (w * 0.32).clamp(280.0, 360.0).floor();
    // The columns' own rows keep the spacing they'd have anywhere else.
    let spacing = ui.spacing().item_spacing.x;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.vertical(|ui| {
            ui.set_width(left);
            ui.spacing_mut().item_spacing.x = spacing;
            stations::list(app, ui, snap);
            ui.add_space(22.0);
            followed(app, ui);
        });
        ui.add_space(GAP);
        ui.vertical(|ui| {
            ui.set_width(w - left - GAP);
            ui.spacing_mut().item_spacing.x = spacing;
            on_now(app, ui, snap, accent);
        });
    });
}

/// The station on, the song just identified on it, and its line-up for today.
fn on_now(app: &mut App, ui: &mut Ui, snap: &Snapshot, accent: egui::Color32) {
    now(app, ui, snap, accent);
    identified(app, ui, snap);
    shows::schedule(app, ui, snap, accent);
}

/// The station on, with its tape under it while Timeline's open; or, with none on, what to
/// do about that.
fn now(app: &mut App, ui: &mut Ui, snap: &Snapshot, accent: egui::Color32) {
    if snap.station.is_some() {
        card(ui, |ui| hero(app, ui, snap, accent));
        if tape_open(app) && snap.span.is_some() {
            ui.add_space(12.0);
            tape::tape(app, ui, snap, accent);
        }
        ui.add_space(18.0);
    } else {
        card(ui, |ui| empty(app, ui));
        ui.add_space(22.0);
    }
}

/// The shows followed, when there are any.
fn followed(app: &mut App, ui: &mut Ui) {
    if follow::any(app) {
        follow::list(app, ui);
        ui.add_space(22.0);
    }
}

/// Song history: every song heard, on every station, newest first, each with all it had on
/// Live (play, like, add, look for it, go back to it while it's held, remove).
pub(super) fn history(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
    ui.add_space(6.0);
    heading(ui, crate::tr!("radio-heard"));
    ui.add_space(8.0);
    capture_list(app, ui, snap, 0);
}

/// The one song "What's this song?" just named on the station on (see `just_identified`):
/// its cover, title and artist, when it aired, Like (or, not found on YouTube Music, a
/// search for it), and the way to Song history. Nothing otherwise.
fn identified(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
    let mut acts = Vec::new();
    let Some(entry) = just_identified(&app.radio_ui.history, snap) else { return };
    let c = &entry.raw;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), IDENTIFIED_H), Sense::hover());
    widgets::fill_rounded(ui, rect, f32::from(theme::panel_radius()), theme::glass_panel(0.05));
    let cover = Rect::from_min_size(pos2(rect.left() + 12.0, rect.center().y - IDENTIFIED_COVER / 2.0), vec2(IDENTIFIED_COVER, IDENTIFIED_COVER));
    match &entry.track {
        Some(t) => widgets::paint_cover(ui, cover, &t.thumbs, theme::thumb_radius(), 1.0),
        None => {
            ui.painter().rect_filled(cover, theme::thumb_radius(), theme::glass(0.06));
            widgets::icon_at(ui, cover.center(), icon::MUSIC, 16.0, theme::text_dim());
        }
    }
    let mut right = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(vec2(10.0, 0.0))).layout(egui::Layout::right_to_left(egui::Align::Center)));
    right.spacing_mut().item_spacing.x = 4.0;
    let label = crate::tr!("radio-view-history");
    let to_history = if rect.width() < IDENTIFIED_NARROW {
        widgets::icon_button(&mut right, icon::CHEVRON_RIGHT, 16.0, label, false).clicked()
    } else {
        history_link(&mut right, label)
    };
    match &entry.track {
        Some(t) => {
            if widgets::icon_button(&mut right, icon::HEART, 16.0, crate::tr!("radio-like"), app.liked.contains(&t.id)).clicked() {
                acts.push(Act::Like(t.clone(), super::super::ratings::rating_epoch(&right)));
            }
        }
        None => {
            if widgets::icon_button(&mut right, icon::SEARCH, 16.0, crate::tr!("radio-search-song"), false).clicked() {
                acts.push(Act::Search(format!("{} {}", c.title, c.artist)));
            }
        }
    }
    let x = cover.right() + 12.0;
    let tw = (right.min_rect().left() - 10.0 - x).max(40.0);
    widgets::text_at(ui, pos2(x, rect.top() + 13.0), &format!("{}  ·  {}", c.title, c.artist), theme::semibold(14.0), theme::text(), tw);
    let mut line = crate::tr!("radio-identified-at", time = clock(c.heard_at_ms));
    if entry.track.is_some() && !c.sure {
        line = format!("{line}  ·  {}", crate::tr!("radio-unsure-match"));
    }
    widgets::text_at(ui, pos2(x, rect.top() + 34.0), &line, theme::regular(12.5), theme::text_dim(), tw);
    ui.add_space(18.0);
    if to_history {
        app.radio_ui.view = View::History;
        app.radio_ui.scrub = None;
    }
    for a in acts {
        apply(app, a);
    }
}

/// "Song history" and an arrow after it, as a link: a quiet button, filled on hover.
fn history_link(ui: &mut Ui, label: &str) -> bool {
    let g = widgets::galley(ui, label, theme::semibold(13.5), theme::text(), f32::INFINITY);
    let (rect, resp) = ui.allocate_exact_size(vec2(12.0 + g.size().x + 6.0 + 16.0 + 8.0, 34.0), Sense::click());
    let resp = widgets::named(resp, label).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
    let radius = rect.height() / 2.0;
    if h > 0.0 {
        ui.painter().rect_filled(rect, radius, theme::glass(0.08 * h));
    }
    widgets::focus_ring(ui, &resp, rect, radius);
    ui.painter().galley(pos2(rect.left() + 12.0, rect.center().y - g.size().y / 2.0), g, theme::text());
    widgets::icon_at(ui, pos2(rect.right() - 16.0, rect.center().y), icon::CHEVRON_RIGHT, 14.0, theme::text_dim());
    resp.clicked()
}

/// The panel the station on (or none) sits in.
fn card(ui: &mut Ui, body: impl FnOnce(&mut Ui)) {
    egui::Frame::new().fill(theme::glass_panel(0.05)).corner_radius(theme::panel_radius()).inner_margin(egui::Margin::same(18)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        body(ui);
    });
}

/// Nothing on: where the art goes, what to do, and the first station to play.
fn empty(app: &mut App, ui: &mut Ui) {
    let side = if ui.available_width() < CARD_NARROW { ART_NARROW } else { ART };
    let first = all_stations(app).into_iter().next();
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 22.0;
        let (art, _) = ui.allocate_exact_size(vec2(side, side), Sense::hover());
        widgets::fill_rounded(ui, art, art_radius(art), theme::glass(0.07));
        widgets::icon_at(ui, art.center(), icon::RADIO, side * 0.3, theme::text_dim());
        ui.vertical(|ui| {
            ui.add_space(6.0);
            heading(ui, crate::tr!("radio-empty-title"));
            ui.add_space(4.0);
            dim(ui, crate::tr!("radio-pick"), 14.0);
            if let Some(station) = first {
                ui.add_space(14.0);
                if pill(ui, &crate::tr!("radio-play-station", station = station.name.as_str()), Some(icon::PLAY), true).clicked() {
                    tune(app, station);
                }
            }
        });
    });
}

/// The station on: the picture of the show being heard (the station's own logo while it
/// loads, where the show has none, and once the stream has failed), the station beside its
/// name, the show as the title with its hours, and what there is to do with it.
fn hero(app: &mut App, ui: &mut Ui, snap: &Snapshot, accent: egui::Color32) {
    let narrow = ui.available_width() < CARD_NARROW;
    let side = if narrow { ART_NARROW } else { ART };
    // Failed, the station stays the title, with what went wrong under it.
    let down = stream_failed(snap);
    // The show at what's being heard, so rewound it's the show then, not now's.
    let show = shows::heard(snap).filter(|_| !down);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), side), Sense::hover());
    let art = Rect::from_min_size(rect.min, vec2(side, side));
    let name = station_name(snap);
    let pictured = on_air_art(ui, art, snap, show);
    let x = art.right() + if narrow { 16.0 } else { 22.0 };
    // Clear of Stop in the corner.
    let tw = (rect.right() - x - 40.0).max(40.0);
    let live = snap.live.health == Health::Live && is_live(app, snap);
    // Live, or rewound (how far is under the tape).
    let mut lx = x;
    if live {
        live_dot(ui, pos2(x + 4.0, rect.top() + 10.0), accent, playing(snap));
        let r = widgets::text_at(ui, pos2(x + 16.0, rect.top()), crate::tr!("radio-live"), theme::semibold(14.5), accent, 80.0);
        lx = r.right() + 12.0;
    }
    let about = snap.station.as_ref().map(|s| s.about.as_str()).unwrap_or_default();
    let on = on_air(snap);
    let title = match show {
        Some(s) => &s.title,
        None if on == about || down => &name,
        None => &on,
    };
    if title != &name {
        // The show's picture in the station's place: the station's own beside its name.
        if pictured {
            station_badge(ui, Rect::from_min_size(pos2(lx, rect.top() - 1.0), vec2(22.0, 22.0)), snap);
            lx += 22.0 + 8.0;
        }
        widgets::text_at(ui, pos2(lx, rect.top()), &name, theme::semibold(14.5), theme::text_dim(), (x + tw - lx).max(20.0));
    }
    let big = if narrow { 24.0 } else { 30.0 };
    widgets::text_at(ui, pos2(x, rect.top() + 21.0), title, theme::bold(big), theme::text(), tw);
    let under = rect.top() + 30.0 + big * 1.12;
    match show {
        Some(s) => shows::hero_lines(ui, x, under, tw, snap, s),
        None => {
            widgets::text_at(ui, pos2(x, under), if down { &on } else { about }, theme::regular(14.5), theme::text_dim(), tw);
        }
    }
    let mut corner = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(pos2(rect.right() - 34.0, rect.top() - 8.0), pos2(rect.right() + 6.0, rect.top() + 32.0))));
    if widgets::icon_button(&mut corner, icon::X, 16.0, crate::tr!("radio-stop"), false).clicked() {
        stop(app);
    }
    ui.add_space(14.0);
    // Under the art, with the card's whole width, wrapping when it runs out.
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(10.0, 12.0);
        let (label, glyph) = if failed(snap) { (crate::tr!("ui-try-again"), icon::PLAY) } else if snap.paused { (crate::tr!("ui-play"), icon::PLAY) } else { (crate::tr!("radio-pause"), icon::PAUSE) };
        if pill(ui, label, Some(glyph), true).clicked() {
            toggle_pause(app, snap);
        }
        if snap.position_ms.is_some() && !failed(snap) && pill(ui, crate::tr!("radio-back-30"), Some(icon::HISTORY), false).clicked() {
            rewind_30(app, snap);
        }
        ask(app, ui, snap);
        if let Some(s) = show {
            follow::pill_for(app, ui, snap, s);
        }
    });
    ui.add_space(14.0);
    seek_row(app, ui, snap, accent);
}

/// Under the card's buttons: Live or how far behind it, the held stream as a line to drag
/// along (the player bar's own), Go live, and Timeline, which opens the full tape under the
/// card in place of the line and Go live (the tape has its own). While nothing's held,
/// only what's happening (connecting, or nothing once it's failed: Try again is above).
fn seek_row(app: &mut App, ui: &mut Ui, snap: &Snapshot, accent: egui::Color32) {
    let Some((_, live)) = snap.span else {
        nothing_held(ui, snap);
        return;
    };
    let open = tape_open(app);
    let track = app.look().chrome.progress_track;
    let pos = app.radio_ui.scrub.or_else(|| drawn(app, ui, snap).map(|s| s.pos)).unwrap_or(live);
    let badge = playback_badge(snap, is_live(app, snap));
    let behind = badge == Some(PlaybackBadge::Behind);
    // Narrow, the line has the row to itself, over its buttons.
    let stacked = !open && ui.available_width() < SEEK_STACKED;
    let (top, _) = ui.allocate_exact_size(vec2(ui.available_width(), SEEK_H), Sense::hover());
    let buttons = if stacked { ui.allocate_exact_size(vec2(ui.available_width(), SEEK_H), Sense::hover()).0 } else { top };
    let mut right = ui.new_child(egui::UiBuilder::new().max_rect(buttons).layout(egui::Layout::right_to_left(egui::Align::Center)));
    right.spacing_mut().item_spacing.x = 8.0;
    let glyph = if open { icon::CHEVRON_UP } else { icon::CHEVRON_DOWN };
    if pill(&mut right, crate::tr!("radio-timeline"), Some(glyph), open).on_hover_text(crate::tr!("radio-timeline-tip")).clicked() {
        app.radio_ui.tape_open = Some(!open);
        // The row was drawn before it was known to be pressed.
        ui.ctx().request_repaint();
    }
    if !open {
        // Always there, so the line keeps its length; only of use while behind.
        right.scope(|ui| {
            if !behind {
                ui.multiply_opacity(0.4);
            }
            if pill(ui, crate::tr!("radio-go-live"), Some(icon::SKIP_FORWARD), behind).clicked() && behind {
                go_live(app);
            }
        });
    }
    // Room for the wider of Live and how far behind, so the line doesn't move as it changes.
    let widest = |text: &str| widgets::galley(ui, text, theme::semibold(13.0), theme::text(), f32::INFINITY).size().x;
    let mut room = widest(&crate::tr!("radio-behind-short", time = "00:00")).max(widest(crate::tr!("radio-live")) + 14.0);
    let y = top.center().y;
    match badge {
        Some(PlaybackBadge::Live) => {
            live_dot(ui, pos2(top.left() + 4.0, y), accent, playing(snap));
            widgets::text_at(ui, pos2(top.left() + 14.0, y - 8.0), crate::tr!("radio-live"), theme::semibold(13.0), accent, room);
        }
        Some(PlaybackBadge::Behind) => {
            let label = behind_label(snap, behind_ms(snap, pos), None);
            room = room.max(widest(&label));
            widgets::text_at(ui, pos2(top.left(), y - 8.0), &label, theme::semibold(13.0), theme::text_dim(), room);
        }
        None => {}
    }
    if !open {
        let end = if stacked { top.right() - 6.0 } else { right.min_rect().left() - 16.0 };
        let line = Rect::from_min_max(pos2(top.left() + room + 16.0, y - 2.0), pos2(end, y + 2.0));
        if line.width() >= 40.0 {
            super::bar::rewind(app, ui, line, snap, accent, track);
        }
    }
}
