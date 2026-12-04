//! On air: the station on and what it's playing come first, big, with a wide
//! rewind bar under them showing all three hours the buffer can hold. The song found by
//! "What's this song?" sits under that; songs heard and stations share the rest.

use egui::{Rect, Sense, Ui, pos2, vec2};

use super::*;

pub(super) fn page(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
    let accent = app.accent_color();
    ui.add_space(10.0);
    if snap.station.is_some() {
        hero(app, ui, snap, accent);
        ui.add_space(26.0);
        rewind(app, ui, snap, accent);
        ui.add_space(24.0);
        if let Some(status) = capture_status(snap) {
            dim(ui, &status, 13.0);
            ui.add_space(12.0);
        }
        result(app, ui, snap);
    } else {
        dim(ui, crate::tr!("radio-pick"), 14.0);
        ui.add_space(20.0);
    }
    let w = ui.available_width();
    if w < 820.0 {
        shows::schedule(app, ui, snap, accent);
        history(app, ui, snap);
        ui.add_space(20.0);
        stations(app, ui, snap, accent);
        return;
    }
    let gap = 40.0;
    let left = ((w - gap) * 0.6).floor();
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.vertical(|ui| {
            ui.set_width(left);
            history(app, ui, snap);
        });
        ui.add_space(gap);
        ui.vertical(|ui| {
            ui.set_width(w - left - gap);
            shows::schedule(app, ui, snap, accent);
            stations(app, ui, snap, accent);
        });
    });
}

fn history(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
    heading(ui, crate::tr!("radio-heard"));
    ui.add_space(8.0);
    capture_list(app, ui, snap, 0);
}

fn hero(app: &mut App, ui: &mut Ui, snap: &Snapshot, accent: egui::Color32) {
    let side: f32 = if ui.available_width() < 620.0 { 154.0 } else { 184.0 };
    // Failed, the station stays the title, with what went wrong under it.
    let down = stream_failed(snap);
    let show = shows::heard(snap).filter(|_| !down);
    let height = if show.is_some() { side.max(shows::HERO_MIN) } else { side };
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let art = Rect::from_min_size(rect.min, vec2(side, side));
    let name = station_name(snap);
    let pictured = on_air_art(ui, art, snap, show);
    let x = art.right() + 30.0;
    let tw = rect.right() - x - 50.0;
    let live = snap.live.health == Health::Live && is_live(app, snap);
    // Live, or rewound (how far is under the bar).
    let mut lx = x;
    if live {
        live_dot(ui, pos2(x + 4.0, rect.top() + 16.0), accent, playing(snap));
        let r = widgets::text_at(ui, pos2(x + 16.0, rect.top() + 6.0), crate::tr!("radio-live"), theme::semibold(14.5), accent, 80.0);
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
            station_badge(ui, Rect::from_min_size(pos2(lx, rect.top() + 3.0), vec2(24.0, 24.0)), snap);
            lx += 24.0 + 8.0;
        }
        widgets::text_at(ui, pos2(lx, rect.top() + 6.0), &name, theme::semibold(14.5), theme::text_dim(), tw);
    }
    widgets::text_at(ui, pos2(x, rect.top() + 30.0), title, theme::bold(38.0), theme::text(), tw);
    match show {
        Some(s) => shows::hero_lines(ui, x, rect.top() + 77.0, tw, snap, s),
        None => {
            widgets::text_at(ui, pos2(x, rect.top() + 77.0), if down { &on } else { about }, theme::regular(14.5), theme::text_dim(), tw);
        }
    }
    let mut row = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(pos2(x, rect.bottom() - 44.0), rect.max)).layout(egui::Layout::left_to_right(egui::Align::Center)));
    row.spacing_mut().item_spacing.x = 10.0;
    ask(app, &mut row, snap);
    let (label, glyph) = if failed(snap) { (crate::tr!("ui-try-again"), icon::PLAY) } else if snap.paused { (crate::tr!("ui-play"), icon::PLAY) } else { (crate::tr!("radio-pause"), icon::PAUSE) };
    if pill(&mut row, label, Some(glyph), false).clicked() {
        toggle_pause(app, snap);
    }
    if let Some(s) = show {
        follow::pill_for(app, &mut row, snap, s);
    }
    let mut corner = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(pos2(rect.right() - 40.0, rect.top()), pos2(rect.right(), rect.top() + 40.0))));
    if widgets::icon_button(&mut corner, icon::X, 16.0, crate::tr!("radio-stop"), false).clicked() {
        stop(app);
    }
}

