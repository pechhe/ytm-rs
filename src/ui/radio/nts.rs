//! NTS: its Infinite Mixtapes as stations, and its episodes, recently added, by genre or
//! mood, or searched for. An episode's page has its tracklist, a playlist made of it (the
//! Spotify transfer's search, review and save, from the tracklist) and its mix, opened
//! where NTS has it. What's read comes from `crate::radio::nts`, off the UI thread.

use egui::{Rect, RichText, Sense, Ui, pos2, vec2};
use ytm_core::nts::{Browse, Card, Episode, Tag};

use super::*;
use crate::radio::nts::{After, Read};

#[derive(Default)]
pub(super) struct NtsUi {
    data: crate::radio::nts::Nts,
    /// The episodes listed: recently added while none is picked.
    browse: Option<Browse>,
    /// Pages of them shown, after the first.
    more: usize,
    query: String,
    /// The episode open, by its path on NTS's site.
    episode: Option<String>,
}

impl NtsUi {
    fn browse(&self) -> Browse {
        self.browse.clone().unwrap_or(Browse::Recent)
    }

    fn pick(&mut self, browse: Browse) {
        self.browse = Some(browse);
        self.more = 0;
    }

    pub(super) fn search_for(&mut self, query: String) {
        self.episode = None;
        self.query = query.clone();
        self.pick(Browse::Search(query));
    }
}

/// A single row in Catch up; opening a card uses the full episode page.
pub(super) fn recent(app: &mut App, ui: &mut Ui) {
    match app.radio_ui.nts.data.list(&app.backend, &Browse::Recent, 1) {
        Read::Loading => widgets::loader(ui),
        Read::Failed(_) => offline(app, ui),
        Read::Ready(page) => {
            let (cols, width) = stations::grid_cols(ui.available_width(), 138., 14.);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 14.;
                for card in page.listing.cards.iter().take(cols) {
                    if episode_card(ui, card, width) {
                        app.radio_ui.nts.episode = Some(card.path.clone());
                        app.radio_ui.view = View::Nts;
                    }
                }
            });
        }
    }
}

pub(super) fn page(app: &mut App, ui: &mut Ui, snap: &Snapshot) {
    if let Some(path) = app.radio_ui.nts.episode.clone() {
        episode_page(app, ui, &path);
        return;
    }
    ui.add_space(6.0);
    heading(ui, crate::tr!("nts-episodes"));
    ui.add_space(12.0);
    browse_controls(app, ui);
    ui.add_space(12.0);
    episode_grid(app, ui);
    ui.add_space(22.0);
    heading(ui, crate::tr!("nts-mixtapes"));
    ui.add_space(2.0);
    dim(ui, crate::tr!("nts-mixtapes-about"), 13.5);
    ui.add_space(14.0);
    let mixtapes: Vec<Station> = app
        .radio_ui
        .nts
        .data
        .mixtapes(&app.backend)
        .iter()
        .map(|m| {
            let mut s = m.station();
            s.added = app.radio_ui.added.iter().any(|a| a.url == s.url);
            s
        })
        .collect();
    stations::tiles(app, ui, snap, &mixtapes, true);

}

/// Search, Recently added, and the genres and moods to browse by.
fn browse_controls(app: &mut App, ui: &mut Ui) {
    let nts = &mut app.radio_ui.nts;
    ui.horizontal(|ui| {
        let w = (ui.available_width() - 130.0).clamp(100.0, 340.0);
        let edit = ui.add(egui::TextEdit::singleline(&mut nts.query).desired_width(w).min_size(vec2(w, 36.0)).align(egui::Align2::LEFT_CENTER).hint_text(crate::tr!("nts-search-hint")));
        let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if (pill(ui, crate::tr!("radio-find-button"), Some(icon::SEARCH), false).clicked() || enter) && !nts.query.trim().is_empty() {
            nts.pick(Browse::Search(nts.query.trim().to_owned()));
        }
    });
    ui.add_space(12.0);
    let current = nts.browse();
    let mut picked = None;
    ui.horizontal_wrapped(|ui| {
        if widgets::chip(ui, crate::tr!("nts-recent"), current == Browse::Recent).clicked() {
            picked = Some(Browse::Recent);
        }
        if let Browse::Search(q) = &current {
            let _ = widgets::chip(ui, &crate::tr!("nts-searched", query = q.as_str()), true);
        }
    });
    let (genres, moods) = (nts.data.tags(&app.backend, false), nts.data.tags(&app.backend, true));
    for (label, tags, as_browse) in [(crate::tr!("nts-genres"), genres, Browse::Genre as fn(String) -> Browse), (crate::tr!("nts-moods"), moods, Browse::Mood)] {
        // Quietly left out while NTS can't be reached: the rest still works.
        let Read::Ready(tags) = tags else { continue };
        ui.add_space(12.0);
        ui.label(RichText::new(label.to_uppercase()).font(theme::bold(11.0)).color(theme::text_faint()));
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            for Tag { id, name } in tags.iter() {
                let b = as_browse(id.clone());
                if widgets::chip(ui, name, current == b).clicked() {
                    picked = Some(b);
                }
            }
        });
    }
    if let Some(b) = picked {
        nts.pick(b);
    }
}

