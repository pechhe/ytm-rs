//! Stations: your stations down the side of Live, each with its own logo and what's on
//! it, a press on one tuning in; across the top instead where the window is narrow. Finding
//! more (the directory's search, or a stream's own address) and removing your own are
//! behind one button. NTS's mixtapes are tiles, like the rest of the app's shelves.

use egui::{Rect, Sense, Ui, pos2, vec2};

use super::*;

/// A station's row down the side, and its logo.
const ROW_H: f32 = 60.0;
const LOGO: f32 = 40.0;
/// A station's button across the top, and its logo.
const CHIP_H: f32 = 42.0;
const CHIP_LOGO: f32 = 30.0;

/// Your stations down the side, under their heading and finding more.
pub(super) fn list(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
    header(app, ui);
    rows(app, ui, snap);
}

/// Your stations across the top, for a narrow window: down the side again while finding
/// more, so your own can be removed.
pub(super) fn strip(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
    header(app, ui);
    if app.radio_ui.finding {
        rows(app, ui, snap);
        return;
    }
    let all = all_stations(app);
    let on_url = snap.station.as_ref().map(|s| s.url.as_str());
    let mut pick = None;
    egui::ScrollArea::horizontal().id_salt("radio-station-strip").auto_shrink([false, true]).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            for s in &all {
                let on = on_url == Some(s.url.as_str());
                let name = widgets::galley(ui, &s.name, theme::semibold(13.5), theme::text(), 180.0);
                let (rect, resp) = ui.allocate_exact_size(vec2(6.0 + CHIP_LOGO + 10.0 + name.size().x + 14.0, CHIP_H), Sense::click());
                resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::ListBoxOption, true, on, &s.name));
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
                let fill = if on { 0.10 } else { 0.0 } + 0.05 * h;
                let radius = CHIP_H / 2.0;
                if fill > 0.0 {
                    widgets::fill_rounded(ui, rect, radius, theme::glass(fill));
                }
                widgets::focus_ring(ui, &resp, rect, radius);
                let logo = Rect::from_min_size(pos2(rect.left() + 6.0, rect.center().y - CHIP_LOGO / 2.0), vec2(CHIP_LOGO, CHIP_LOGO));
                station_art(ui, logo, &s.name, Art::of(s, on));
                ui.painter().galley(pos2(logo.right() + 10.0, rect.center().y - name.size().y / 2.0), name, theme::text());
                if resp.clicked() {
                    pick = Some(s.clone());
                }
            }
        });
    });
    if let Some(s) = pick {
        select_station(app, snap, s);
    }
}

/// "Your stations", with Find stations beside it, and finding them under it while open.
fn header(app: &mut App, ui: &mut Ui) {
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::hover());
    let mut right = ui.new_child(egui::UiBuilder::new().max_rect(row).layout(egui::Layout::right_to_left(egui::Align::Center)));
    let open = app.radio_ui.finding;
    if pill(&mut right, crate::tr!("radio-find"), Some(if open { icon::X } else { icon::SEARCH }), open).clicked() {
        app.radio_ui.finding = !open;
        // The button was drawn before it was known to be pressed.
        ui.ctx().request_repaint();
    }
    let room = (right.min_rect().left() - row.left() - 12.0).max(40.0);
    widgets::text_at(ui, pos2(row.left(), row.center().y - 13.0), crate::tr!("radio-your-stations"), theme::bold(20.0), theme::text(), room);
    if app.radio_ui.finding {
        ui.add_space(10.0);
        find(app, ui);
        ui.add_space(8.0);
    }
    ui.add_space(6.0);
}

