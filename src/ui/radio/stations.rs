//! Stations: stations first, as a grid of tiles like the rest of the app's shelves,
//! with search at the top and songs heard as cards below. What's on stays in a live bar at
//! the bottom of the page, with its rewind, "What's this song?" and its answer.

use egui::{Rect, Sense, Ui, pos2, vec2};

use super::*;

const COMPACT_W: f32 = 745.0;

pub(super) fn page(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
    let accent = app.accent_color();
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        let add_w = widgets::pill_width(ui, crate::tr!("radio-add-stream"), Some(icon::LINK));
        let field_w = (ui.available_width() - add_w - 146.0).clamp(100.0, 340.0);
        search_row(app, ui, field_w);
        if pill(ui, crate::tr!("radio-add-stream"), Some(icon::LINK), app.radio_ui.finding).clicked() {
            app.radio_ui.finding = !app.radio_ui.finding;
        }
    });
    if app.radio_ui.finding {
        ui.add_space(10.0);
        ui.scope(|ui| {
            ui.set_width(ui.available_width().min(420.0));
            stream_fields(app, ui);
        });
    }
    if app.radio_ui.results.is_some() {
        ui.add_space(18.0);
        heading(ui, crate::tr!("radio-found"));
        ui.add_space(6.0);
        search_results(app, ui, accent);
    }
    ui.add_space(22.0);
    heading(ui, crate::tr!("radio-your-stations"));
    ui.add_space(12.0);
    station_grid(app, ui, snap, accent);
    ui.add_space(28.0);
    heading(ui, crate::tr!("radio-heard"));
    ui.add_space(12.0);
    heard_grid(app, ui, snap);
}

fn grid_cols(w: f32, min: f32, gap: f32) -> (usize, f32) {
    let cols = ((w + gap) / (min + gap)).floor().max(1.0) as usize;
    (cols, (w - gap * (cols as f32 - 1.0)) / cols as f32)
}

fn station_grid(app: &mut App, ui: &mut Ui, snap: &Snapshot, accent: egui::Color32) {
    let gap = 18.0;
    let (cols, tw) = grid_cols(ui.available_width(), 128.0, gap);
    let on_url = snap.station.as_ref().map(|s| s.url.clone());
    let all = all_stations(app);
    let mut pick = None;
    let mut remove = None;
    let time = ui.input(|i| i.time);
    for row in all.chunks(cols) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for s in row {
                let on = on_url.as_deref() == Some(&s.url);
                let (rect, resp) = ui.allocate_exact_size(vec2(tw, tw + 46.0), Sense::click());
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
                let art = Rect::from_min_size(rect.min, vec2(tw, tw));
                station_art(ui, art, &s.name, on, accent);
                if on {
                    let eq = Rect::from_min_size(art.left_bottom() + vec2(14.0, -30.0), vec2(16.0, 16.0));
                    widgets::equalizer(ui, eq, time, !snap.paused, theme::on_fill(accent));
                }
                if h > 0.0 {
                    let c = art.right_bottom() - vec2(30.0, 30.0);
                    ui.painter().circle_filled(c, 20.0, theme::with_alpha(theme::text(), h));
                    widgets::play_pause_glyph(ui, c, 7.0, theme::with_alpha(theme::on_text(), h), on && !snap.paused);
                }
                widgets::text_at(ui, pos2(rect.left() + 2.0, art.bottom() + 8.0), &s.name, theme::semibold(14.5), theme::text(), tw - 4.0);
                widgets::text_at(ui, pos2(rect.left() + 2.0, art.bottom() + 27.0), &s.about, theme::regular(12.5), theme::text_dim(), tw - 4.0);
                if s.added && resp.hovered() {
                    let r = Rect::from_center_size(art.right_top() + vec2(-18.0, 18.0), vec2(24.0, 24.0));
                    ui.painter().circle_filled(r.center(), 12.0, theme::shade(0.5));
                    widgets::icon_at(ui, r.center(), icon::X, 12.0, theme::TEXT);
                    if ui.input(|i| i.pointer.primary_clicked()) && ui.input(|i| i.pointer.interact_pos()).is_some_and(|p| r.contains(p)) {
                        remove = Some(s.url.clone());
                        continue;
                    }
                }
                if resp.clicked() {
                    pick = Some(s.clone());
                }
            }
        });
        ui.add_space(14.0);
    }
    if let Some(url) = remove {
        remove_station(app, &url);
    } else if let Some(s) = pick {
        pick_station(app, snap, s);
    }
}

