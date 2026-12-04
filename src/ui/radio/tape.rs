//! Tape: the three hours the buffer holds are the page. Songs captured are
//! pinned on it by their covers at the moment they aired, a press on one goes back to it,
//! and "What's this song?" pins its answer where playback is. Stations are a row of chips.

use egui::{Rect, Sense, Ui, pos2, vec2};

use super::*;

pub(super) fn page(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
    let accent = app.accent_color();
    ui.add_space(6.0);
    station_chips(app, ui, snap);
    if app.radio_ui.finding {
        ui.add_space(12.0);
        super::super::pages::settings_card(ui, |ui| {
            ui.add_space(12.0);
            ui.horizontal_top(|ui| {
                let w = ui.available_width();
                ui.vertical(|ui| {
                    ui.set_width(w * 0.58);
                    search_field(app, ui, w * 0.58 - 112.0);
                    ui.add_space(6.0);
                    search_results(app, ui);
                });
                ui.add_space(w * 0.06);
                ui.vertical(|ui| {
                    ui.set_width(w * 0.36);
                    ui.label(RichText::new(crate::tr!("radio-add-url")).font(theme::semibold(13.5)).color(theme::text()));
                    ui.add_space(6.0);
                    stream_fields(app, ui);
                });
            });
            ui.add_space(12.0);
        });
    }
    ui.add_space(22.0);
    if snap.station.is_none() {
        dim(ui, crate::tr!("radio-pick"), 14.0);
    } else {
        header(app, ui, snap);
        ui.add_space(10.0);
        if let Some(status) = capture_status(snap) {
            dim(ui, &status, 13.0);
            ui.add_space(8.0);
        }
        tape(app, ui, snap, accent);
    }
    if !app.radio_ui.history.rows.is_empty() {
        ui.add_space(30.0);
        heading(ui, crate::tr!("radio-heard"));
        ui.add_space(6.0);
        capture_list(app, ui, snap, 0);
    }
}

/// A station's chip: its logo (or its tile, where it has none) before its name, the one
/// on filled like a selected chip.
fn logo_chip(ui: &mut Ui, station: &Station, on: bool) -> egui::Response {
    const LOGO: f32 = 20.0;
    const PAD: f32 = 7.0;
    let chips = &crate::preset::active().app.chip_look;
    let weight = if on { chips.selected_weight.unwrap_or(chips.weight) } else { chips.weight };
    let text = widgets::galley(ui, &station.name, theme::weighted(weight, 13.5), Color32::PLACEHOLDER, f32::INFINITY);
    let (rect, resp) = ui.allocate_exact_size(vec2(PAD + LOGO + PAD + text.size().x + 14.0, chips.height), Sense::click());
    let resp = widgets::named(resp, &station.name).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
    let s = theme::anim_bool(ui.ctx(), resp.id.with("s"), on, 0.2);
    let look = crate::preset::active();
    let radius = look.app.chip_radius.unwrap_or((look.chrome.radius * 0.55).clamp(4.0, 17.0));
    let off = theme::glass(chips.fill.unwrap_or(0.09) + chips.hover.unwrap_or(0.06) * h);
    ui.painter().rect_filled(rect, radius, theme::lerp_color(off, theme::text(), s));
    widgets::focus_ring(ui, &resp, rect, radius);
    let logo = Rect::from_min_size(pos2(rect.left() + PAD, rect.center().y - LOGO / 2.0), vec2(LOGO, LOGO));
    station_art(ui, logo, &station.name, Art::of(station, on));
    let fg = theme::lerp_color(theme::text(), theme::on_text(), s);
    ui.painter().galley(pos2(logo.right() + PAD, rect.center().y - text.size().y / 2.0), text, fg);
    resp
}

