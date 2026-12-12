//! The player bar while a station is on: the song player's grid, with the station where the
//! song goes, its transport over the rewind in the middle, and "What's this song?" (song
//! capture's switch) beside the volume on the right, with Devices on macOS.

use egui::{Rect, Sense, Ui, Vec2, pos2, vec2};

use super::*;
use super::super::{handoff, shell};

/// Between the right-hand controls.
const GAP: f32 = 8.0;
/// The step from one right-hand button to the next, as on the song player.
const BUTTON_STEP: f32 = 40.0;
/// Between the transport's outer buttons and a label over the rewind.
const LABEL_GAP: f32 = 12.0;
/// The Devices button's step, on macOS only, as on the song player.
const DEVICES: f32 = if cfg!(target_os = "macos") { BUTTON_STEP } else { 0.0 };
/// Listen together's step, as on the song player.
const JAM: f32 = BUTTON_STEP;
/// Between the middle and what's either side of it.
const CLEAR: f32 = 16.0;
/// The least room the station's name and the line under it keep before Live or how far
/// behind it would have to go: they're cut short first.
const TEXT_MIN: f32 = 96.0;

pub(in crate::ui) fn bar(app: &mut App, ui: &mut Ui, snap: &Snapshot, now: f64) {
    refresh(app);
    ui.ctx().request_repaint_after(Duration::from_millis(250));
    let full = ui.max_rect();
    let chrome = app.look().chrome.clone();
    let grid = shell::bar_grid(&chrome, full);
    let accent = app.accent_color();
    let (row, cy) = (grid.row, grid.cy);

    // The middle: the transport on a row of its own, the rewind under it.
    let line_y = full.bottom() - (full.height() * 0.17).clamp(11.0, 15.0);
    let ty = (row.top() + line_y - 9.0) / 2.0;
    let inner = transport_inner(&chrome);
    // Where the playhead's drawn, as On air and the Tape say it: held at a seek until the
    // sound gets there, not the nothing read till then.
    let pos = app.radio_ui.scrub.or_else(|| drawn(app, ui, snap).map(|s| s.pos));
    let behind = pos.map_or(0, |p| behind_ms(snap, p));
    let badge = playback_badge(snap, is_live(app, snap));
    let (held, state) = labels(ui, snap, behind, badge, accent);
    // Room for the widest the labels get, so the middle keeps its width as they change.
    let widest = |text: &str, font| widgets::galley(ui, text, font, theme::text(), f32::INFINITY).size().x;
    let held_w = [59_000, HOLDS_MS - 60_000].into_iter()
        .map(|ms| widest(&crate::tr!("radio-held-short", length = length(ms)), theme::regular(12.0)))
        .fold(0.0, f32::max);
    // Live has its dot before it.
    let state_w = widest(&crate::tr!("radio-behind-short", time = "00:00"), theme::semibold(12.0)).max(widest(crate::tr!("radio-live"), theme::semibold(12.0)) + 12.0);

    // The left: the station's mark and name where a song's would be, and under it the song
    // captured at what's being heard, or else its genre and region (or what's wrong).
    let name = station_name(snap);
    let byline = match snap.live.health {
        Health::Live => heard_now(app, snap).or_else(|| shows::heard(snap).map(shows::title)).or_else(|| snap.station.as_ref().map(|s| s.about.clone())).unwrap_or_default(),
        _ => on_air(snap),
    };
    let title_font = theme::weighted(chrome.bar_title_weight, chrome.bar_title_px);
    let byline_font = theme::regular(chrome.bar_byline_px);
    let text_need = [(&name, &title_font), (&byline, &byline_font)].iter().map(|(t, f)| ui.painter().layout_no_wrap((*t).clone(), (*f).clone(), egui::Color32::PLACEHOLDER).size().x).fold(0.0, f32::max);

    // As wide as its wider label, so switching it doesn't move the rest.
    let ask_w = [false, true].map(|on| widgets::pill_width(ui, ask_label(on), Some(icon::MIC_VOCAL))).into_iter().fold(0.0, f32::max);
    let plan = layout(&chrome, full, held_w, state_w, ask_w, text_need);
    let cx = plan.cx;
    // Failed with nothing held: no rewind, and Try again alone in the middle, so what went
    // wrong has the room up to it.
    let try_w = widgets::pill_width(ui, crate::tr!("ui-try-again"), None);
    let bare = failed(snap) && snap.span.is_none();
    let text_w = if bare && !grid.song_middle { plan.text_w.max(cx - try_w / 2.0 - CLEAR - plan.text_x) } else { plan.text_w };

    let art = Rect::from_center_size(pos2(plan.art_x, cy), Vec2::splat(grid.art_side));
    // The show's picture in the station's place: the station's own on its corner, ringed
    // in the bar's colour.
    if on_air_art(ui, art, snap, shows::heard(snap)) {
        let side = (art.width() * 0.36).round();
        let badge = Rect::from_min_size(art.max - vec2(side - 4.0, side - 4.0), vec2(side, side));
        widgets::fill_rounded(ui, badge.expand(2.0), art_radius(badge) + 2.0, shell::bar_fill(app.look(), 1.0));
        station_badge(ui, badge, snap);
    }
    let open = ui.interact(Rect::from_min_max(art.min, pos2(plan.text_x + text_need.min(text_w), art.bottom())), ui.scope_id().with("radio-open"), Sense::click());
    let open = widgets::named(open, crate::tr!("radio-title")).on_hover_cursor(egui::CursorIcon::PointingHand);
    if open.clicked() && app.page != Page::Radio {
        app.actions.push(Action::Go(Page::Radio));
    }
    widgets::text_at(ui, pos2(plan.text_x, cy - 19.0), &name, title_font, theme::text(), text_w);
    widgets::text_at(ui, pos2(plan.text_x, cy + 2.0), &byline, byline_font, theme::with_alpha(theme::text_dim(), chrome.bar_byline_alpha), text_w);

    // The transport: back 30 s, play or pause, and live; or, once the stream has failed
    // with nothing left to play, Try again in their place (the byline says why).
    let dot_floor = full.bottom() - 3.0;
    let is_behind = badge == Some(PlaybackBadge::Behind);
    if failed(snap) {
        let mut c = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_center_size(pos2(cx, if bare { cy } else { ty }), vec2(try_w, 38.0))));
        if pill(&mut c, crate::tr!("ui-try-again"), None, true).clicked() {
            toggle_pause(app, snap);
        }
    } else {
        let fit = (2.0 * (ty - full.top() - 2.0)).min(2.0 * (line_y - 8.0 - ty));
        let connecting = matches!(snap.live.health, Health::Connecting | Health::Reconnecting) && snap.span.is_none();
        if shell::play_button(app, ui, pos2(cx, ty), playing(snap), connecting, now, fit).clicked() {
            toggle_pause(app, snap);
        }
        if shell::transport_button(ui, &chrome, pos2(cx - inner, ty), icon::HISTORY, crate::tr!("radio-back-30"), false, 19.0, accent, dot_floor) {
            rewind_30(app, snap);
        }
        let live_at = pos2(cx + inner, ty);
        let mut live = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_center_size(live_at, Vec2::splat(40.0))));
        if !is_behind {
            live.multiply_opacity(0.4);
        }
        if shell::transport_button(&mut live, &chrome, live_at, icon::SKIP_FORWARD, crate::tr!("radio-go-live"), false, 19.0, accent, dot_floor) && is_behind {
            go_live(app);
        }
    }

    let line = Rect::from_min_max(pos2(plan.left, line_y - 2.0), pos2(plan.right, line_y + 2.0));
    if plan.held && let Some(held) = held {
        ui.painter().galley(pos2(line.left(), ty - held.size().y / 2.0), held, theme::text_dim());
    }
    if plan.state && let Some(state) = state {
        let right = pos2(line.right() - state.size().x, ty - state.size().y / 2.0);
        if badge == Some(PlaybackBadge::Live) {
            ui.painter().circle_filled(pos2(right.x - 9.0, ty), 3.5, accent);
        }
        ui.painter().galley(right, state, accent);
    }
    if !bare {
        rewind(app, ui, line, snap, accent, chrome.progress_track);
    }

    // The right, from the corner in.
    let mut rx = row.right();
    let stop_r = Rect::from_center_size(pos2(rx - 18.0, cy), Vec2::splat(34.0));
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(stop_r));
    c.multiply_opacity(chrome.icon_alpha.clamp(0.5, 1.0));
    if widgets::icon_button(&mut c, icon::X, 16.0, crate::tr!("radio-stop"), false).clicked() {
        stop(app);
    }
    rx -= BUTTON_STEP;
    // Devices, as on the song player: beside the volume, lit while the paired device is
    // there, its menu sending the station to it.
    if cfg!(target_os = "macos") {
        let online = handoff::devices_online(app);
        let mut c = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_center_size(pos2(rx - 18.0, cy), Vec2::splat(34.0))));
        c.multiply_opacity(chrome.icon_alpha.clamp(0.5, 1.0));
        let devices = widgets::icon_button(&mut c, icon::MONITOR_SPEAKER, 18.0, crate::tr!("handoff-devices"), online);
        if online {
            ui.painter().circle_filled(pos2(devices.rect.center().x, (devices.rect.bottom() + 2.0).min(dot_floor)), 2.0, accent);
        }
        handoff::devices_menu(app, &devices);
        rx -= BUTTON_STEP;
    }
    // Listen together, as on the song player.
    shell::jam_button(app, ui, pos2(plan.jam_x, cy), dot_floor);
    rx -= JAM;
    let vol = shell::volume_control(app, ui, full, rx, cy, plan.compact_vol);
    rx = vol.left() - GAP;
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(pos2(plan.right_start, cy - 20.0), pos2(rx, cy + 20.0))).layout(egui::Layout::right_to_left(egui::Align::Center)));
    c.spacing_mut().item_spacing.x = GAP;
    // "What's this song?", a switch: filled (or lit, folded to its icon) while it's on, with
    // a dot under it as the bar's other switches. What it's doing is in its tip.
    let on = snap.capturing;
    let asked = if plan.ask_icon {
        widgets::icon_button(&mut c, icon::MIC_VOCAL, 18.0, ask_label(on), on)
    } else {
        pill(&mut c, ask_label(on), Some(icon::MIC_VOCAL), on)
    };
    if on {
        listening_dot(&c, pos2(asked.rect.center().x, (asked.rect.bottom() + 2.0).min(dot_floor)), snap, accent);
    }
    if asked.on_hover_text(ask_tip(snap)).clicked() {
        set_capture(app, !on);
    }
}