fn capture_card_open(track: Option<&Track>, query: impl FnOnce() -> String) -> Action {
    match track {
        Some(t) => Action::PlayRadioCapture(t.clone()),
        None => Action::Go(Page::Search(query())),
    }
}

/// Songs heard, using the library card with capture-specific metadata and actions.
fn heard_grid(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
    let rows = &app.radio_ui.history.rows;
    if rows.is_empty() {
        dim(ui, crate::tr!("radio-captured-none"), 13.5);
        return;
    }
    let gap = 18.0;
    let (cols, tw) = grid_cols(ui.available_width(), 128.0, gap);
    let limit = rows.len().min(cols * 2);
    let mut radio_actions = Vec::new();
    for row in rows[..limit].chunks(cols) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for entry in row {
                let c = &entry.raw;
                let track = entry.track.as_ref();
                let target = track.cloned().map(crate::model::Target::Song);
                let subtitle = if track.is_some() && !c.sure {
                    format!("{} · {}", c.artist, crate::tr!("radio-unsure-match"))
                } else {
                    c.artist.clone()
                };
                let card = widgets::CardView {
                    title: &c.title,
                    subtitle: &subtitle,
                    thumbs: track.map_or(&[], |t| t.thumbs.as_slice()),
                    cover_kind: &crate::model::CoverKind::Image,
                    target: target.as_ref(),
                    round: false,
                    links: &[],
                    album: None,
                };
                let caption = if snap.identified.as_deref() == Some(c.id.as_str()) {
                    crate::tr!("radio-just-identified", time = clock(c.heard_at_ms), station = c.station.as_str())
                } else {
                    format!("{}  ·  {}", clock(c.heard_at_ms), c.station)
                };
                let query = || format!("{} {}", c.title, c.artist);
                let open = || capture_card_open(track, query);
                let mut menu = |ui: &mut Ui| {
                    let back = go_back_point(c.heard_at_ms);
                    if has_capture_point(snap, c, back) && widgets::menu_action(ui, Some(icon::HISTORY), crate::tr!("radio-go-back")) {
                        radio_actions.push(Act::GoBack(back));
                    }
                    if widgets::menu_action(ui, Some(icon::SEARCH), crate::tr!("radio-search-song")) {
                        radio_actions.push(Act::Search(query()));
                    }
                    if widgets::menu_action(ui, Some(icon::X), crate::tr!("radio-remove")) {
                        radio_actions.push(Act::Remove(c.id.clone()));
                    }
                };
                let liked = track.is_some_and(|t| app.liked.contains(&t.id));
                let extras = widgets::CardExtras { caption: Some(&caption), menu: Some(&mut menu), open: Some(&open) };
                widgets::card_with(ui, card, tw, liked, None, &mut app.actions, extras);
            }
        });
        ui.add_space(16.0);
    }
    for action in radio_actions {
        apply(app, action);
    }
    if app.radio_ui.history.rows.len() > limit {
        capture_list(app, ui, snap, limit);
    }
}