/// Every station as a row: its own logo (never a show's), its name and what's on it now,
/// the one on lit, with its sound bars. Your own can be removed, on hover or while finding.
fn rows(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
    let all = all_stations(app);
    let on_url = snap.station.as_ref().map(|s| s.url.as_str());
    let (accent, time) = (app.accent_color(), ui.input(|i| i.time));
    let mut pick = None;
    let mut remove = None;
    for s in &all {
        let on = on_url == Some(s.url.as_str());
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
        let line = shows::on_now(app, &s.url).unwrap_or_else(|| s.about.clone());
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::ListBoxOption, true, on, format!("{}, {line}", s.name)));
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        // Still over the row while over its Remove, so that doesn't vanish under the pointer.
        let over = ui.rect_contains_pointer(rect);
        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), over, 0.12);
        let fill = if on { 0.08 } else { 0.0 } + 0.05 * h;
        if fill > 0.0 {
            widgets::fill_rounded(ui, rect, 10.0, theme::glass(fill));
        }
        widgets::focus_ring(ui, &resp, rect, 10.0);
        let logo = Rect::from_min_size(pos2(rect.left() + 8.0, rect.center().y - LOGO / 2.0), vec2(LOGO, LOGO));
        station_art(ui, logo, &s.name, Art::of(s, on));
        let removable = s.added && (over || app.radio_ui.finding);
        let eq_w = if on { 26.0 } else { 0.0 };
        let remove_w = if removable { 32.0 } else { 0.0 };
        let x = logo.right() + 12.0;
        let tw = (rect.right() - 8.0 - eq_w - remove_w - x).max(40.0);
        widgets::text_at(ui, pos2(x, rect.top() + 11.0), &s.name, theme::semibold(14.0), theme::text(), tw);
        widgets::text_at(ui, pos2(x, rect.top() + 31.0), &line, theme::regular(12.5), theme::text_dim(), tw);
        if on {
            let eq = Rect::from_center_size(pos2(rect.right() - 8.0 - eq_w / 2.0, rect.center().y), vec2(14.0, 14.0));
            ui.push_id(&s.url, |ui| widgets::equalizer(ui, eq, time, playing(snap), accent));
        }
        if removable {
            let at = Rect::from_center_size(pos2(rect.right() - 8.0 - eq_w - 15.0, rect.center().y), vec2(30.0, 30.0));
            let mut cell = ui.new_child(egui::UiBuilder::new().max_rect(at).id_salt(("radio-remove", &s.url)).layout(egui::Layout::left_to_right(egui::Align::Center)));
            if widgets::icon_button(&mut cell, icon::X, 13.0, crate::tr!("radio-remove"), false).clicked() {
                remove = Some(s.url.clone());
                continue;
            }
        }
        if resp.clicked() {
            pick = Some(s.clone());
        }
    }
    if let Some(url) = remove {
        remove_station(app, &url);
    } else if let Some(s) = pick {
        select_station(app, snap, s);
    }
}

/// A station picked from the list: tuned in at once. The one on already plays on, or plays
/// again where it was paused or had failed.
fn select_station(app: &mut App, snap: &Snapshot, s: Station) {
    match press(snap, &s.url) {
        Press::Tune => tune(app, s),
        Press::Resume => toggle_pause(app, snap),
        Press::Nothing => {}
    }
}

/// What a press on the station streaming from `url` does.
#[derive(Debug, PartialEq)]
enum Press {
    Tune,
    /// Play where it was paused, or tune in again where the stream failed.
    Resume,
    /// It's the one on, and playing: a list's press never pauses it.
    Nothing,
}

fn press(snap: &Snapshot, url: &str) -> Press {
    match &snap.station {
        Some(on) if on.url == url && playing(snap) => Press::Nothing,
        Some(on) if on.url == url => Press::Resume,
        _ => Press::Tune,
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_press_tunes_in_at_once_and_never_pauses_the_station_on() {
        let station = |url: &str| Station { name: "Station".into(), url: url.into(), about: String::new(), added: false, logo: None };
        let on = |paused: bool, health: Health| Snapshot { station: Some(station("https://a.example/stream")), paused, live: Live { health, ..Default::default() }, ..Default::default() };
        assert_eq!(press(&Snapshot::default(), "https://a.example/stream"), Press::Tune, "nothing on");
        assert_eq!(press(&on(false, Health::Live), "https://b.example/stream"), Press::Tune, "another station");
        assert_eq!(press(&on(false, Health::Live), "https://a.example/stream"), Press::Nothing, "the one playing");
        assert_eq!(press(&on(true, Health::Live), "https://a.example/stream"), Press::Resume, "the one on, paused");
        // Given up with nothing held: tuned in again, as Try again does.
        assert_eq!(press(&on(false, Health::Failed("gone".into())), "https://a.example/stream"), Press::Resume, "the one on, failed");
    }
}
