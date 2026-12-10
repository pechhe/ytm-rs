//! The tape: the three hours the buffer holds, drawn straight on the page under the
//! station on. Songs captured are pinned on it by their covers at the moment they aired,
//! a press on one goes back to it, and "What's this song?" pins its answer where playback
//! is. The station's shows run along under it.

use egui::{Rect, Sense, Ui, pos2, vec2};

use super::*;

/// A pin's cover.
const PIN: f32 = 46.0;
/// From a pin's cover down to the band.
const STEM: f32 = 18.0;
/// From one lane of pins up to the next.
const LANE: f32 = PIN + 26.0;
/// Above the top lane, clear of what's over the tape.
const HEADROOM: f32 = 8.0;
/// The line naming a pin, over the lanes.
const CARD: f32 = 32.0;
/// The most room a title, or the artist and time after it, gets in that line.
const CARD_TEXT: f32 = 190.0;
/// The band itself, and the clock under it.
const BAND: f32 = 64.0;
const AXIS: f32 = 30.0;

/// How many lanes of pins there are, from each pin's place along the tape, oldest first:
/// a pin too near the one before it in the lower lane goes in the upper.
fn lanes_used(xs: impl Iterator<Item = f32>) -> usize {
    let mut last = [f32::MIN; 2];
    xs.map(|x| lane_of(x, &mut last) + 1).max().unwrap_or(0)
}

/// The lane for a pin at `x`: the lower (0) unless the last pin there would touch it.
fn lane_of(x: f32, last: &mut [f32; 2]) -> usize {
    let lane = if x - last[0] > PIN + 8.0 { 0 } else { 1 };
    last[lane] = x;
    lane
}

/// The room over the band for `lanes` of pins, with the line naming a pin over them.
fn pins_height(lanes: usize) -> f32 {
    if lanes == 0 { 0.0 } else { CARD + HEADROOM + PIN + (lanes - 1) as f32 * LANE + STEM + 8.0 }
}

/// A pin's cover: over its moment, kept inside the tape at either end.
fn pin_cover(x: f32, lane: usize, tape: egui::Rangef, band_top: f32) -> Rect {
    let cx = x.clamp(tape.min + PIN / 2.0, (tape.max - PIN / 2.0).max(tape.min + PIN / 2.0));
    let top = band_top - 8.0 - STEM - PIN - lane as f32 * LANE;
    Rect::from_min_size(pos2(cx - PIN / 2.0, top), vec2(PIN, PIN))
}

/// The line naming a pin: `width` wide along the tape's `top`, over its cover.
fn pin_card(cover: Rect, tape: egui::Rangef, top: f32, width: f32) -> Rect {
    let w = width.min(tape.span());
    let left = (cover.center().x - w / 2.0).clamp(tape.min, tape.max - w);
    Rect::from_min_size(pos2(left, top), vec2(w, CARD))
}

/// Whether the pointer is on a pin, its card, or the way straight up from one to the other:
/// no wider than the cover, so the pins beside it can still be reached.
fn over_pin_card(pointer: egui::Pos2, cover: Rect, card: Rect) -> bool {
    card.contains(pointer) || cover.expand(4.0).contains(pointer)
        || ((card.bottom()..=cover.top()).contains(&pointer.y) && cover.expand(4.0).x_range().contains(pointer.x))
}

/// The way up from a pin's cover (`top` of it) to the line naming it (`bottom` of that), at
/// `x`, as the pieces left once it stops short of every other cover it would cross.
fn way_up(x: f32, bottom: f32, top: f32, covers: &[Rect]) -> Vec<egui::Rangef> {
    let mut crossed: Vec<egui::Rangef> = covers
        .iter()
        .map(|c| c.expand(3.0))
        .filter(|c| c.x_range().contains(x) && c.top() < top && c.bottom() > bottom)
        .map(|c| c.y_range())
        .collect();
    crossed.sort_by(|a, b| a.min.total_cmp(&b.min));
    let mut pieces = Vec::new();
    let mut from = bottom;
    for c in crossed {
        if c.min > from {
            pieces.push(egui::Rangef::new(from, c.min));
        }
        from = from.max(c.max);
    }
    if top > from {
        pieces.push(egui::Rangef::new(from, top));
    }
    pieces
}

