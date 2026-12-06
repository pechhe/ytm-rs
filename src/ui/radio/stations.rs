//! Stations: every station to pick from, as a grid of tiles like the rest of the app's
//! shelves, with finding more (the directory's search, or a stream's own address) behind
//! one button.

use egui::{Rect, Sense, Ui, pos2, vec2};

use super::*;

/// Your stations, and finding more.
pub(super) fn section(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::hover());
    widgets::text_at(ui, pos2(row.left(), row.center().y - 13.0), crate::tr!("radio-your-stations"), theme::bold(20.0), theme::text(), row.width() - 190.0);
    let mut right = ui.new_child(egui::UiBuilder::new().max_rect(row).layout(egui::Layout::right_to_left(egui::Align::Center)));
    let open = app.radio_ui.finding;
    if pill(&mut right, crate::tr!("radio-find"), Some(if open { icon::X } else { icon::SEARCH }), open).clicked() {
        app.radio_ui.finding = !open;
        // The button was drawn before it was known to be pressed.
        ui.ctx().request_repaint();
    }
    if app.radio_ui.finding {
        ui.add_space(10.0);
        find(app, ui);
        ui.add_space(8.0);
    }
    ui.add_space(12.0);
    let all = all_stations(app);
    tiles(app, ui, snap, &all, false);
}

/// Finding a station: the directory's search and what it found, beside a stream's own
/// address to keep.
fn find(app: &mut App, ui: &mut Ui) {
    let w = ui.available_width();
    if w < 620.0 {
        search_field(app, ui, w - 112.0);
        ui.add_space(6.0);
        search_results(app, ui);
        ui.add_space(12.0);
        add_stream(app, ui);
        return;
    }
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.vertical(|ui| {
            ui.set_width(w * 0.58);
            search_field(app, ui, w * 0.58 - 112.0);
            ui.add_space(6.0);
            search_results(app, ui);
        });
        ui.add_space(w * 0.06);
        ui.vertical(|ui| {
            ui.set_width(w * 0.36);
            add_stream(app, ui);
        });
    });
}

fn add_stream(app: &mut App, ui: &mut Ui) {
    ui.label(RichText::new(crate::tr!("radio-add-url")).font(theme::semibold(13.5)).color(theme::text()));
    ui.add_space(6.0);
    stream_fields(app, ui);
}

pub(super) fn grid_cols(w: f32, min: f32, gap: f32) -> (usize, f32) {
    let cols = ((w + gap) / (min + gap)).floor().max(1.0) as usize;
    (cols, (w - gap * (cols as f32 - 1.0)) / cols as f32)
}

/// Stations as tiles, each to play (or pause, the one on), and the user's own to remove;
/// `offer_keep`: any not kept yet to keep, as NTS's mixtapes are offered.
pub(super) fn tiles(app: &mut App, ui: &mut Ui, snap: &Snapshot, all: &[Station], offer_keep: bool) {
    let gap = 18.0;
    let (cols, tw) = grid_cols(ui.available_width(), 128.0, gap);
    let on_url = snap.station.as_ref().map(|s| s.url.clone());
    let mut pick = None;
    let mut remove = None;
    let mut keep = None;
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
                let logo = station_art(ui, art, &s.name, Art::of(s, on));
                if on {
                    let eq = Rect::from_min_size(art.left_bottom() + vec2(14.0, -30.0), vec2(16.0, 16.0));
                    // Over a logo, on a dark disc of its own, as the play button is.
                    let ink = if logo {
                        ui.painter().circle_filled(eq.center(), 16.0, theme::shade(0.6));
                        Color32::WHITE
                    } else {
                        theme::on_fill(station_color(s))
                    };
                    widgets::equalizer(ui, eq, time, playing(snap), ink);
                }
                if h > 0.0 {
                    let c = art.right_bottom() - vec2(30.0, 30.0);
                    ui.painter().circle_filled(c, 20.0, theme::with_alpha(theme::text(), h));
                    widgets::play_pause_glyph(ui, c, 7.0, theme::with_alpha(theme::on_text(), h), on && playing(snap));
                }
                widgets::text_at(ui, pos2(rect.left() + 2.0, art.bottom() + 8.0), &s.name, theme::semibold(14.5), theme::text(), tw - 4.0);
                let line = shows::on_now(app, &s.url).unwrap_or_else(|| s.about.clone());
                widgets::text_at(ui, pos2(rect.left() + 2.0, art.bottom() + 27.0), &line, theme::regular(12.5), theme::text_dim(), tw - 4.0);
                if (s.added || offer_keep) && resp.hovered() {
                    let r = Rect::from_center_size(art.right_top() + vec2(-18.0, 18.0), vec2(24.0, 24.0));
                    ui.painter().circle_filled(r.center(), 12.0, theme::shade(0.5));
                    widgets::icon_at(ui, r.center(), if s.added { icon::X } else { icon::PLUS }, 12.0, theme::TEXT);
                    if ui.input(|i| i.pointer.primary_clicked()) && ui.input(|i| i.pointer.interact_pos()).is_some_and(|p| r.contains(p)) {
                        if s.added {
                            remove = Some(s.url.clone());
                        } else {
                            keep = Some((s.url.clone(), s.name.clone()));
                        }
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
    } else if let Some((url, name)) = keep {
        add_station(app, url, name);
    } else if let Some(s) = pick {
        pick_station(app, snap, s);
    }
}

