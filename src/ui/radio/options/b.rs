//! Option b, "Dial": stations first, as a grid of tiles like the rest of the app's shelves,
//! with search at the top and songs heard as cards below. What's on stays in a live bar at
//! the bottom of the page, with its rewind, "What's this song?" and its answer.

use egui::{Rect, Sense, Ui, pos2, vec2};

use super::*;

/// Room under the page for the live bar.
const BAR_H: f32 = 78.0;

pub(super) fn page(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
    let accent = app.accent_color();
    ui.add_space(6.0);
    let (head, _) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::hover());
    widgets::text_at(ui, pos2(head.left(), head.top() + 2.0), crate::tr!("radio-title"), theme::bold(30.0), theme::text(), 300.0);
    let mut tools = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(pos2(head.right() - 580.0, head.top()), head.max)).layout(egui::Layout::left_to_right(egui::Align::Center)));
    tools.spacing_mut().item_spacing.x = 8.0;
    let add_w = widgets::pill_width(&tools, crate::tr!("radio-opt-add-stream"), Some(icon::LINK));
    let field_w = tools.available_width() - add_w - 130.0;
    search_row(app, &mut tools, field_w);
    if pill(&mut tools, crate::tr!("radio-opt-add-stream"), Some(icon::LINK), app.radio_ui.opt.finding).clicked() {
        app.radio_ui.opt.finding = !app.radio_ui.opt.finding;
    }
    if app.radio_ui.opt.finding {
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.add_space((ui.available_width() - 420.0).max(0.0));
            ui.vertical(|ui| {
                ui.set_width(420.0);
                stream_fields(app, ui);
            });
        });
    }
    if app.radio_ui.results.is_some() {
        ui.add_space(18.0);
        heading(ui, crate::tr!("radio-opt-found"));
        ui.add_space(6.0);
        search_results(app, ui, accent);
    }
    ui.add_space(22.0);
    heading(ui, crate::tr!("radio-opt-your-stations"));
    ui.add_space(12.0);
    station_grid(app, ui, snap, accent);
    ui.add_space(28.0);
    heading(ui, crate::tr!("radio-opt-heard"));
    ui.add_space(12.0);
    heard_grid(app, ui, snap);
    ui.add_space(BAR_H + 20.0);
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