/// How wide the line naming `c` is: its title, its artist and when it aired, and a button.
fn card_width(ui: &Ui, c: &RadioCapture) -> f32 {
    let title = widgets::galley(ui, &c.title, theme::semibold(13.5), Color32::PLACEHOLDER, CARD_TEXT).size().x;
    let meta = widgets::galley(ui, &card_meta(c), theme::regular(12.5), Color32::PLACEHOLDER, CARD_TEXT).size().x;
    14.0 + title + 10.0 + meta + 44.0
}

fn card_meta(c: &RadioCapture) -> String {
    format!("{}  ·  {}", c.artist, clock(c.heard_at_ms))
}

/// The tape: three hours to live, what's held of them, the songs on it and where playback is.
pub(super) fn tape(app: &mut App, ui: &mut Ui, snap: &Snapshot, accent: egui::Color32) {
    let Some((from, live)) = snap.span else {
        nothing_held(ui, snap);
        return;
    };
    let Some(drawn) = drawn(app, ui, snap) else { return };
    let start = drawn.live - HOLDS_MS;
    let width = ui.available_width();
    // Room over the band only for the pins there are, opening as the first one lands.
    let lanes = lanes_used(app.radio_ui.history.pins(snap).map(|c| width * drawn.hours(c.raw.heard_at_ms)));
    let pins_h = theme::anim(ui.ctx(), "radio-tape-pins", pins_height(lanes), 0.2);
    // The station's shows get a lane of their own under the clock.
    let show_lane = if shows::on_tape(snap, start, drawn.live) { 34.0 } else { 0.0 };
    let (inner, _) = ui.allocate_exact_size(vec2(width, pins_h + BAND + 8.0 + AXIS + show_lane), Sense::hover());
    // Lanes, top to bottom: pins, the band, the clock, the shows.
    let band = Rect::from_min_max(pos2(inner.left(), inner.top() + pins_h), pos2(inner.right(), inner.top() + pins_h + BAND));
    let axis = Rect::from_min_max(pos2(inner.left(), band.bottom() + 8.0), pos2(inner.right(), band.bottom() + 8.0 + AXIS));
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
            p.galley(pos2((x - g.size().x / 2.0).max(axis.left()), axis.top() + 12.0), g, theme::text_dim());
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
    // One whose lane is still opening waits for its room.
    let hover = ui.input(|i| i.pointer.hover_pos());
    let result = snap.identified.as_deref();
    let mut last = [f32::MIN; 2];
    let mut tip = None;
    let mut held_tip = None;
    let mut covers = Vec::new();
    let hover_id = ui.scope_id().with("tape-hover-pin");
    let last_hover = ui.ctx().data(|d| d.get_temp::<String>(hover_id));
    for entry in app.radio_ui.history.pins(snap) {
        let c = &entry.raw;
        let x = x_of(c.heard_at_ms);
        let cover = pin_cover(x, lane_of(x - band.left(), &mut last), band.x_range(), band.top());
        if cover.top() < inner.top() + CARD {
            continue;
        }
        covers.push(cover);
        let is_result = result == Some(c.id.as_str());
        let retained = last_hover.as_deref() == Some(&c.id) || (last_hover.is_none() && is_result);
        let over_cover = hover.is_some_and(|p| cover.expand(4.0).contains(p));
        // Only the pins that could have a card are measured for one.
        let card = (retained || over_cover || is_result).then(|| pin_card(cover, band.x_range(), inner.top(), card_width(ui, c)));
        let over_card = retained && card.zip(hover).is_some_and(|(card, p)| over_pin_card(p, cover, card));
        let near = over_cover || over_card;
        let sx = x.clamp(cover.left() + 4.0, cover.right() - 4.0);
        p.line_segment([pos2(sx, cover.bottom()), pos2(sx, band.top() + 6.0)], egui::Stroke::new(1.5, if near || is_result { theme::text() } else { theme::glass(0.3) }));
        p.circle_filled(pos2(sx, band.top() + 6.0), 3.0, if near || is_result { theme::text() } else { theme::glass(0.5) });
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
        // The open card owns its way up and its button, even where they cross another pin.
        let Some(card) = card else { continue };
        if over_card {
            held_tip = Some((card, cover, entry));
        } else if over_cover || (is_result && tip.is_none()) {
            tip = Some((card, cover, entry, over_cover));
        }
    }
    let tip = held_tip.map(|(card, cover, c)| (card, cover, c, true)).or(tip);
    ui.ctx().data_mut(|d| {
        if let Some((_, _, entry, true)) = tip {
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
    // The song hovered (or just found), named in a line over its pin, to play or look for.
    if let Some((card, cover, entry, _)) = tip {
        let c = &entry.raw;
        if cover.top() - card.bottom() > HEADROOM + 1.0 {
            // Around, not over, the cover of a pin staggered above this one.
            let others: Vec<Rect> = covers.iter().copied().filter(|o| *o != cover).collect();
            for piece in way_up(cover.center().x, card.bottom(), cover.top() - 2.0, &others) {
                p.line_segment([pos2(cover.center().x, piece.min), pos2(cover.center().x, piece.max)], egui::Stroke::new(1.5, theme::text()));
            }
        }
        p.rect_filled(card, card.height() / 2.0, theme::menu_fill_solid());
        let room = card.width() - 14.0 - 44.0;
        let title = widgets::text_at(ui, pos2(card.left() + 14.0, card.center().y - 9.0), &c.title, theme::semibold(13.5), theme::text(), room.min(CARD_TEXT));
        widgets::text_at(ui, pos2(title.right() + 10.0, card.center().y - 8.0), &card_meta(c), theme::regular(12.5), theme::text_dim(), (card.right() - 44.0 - title.right() - 10.0).max(10.0));
        let mut b = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(pos2(card.right() - 38.0, card.top()), card.max)).layout(egui::Layout::right_to_left(egui::Align::Center)));
        match &entry.track {
            Some(t) => {
                if widgets::icon_button(&mut b, icon::PLAY, 15.0, crate::tr!("radio-play-song"), false).clicked() {
                    acts.push(Act::play(t));
                }
            }
            None => {
                if widgets::icon_button(&mut b, icon::SEARCH, 15.0, crate::tr!("radio-search-song"), false).clicked() {
                    acts.push(Act::Search(format!("{} {}", c.title, c.artist)));
                }
            }
        }
    }
    for a in acts {
        apply(app, a);
    }

    // Under the tape: what it holds (or what song capture is doing) on the left, and on
    // the right, the end live is at, the ways back to it.
    ui.add_space(8.0);
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::hover());
    let badge = playback_badge(snap, is_live(app, snap));
    let behind = badge == Some(PlaybackBadge::Behind);
    let mut right = ui.new_child(egui::UiBuilder::new().max_rect(row).layout(egui::Layout::right_to_left(egui::Align::Center)));
    right.spacing_mut().item_spacing.x = 8.0;
    if behind && pill(&mut right, crate::tr!("radio-go-live"), Some(icon::SKIP_FORWARD), true).clicked() {
        go_live(app);
    }
    shows::start_pill(app, &mut right, snap, pos);
    if behind {
        // How far behind, where there's room to say it whole (the bar says it too).
        let label = behind_label(snap, live - pos, Some(pos));
        let g = widgets::galley(ui, &label, theme::semibold(13.5), theme::text(), f32::INFINITY);
        if right.available_width() >= g.size().x + 6.0 {
            right.add_space(6.0);
            right.label(RichText::new(label).font(theme::semibold(13.5)).color(theme::text()));
        }
    }
    let note = capture_status(snap).unwrap_or_else(|| crate::tr!("radio-held", time = clock(from), length = length(live - from)));
    let room = right.min_rect().left() - row.left() - 20.0;
    if room > 120.0 {
        widgets::text_at(ui, pos2(row.left(), row.center().y - 8.0), &note, theme::regular(12.5), theme::text_dim(), room);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_card_hover_includes_the_walk_to_play() {
        let tape = egui::Rangef::new(0.0, 800.0);
        let band_top = pins_height(2);
        for x in [tape.min, tape.center(), tape.max] {
            for lane in [0, 1] {
                let cover = pin_cover(x, lane, tape, band_top);
                assert!(tape.contains(cover.left()) && tape.contains(cover.right()), "the cover stays on the tape");
                let card = pin_card(cover, tape, 0.0, 260.0);
                let play = card.right_center() - vec2(19.0, 0.0);
                assert!(over_pin_card(cover.center(), cover, card));
                // Straight up from the cover to the card, then along it to the button.
                assert!(over_pin_card(pos2(cover.center().x, (card.bottom() + cover.top()) / 2.0), cover, card));
                assert!(over_pin_card(pos2(cover.center().x, card.center().y), cover, card));
                assert!(over_pin_card(play, cover, card));
                assert!(!over_pin_card(pos2(play.x, card.top() - 1.0), cover, card));
                // The pins beside it, in its own lane and the other, are left to be reached.
                let side = if x == tape.max { -54.0 } else { 54.0 };
                assert!(!over_pin_card(cover.center() + vec2(side, 0.0), cover, card));
                assert!(!over_pin_card(cover.center() + vec2(side, if lane == 0 { -LANE } else { LANE }), cover, card));
            }
        }
    }

    #[test]
    fn the_way_up_from_a_lower_pin_goes_around_the_one_above() {
        let tape = egui::Rangef::new(0.0, 800.0);
        let band_top = pins_height(2);
        let lower = pin_cover(400.0, 0, tape, band_top);
        let upper = pin_cover(415.0, 1, tape, band_top);
        let x = lower.center().x;
        let pieces = way_up(x, CARD, lower.top() - 2.0, &[upper]);
        assert_eq!(pieces.len(), 2, "split once, around the upper cover");
        for piece in &pieces {
            assert!(!upper.expand(2.0).y_range().intersects(*piece), "the line never crosses the upper cover");
        }
        assert_eq!(pieces.first().unwrap().min, CARD, "it still starts at the line naming the pin");
        assert_eq!(pieces.last().unwrap().max, lower.top() - 2.0, "and still reaches the pin");
        // With nothing in the way, it is one line.
        let apart = pin_cover(700.0, 1, tape, band_top);
        assert_eq!(way_up(x, CARD, lower.top() - 2.0, &[apart]), vec![egui::Rangef::new(CARD, lower.top() - 2.0)]);
    }

    #[test]
    fn the_tape_makes_room_only_for_the_pins_it_has() {
        assert_eq!(lanes_used(std::iter::empty()), 0);
        assert_eq!(pins_height(0), 0.0);
        // Apart, they share the lower lane; touching, the later one goes up.
        assert_eq!(lanes_used([100.0, 300.0, 500.0].into_iter()), 1);
        assert_eq!(lanes_used([100.0, 120.0, 500.0].into_iter()), 2);
        assert!(pins_height(1) < pins_height(2));
        // The upper lane's cover clears the line naming it.
        let cover = pin_cover(400.0, 1, egui::Rangef::new(0.0, 800.0), pins_height(2));
        assert_eq!(cover.top(), CARD + HEADROOM);
    }
}