/// From the transport's middle to the middle of its outer buttons.
fn transport_inner(chrome: &crate::preset::Chrome) -> f32 {
    50.0 * chrome.transport_gap.clamp(0.7, 1.5)
}

/// Where the bar's parts go in `full`, as the theme has it, from how wide its labels
/// measure: the held time, Live or how far behind, "What's this song?" as a pill, and the
/// station's name or the line under it, whichever is longer.
fn layout(chrome: &crate::preset::Chrome, full: Rect, held: f32, state: f32, ask: f32, text: f32) -> Plan {
    let grid = shell::bar_grid(chrome, full);
    let sizes = Sizes { transport_half: transport_inner(chrome) + 18.0, held, state, ask, text, art: grid.art_side };
    let want = (sizes.transport_half + LABEL_GAP + held.max(state)).max((full.width() * 0.14).clamp(150.0, 230.0));
    Plan::new(grid.row.x_range(), grid.song_middle, grid.transport.x, &sizes, want)
}

/// How wide the bar's parts are.
struct Sizes {
    /// From the transport's middle to the outside of its outer buttons.
    transport_half: f32,
    /// The widest the held time gets.
    held: f32,
    /// The widest Live or "behind" gets.
    state: f32,
    /// "What's this song?" as a pill.
    ask: f32,
    /// The station's name or the line under it, whichever is longer.
    text: f32,
    art: f32,
}

