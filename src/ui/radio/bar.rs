//! The player bar while a station is on: the song player's grid, with the station where the
//! song goes, its transport over the rewind in the middle, and song capture beside the
//! volume on the right.

use egui::{Rect, Sense, Ui, Vec2, pos2, vec2};

use super::*;
use super::super::shell;

/// Between the right-hand controls.
const GAP: f32 = 8.0;
/// The step from one right-hand button to the next, as on the song player.
const BUTTON_STEP: f32 = 40.0;

pub(in crate::ui) fn bar(app: &mut App, ui: &mut Ui, snap: &Snapshot, now: f64) {
    refresh(app);
    ui.ctx().request_repaint_after(Duration::from_millis(250));
    let full = ui.max_rect();
    let chrome = app.look().chrome.clone();
    let grid = shell::bar_grid(&chrome, full);
    let accent = app.accent_color();
    let (row, cy) = (grid.row, grid.cy);
    let cx = grid.transport.x;

    // The middle: the transport on a row of its own, the rewind under it.
    let line_y = full.bottom() - (full.height() * 0.17).clamp(11.0, 15.0);
    let ty = (row.top() + line_y - 9.0) / 2.0;
    let inner = 50.0 * chrome.transport_gap.clamp(0.7, 1.5);
    let transport_half = inner + 18.0;
    let pos = app.radio_ui.scrub.or(snap.position_ms);
    let behind = pos.map_or(0, |p| behind_ms(snap, p));
    let (held, state) = labels(ui, snap, behind, accent);
    // Room for the widest the labels get, so the middle keeps its width as they change.
    let widest = |text: &str, font| widgets::galley(ui, text, font, theme::text(), f32::INFINITY).size().x;
    let label_w = widest(&crate::tr!("radio-held-short", length = length(HOLDS_MS - 60_000)), theme::regular(12.0)).max(widest(&crate::tr!("radio-behind-short", time = "00:00"), theme::semibold(12.0)) + 12.0);
    let need = transport_half + 12.0 + label_w;
    let want = need.max((full.width() * 0.14).clamp(150.0, 230.0));

    // The right: stop in the corner, the volume, then song capture and "What's this song?",
    // folding up as the room runs out, the volume first.
    let ask_w = widgets::pill_width(ui, crate::tr!("radio-whats-this"), Some(icon::MIC_VOCAL));
    let cluster = |compact_vol: bool, ask_icon: bool| {
        BUTTON_STEP + if compact_vol { 36.0 } else { 136.0 } + GAP + 34.0 + GAP + if ask_icon { 34.0 } else { ask_w }
    };
    let stages = [(false, false), (true, false), (true, true)];
    let fits = |s: (bool, bool)| row.right() - cluster(s.0, s.1) - cx - 16.0 >= want;
    let (compact_vol, ask_icon) = stages.into_iter().find(|s| fits(*s)).unwrap_or((true, true));
    let right_start = row.right() - cluster(compact_vol, ask_icon);

    // The left: the station's mark and name where a song's would be, and under it the song
    // captured at what's being heard, or else its genre and region.
    let art_side = grid.art_side;
    let name = station_name(snap);
    let byline = match snap.live.health {
        Health::Live => heard_now(app, snap).or_else(|| snap.station.as_ref().map(|s| s.about.clone())).unwrap_or_default(),
        _ => on_air(snap),
    };
    let title_font = theme::weighted(chrome.bar_title_weight, chrome.bar_title_px);
    let byline_font = theme::regular(chrome.bar_byline_px);
    let text_need = [(&name, &title_font), (&byline, &byline_font)].iter().map(|(t, f)| ui.painter().layout_no_wrap((*t).clone(), (*f).clone(), egui::Color32::PLACEHOLDER).size().x).fold(0.0, f32::max);
    let art_x = if grid.song_middle {
        (row.center().x - (art_side + 14.0 + text_need.min(260.0)) / 2.0 + art_side / 2.0).max(row.left() + 300.0)
    } else {
        row.left() + 30.0
    };
    let text_x = art_x + art_side / 2.0 + 14.0;
    // The middle takes what the station's name leaves it, never less than the transport.
    let (lo, hi) = if grid.song_middle { (row.left(), art_x - art_side / 2.0) } else { (text_x + text_need.min(110.0), right_start) };
    let half = want.min(cx - lo - 16.0).min(hi - cx - 16.0).max(transport_half);
    let show_labels = half >= need;
    let text_w = if grid.song_middle { right_start - text_x - 16.0 } else { cx - half - 20.0 - text_x }.max(24.0);

    let art = Rect::from_center_size(pos2(art_x, cy), Vec2::splat(art_side));
    station_art(ui, art, &name, true, accent);
    let open = ui.interact(Rect::from_min_max(art.min, pos2(text_x + text_need.min(text_w), art.bottom())), ui.scope_id().with("radio-open"), Sense::click());
    let open = widgets::named(open, crate::tr!("radio-title")).on_hover_cursor(egui::CursorIcon::PointingHand);
    if open.clicked() && app.page != Page::Radio {
        app.actions.push(Action::Go(Page::Radio));
    }
    widgets::text_at(ui, pos2(text_x, cy - 19.0), &name, title_font, theme::text(), text_w);
    widgets::text_at(ui, pos2(text_x, cy + 2.0), &byline, byline_font, theme::with_alpha(theme::text_dim(), chrome.bar_byline_alpha), text_w);

    // The transport: back 30 s, play or pause, and live.
    let dot_floor = full.bottom() - 3.0;
    let fit = (2.0 * (ty - full.top() - 2.0)).min(2.0 * (line_y - 8.0 - ty));
    let connecting = matches!(snap.live.health, Health::Connecting | Health::Reconnecting) && snap.span.is_none();
    if shell::play_button(app, ui, pos2(cx, ty), !snap.paused, connecting, now, fit).clicked() {
        toggle_pause(app, snap);
    }
    if shell::transport_button(ui, &chrome, pos2(cx - inner, ty), icon::HISTORY, crate::tr!("radio-back-30"), false, 19.0, accent, dot_floor) {
        rewind_30(app, snap);
    }
    let is_behind = behind >= LIVE_MS;
    let live_at = pos2(cx + inner, ty);
    let mut live = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_center_size(live_at, Vec2::splat(40.0))));
    if !is_behind {
        live.multiply_opacity(0.4);
    }
    if shell::transport_button(&mut live, &chrome, live_at, icon::SKIP_FORWARD, crate::tr!("radio-go-live"), false, 19.0, accent, dot_floor) && is_behind {
        go_live(app);
    }

    let line = Rect::from_min_max(pos2(cx - half, line_y - 2.0), pos2(cx + half, line_y + 2.0));
    if show_labels {
        let label_y = ty - state.size().y / 2.0;
        ui.painter().galley(pos2(line.left(), label_y), held, theme::text_dim());
        let right = pos2(line.right() - state.size().x, label_y);
        if !is_behind {
            ui.painter().circle_filled(pos2(right.x - 9.0, ty), 3.5, accent);
        }
        ui.painter().galley(right, state, accent);
    }
    rewind(app, ui, line, snap, accent, chrome.progress_track);

    // The right, from the corner in.
    let mut rx = row.right();
    let stop_r = Rect::from_center_size(pos2(rx - 18.0, cy), Vec2::splat(34.0));
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(stop_r));
    c.multiply_opacity(chrome.icon_alpha.clamp(0.5, 1.0));
    if widgets::icon_button(&mut c, icon::X, 16.0, crate::tr!("radio-stop"), false).clicked() {
        stop(app);
    }
    rx -= BUTTON_STEP;
    let vol = shell::volume_control(app, ui, full, rx, cy, compact_vol);
    rx = vol.left() - GAP;
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(pos2(right_start, cy - 20.0), pos2(rx, cy + 20.0))).layout(egui::Layout::right_to_left(egui::Align::Center)));
    c.spacing_mut().item_spacing.x = GAP;
    let status = capture_status(snap).unwrap_or_else(|| crate::tr!("radio-capture").to_owned());
    // Lit with a dot under it while it's on, as the bar's other switches; dimmed while it
    // has a problem. What it's doing is in its tip.
    let capture = widgets::icon_button(&mut c, icon::SPARKLES, 18.0, &status, snap.capturing);
    if snap.capturing {
        let dot = if snap.problem.is_some() { theme::text_dim() } else { accent };
        c.painter().circle_filled(pos2(capture.rect.center().x, (capture.rect.bottom() + 2.0).min(dot_floor)), 2.0, dot);
    }
    if capture.clicked() {
        set_capture(app, !snap.capturing);
    }
    let can_ask = !snap.asking && snap.span.is_some();
    let asked = c.add_enabled_ui(can_ask, |ui| {
        if ask_icon {
            widgets::icon_button(ui, icon::MIC_VOCAL, 18.0, crate::tr!("radio-whats-this"), snap.asking)
        } else {
            pill(ui, crate::tr!("radio-whats-this"), Some(icon::MIC_VOCAL), true)
        }
    });
    let asked = if snap.asking { asked.inner.on_disabled_hover_text(crate::tr!("radio-listening")) } else { asked.inner };
    if asked.clicked() {
        identify(app);
    }
}