/// Songs heard, as cards: the cover plays it, with like and add on hover.
fn heard_grid(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
    if app.radio_ui.captures.is_empty() {
        dim(ui, crate::tr!("radio-captured-none"), 13.5);
        return;
    }
    let gap = 18.0;
    let (cols, tw) = grid_cols(ui.available_width(), 128.0, gap);
    let mut acts = Vec::new();
    let list: Vec<RadioCapture> = app.radio_ui.captures.iter().take(cols * 2).cloned().collect();
    let result = app.radio_ui.opt.result.clone();
    for row in list.chunks(cols) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for c in row {
                let track = track_of(c);
                let (rect, resp) = ui.allocate_exact_size(vec2(tw, tw + 64.0), Sense::click());
                let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
                let art = Rect::from_min_size(rect.min, vec2(tw, tw));
                match &track {
                    Some(t) => widgets::paint_cover(ui, art, &t.thumbs, theme::card_radius(), 1.0),
                    None => {
                        widgets::fill_rounded(ui, art, theme::card_radius(), theme::glass(0.06));
                        widgets::icon_at(ui, art.center(), icon::MUSIC, 28.0, theme::text_dim());
                    }
                }
                if result.as_deref() == Some(c.id.as_str()) {
                    ui.painter().rect_stroke(art.expand(3.0), theme::card_radius() + 3.0, egui::Stroke::new(2.0, theme::text()), egui::StrokeKind::Inside);
                }
                if h > 0.0 {
                    ui.painter().rect_filled(art, theme::card_radius(), theme::shade(0.35 * h));
                    let mut tools = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(art.left_bottom() - vec2(0.0, 48.0), art.right_bottom() - vec2(6.0, 4.0))).layout(egui::Layout::right_to_left(egui::Align::Center)));
                    tools.spacing_mut().item_spacing.x = 0.0;
                    match &track {
                        Some(t) => {
                            if widgets::icon_button(&mut tools, icon::LIST_PLUS, 16.0, crate::tr!("ui-add-playlist"), false).clicked() {
                                acts.push(Act::AddTo(t.clone()));
                            }
                            if widgets::icon_button(&mut tools, icon::HEART, 16.0, crate::tr!("radio-like"), app.liked.contains(&t.id)).clicked() {
                                acts.push(Act::Like(t.clone()));
                            }
                        }
                        None => {
                            if widgets::icon_button(&mut tools, icon::SEARCH, 16.0, crate::tr!("radio-search-song"), false).clicked() {
                                acts.push(Act::Search(format!("{} {}", c.title, c.artist)));
                            }
                        }
                    }
                    if track.is_some() {
                        let center = art.left_bottom() + vec2(28.0, -28.0);
                        ui.painter().circle_filled(center, 18.0, theme::with_alpha(theme::text(), h));
                        widgets::play_pause_glyph(ui, center, 6.5, theme::with_alpha(theme::on_text(), h), false);
                    }
                }
                widgets::text_at(ui, pos2(rect.left() + 2.0, art.bottom() + 8.0), &c.title, theme::semibold(14.0), theme::text(), tw - 4.0);
                widgets::text_at(ui, pos2(rect.left() + 2.0, art.bottom() + 27.0), &c.artist, theme::regular(12.5), theme::text_dim(), tw - 4.0);
                let when = format!("{}  ·  {}", clock(c.heard_at_ms), c.station);
                widgets::text_at(ui, pos2(rect.left() + 2.0, art.bottom() + 45.0), &when, theme::regular(12.0), theme::text_dim(), tw - 4.0);
                if resp.clicked() && acts.is_empty() {
                    match &track {
                        Some(t) => acts.push(Act::Play(t.clone())),
                        None => acts.push(Act::Search(format!("{} {}", c.title, c.artist))),
                    }
                }
                let back = go_back_point(c.heard_at_ms);
                if resp.secondary_clicked() && snap.holds(back) {
                    acts.push(Act::GoBack(back));
                }
            }
        });
        ui.add_space(16.0);
    }
    for a in acts {
        apply(app, a);
    }
}

/// The live bar: over the bottom of the page, whatever's scrolled to.
pub(super) fn live_bar(app: &mut App, ctx: &egui::Context, area: Rect, snap: &Snapshot) {
    if snap.station.is_none() {
        return;
    }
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
                });
        });
}

