//! On air: the one page of live radio. The station on comes first, big, with the three
//! hours the buffer holds as a tape under it; then the stations to pick from, and the
//! songs heard beside the station's line-up and the shows followed.

use egui::{Rect, Sense, Ui, pos2, vec2};

use super::*;

pub(super) fn page(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
    let accent = app.accent_color();
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        for s in all_stations(app).into_iter().take(5) {
            let active = snap.station.as_ref().is_some_and(|on| on.url == s.url);
            if widgets::chip(ui, &s.name, active).clicked() {
                pick_station(app, snap, s);
            }
        }
        if pill(ui, crate::tr!("radio-your-stations"), Some(icon::RADIO), app.radio_ui.manage_stations).clicked() {
            app.radio_ui.manage_stations = !app.radio_ui.manage_stations;
        }
    });
    ui.add_space(16.);
    if app.radio_ui.manage_stations || snap.station.is_none() {
        stations::section(app, ui, snap);
        ui.add_space(14.);
    }
    if snap.station.is_some() {
        hero(app, ui, snap, accent);
        ui.add_space(10.0);
        tape::tape(app, ui, snap, accent);
        ui.add_space(14.0);
    } else {
        dim(ui, crate::tr!("radio-pick"), 14.0);
        ui.add_space(20.0);
    }

    // Beside the songs heard: the line-up and the shows followed, when there are any.
    let beside = shows::has_schedule(snap) || follow::any(app);
    let w = ui.available_width();
    if !beside {
        history(app, ui, snap);
    } else if w < 820.0 {
        shows::schedule(app, ui, snap, accent);
        if follow::any(app) {
            follow::list(app, ui);
            ui.add_space(22.0);
        }
        history(app, ui, snap);
    } else {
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
                follow::list(app, ui);
            });
        });
    }
}

fn history(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
    heading(ui, crate::tr!("radio-heard"));
    ui.add_space(8.0);
    capture_list(app, ui, snap, 0);
}

/// The station on: its art (or the show's), the show being heard as the title, and what
/// there is to do with it.
fn hero(app: &mut App, ui: &mut Ui, snap: &Snapshot, accent: egui::Color32) {
    let narrow = ui.available_width() < 620.0;
    let side: f32 = if narrow { 124.0 } else { 164.0 };
    // Failed, the station stays the title, with what went wrong under it.
    let down = stream_failed(snap);
    let show = shows::heard(snap).filter(|_| !down);
    // Narrow, what there is to do goes under the art, with the whole width to itself.
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), side + if narrow { 52.0 } else { 0.0 }), Sense::hover());
    let art = Rect::from_min_size(rect.min, vec2(side, side));
    let name = station_name(snap);
    let pictured = on_air_art(ui, art, snap, show);
    let x = art.right() + 24.0;
    let tw = rect.right() - x - 50.0;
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
        widgets::text_at(ui, pos2(lx, rect.top()), &name, theme::semibold(14.5), theme::text_dim(), tw);
    }
    let big = if narrow { 28.0 } else { 34.0 };
    widgets::text_at(ui, pos2(x, rect.top() + 21.0), title, theme::bold(big), theme::text(), tw);
    let under = rect.top() + 30.0 + big * 1.12;
    match show {
        Some(s) => shows::hero_lines(ui, x, under, tw, snap, s),
        None => {
            widgets::text_at(ui, pos2(x, under), if down { &on } else { about }, theme::regular(14.5), theme::text_dim(), tw);
        }
    }
    let mut row = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(pos2(if narrow { rect.left() } else { x }, rect.bottom() - 38.0), rect.max)).layout(egui::Layout::left_to_right(egui::Align::Center)));
    row.spacing_mut().item_spacing.x = 10.0;
    let (label, glyph) = if failed(snap) { (crate::tr!("ui-try-again"), icon::PLAY) } else if snap.paused { (crate::tr!("ui-play"), icon::PLAY) } else { (crate::tr!("radio-pause"), icon::PAUSE) };
    if pill(&mut row, label, Some(glyph), false).clicked() {
        toggle_pause(app, snap);
    }
    ask(app, &mut row, snap);
    if let Some(s) = show {
        follow::pill_for(app, &mut row, snap, s);
    }
    let mut corner = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(pos2(rect.right() - 40.0, rect.top() - 8.0), pos2(rect.right(), rect.top() + 32.0))));
    if widgets::icon_button(&mut corner, icon::X, 16.0, crate::tr!("radio-stop"), false).clicked() {
        stop(app);
    }
}