fn episode_grid(app: &mut App, ui: &mut Ui) {
    let nts = &app.radio_ui.nts;
    let list = nts.data.list(&app.backend, &nts.browse(), nts.more + 1);
    let list = match list {
        Read::Loading => {
            widgets::loader(ui);
            return;
        }
        Read::Failed(_) => {
            offline(app, ui);
            return;
        }
        Read::Ready(p) => p,
    };
    let (after, list) = (list.after, &list.listing);
    if list.cards.is_empty() {
        dim(ui, crate::tr!("nts-none"), 13.5);
        return;
    }
    let gap = 18.0;
    let (cols, tw) = stations::grid_cols(ui.available_width(), 168.0, gap);
    let mut open = None;
    for row in list.cards.chunks(cols) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for card in row {
                if episode_card(ui, card, tw) {
                    open = Some(card.path.clone());
                }
            }
        });
        ui.add_space(16.0);
    }
    // After them: Show more; the next page on its way; or, if it couldn't be read, the
    // cards stay up and Try again asks for it now.
    match after {
        After::More(_) => {
            if pill(ui, crate::tr!("nts-more"), None, false).clicked() {
                app.radio_ui.nts.more += 1;
            }
        }
        After::Loading => widgets::loader(ui),
        After::Failed(_) => offline(app, ui),
        After::End => {}
    }
    if open.is_some() {
        app.radio_ui.nts.episode = open;
    }
}

/// An episode in a list: its picture, title, and when and where it aired. Whether it was
/// pressed.
fn episode_card(ui: &mut Ui, card: &Card, tw: f32) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(tw, tw + 50.0), Sense::click());
    let resp = widgets::named(resp, &card.title).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
    let art = Rect::from_min_size(rect.min, vec2(tw, tw));
    picture(ui, art, card.image.as_deref());
    if h > 0.0 {
        widgets::fill_rounded(ui, art, art_radius(art), theme::shade(0.18 * h));
    }
    widgets::text_at(ui, pos2(rect.left() + 2.0, art.bottom() + 8.0), &card.title, theme::semibold(14.5), theme::text(), tw - 4.0);
    widgets::text_at(ui, pos2(rect.left() + 2.0, art.bottom() + 27.0), &aired(card.date.as_deref(), &card.location), theme::regular(12.5), theme::text_dim(), tw - 4.0);
    resp.clicked()
}

fn picture(ui: &Ui, rect: Rect, url: Option<&str>) {
    let radius = art_radius(rect);
    widgets::fill_rounded(ui, rect, radius, theme::glass(0.09));
    if let Some(url) = url {
        let whole = Rect::from_min_max(egui::Pos2::ZERO, pos2(1.0, 1.0));
        widgets::paint_remote(ui, url, rect, radius, whole, Color32::WHITE);
    }
}

/// "Dec 4, 2026 · Paris", or what there is of it, in the app's language (`nts-aired-date`).
fn aired(date: Option<&str>, location: &str) -> String {
    use chrono::Datelike;
    let date = date.and_then(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").ok()).map(|d| {
        // The year as it's written, not as a number (no "2,026").
        crate::tr!("nts-aired-date", month = super::follow::month_short(d.month0()), day = d.day(), year = d.year().to_string())
    });
    [date.as_deref().unwrap_or_default(), location].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
}

/// NTS can't be reached and nothing was kept: says so, with a way to ask again.
fn offline(app: &mut App, ui: &mut Ui) {
    dim(ui, crate::tr!("nts-offline"), 13.5);
    ui.add_space(8.0);
    if pill(ui, crate::tr!("ui-try-again"), None, false).clicked() {
        app.radio_ui.nts.data.retry();
    }
}