fn station_chips(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
    let on_url = snap.station.as_ref().map(|s| s.url.clone());
    let mut pick = None;
    let mut remove = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        for s in all_stations(app) {
            let on = on_url.as_deref() == Some(&s.url);
            // Its logo before its name, or its tile where it has none.
            let response = logo_chip(ui, &s, on);
            if s.added {
                widgets::right_click_menu(&response).show(|ui| {
                    widgets::menu_body(ui, 180.0);
                    if widgets::menu_action(ui, Some(icon::X), crate::tr!("radio-remove")) {
                        remove = Some(s.url.clone());
                    }
                });
            }
            if response.clicked() {
                pick = Some(s);
            }
        }
        ui.add_space(4.0);
        let open = app.radio_ui.finding;
        if pill(ui, crate::tr!("radio-find"), Some(if open { icon::X } else { icon::SEARCH }), false).clicked() {
            app.radio_ui.finding = !open;
        }
    });
    if let Some(url) = remove {
        remove_station(app, &url);
    } else if let Some(s) = pick {
        pick_station(app, snap, s);
    }
}

fn header(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 64.0), Sense::hover());
    let art = Rect::from_min_size(rect.min, vec2(64.0, 64.0));
    let name = station_name(snap);
    on_air_art(ui, art, snap, shows::heard(snap));
    let x = art.right() + 18.0;
    let compact = rect.width() < 655.0;
    let tw = rect.right() - x - if compact { 0.0 } else { 450.0 };
    widgets::text_at(ui, pos2(x, rect.top() + 6.0), &name, theme::bold(26.0), theme::text(), tw);
    widgets::text_at(ui, pos2(x, rect.top() + 40.0), &on_air(snap), theme::regular(14.5), theme::text_dim(), tw);
    let mut row = if compact {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::hover());
        ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::left_to_right(egui::Align::Center)))
    } else {
        ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(pos2(rect.right() - 450.0, rect.top()), rect.max)).layout(egui::Layout::right_to_left(egui::Align::Center)))
    };
    row.spacing_mut().item_spacing.x = 8.0;
    ask(app, &mut row, snap);
    let (label, glyph) = if failed(snap) { (crate::tr!("ui-try-again"), icon::PLAY) } else if snap.paused { (crate::tr!("ui-play"), icon::PLAY) } else { (crate::tr!("radio-pause"), icon::PAUSE) };
    if pill(&mut row, label, Some(glyph), false).clicked() {
        toggle_pause(app, snap);
    }
    if widgets::icon_button(&mut row, icon::X, 16.0, crate::tr!("radio-stop"), false).clicked() {
        stop(app);
    }
}

fn pin_card(cover: Rect, inner: Rect) -> Rect {
    let w = inner.width().clamp(0.0, 250.0);
    let left = (cover.center().x - w / 2.0).clamp(inner.left(), inner.right() - w);
    Rect::from_min_size(pos2(left, cover.top() - 62.0), vec2(w, 52.0))
}

fn over_pin_card(pointer: egui::Pos2, cover: Rect, card: Rect) -> bool {
    // Bridge the gap without swallowing adjacent covers beside this pin.
    card.contains(pointer) || cover.expand(4.0).contains(pointer)
        || ((card.bottom()..=cover.top()).contains(&pointer.y) && cover.union(card).x_range().contains(pointer.x))
}