/// Where the bar's parts go across it. As the room runs out the volume folds into its
/// icon, then "What's this song?" into its own, then the held time goes, then the
/// station's name and the line under it are cut shorter, then the transport moves over
/// from the song player's place; Live or how far behind it stays.
#[derive(Clone, Copy, Debug)]
struct Plan {
    /// The transport's middle.
    cx: f32,
    /// The rewind's ends: the same either side of the transport while there's room.
    left: f32,
    right: f32,
    held: bool,
    state: bool,
    compact_vol: bool,
    ask_icon: bool,
    /// Where the right-hand controls start.
    right_start: f32,
    /// Listen together's middle, among them: after Stop and Devices.
    jam_x: f32,
    art_x: f32,
    text_x: f32,
    text_w: f32,
}

impl Plan {
    /// `span`: the bar inside its padding. `song_middle`: the theme puts the transport on
    /// the left and the song in the middle, at `transport_x` (the song player's). `want`:
    /// how far either side of the transport the rewind goes, room allowing.
    fn new(span: egui::Rangef, song_middle: bool, transport_x: f32, s: &Sizes, want: f32) -> Self {
        // The room the station's text keeps, from what it wants down to `TEXT_MIN`.
        let most = s.text.min(if song_middle { 260.0 } else { 110.0 });
        let rooms = std::iter::successors(Some(most), |&r| (r > TEXT_MIN).then(|| (r - 20.0).max(TEXT_MIN)));
        let stages = [(false, false), (true, false), (true, true)];
        let plans: Vec<Self> = rooms.flat_map(|room| stages.map(|(compact_vol, ask_icon)| Self::at(span, song_middle, transport_x, s, want, room, compact_vol, ask_icon, false))).collect();
        let full_text = &plans[..stages.len()];
        // Last, with everything folded and the name at its shortest, the transport gives way
        // from the song player's place, as far as Live needs.
        let give = || Self::at(span, song_middle, transport_x, s, want, most.min(TEXT_MIN), true, true, true);
        full_text.iter().find(|p| p.held && p.state).or_else(|| plans.iter().find(|p| p.state)).copied().unwrap_or_else(give)
    }

