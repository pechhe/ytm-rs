//! Stations: stations first, as a grid of tiles like the rest of the app's shelves,
//! with search at the top and songs heard as cards below. What's on plays in the player
//! bar (see `bar`).

use egui::{Rect, Sense, Ui, pos2, vec2};

use super::*;

pub(super) fn page(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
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
        search_results(app, ui);
    }
    ui.add_space(22.0);
    heading(ui, crate::tr!("radio-your-stations"));
    ui.add_space(12.0);
    station_grid(app, ui, snap);
    ui.add_space(28.0);
    follow::list(app, ui);
    ui.add_space(28.0);
    heading(ui, crate::tr!("radio-heard"));
    ui.add_space(12.0);
    heard_grid(app, ui, snap);
}

pub(super) fn grid_cols(w: f32, min: f32, gap: f32) -> (usize, f32) {
    let cols = ((w + gap) / (min + gap)).floor().max(1.0) as usize;
    (cols, (w - gap * (cols as f32 - 1.0)) / cols as f32)
}

fn station_grid(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
    let all = all_stations(app);
    tiles(app, ui, snap, &all, false);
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