/// The tape: three hours to live, what's held of them, the songs on it and where playback is.
fn tape(app: &mut App, ui: &mut Ui, snap: &Snapshot, accent: egui::Color32) {
    let Some((from, live)) = snap.span else {
        nothing_held(ui, snap);
        return;
    };
    let Some(drawn) = drawn(app, ui, snap) else { return };
    let start = drawn.live - HOLDS_MS;
    // The station's shows get a lane of their own under the clock.
    let show_lane = if shows::on_tape(snap, start, drawn.live) { 34.0 } else { 0.0 };
    let (panel, _) = ui.allocate_exact_size(vec2(ui.available_width(), 300.0 + show_lane), Sense::hover());
    widgets::fill_rounded(ui, panel, theme::card_radius().max(14.0), theme::glass_panel(0.04));
    let inner = panel.shrink2(vec2(24.0, 18.0));
    // Lanes, top to bottom: pins, the band, the clock, the shows.
    let pins = Rect::from_min_max(inner.min, pos2(inner.right(), inner.top() + 150.0));
    let band = Rect::from_min_max(pos2(inner.left(), pins.bottom() + 8.0), pos2(inner.right(), pins.bottom() + 72.0));
    let axis = Rect::from_min_max(pos2(inner.left(), band.bottom() + 8.0), pos2(inner.right(), inner.bottom() - show_lane));
    let lane = Rect::from_min_max(pos2(inner.left(), axis.bottom() + 4.0), inner.max);
    // The tape's one mapping from a moment to x (`Shown::hours`): three hours back from the
    // steadied live end, so the pins, the playhead, the clock and anything else laid along
    // the tape (the shows' blocks) move together, and the playhead only goes forward as it
    // plays. The raw span (`from`, `live`) only bounds where a drag may seek.
    let x_of = |ms: i64| band.left() + band.width() * drawn.hours(ms);
    let ms_at = |x: f32| (start + (((x - band.left()) / band.width()).clamp(0.0, 1.0) * HOLDS_MS as f32) as i64).max(from);
    let resp = ui.interact(band.union(axis), ui.scope_id().with("radio-tape"), Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
    let pos = drag(app, &resp, ms_at).unwrap_or(drawn.pos);
    let p = ui.painter();
    let held_x = x_of(drawn.from);
    // Not held yet: hatched, with a word on it where there's room.
    if held_x > band.left() + 4.0 {
        let gone = Rect::from_min_max(band.min, pos2(held_x - 4.0, band.bottom()));
        let clip = p.with_clip_rect(gone);
        let mut x = gone.left() - band.height();
        while x < gone.right() {
            clip.line_segment([pos2(x, band.bottom()), pos2(x + band.height(), band.top())], egui::Stroke::new(1.0, theme::glass_panel(0.08)));
            x += 10.0;
        }
        if gone.width() > 150.0 {
            let g = widgets::galley(ui, crate::tr!("radio-not-held"), theme::regular(12.5), theme::text_dim(), f32::INFINITY);
            let r = Rect::from_center_size(gone.center(), g.size() + vec2(16.0, 8.0));
            p.rect_filled(r, r.height() / 2.0, theme::menu_fill_solid());
            p.galley(r.center() - g.size() / 2.0, g, theme::text_dim());
        }
    }
    let held = Rect::from_min_max(pos2(held_x, band.top()), band.max);
    p.rect_filled(held, 10.0, theme::glass(0.10));
    let px = x_of(pos);
    // From playback to live: what there is to catch up on.
    if band.right() - px > 2.0 {
        p.rect_filled(Rect::from_min_max(pos2(px, band.top()), band.max), egui::CornerRadius { nw: 0, sw: 0, ne: 10, se: 10 }, theme::with_alpha(accent, 0.22));
    }
    // The clock: a tick every quarter hour, a time every half.
    let quarter = 15 * 60_000;
    let mut t = (start / quarter + 1) * quarter;
    while t < drawn.live {
        let x = x_of(t);
        let local = chrono::DateTime::from_timestamp_millis(t).map(|d| d.with_timezone(&chrono::Local));
        let half = local.is_some_and(|d| chrono::Timelike::minute(&d) % 30 == 0);
        p.line_segment([pos2(x, axis.top()), pos2(x, axis.top() + if half { 8.0 } else { 4.0 })], egui::Stroke::new(1.0, theme::glass(if half { 0.35 } else { 0.2 })));
        if half && x < axis.right() - 70.0 {
            let g = widgets::galley(ui, &clock(t), theme::regular(12.0), theme::text_dim(), f32::INFINITY);
            p.galley(pos2(x - g.size().x / 2.0, axis.top() + 12.0), g, theme::text_dim());
        }
        t += quarter;
    }
    // Live, at the right end, until the stream gives up.
    if !stream_failed(snap) {
        live_dot(ui, pos2(band.right() - 6.0, axis.top() + 6.0), accent, playing(snap) && is_live(app, snap));
        let g = widgets::galley(ui, crate::tr!("radio-live"), theme::semibold(12.0), accent, f32::INFINITY);
        p.galley(pos2(band.right() - g.size().x, axis.top() + 16.0), g, accent);
    }

    let mut acts = Vec::new();
    if show_lane > 0.0
        && let Some(at) = shows::tape_lane(ui, lane, band, snap, (start, drawn.live, from, pos), x_of)
    {
        acts.push(Act::GoBack(at));
    }

    // Pins: each song's cover on a stem down to the band, staggered where they'd touch.
    let size = 46.0;
    let hover = ui.input(|i| i.pointer.hover_pos());
    let result = snap.identified.as_deref();
    let mut lanes: [f32; 2] = [f32::MIN, f32::MIN];
    let mut tip = None;
    let mut held_tip = None;
    let hover_id = ui.scope_id().with("tape-hover-pin");
    let last_hover = ui.ctx().data(|d| d.get_temp::<String>(hover_id));
    let mut shown = app.radio_ui.history.pins(snap).peekable();
    if shown.peek().is_none() {
        let g = widgets::galley(ui, crate::tr!("radio-tape-empty"), theme::regular(14.0), theme::text_dim(), pins.width());
        p.galley(pins.center() - g.size() / 2.0, g, theme::text_dim());
    }
    for entry in shown {
        let c = &entry.raw;
        let x = x_of(c.heard_at_ms);
        let lane = if x - lanes[0] > size + 8.0 { 0 } else { 1 };
        lanes[lane] = x;
        let top = pins.bottom() - size - 18.0 - lane as f32 * (size + 26.0);
        let cover = Rect::from_min_size(pos2(x - size / 2.0, top), vec2(size, size));
        let card = pin_card(cover, inner);
        let is_result = result == Some(c.id.as_str());
        let retained = last_hover.as_deref() == Some(&c.id) || (last_hover.is_none() && is_result);
        let over_cover = hover.is_some_and(|p| cover.expand(4.0).contains(p));
        let over_card = retained && hover.is_some_and(|p| over_pin_card(p, cover, card));
        let near = over_cover || over_card;
        p.line_segment([pos2(x, cover.bottom()), pos2(x, band.top() + 6.0)], egui::Stroke::new(1.5, if near || is_result { theme::text() } else { theme::glass(0.3) }));
        p.circle_filled(pos2(x, band.top() + 6.0), 3.0, if near || is_result { theme::text() } else { theme::glass(0.5) });
        match &entry.track {
            Some(t) => widgets::paint_cover(ui, cover, &t.thumbs, theme::thumb_radius(), 1.0),
            None => {
                p.rect_filled(cover, theme::thumb_radius(), theme::menu_fill_solid());
                widgets::icon_at(ui, cover.center(), icon::MUSIC, 18.0, theme::text_dim());
            }
        }
        if near || is_result {
            p.rect_stroke(cover.expand(2.0), theme::thumb_radius() + 2.0, egui::Stroke::new(2.0, theme::text()), egui::StrokeKind::Outside);
        }
        let r = ui.interact(cover, ui.scope_id().with(("pin", &c.id)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        if r.clicked() {
            let back = go_back_point(c.heard_at_ms);
            if snap.holds(back) {
                acts.push(Act::GoBack(back));
            }
        }
        // The open card owns its gap and controls, even if they overlap another pin.
        if over_card {
            held_tip = Some((card, entry));
        } else if over_cover || (is_result && tip.is_none()) {
            tip = Some((card, entry, over_cover));
        }
    }
    let tip = held_tip.map(|(card, c)| (card, c, true)).or(tip);
    ui.ctx().data_mut(|d| {
        if let Some((_, entry, true)) = tip {
            if last_hover.as_deref() != Some(entry.raw.id.as_str()) {
                d.insert_temp(hover_id, entry.raw.id.clone());
            }
        } else if last_hover.is_some() {
            d.remove::<String>(hover_id);
        }
    });
    // Playback: a line through everything, its time on top.
    p.line_segment([pos2(px, band.top() - 4.0), pos2(px, band.bottom() + 4.0)], egui::Stroke::new(2.0, theme::text()));
    let label = if snap.asking { crate::tr!("radio-listening").to_owned() } else { clock(pos) };
    bubble(ui, pos2(px.clamp(inner.left() + 40.0, inner.right() - 40.0), band.center().y + 13.0), &label, theme::text(), theme::on_text());
    // The song hovered (or just found), named beside its pin, to play or keep.
    if let Some((card, entry, _)) = tip {
        let c = &entry.raw;
        let w = card.width();
        p.rect_filled(card, 10.0, theme::menu_fill_solid());
        widgets::text_at(ui, pos2(card.left() + 14.0, card.top() + 8.0), &c.title, theme::semibold(13.5), theme::text(), w - 64.0);
        widgets::text_at(ui, pos2(card.left() + 14.0, card.top() + 28.0), &format!("{}  ·  {}", c.artist, clock(c.heard_at_ms)), theme::regular(12.0), theme::text_dim(), w - 64.0);
        let mut b = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(pos2(card.right() - 48.0, card.top()), card.max)).layout(egui::Layout::right_to_left(egui::Align::Center)));
        match &entry.track {
            Some(t) => {
                if widgets::icon_button(&mut b, icon::PLAY, 16.0, crate::tr!("radio-play-song"), false).clicked() {
                    acts.push(Act::play(t));
                }
            }
            None => {
                if widgets::icon_button(&mut b, icon::SEARCH, 16.0, crate::tr!("radio-search-song"), false).clicked() {
                    acts.push(Act::Search(format!("{} {}", c.title, c.artist)));
                }
            }
        }
    }
    for a in acts {
        apply(app, a);
    }

    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if pill(ui, crate::tr!("radio-back-30"), Some(icon::HISTORY), false).clicked() {
            rewind_30(app, snap);
        }
        shows::start_pill(app, ui, snap, pos);
        let behind = live - pos;
        let badge = playback_badge(snap, is_live(app, snap));
        if badge == Some(PlaybackBadge::Behind) && pill(ui, crate::tr!("radio-go-live"), Some(icon::SKIP_FORWARD), false).clicked() {
            go_live(app);
        }
        if let Some(badge) = badge {
            ui.add_space(8.0);
            let (text, ink) = match badge {
                PlaybackBadge::Live => (crate::tr!("radio-live").to_owned(), accent),
                PlaybackBadge::Behind => (behind_label(snap, behind, Some(pos)), theme::text()),
            };
            ui.label(RichText::new(text).font(theme::semibold(13.5)).color(ink));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let held = crate::tr!("radio-held", time = clock(from), length = length(live - from));
            ui.label(RichText::new(held).font(theme::regular(12.5)).color(theme::text_dim()));
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_card_hover_includes_the_walk_to_play() {
        let inner = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 300.0));
        for x in [inner.left(), inner.center().x, inner.right()] {
            let cover = Rect::from_center_size(pos2(x, 130.0), vec2(46.0, 46.0));
            let card = pin_card(cover, inner);
            let play = card.right_center() - vec2(24.0, 0.0);
            assert!(over_pin_card(cover.center(), cover, card));
            assert!(over_pin_card(card.center_bottom().lerp(cover.center_top(), 0.5), cover, card));
            assert!(over_pin_card(play, cover, card));
            assert!(!over_pin_card(pos2(play.x, card.top() - 1.0), cover, card));
            let neighbor = cover.center() + vec2(if x == inner.right() { -54.0 } else { 54.0 }, 0.0);
            assert!(!over_pin_card(neighbor, cover, card));
        }
    }
}