fn bar_body(app: &mut App, ui: &mut Ui, snap: &Snapshot, accent: egui::Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), BAR_H - 24.0), Sense::hover());
    let art = Rect::from_min_size(rect.min, vec2(rect.height(), rect.height()));
    let name = station_name(snap);
    station_art(ui, art, &name, true, accent);
    let x = art.right() + 14.0;
    let text_w = 180.0;
    widgets::text_at(ui, pos2(x, rect.top() + 7.0), &name, theme::semibold(14.5), theme::text(), text_w);
    widgets::text_at(ui, pos2(x, rect.top() + 28.0), &on_air(snap), theme::regular(12.5), theme::text_dim(), text_w);

    // The capture end: "What's this song?", and what it found last.
    let found = result_capture(app);
    let ask_w = widgets::pill_width(ui, crate::tr!("radio-opt-whats-this"), Some(icon::MIC_VOCAL));
    let cap_w = ask_w + if found.is_some() { 250.0 } else { 0.0 };
    let cap = Rect::from_min_max(pos2(rect.right() - cap_w, rect.top()), rect.max);
    // The transport, left of it.
    let tr_w = 132.0;
    let tr = Rect::from_min_max(pos2(cap.left() - tr_w - 16.0, rect.top()), pos2(cap.left() - 16.0, rect.bottom()));
    // The rewind, between.
    let tl = Rect::from_min_max(pos2(x + text_w + 24.0, rect.top()), pos2(tr.left() - 20.0, rect.bottom()));
    timeline(app, ui, tl, snap, accent);

    let mut t = ui.new_child(egui::UiBuilder::new().max_rect(tr).layout(egui::Layout::left_to_right(egui::Align::Center)));
    t.spacing_mut().item_spacing.x = 2.0;
    let pos = snap.position_ms.unwrap_or_default();
    if widgets::icon_button(&mut t, icon::HISTORY, 17.0, crate::tr!("radio-back-30"), false).clicked() {
        seek(app, pos - 30_000);
    }
    let (glyph, label) = if snap.paused { (icon::PLAY, crate::tr!("ui-play")) } else { (icon::PAUSE, crate::tr!("radio-pause")) };
    if widgets::icon_button(&mut t, glyph, 22.0, label, true).clicked() {
        toggle_pause(app, snap);
    }
    let behind = behind_ms(snap, pos) >= LIVE_MS;
    if widgets::icon_button(&mut t, icon::SKIP_FORWARD, 17.0, crate::tr!("radio-go-live"), behind).clicked() && behind {
        go_live(app);
    }

    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(cap).layout(egui::Layout::right_to_left(egui::Align::Center)));
    c.spacing_mut().item_spacing.x = 6.0;
    if snap.asking {
        widgets::loader(&mut c);
        c.label(RichText::new(crate::tr!("radio-listening")).font(theme::regular(13.0)).color(theme::text_dim()));
    } else if pill(&mut c, crate::tr!("radio-opt-whats-this"), Some(icon::MIC_VOCAL), true).clicked() {
        identify(app, snap);
    }
    if let Some(f) = found.filter(|_| !snap.asking) {
        c.add_space(4.0);
        let track = track_of(&f);
        let (r, resp) = c.allocate_exact_size(vec2(240.0, rect.height()), Sense::click());
        let resp = resp.on_hover_text(crate::tr!("radio-play-song")).on_hover_cursor(egui::CursorIcon::PointingHand);
        let h = theme::anim_bool(c.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
        c.painter().rect_filled(r, 12.0, theme::glass(0.07 + 0.05 * h));
        let cover = Rect::from_min_size(r.min + vec2(7.0, 7.0), vec2(r.height() - 14.0, r.height() - 14.0));
        if let Some(t) = &track {
            widgets::paint_cover(&c, cover, &t.thumbs, theme::thumb_radius(), 1.0);
        }
        let tx = cover.right() + 10.0;
        let tw = r.right() - tx - 36.0;
        widgets::text_at(&c, pos2(tx, r.top() + 8.0), &f.title, theme::semibold(13.5), theme::text(), tw);
        widgets::text_at(&c, pos2(tx, r.top() + 27.0), &format!("{}  ·  {}", f.artist, clock(f.heard_at_ms)), theme::regular(12.0), theme::text_dim(), tw);
        widgets::icon_at(&c, pos2(r.right() - 18.0, r.center().y), icon::PLAY, 15.0, theme::text());
        if resp.clicked()
            && let Some(t) = track
        {
            apply(app, Act::Play(t));
        }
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
    for c in app.radio_ui.captures.iter().filter(|c| c.heard_at_ms >= from && c.heard_at_ms <= live) {
        let cx = x_of(c.heard_at_ms);
        p.line_segment([pos2(cx, bar.top() - 4.0), pos2(cx, bar.bottom() + 4.0)], egui::Stroke::new(2.0, theme::text_dim()));
    }
    p.circle_filled(pos2(px, bar.center().y), if resp.hovered() || resp.dragged() { 7.0 } else { 5.5 }, theme::text());
    let behind = live - pos;
    widgets::text_at(ui, pos2(r.left(), r.top() + 2.0), &clock(pos), theme::semibold(12.0), theme::text_dim(), 120.0);
    let label = behind_label(behind);
    let g = widgets::galley(ui, &label, theme::semibold(12.0), if behind < LIVE_MS { accent } else { theme::text_dim() }, f32::INFINITY);
    let at = pos2(r.right() - g.size().x, r.top() + 2.0);
    ui.painter().galley(at, g, if behind < LIVE_MS { accent } else { theme::text_dim() });
    let held = crate::tr!("radio-opt-held-short", length = length(live - from));
    widgets::text_at(ui, pos2(r.left(), r.bottom() - 16.0), &held, theme::regular(11.5), theme::text_dim(), r.width());
}