/// Over the rewind's ends: how much is held, and live or how far behind it.
fn labels(ui: &Ui, snap: &Snapshot, behind: i64, accent: egui::Color32) -> (Arc<egui::Galley>, Arc<egui::Galley>) {
    let held = match snap.span {
        Some((from, live)) => crate::tr!("radio-held-short", length = length(live - from)),
        None => on_air(snap),
    };
    let state = if snap.span.is_none() {
        String::new()
    } else if behind < LIVE_MS {
        crate::tr!("radio-live").to_owned()
    } else {
        crate::tr!("radio-behind-short", time = mmss(behind))
    };
    let held = widgets::galley(ui, &held, theme::regular(12.0), theme::text_dim(), f32::INFINITY);
    let ink = if behind < LIVE_MS { accent } else { theme::text_dim() };
    (held, widgets::galley(ui, &state, theme::semibold(12.0), ink, f32::INFINITY))
}

/// The held buffer as a line to drag along: played up to where it's heard, the songs
/// captured in it as ticks, and the time under the pointer over it.
fn rewind(app: &mut App, ui: &mut Ui, line: Rect, snap: &Snapshot, accent: egui::Color32, track: f32) {
    let p = ui.painter().clone();
    p.rect_filled(line, 2.0, theme::glass(track));
    let Some((from, live)) = snap.span else { return };
    let hit = line.expand2(vec2(6.0, 7.0));
    let resp = ui.interact(hit, ui.scope_id().with("radio-rewind"), Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::PointingHand);
    resp.widget_info(|| egui::WidgetInfo::slider(true, snap.behind().as_secs_f64(), crate::tr!("radio-go-back")));
    let span = (live - from).max(1) as f32;
    let x_of = |ms: i64| line.left() + line.width() * ((ms - from) as f32 / span).clamp(0.0, 1.0);
    let ms_at = |x: f32| from + (((x - line.left()) / line.width()).clamp(0.0, 1.0) * span) as i64;
    let pos = drag(app, &resp, ms_at).or(snap.position_ms).unwrap_or(live);
    let px = x_of(pos);
    p.rect_filled(Rect::from_min_max(line.min, pos2(px, line.bottom())), 2.0, accent);
    for entry in app.radio_ui.history.pins(snap) {
        let x = x_of(entry.raw.heard_at_ms);
        p.line_segment([pos2(x, line.top() - 2.0), pos2(x, line.bottom() + 2.0)], egui::Stroke::new(1.0, theme::with_alpha(theme::text_dim(), 0.7)));
    }
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered() || resp.dragged(), 0.15);
    p.circle_filled(pos2(px, line.center().y), 4.0 + 2.0 * h, theme::text());
    if let Some(at) = resp.hover_pos().or(resp.interact_pointer_pos()) {
        // What was on there: the time, over everything as the song player's is.
        let over = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, ui.scope_id().with("radio-rewind-tip")));
        let ms = if resp.dragged() { pos } else { ms_at(at.x) };
        let g = widgets::galley(ui, &clock(ms), theme::semibold(12.0), egui::Color32::WHITE, f32::INFINITY);
        let bg = Rect::from_center_size(pos2(at.x.clamp(line.left(), line.right()), line.top() - 16.0), g.size() + vec2(12.0, 6.0));
        over.rect_filled(bg, 6.0, theme::shade(0.75));
        over.galley(bg.min + vec2(6.0, 3.0), g, egui::Color32::WHITE);
    }
}