    /// `room`: the most the station's text keeps from the rewind. `give`: the transport may
    /// leave the song player's place to keep Live.
    #[allow(clippy::too_many_arguments)]
    fn at(span: egui::Rangef, song_middle: bool, transport_x: f32, s: &Sizes, want: f32, room: f32, compact_vol: bool, ask_icon: bool, give: bool) -> Self {
        let cluster = BUTTON_STEP + DEVICES + JAM + if compact_vol { 36.0 } else { 136.0 } + GAP + if ask_icon { 34.0 } else { s.ask };
        let right_start = span.max - cluster;
        let th = s.transport_half;
        let need_held = th + LABEL_GAP + s.held;
        let need_state = th + LABEL_GAP + s.state;
        let half_art = s.art / 2.0;
        let (cx, left, right, art_x) = if song_middle {
            // The station in the middle, as far right as the controls let it go to make room.
            let block = s.art + 14.0 + room;
            let art_max = right_start - CLEAR - block + half_art;
            let reach = art_max - half_art - CLEAR;
            // Where the song player's transport is, or right of it, as far as the held time
            // needs, while Live still fits on the other side.
            let cx = (span.min + need_held).min(reach - need_state).max(if give { transport_x.min(span.min + th) } else { transport_x });
            let centred = (span.min + span.max) / 2.0 - block / 2.0 + half_art;
            let art_x = centred.max(cx + want + CLEAR + half_art).min(art_max).max(cx + th + CLEAR + half_art);
            let right = cx + (art_x - half_art - CLEAR - cx).min(want).max(th);
            (cx, cx - (cx - span.min).min(want).max(th), right, art_x)
        } else {
            let art_x = span.min + 30.0;
            let text_x = art_x + half_art + 14.0;
            // The station's name keeps some room, the rewind the rest.
            let lo = text_x + room + CLEAR;
            let cx = if give { transport_x.min(right_start - CLEAR - need_state).max(lo + th) } else { transport_x };
            (cx, cx - (cx - lo).min(want).max(th), cx + (right_start - CLEAR - cx).min(want).max(th), art_x)
        };
        let text_x = art_x + half_art + 14.0;
        let text_w = if song_middle { right_start - CLEAR - text_x } else { left - 20.0 - text_x }.max(24.0);
        let jam_x = span.max - BUTTON_STEP - DEVICES - 18.0;
        Self { cx, left, right, held: cx - left >= need_held, state: right - cx >= need_state, compact_vol, ask_icon, right_start, jam_x, art_x, text_x, text_w }
    }
}