fn episode_page(app: &mut App, ui: &mut Ui, path: &str) {
    ui.add_space(6.0);
    if pill(ui, crate::tr!("nts-back"), Some(icon::CHEVRON_LEFT), false).clicked() {
        app.radio_ui.nts.episode = None;
        return;
    }
    ui.add_space(18.0);
    let ep = match app.radio_ui.nts.data.episode(&app.backend, path) {
        Read::Loading => {
            widgets::loader(ui);
            return;
        }
        Read::Failed(_) => {
            offline(app, ui);
            return;
        }
        Read::Ready(ep) => ep,
    };
    let (mut make, mut listen) = (false, None);
    let songs = ep.tracklist.iter().filter(|r| ytm_core::nts::song_of(r).is_some()).count();
    ui.horizontal_top(|ui| {
        let side = 220.0_f32.min(ui.available_width() * 0.35);
        let (art, _) = ui.allocate_exact_size(vec2(side, side), Sense::hover());
        picture(ui, art, ep.image.as_deref());
        ui.add_space(24.0);
        ui.vertical(|ui| {
            ui.set_max_width(620.0_f32.min(ui.available_width()));
            ui.add_space(4.0);
            ui.label(RichText::new(&ep.title).font(theme::bold(30.0)).color(theme::text()));
            ui.add_space(4.0);
            dim(ui, &aired(ep.date.as_deref(), &ep.location), 14.0);
            let tags: Vec<&str> = ep.genres.iter().chain(&ep.moods).map(String::as_str).collect();
            if !tags.is_empty() {
                ui.add_space(2.0);
                ui.label(RichText::new(tags.join(" · ")).font(theme::regular(13.0)).color(theme::text_faint()));
            }
            if !ep.description.is_empty() {
                ui.add_space(10.0);
                ui.label(RichText::new(&ep.description).font(theme::regular(14.0)).color(theme::text()));
            }
            ui.add_space(16.0);
            let mut play_in_app = false;
            let mut toggle_follow = None;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                if ep.listen_url().is_some()
                    && pill(ui, crate::tr!("radio-play-in-app"), Some(icon::PLAY), true).clicked()
                {
                    play_in_app = true;
                }
                if songs > 0 {
                    make = pill(ui, crate::tr!("nts-make-playlist"), Some(icon::LIST_PLUS), false).on_hover_text(crate::tr!("nts-make-playlist-tip")).clicked();
                }
                let slug = path.split('/').nth(1).map(str::to_owned);
                let show = ytm_core::radio::shows::Show {
                    title: ep.title.clone(),
                    hosts: None,
                    start_ms: crate::radio::now_ms(),
                    end_ms: crate::radio::now_ms() + 3_600_000,
                    about: (!ep.description.is_empty()).then(|| ep.description.clone()),
                    image: ep.image.clone(),
                    key: slug,
                    details: None,
                };
                let followed_id = app.radio.alerts.followed(crate::radio::on_demand::NTS_STATION_URL, &show);
                let (fl, fi) = if followed_id.is_some() {
                    (crate::tr!("radio-following"), icon::CHECK)
                } else {
                    (crate::tr!("radio-follow"), icon::PLUS)
                };
                if pill(ui, fl, Some(fi), followed_id.is_some()).clicked() {
                    toggle_follow = Some((show, followed_id));
                }
                if let Some(l) = ep.listen_url() {
                    let place = match l.source.as_str() {
                        "soundcloud" => "SoundCloud",
                        "mixcloud" => "Mixcloud",
                        _ => "NTS",
                    };
                    if pill(ui, crate::tr!("nts-listen"), Some(icon::HEADPHONES), false).on_hover_text(crate::tr!("nts-listen-on", place = place)).clicked() {
                        listen = Some(l.url.clone());
                    }
                }
            });
            if play_in_app {
                let slug = path.split('/').nth(1).map(str::to_owned);
                let od = crate::radio::on_demand::OnDemandEpisode {
                    source: crate::radio::on_demand::EpisodeSource::Nts,
                    show_title: ep.title.clone(),
                    episode_title: ep.title.clone(),
                    show_key: slug,
                    station_name: "NTS".to_owned(),
                    date_label: ep.date.clone().unwrap_or_default(),
                    synopsis: (!ep.description.is_empty()).then(|| ep.description.clone()),
                    image_url: ep.image.clone(),
                    web_url: ep.listen.first().map(|l| l.url.clone()),
                    stream_hints: ep.listen.iter().map(|l| l.url.clone()).collect(),
                };
                app.radio_ui.on_demand.start_play(&app.backend, od);
            }
            if let Some((show, id)) = toggle_follow {
                match id {
                    Some(id) => app.radio.alerts.unfollow(&id),
                    None => app.radio.alerts.follow(crate::radio::on_demand::NTS_STATION_URL, "NTS", &show),
                }
            }
        });
    });
    ui.add_space(12.0);
    shows_hub::status_banner(app, ui);
    ui.add_space(16.0);
    tracklist(ui, &ep);
    if let Some(url) = listen {
        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
    }
    if make {
        make_playlist(app, path, &ep);
    }
}