/// The three hours the buffer can hold, as wide as the page: what's held, where playback is
/// in it, the songs captured in it, and live at the right.
fn rewind(app: &mut App, ui: &mut Ui, snap: &Snapshot, accent: egui::Color32) {
    let Some((from, live)) = snap.span else {
        nothing_held(ui, snap);
        return;
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 62.0), Sense::click_and_drag());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let Some(drawn) = drawn(app, ui, snap) else { return };
    let start = drawn.live - HOLDS_MS;
    let bar = Rect::from_min_max(pos2(rect.left(), rect.bottom() - 18.0), pos2(rect.right(), rect.bottom() - 8.0));
    // The steadied three hours (see `Shown::hours`): the playhead only goes forward on it as it plays.
    let x_of = |ms: i64| bar.left() + bar.width() * drawn.hours(ms);
    let ms_at = |x: f32| (start + (((x - bar.left()) / bar.width()).clamp(0.0, 1.0) * HOLDS_MS as f32) as i64).max(from);
    let dragging = drag(app, &resp, ms_at);
    let pos = dragging.unwrap_or(drawn.pos);
    let p = ui.painter();
    // Not held yet: dotted, so the bar reads as room still to fill.
    let held_x = x_of(drawn.from);
    let mut x = bar.left() + 2.0;
    while x < held_x - 6.0 {
        p.circle_filled(pos2(x, bar.center().y), 1.5, theme::glass(0.22));
        x += 9.0;
    }
    let held = Rect::from_min_max(pos2(held_x, bar.top()), bar.max);
    p.rect_filled(held, bar.height() / 2.0, theme::glass(0.16));
    let px = x_of(pos);
    p.rect_filled(Rect::from_min_max(held.min, pos2(px.max(held.left() + bar.height()), held.bottom())), bar.height() / 2.0, accent);
    // Songs captured, as marks above the bar.
    let hover = resp.hover_pos();
    let mut hovered = None;
    for entry in app.radio_ui.history.pins(snap) {
        let c = &entry.raw;
        let cx = x_of(c.heard_at_ms);
        let near = hover.is_some_and(|h| (h.x - cx).abs() < 6.0);
        p.circle_filled(pos2(cx, bar.top() - 9.0), if near { 4.0 } else { 3.0 }, if near { theme::text() } else { theme::text_dim() });
        if near {
            hovered = Some(c.clone());
        }
    }
    let ring = if resp.hovered() || resp.dragged() { 10.0 } else { 8.0 };
    p.circle_filled(pos2(px, bar.center().y), ring, theme::text());
    p.circle_filled(pos2(px, bar.center().y), ring - 3.0, accent);
    let top = bar.top() - 18.0;
    match hovered {
        Some(c) => {
            bubble(ui, pos2(x_of(c.heard_at_ms), top), &format!("{}  ·  {}", clock(c.heard_at_ms), c.title), theme::text(), theme::on_text());
        }
        None => {
            bubble(ui, pos2(px.clamp(rect.left() + 30.0, rect.right() - 30.0), top), &clock(pos), theme::glass(0.12), theme::text());
        }
    }
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        let held = crate::tr!("radio-held", time = clock(from), length = length(live - from));
        ui.label(RichText::new(held).font(theme::regular(12.5)).color(theme::text_dim()));
        if !stream_failed(snap) {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(crate::tr!("radio-live-at", time = clock(live))).font(theme::semibold(12.5)).color(theme::text_dim()));
            });
        }
    });
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if pill(ui, crate::tr!("radio-back-30"), Some(icon::HISTORY), false).clicked() {
            rewind_30(app, snap);
        }
        shows::start_pill(app, ui, snap, pos);
        let behind = behind_ms(snap, pos);
        let badge = playback_badge(snap, is_live(app, snap));
        if badge == Some(PlaybackBadge::Behind) && pill(ui, crate::tr!("radio-go-live"), Some(icon::SKIP_FORWARD), false).clicked() {
            go_live(app);
        }
        if badge == Some(PlaybackBadge::Behind) {
            ui.add_space(8.0);
            ui.label(RichText::new(behind_label(snap, behind, Some(pos))).font(theme::semibold(13.5)).color(theme::text()));
        }
    });
}