/// The live bar is pinned to the page bottom; return its measured bounds for the viewport.
pub(super) fn live_bar(app: &mut App, ctx: &egui::Context, area: Rect, snap: &Snapshot) -> Rect {
    let accent = app.accent_color();
    let w = (area.width() - 48.0).min(1160.0);
    egui::Area::new(egui::Id::unique("radio-live-bar"))
        .order(egui::Order::Foreground)
        .pivot(egui::Align2::CENTER_BOTTOM)
        .fixed_pos(pos2(area.center().x - 10.0, area.bottom() - 14.0 - app.page_insets[1]))
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(theme::menu_fill_solid())
                .corner_radius(ui.visuals().menu_corner_radius)
                .inner_margin(egui::Margin::same(12))
                .shadow(egui::epaint::Shadow { offset: [0, 8], blur: 24, spread: 0, color: theme::shade(0.45) })
                .show(ui, |ui| {
                    ui.set_width(w - 24.0);
                    bar_body(app, ui, snap, accent);
                    ui.horizontal_wrapped(|ui| {
                        capture_toggle(app, ui, snap);
                        if let Some(status) = capture_status(snap) {
                            dim(ui, &status, 12.5);
                        }
                    });
                });
        }).response.rect
}

fn bar_body(app: &mut App, ui: &mut Ui, snap: &Snapshot, accent: egui::Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 54.0), Sense::hover());
    let art = Rect::from_min_size(rect.min, vec2(rect.height(), rect.height()));
    let name = station_name(snap);
    station_art(ui, art, &name, true, accent);
    let x = art.right() + 14.0;
    let text_w = (rect.width() * 0.16).clamp(70.0, 180.0);
    widgets::text_at(ui, pos2(x, rect.top() + 7.0), &name, theme::semibold(14.5), theme::text(), text_w);
    widgets::text_at(ui, pos2(x, rect.top() + 28.0), &on_air(snap), theme::regular(12.5), theme::text_dim(), text_w);

    if rect.width() < COMPACT_W {
        let tl = Rect::from_min_max(pos2(x + text_w + 24.0, rect.top()), rect.right_bottom());
        timeline(app, ui, tl, snap, accent);
        ui.horizontal_wrapped(|ui| {
            transport(app, ui, snap);
            ask(app, ui, snap);
        });
        return;
    }

    // The capture end: "What's this song?", and what it found last.
    let has_result = rect.width() >= 900.0 && result_capture(app, snap).is_some();
    let ask_w = widgets::pill_width(ui, crate::tr!("radio-whats-this"), Some(icon::MIC_VOCAL));
    let cap_w = ask_w + if has_result { 250.0 } else { 0.0 };
    let cap = Rect::from_min_max(pos2(rect.right() - cap_w, rect.top()), rect.max);
    // The transport, left of it.
    let tr_w = 146.0;
    let tr = Rect::from_min_max(pos2(cap.left() - tr_w - 16.0, rect.top()), pos2(cap.left() - 16.0, rect.bottom()));
    // The rewind, between.
    let tl = Rect::from_min_max(pos2(x + text_w + 24.0, rect.top()), pos2(tr.left() - 20.0, rect.bottom()));
    timeline(app, ui, tl, snap, accent);

    let mut t = ui.new_child(egui::UiBuilder::new().max_rect(tr).layout(egui::Layout::left_to_right(egui::Align::Center)));
    t.spacing_mut().item_spacing.x = 2.0;
    transport(app, &mut t, snap);

    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(cap).layout(egui::Layout::right_to_left(egui::Align::Center)));
    c.spacing_mut().item_spacing.x = 6.0;
    ask(app, &mut c, snap);
    if let Some(entry) = result_capture(app, snap).filter(|_| has_result && !snap.asking) {
        c.add_space(4.0);
        let f = &entry.raw;
        let track = entry.track.as_ref();
        let (r, resp) = c.allocate_exact_size(vec2(240.0, rect.height()), Sense::click());
        let label = if track.is_some() { crate::tr!("radio-play-song") } else { crate::tr!("radio-search-song") };
        let resp = resp.on_hover_text(label).on_hover_cursor(egui::CursorIcon::PointingHand);
        let h = theme::anim_bool(c.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
        c.painter().rect_filled(r, 12.0, theme::glass(0.07 + 0.05 * h));
        let cover = Rect::from_min_size(r.min + vec2(7.0, 7.0), vec2(r.height() - 14.0, r.height() - 14.0));
        if let Some(t) = track {
            widgets::paint_cover(&c, cover, &t.thumbs, theme::thumb_radius(), 1.0);
        }
        let tx = cover.right() + 10.0;
        let tw = r.right() - tx - 36.0;
        widgets::text_at(&c, pos2(tx, r.top() + 8.0), &f.title, theme::semibold(13.5), theme::text(), tw);
        widgets::text_at(&c, pos2(tx, r.top() + 27.0), &format!("{}  ·  {}", f.artist, clock(f.heard_at_ms)), theme::regular(12.0), theme::text_dim(), tw);
        let glyph = if track.is_some() { icon::PLAY } else { icon::SEARCH };
        widgets::icon_at(&c, pos2(r.right() - 18.0, r.center().y), glyph, 15.0, theme::text());
        if resp.clicked() {
            let act = track.cloned().map_or_else(|| Act::Search(format!("{} {}", f.title, f.artist)), Act::Play);
            apply(app, act);
        }
    }
}