/// Over the rewind's ends: how much is held, and live or how far behind it. Neither while
/// nothing is held.
fn labels(ui: &Ui, snap: &Snapshot, behind: i64, badge: Option<PlaybackBadge>, accent: egui::Color32) -> (Option<Arc<egui::Galley>>, Option<Arc<egui::Galley>>) {
    let Some((from, live)) = snap.span else { return (None, None) };
    let held = crate::tr!("radio-held-short", length = length(live - from));
    let state = badge.map(|badge| {
        let (text, ink) = match badge {
            PlaybackBadge::Live => (crate::tr!("radio-live").to_owned(), accent),
            PlaybackBadge::Behind => (behind_label(snap, behind, None), theme::text_dim()),
        };
        widgets::galley(ui, &text, theme::semibold(12.0), ink, f32::INFINITY)
    });
    (Some(widgets::galley(ui, &held, theme::regular(12.0), theme::text_dim(), f32::INFINITY)), state)
}

/// The held buffer as a line to drag along: played up to where it's heard, the songs
/// captured in it as ticks, and the time under the pointer over it. Live's card has one too.
pub(super) fn rewind(app: &mut App, ui: &mut Ui, line: Rect, snap: &Snapshot, accent: egui::Color32, track: f32) {
    let p = ui.painter().clone();
    p.rect_filled(line, 2.0, theme::glass(track));
    let Some(shown) = drawn(app, ui, snap) else { return };
    let speed = shown.speed(line.width(), playing(snap));
    if speed > 0.0 {
        // Smooth however slowly it moves: half a point a frame at most.
        ui.ctx().request_repaint_after(Duration::from_secs_f32((0.5 / speed).clamp(1.0 / 60.0, 0.25)));
    }
    let (from, live) = (shown.from, shown.live);
    let hit = line.expand2(vec2(6.0, 7.0));
    let resp = ui.interact(hit, ui.scope_id().with("radio-rewind"), Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::PointingHand);
    resp.widget_info(|| egui::WidgetInfo::slider(true, snap.behind().as_secs_f64(), crate::tr!("radio-go-back")));
    let span = (live - from).max(1) as f32;
    let x_of = |ms: i64| line.left() + line.width() * shown.ratio(ms);
    let ms_at = |x: f32| from + (((x - line.left()) / line.width()).clamp(0.0, 1.0) * span) as i64;
    let pos = drag(app, &resp, ms_at).unwrap_or(shown.pos);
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

#[cfg(test)]
mod tests {
    use super::*;

    /// About what the default fonts measure.
    fn sizes() -> Sizes {
        Sizes { transport_half: 68.0, held: 96.0, state: 82.0, ask: 172.0, text: 128.0, art: 46.0 }
    }

    fn plan(width: f32, song_middle: bool) -> Plan {
        let span = egui::Rangef::new(16.0, width - 16.0);
        let s = sizes();
        let want = (s.transport_half + LABEL_GAP + s.held.max(s.state)).max((width * 0.14).clamp(150.0, 230.0));
        let transport_x = if song_middle { span.min + 130.0 } else { width / 2.0 };
        Plan::new(span, song_middle, transport_x, &s, want)
    }

    /// Nothing overlaps: the station's text, the rewind (with its labels) and the controls
    /// on the right each keep to their own room, and the station's name isn't cut.
    fn check(p: &Plan, width: f32, song_middle: bool) {
        let s = sizes();
        assert!(p.state, "{width} px: Live or how far behind it shows ({p:?})");
        assert!(p.text_w >= 70.0, "{width} px: the station's name has room ({p:?})");
        assert!(p.right <= p.right_start - CLEAR + 0.5, "{width} px: the rewind clears the right-hand controls ({p:?})");
        assert!(p.left >= 16.0 - 0.5);
        if song_middle {
            assert!(p.right <= p.art_x - s.art / 2.0 - CLEAR + 0.5, "{width} px: the rewind clears the station ({p:?})");
        } else {
            assert!(p.text_x + p.text_w <= p.left, "{width} px: the station's text clears the rewind ({p:?})");
        }
    }

    #[test]
    fn every_layout_keeps_live_and_the_station_at_the_narrowest() {
        for song_middle in [false, true] {
            for width in [760.0, 900.0, 1200.0, 1600.0] {
                check(&plan(width, song_middle), width, song_middle);
            }
        }
    }

    #[test]
    fn the_held_time_goes_before_live_and_the_ask_folds_first() {
        let narrow = plan(760.0, false);
        assert!(narrow.state && !narrow.held, "{narrow:?}");
        assert!(narrow.ask_icon && narrow.compact_vol);
        let wide = plan(1200.0, false);
        assert!(wide.state && wide.held && !wide.ask_icon, "{wide:?}");
        // With the station in the middle too.
        let wide = plan(1200.0, true);
        assert!(wide.state && wide.held && !wide.ask_icon, "{wide:?}");
    }

    /// The transport stays where the song player's is unless Live can't fit otherwise:
    /// switching between a song and a station doesn't move it on a wide enough bar.
    #[test]
    fn the_transport_keeps_the_song_players_place_while_there_is_room() {
        for song_middle in [false, true] {
            let width = 1200.0;
            let transport_x = if song_middle { 16.0 + 130.0 } else { width / 2.0 };
            let p = plan(width, song_middle);
            assert!((p.cx - transport_x).abs() < 0.5 || (song_middle && p.cx > transport_x), "{p:?}");
        }
        // At the narrowest it gives way, and only as far as Live needs.
        let narrow = plan(760.0, false);
        assert!(narrow.cx <= 380.0 && narrow.cx > 380.0 - BUTTON_STEP, "{narrow:?}");
    }

    /// In every theme, a line under the station's name too long to fit (an identified song's
    /// "Title · Artist" can be any length) is cut short before Live or how far behind it
    /// goes, down to the narrowest window, and nothing overlaps.
    #[test]
    fn the_longest_byline_leaves_live_in_every_theme() {
        let s = sizes();
        // Wider than any line is drawn: it's cut at the room it's given.
        let longest = 2_000.0;
        for theme in crate::preset::all() {
            let c = &theme.chrome;
            // Bold themes draw their labels wider.
            let k = if theme.app.all_bold { 1.15 } else { 1.0 };
            for window in [760.0, 900.0, 1200.0] {
                let w = match c.player_bar {
                    crate::preset::PlayerBar::Floating => (window - 2.0 * c.bar_margin[0]).min(c.bar_max_px.unwrap_or(f32::INFINITY)),
                    // On its own surface, inset from the window's sides.
                    _ if theme.app.page_card => window - 2.0 * shell::CARD_GAP,
                    _ => window,
                };
                let full = Rect::from_min_size(pos2(0.0, 0.0), vec2(w, c.bar_height));
                let p = layout(c, full, s.held * k, s.state * k, s.ask * k, longest);
                let grid = shell::bar_grid(c, full);
                let at = format!("{} at {window} px", theme.id);
                assert!(p.state, "{at}: Live or how far behind shows ({p:?})");
                assert!(p.text_w >= TEXT_MIN.min(70.0), "{at}: the station's name has room ({p:?})");
                assert!(p.right <= p.right_start - CLEAR + 0.5, "{at}: the rewind clears the right-hand controls ({p:?})");
                // Listen together among them, at the narrowest too: clear of the rewind (and
                // of "What's this song?" and the volume, which start further left).
                let jam_left = p.jam_x - 17.0;
                let vol_and_ask = (if p.compact_vol { 36.0 } else { 136.0 }) + GAP + if p.ask_icon { 34.0 } else { s.ask * k };
                assert!(jam_left >= p.right_start + vol_and_ask - 0.5 && p.jam_x + 17.0 <= grid.row.max.x - BUTTON_STEP - DEVICES + 3.0, "{at}: Listen together has its slot ({p:?})");
                if grid.song_middle {
                    assert!(p.right <= p.art_x - grid.art_side / 2.0 - CLEAR + 0.5, "{at}: the rewind clears the station ({p:?})");
                } else {
                    assert!(p.text_x + p.text_w <= p.left, "{at}: the station's text clears the rewind ({p:?})");
                }
            }
        }
    }
}