/// What "What's this song?" found (or that it's listening), with what to do with it.
fn result(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
    let found = result_capture(app, snap);
    if found.is_none() && !snap.asking {
        return;
    }
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 96.0), Sense::hover());
    widgets::fill_rounded(ui, rect, theme::card_radius().max(12.0), theme::glass(0.07));
    let cover = Rect::from_min_size(rect.min + vec2(16.0, 16.0), vec2(64.0, 64.0));
    let x = cover.right() + 18.0;
    let tw = rect.right() - x - 330.0;
    if snap.asking {
        ui.painter().rect_filled(cover, theme::thumb_radius(), theme::glass(0.06));
        widgets::icon_at(ui, cover.center(), icon::MIC_VOCAL, 22.0, theme::text_dim());
        widgets::text_at(ui, pos2(x, rect.center().y - 10.0), crate::tr!("radio-listening"), theme::semibold(16.0), theme::text(), tw);
        return;
    }
    let Some(entry) = found else { return };
    let c = &entry.raw;
    let track = &entry.track;
    match track {
        Some(t) => widgets::paint_cover(ui, cover, &t.thumbs, theme::thumb_radius(), 1.0),
        None => {
            ui.painter().rect_filled(cover, theme::thumb_radius(), theme::glass(0.06));
            widgets::icon_at(ui, cover.center(), icon::MUSIC, 22.0, theme::text_dim());
        }
    }
    widgets::text_at(ui, pos2(x, rect.top() + 16.0), &crate::tr!("radio-result", time = clock(c.heard_at_ms), station = c.station.as_str()), theme::regular(12.5), theme::text_dim(), tw);
    widgets::text_at(ui, pos2(x, rect.top() + 34.0), &c.title, theme::bold(20.0), theme::text(), tw);
    widgets::text_at(ui, pos2(x, rect.top() + 60.0), &c.artist, theme::regular(14.0), theme::text_dim(), tw);
    let mut row = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(pos2(rect.right() - 330.0, rect.top()), rect.max - vec2(16.0, 0.0))).layout(egui::Layout::right_to_left(egui::Align::Center)));
    row.spacing_mut().item_spacing.x = 4.0;
    let mut acts = Vec::new();
    match track {
        Some(t) => {
            if widgets::icon_button(&mut row, icon::LIST_PLUS, 17.0, crate::tr!("ui-add-playlist"), false).clicked() {
                acts.push(Act::AddTo(t.clone()));
            }
            if widgets::icon_button(&mut row, icon::HEART, 17.0, crate::tr!("radio-like"), app.liked.contains(&t.id)).clicked() {
                acts.push(Act::Like(t.clone(), super::super::ratings::rating_epoch(ui)));
            }
            row.add_space(4.0);
            if pill(&mut row, crate::tr!("radio-play-song"), Some(icon::PLAY), false).clicked() {
                acts.push(Act::play(t));
            }
        }
        None => {
            if pill(&mut row, crate::tr!("radio-search-song"), Some(icon::SEARCH), false).clicked() {
                acts.push(Act::Search(format!("{} {}", c.title, c.artist)));
            }
        }
    }
    let back = go_back_point(c.heard_at_ms);
    if has_capture_point(snap, c, back) && pill(&mut row, crate::tr!("radio-go-back"), Some(icon::HISTORY), false).clicked() {
        acts.push(Act::GoBack(back));
    }
    for a in acts {
        apply(app, a);
    }
    ui.add_space(30.0);
}

/// Stations: the presets and the user's own, then finding more.
fn stations(app: &mut App, ui: &mut Ui, snap: &Snapshot, accent: egui::Color32) {
    heading(ui, crate::tr!("radio-your-stations"));
    ui.add_space(8.0);
    let on_url = snap.station.as_ref().map(|s| s.url.clone());
    let mut pick = None;
    let mut remove = None;
    for s in all_stations(app) {
        let on = on_url.as_deref() == Some(&s.url);
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 52.0), Sense::click());
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
        if h > 0.0 || on {
            ui.painter().rect_filled(rect, 10.0, theme::glass(if on { 0.06 } else { 0.0 } + 0.05 * h));
        }
        station_art(ui, Rect::from_min_size(rect.min + vec2(6.0, 6.0), vec2(40.0, 40.0)), &s.name, Art::of(&s, on));
        let tw = rect.width() - 100.0;
        widgets::text_at(ui, pos2(rect.left() + 58.0, rect.top() + 8.0), &s.name, theme::semibold(14.0), theme::text(), tw);
        let line = shows::on_now(app, &s.url).unwrap_or_else(|| s.about.clone());
        widgets::text_at(ui, pos2(rect.left() + 58.0, rect.top() + 28.0), &line, theme::regular(12.0), theme::text_dim(), tw);
        if on {
            widgets::equalizer(ui, Rect::from_center_size(pos2(rect.right() - 44.0, rect.center().y), vec2(14.0, 14.0)), ui.input(|i| i.time), playing(snap), accent);
        }
        if s.added && resp.hovered() {
            let r = Rect::from_center_size(pos2(rect.right() - 22.0, rect.center().y), vec2(22.0, 22.0));
            widgets::icon_at(ui, r.center(), icon::X, 13.0, theme::text_dim());
            if ui.input(|i| i.pointer.primary_clicked()) && ui.input(|i| i.pointer.interact_pos()).is_some_and(|p| r.contains(p)) {
                remove = Some(s.url.clone());
                continue;
            }
        }
        if resp.clicked() {
            pick = Some(s);
        }
    }
    if let Some(url) = remove {
        remove_station(app, &url);
    } else if let Some(s) = pick {
        pick_station(app, snap, s);
    }
    ui.add_space(18.0);
    heading(ui, crate::tr!("radio-find"));
    ui.add_space(8.0);
    let w = ui.available_width() - 110.0;
    search_field(app, ui, w);
    ui.add_space(6.0);
    search_results(app, ui);
    ui.add_space(10.0);
    if app.radio_ui.finding {
        stream_fields(app, ui);
    } else if pill(ui, crate::tr!("radio-add-stream"), Some(icon::LINK), false).clicked() {
        app.radio_ui.finding = true;
    }
}