fn transport(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
    if widgets::icon_button(ui, icon::HISTORY, 17.0, crate::tr!("radio-back-30"), false).clicked() {
        rewind_30(app, snap);
    }
    let (glyph, label) = if snap.paused { (icon::PLAY, crate::tr!("ui-play")) } else { (icon::PAUSE, crate::tr!("radio-pause")) };
    if widgets::icon_button(ui, glyph, 22.0, label, true).clicked() {
        toggle_pause(app, snap);
    }
    let behind = snap.behind().as_millis() >= LIVE_MS as u128;
    if widgets::icon_button(ui, icon::SKIP_FORWARD, 17.0, crate::tr!("radio-go-live"), behind).clicked() && behind {
        go_live(app);
    }
    if widgets::icon_button(ui, icon::X, 16.0, crate::tr!("radio-stop"), false).clicked() {
        stop(app);
    }
}

/// The held buffer as a thin bar to drag along, with how far behind live it is.
fn timeline(app: &mut App, ui: &mut Ui, r: Rect, snap: &Snapshot, accent: egui::Color32) {
    let Some((from, live)) = snap.span else {
        widgets::text_at(ui, pos2(r.left(), r.center().y - 8.0), crate::tr!("radio-connecting"), theme::regular(12.5), theme::text_dim(), r.width());
        return;
    };
    let resp = ui.interact(r, ui.scope_id().with("radio-bar-scrub"), Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::PointingHand);
    let bar = Rect::from_min_max(pos2(r.left(), r.center().y - 2.0), pos2(r.right(), r.center().y + 3.0));
    let span = (live - from).max(1) as f32;
    let x_of = |ms: i64| bar.left() + bar.width() * ((ms - from) as f32 / span).clamp(0.0, 1.0);
    let ms_at = |x: f32| from + (((x - bar.left()) / bar.width()).clamp(0.0, 1.0) * span) as i64;
    let pos = drag(app, &resp, ms_at).or(snap.position_ms).unwrap_or(live);
    let p = ui.painter();
    p.rect_filled(bar, 3.0, theme::glass(0.16));
    let px = x_of(pos);
    p.rect_filled(Rect::from_min_max(bar.min, pos2(px, bar.bottom())), 3.0, accent);
    for entry in app.radio_ui.history.pins(snap) {
        let cx = x_of(entry.raw.heard_at_ms);
        p.line_segment([pos2(cx, bar.top() - 4.0), pos2(cx, bar.bottom() + 4.0)], egui::Stroke::new(2.0, theme::text_dim()));
    }
    p.circle_filled(pos2(px, bar.center().y), if resp.hovered() || resp.dragged() { 7.0 } else { 5.5 }, theme::text());
    let behind = live - pos;
    widgets::text_at(ui, pos2(r.left(), r.top() + 2.0), &clock(pos), theme::semibold(12.0), theme::text_dim(), 120.0);
    let label = behind_label(behind);
    let g = widgets::galley(ui, &label, theme::semibold(12.0), if behind < LIVE_MS { accent } else { theme::text_dim() }, f32::INFINITY);
    let at = pos2(r.right() - g.size().x, r.top() + 2.0);
    ui.painter().galley(at, g, if behind < LIVE_MS { accent } else { theme::text_dim() });
    let held = crate::tr!("radio-held-short", length = length(live - from));
    widgets::text_at(ui, pos2(r.left(), r.bottom() - 16.0), &held, theme::regular(11.5), theme::text_dim(), r.width());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CoverKind, Target};
    use egui::{Event, Modifiers, PointerButton, RawInput};

    fn click_card(ctx: &egui::Context, card: widgets::CardView<'_>, click_icon: bool, open: Option<&dyn Fn() -> Action>) -> Vec<Action> {
        let mut card_id = egui::Id::NULL;
        let mut acts = Vec::new();
        let mut frame = |events| {
            let raw = RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 300.0))), events, ..Default::default() };
            ctx.run_ui(raw, |ui| {
                card_id = ui.next_auto_id();
                let extras = widgets::CardExtras { open, ..Default::default() };
                widgets::card_with(ui, card, 150.0, false, None, &mut acts, extras);
            }).textures_delta.clear();
            card_id
        };
        let id = frame(vec![]);
        let id = if click_icon { id.with("play") } else { id };
        let at = ctx.read_response(id).expect("click target").rect.center();
        let press = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        frame(vec![Event::PointerMoved(at), press(true)]);
        frame(vec![press(false)]);
        acts
    }

    #[test]
    fn capture_card_play_routes_through_radio_but_pause_toggles_in_place() {
        let track = Track { id: "identified-song".into(), ..Default::default() };
        let target = Target::Song(track.clone());
        let card = widgets::CardView {
            title: "Song", subtitle: "Artist", thumbs: &[], cover_kind: &CoverKind::Image,
            target: Some(&target), round: false, links: &[], album: None,
        };
        for (playing, overridden) in [(true, true), (false, true), (true, false), (false, false)] {
            let ctx = egui::Context::default();
            ctx.data_mut(|d| d.insert_temp(widgets::NowPlaying::id(), widgets::NowPlaying {
                song: widgets::PlayingSong([Some(track.id.clone()), None]), source: None, playing,
            }));
            let open = || capture_card_open(Some(&track), || unreachable!());
            let acts = click_card(&ctx, card, true, overridden.then_some(&open as &dyn Fn() -> Action));
            if overridden && !playing {
                assert!(matches!(acts.as_slice(), [Action::PlayRadioCapture(t)] if t == &track), "play icon bypassed radio");
            } else {
                assert!(matches!(acts.as_slice(), [Action::TogglePlay]), "icon must toggle without restarting: playing={playing}, overridden={overridden}");
            }
        }
    }

    #[test]
    fn play_after_a_failed_capture_load_requests_another_load() {
        let track = Track { id: "unavailable-song".into(), ..Default::default() };
        let target = Target::Song(track.clone());
        let card = widgets::CardView {
            title: "Song", subtitle: "Artist", thumbs: &[], cover_kind: &CoverKind::Image,
            target: Some(&target), round: false, links: &[], album: None,
        };
        let ctx = egui::Context::default();
        // The failed load leaves the unavailable song in the queue and the station paused.
        ctx.data_mut(|d| d.insert_temp(widgets::NowPlaying::id(), widgets::NowPlaying {
            song: widgets::PlayingSong([Some(track.id.clone()), None]), source: None, playing: false,
        }));
        let open = || capture_card_open(Some(&track), || unreachable!());
        let acts = click_card(&ctx, card, true, Some(&open));
        assert!(matches!(acts.as_slice(), [Action::PlayRadioCapture(t)] if t == &track));
    }

    #[test]
    fn clicking_an_unmatched_capture_card_opens_search() {
        let card = widgets::CardView {
            title: "Song", subtitle: "Artist", thumbs: &[], cover_kind: &CoverKind::Image,
            target: None, round: false, links: &[], album: None,
        };
        let open = || capture_card_open(None, || format!("{} {}", card.title, card.subtitle));
        let acts = click_card(&egui::Context::default(), card, false, Some(&open));
        assert!(matches!(acts.as_slice(), [Action::Go(Page::Search(query))] if query == "Song Artist"));
    }
}