/// The tracklist, with when each song comes in the mix where NTS has it. A row naming no
/// song (an unreleased "ID") is dimmed: there's nothing to look for.
fn tracklist(ui: &mut Ui, ep: &Episode) {
    ui.horizontal(|ui| {
        heading(ui, crate::tr!("nts-tracklist"));
        if !ep.tracklist.is_empty() {
            ui.add_space(8.0);
            dim(ui, &crate::tr!("nts-tracks", count = ep.tracklist.len()), 13.5);
        }
    });
    ui.add_space(8.0);
    if ep.tracklist.is_empty() {
        dim(ui, crate::tr!("nts-no-tracklist"), 13.5);
        return;
    }
    let timed = ep.tracklist.iter().any(|r| r.offset_s.is_some());
    for row in &ep.tracklist {
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 46.0), Sense::hover());
        if resp.hovered() {
            ui.painter().rect_filled(rect, 8.0, theme::glass(0.04));
        }
        let named = ytm_core::nts::song_of(row).is_some();
        let (ink, dim_ink) = if named { (theme::text(), theme::text_dim()) } else { (theme::text_faint(), theme::text_faint()) };
        let mut x = rect.left() + 8.0;
        if timed {
            let at = row.offset_s.map(clock_of).unwrap_or_default();
            ui.painter().text(pos2(x, rect.center().y), egui::Align2::LEFT_CENTER, at, theme::regular(12.5), theme::text_faint());
            x += 72.0;
        }
        let w = rect.right() - x - 8.0;
        widgets::text_at(ui, pos2(x, rect.top() + 6.0), &row.title, theme::semibold(13.5), ink, w);
        widgets::text_at(ui, pos2(x, rect.top() + 25.0), &row.artist, theme::regular(12.5), dim_ink, w);
    }
}

/// Seconds into a mix as "4:05" or "1:02:30".
fn clock_of(s: u32) -> String {
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

/// The tracklist matched on YouTube Music and saved as a private playlist named for the
/// episode, as a Spotify playlist is copied: its progress, review and result on the
/// transfer's page. One already running is shown instead. Signed out, there's nowhere to
/// save it: said, as for any new playlist, rather than started to fail.
fn make_playlist(app: &mut App, path: &str, ep: &Episode) {
    if !app.logged_in && !app.transfer.running() {
        app.toast(crate::tr!("status-sign-in-create"));
        return;
    }
    if !app.transfer.running() {
        let source = crate::transfer::spotify::Source::Nts(path.to_owned());
        app.transfer.start(&app.backend, source, crate::transfer::Dest::Playlist(ep.playlist_name()), false);
    }
    app.actions.push(Action::Go(Page::Transfer));
}

/// Radio's NTS view, at the episode at `path` if there's one: back from a playlist made
/// of it, say.
pub(in crate::ui) fn show(app: &mut App, path: Option<String>) {
    app.radio_ui.next_view = Some(View::Nts);
    app.radio_ui.nts.episode = path;
    app.actions.push(Action::Go(Page::Radio));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn when_a_song_comes_in_the_mix_and_when_it_aired() {
        assert_eq!(clock_of(18), "0:18");
        assert_eq!(clock_of(1962), "32:42");
        assert_eq!(clock_of(7015), "1:56:55");
        assert_eq!(aired(Some("2026-12-04"), "Paris"), "Dec 4, 2026 · Paris");
        assert_eq!(aired(None, "Paris"), "Paris");
        assert_eq!(aired(Some("2026-12-04"), ""), "Dec 4, 2026");
        assert_eq!(aired(Some("not a date"), ""), "");
    }

    #[test]
    fn a_new_list_starts_from_its_first_page() {
        let mut nts = NtsUi::default();
        assert_eq!(nts.browse(), Browse::Recent);
        nts.more = 3;
        nts.pick(Browse::Mood("sedative".into()));
        assert_eq!((nts.browse(), nts.more), (Browse::Mood("sedative".into()), 0));
    }
}
