//! Album lists: albums put together by hand (a manual list, in its order) or by rules (a
//! smart list: stars, when saved, liked songs, the first like, artist, year and genre),
//! kept here with the library's saved albums and their genres (MusicBrainz's and
//! Spotify's). They're in Library › Albums, under their own heading in the sidebar, and
//! each has a page: a smart one's rules are edited there, a manual one's albums picked.

use std::collections::{HashMap, HashSet};

use egui::{RichText, Ui, vec2};
use ytm_core::album_list::{self, AlbumField, AlbumGroup, AlbumInput, AlbumList, AlbumMatch, AlbumNode, AlbumSection, AlbumSeries, AlbumSort};
use ytm_core::series::{WindowUnit, YearRule};

use super::pages::{setting_row, settings_card, toggle};
use super::smart_playlists::{mosaic, op_word, period_label, span, unit_label, year_label};
use super::widgets::{self, pill};
use super::{Action, App, LibTab, Page};
use crate::library_db::now_unix;
use crate::model::{Card, CoverKind, Target, Thumb};
use crate::smart_playlist::{RuleOp, format_date};
use crate::theme::{self, icon};

/// What album lists are made of, and what's being done to one.
#[derive(Default)]
pub struct AlbumListsState {
    pub lists: Vec<AlbumList>,
    /// Every album known, with its stars and liked songs: what rules match on.
    matches: Vec<AlbumMatch>,
    /// Each saved list's albums now, by id.
    sections: HashMap<String, Vec<AlbumSection>>,
    cards: Vec<Card>,
    /// The saved albums' genres, most common first: what a Genre rule offers.
    genres: Vec<String>,
    /// The list being made or edited, on its page.
    editing: Option<Editing>,
    /// A manual list's albums being picked, on its page.
    picker: Option<Picker>,
    dirty: bool,
    /// The smart playlists' library and the genre lookups this was made from.
    seen: Option<(u64, u64)>,
    looked_up: bool,
}

struct Editing {
    list: AlbumList,
    /// Not saved yet: Cancel forgets it.
    new: bool,
    /// A repeating list's names for its windows, as typed (commas, spaces and all).
    labels: String,
}

impl Editing {
    fn new(list: AlbumList, new: bool) -> Self {
        let labels = list.series.as_ref().map(|s| s.labels.join(", ")).unwrap_or_default();
        Self { list, new, labels }
    }
}

struct Picker {
    list: String,
    query: String,
    picked: Vec<String>,
}

impl AlbumListsState {
    /// Read everything again on the next frame (lists, albums, stars or likes changed).
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// Album lists as cards, for the sidebar and Library › Albums: oldest made first.
    pub fn cards(&self) -> &[Card] {
        &self.cards
    }

    fn list(&self, id: &str) -> Option<&AlbumList> {
        self.lists.iter().find(|l| l.id == id)
    }

    /// A list's name and its albums' ids, in its order, each once: the draft's, while it's
    /// being edited (an unsaved one too), else the saved list's. `None`: it has none.
    fn to_play(&self, id: &str, now: i64) -> Option<(String, Vec<String>)> {
        let draft = self.editing.as_ref().map(|e| &e.list).filter(|l| l.id == id);
        let (name, sections) = match draft {
            Some(list) => (list.name.clone(), album_list::evaluate_matches(list, &self.matches, now).ok()?),
            None => (self.list(id)?.name.clone(), self.sections.get(id)?.clone()),
        };
        let mut seen = HashSet::new();
        let albums: Vec<String> = sections.iter().flat_map(|s| &s.albums).map(|m| m.album.browse_id.clone()).filter(|a| seen.insert(a.clone())).collect();
        (!albums.is_empty()).then_some((name, albums))
    }

    /// The manual lists, which albums can be put in.
    fn manual(&self) -> impl Iterator<Item = &AlbumList> {
        self.lists.iter().filter(|l| !l.is_smart())
    }

    fn reload(&mut self, db: &crate::library_db::LibraryDb, tracks: &[crate::library_db::TrackRecord], now: i64) {
        self.lists = db.album_lists().inspect_err(|e| log::warn!("album lists: {e:#}")).unwrap_or_default();
        let albums = db.saved_albums().inspect_err(|e| log::warn!("saved albums: {e:#}")).unwrap_or_default();
        let ratings = db.album_ratings().unwrap_or_default();
        self.genres = album_list::known_genres(&albums);
        self.matches = album_list::album_matches(&albums, &ratings, tracks);
        self.sections = self.lists.iter().filter_map(|l| Some((l.id.clone(), album_list::evaluate_matches(l, &self.matches, now).ok()?))).collect();
        self.cards = self.lists.iter().map(|l| card(l, self.sections.get(&l.id).map(Vec::as_slice).unwrap_or_default())).collect();
    }
}

/// A list's card: its name, what it is and how many albums, its first albums' covers.
fn card(list: &AlbumList, sections: &[AlbumSection]) -> Card {
    let mut seen = HashSet::new();
    let albums: Vec<&AlbumMatch> = sections.iter().flat_map(|s| &s.albums).filter(|m| seen.insert(m.album.browse_id.as_str())).collect();
    let subtitle = if list.is_smart() { crate::tr!("album-list-smart-card", count = albums.len()) } else { crate::tr!("album-list-card", count = albums.len()) };
    // A mosaic is marked smart (its sparkles): a hand-picked list shows its first cover.
    let (thumbs, cover_kind) = if list.is_smart() {
        (Vec::new(), mosaic(albums.iter().filter_map(|m| m.album.art_url.as_deref())))
    } else {
        let first = albums.iter().find_map(|m| m.album.art_url.clone());
        (first.into_iter().map(|url| Thumb { url, width: 544, height: 544 }).collect(), CoverKind::Image)
    };
    Card {
        title: list.name.clone(),
        subtitle,
        thumbs,
        cover_kind,
        target: Target::AlbumList(list.id.clone()),
        round: false,
        links: Vec::new(),
        album: None,
    }
}

/// An album of a list as a card: it opens the album, as any album's does.
fn album_card(m: &AlbumMatch) -> Card {
    let a = &m.album;
    let subtitle = [a.artist.clone(), a.year.map(|y| y.to_string()).unwrap_or_default()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" • ");
    Card {
        title: a.title.clone(),
        subtitle,
        thumbs: a.art_url.iter().map(|url| Thumb { url: url.clone(), width: 544, height: 544 }).collect(),
        cover_kind: CoverKind::Image,
        target: Target::Album(a.browse_id.clone()),
        round: false,
        links: Vec::new(),
        album: None,
    }
}

/// What's said under an album in a list: its stars, liked songs and first genres.
fn caption(m: &AlbumMatch) -> String {
    let mut parts = Vec::new();
    if let Some(s) = m.stars {
        parts.push("★".repeat(usize::from(s.min(5))));
    }
    if m.liked_songs > 0 {
        parts.push(crate::tr!("album-list-liked-songs", count = m.liked_songs));
    }
    let genres = m.album.genres.all();
    if !genres.is_empty() {
        parts.push(genres.iter().take(2).cloned().collect::<Vec<_>>().join(", "));
    }
    parts.join(" · ")
}

/// A saved album's card in Library › Albums, as an album to keep: its id, title, artist,
/// cover and year (its subtitle's "Album • Artist • 2019").
pub fn album_input(c: &Card) -> Option<AlbumInput> {
    let Target::Album(id) = &c.target else { return None };
    let parts: Vec<&str> = c.subtitle.split('•').map(str::trim).filter(|p| !p.is_empty()).collect();
    let year = parts.iter().rev().find_map(|p| p.parse::<i32>().ok().filter(|y| (1000..=2999).contains(y)));
    let artist = if c.links.is_empty() {
        // "Album • Artist • 2019", or "Artist • 2019".
        let words: Vec<&str> = parts.iter().copied().filter(|p| p.parse::<i32>().is_err()).collect();
        words.get(usize::from(words.len() > 1)).copied().unwrap_or_default().to_owned()
    } else {
        c.links.iter().map(|l| l.name.as_str()).collect::<Vec<_>>().join(", ")
    };
    Some(AlbumInput { browse_id: id.clone(), title: c.title.clone(), artist, art_url: c.thumbs.last().map(|t| t.url.clone()), year })
}

/// Every frame: everything read again when the songs, the lists or the albums changed,
/// and the first time, MusicBrainz asked about albums whose genres aren't known yet.
pub fn logic(app: &mut App) {
    let seen = (app.smart_ui.generation(), crate::musicbrainz::generation());
    let s = &mut app.album_ui;
    if !s.dirty && s.seen == Some(seen) {
        return;
    }
    s.seen = Some(seen);
    s.dirty = false;
    s.reload(&app.library_db, &app.smart_ui.library.tracks, now_unix());
    if !s.looked_up {
        s.looked_up = true;
        crate::musicbrainz::enrich(&app.backend, app.library_db.clone());
    }
}

/// The library's saved albums as just read: kept with when each was first seen saved, and
/// the new ones' genres looked up.
pub fn library_read(app: &mut App, albums: &[Card]) {
    let inputs: Vec<AlbumInput> = albums.iter().filter_map(album_input).collect();
    match app.library_db.sync_saved_albums(&inputs, now_unix()) {
        Ok(true) => {
            app.album_ui.mark_dirty();
            crate::musicbrainz::enrich(&app.backend, app.library_db.clone());
        }
        Ok(false) => {}
        Err(e) => log::warn!("saved albums: {e:#}"),
    }
}

/// Make a list, named, and open it: a smart one's rules to edit, a manual one's albums to
/// pick.
pub fn create(app: &mut App, smart: bool, albums: &[AlbumInput]) {
    let id = format!("{}{}", album_list::ID_PREFIX, uuid::Uuid::new_v4());
    let now = now_unix();
    if smart {
        let list = AlbumList::smart(id.clone(), crate::tr!("album-list-smart-default-name"), now);
        app.album_ui.editing = Some(Editing::new(list, true));
    } else {
        let n = app.album_ui.manual().count() + 1;
        let list = AlbumList::manual(id.clone(), crate::tr!("album-list-default-name", count = n), now);
        if let Err(e) = app.library_db.save_album_list(&list) {
            log::warn!("new album list: {e:#}");
            return;
        }
        app.album_ui.mark_dirty();
        if albums.is_empty() {
            app.album_ui.picker = Some(Picker { list: id.clone(), query: String::new(), picked: Vec::new() });
        } else {
            add_albums(app, &id, albums);
        }
    }
    app.go(Page::AlbumList(id));
}

/// Put albums at the end of a manual list.
pub fn add(app: &mut App, list: &str, albums: &[AlbumInput]) {
    match app.library_db.add_to_album_list(list, albums, now_unix()) {
        Ok(added) => {
            app.album_ui.mark_dirty();
            let name = app.album_ui.list(list).map(|l| l.name.clone()).unwrap_or_default();
            app.toast(if added { crate::tr!("album-list-added", name = name) } else { crate::tr!("album-list-already-in", name = name) });
        }
        Err(e) => log::warn!("add to album list: {e:#}"),
    }
}

/// Play a list's albums one after another (shuffled: in any order), or queue them: asked
/// for together, so they play in the list's order whichever's songs come first.
pub fn play(app: &mut App, id: &str, shuffle: bool, queue: Option<bool>) {
    let Some((title, mut albums)) = app.album_ui.to_play(id, now_unix()) else { return };
    if shuffle {
        albums.sort_by_key(|_| uuid::Uuid::new_v4());
    }
    let target = Target::AlbumList(id.to_owned());
    // One answer each: an ask whose answer never came (it failed) gives way.
    app.queue_pending.retain(|(p, _)| *p != target);
    match queue {
        Some(next) => app.queue_pending.push((target.clone(), next)),
        None => {
            app.toast(crate::tr!("status-starting-playback"));
            app.drop_pending_play();
            app.play_pending = Some((target.clone(), false));
        }
    }
    app.backend.request(crate::backend::Req::PlayAlbums { target, title, albums });
}

fn save(app: &mut App, list: &AlbumList) -> bool {
    match app.library_db.save_album_list(list) {
        Ok(()) => {
            app.album_ui.mark_dirty();
            true
        }
        Err(e) => {
            log::warn!("save album list: {e:#}");
            app.toast(crate::tr!("album-list-save-error"));
            false
        }
    }
}

fn delete(app: &mut App, id: &str) {
    if let Err(e) = app.library_db.delete_album_list(id) {
        log::warn!("delete album list {id}: {e:#}");
        return;
    }
    app.album_ui.editing = None;
    app.album_ui.picker = None;
    app.album_ui.mark_dirty();
    app.go(Page::Library(LibTab::Albums));
}

// ------------------------------------------------------------------ Library › Albums

/// Library › Albums' album lists, above its albums, under their own heading.
pub fn library_section(state: &AlbumListsState, ui: &mut Ui, acts: &mut Vec<Action>) {
    if state.cards.is_empty() {
        return;
    }
    heading(ui, crate::tr!("album-lists-heading"));
    let order: Vec<usize> = (0..state.cards.len()).collect();
    super::pages::library_cards(ui, &state.cards, &order, None, acts);
    ui.add_space(26.0);
    heading(ui, crate::tr!("nav-albums"));
}

fn heading(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).font(theme::semibold(18.0)).color(theme::text()));
    ui.add_space(12.0);
}

/// Library's album cards, each with "Add to album list" in its menu.
pub fn album_cards(state: &AlbumListsState, ui: &mut Ui, cards: &[Card], order: &[usize], acts: &mut Vec<Action>) {
    let g = super::arrive::group(ui, "library-grid");
    super::pages::library_grid(ui, order.len(), |ui, k| {
        let c = &cards[order[k]];
        let mut added = Vec::new();
        let mut card_acts = Vec::new();
        let mut menu = |ui: &mut Ui| add_to_menu(state, ui, c, &mut added);
        super::arrive::item(ui, g, k, 16.0, |ui| {
            let extras = widgets::CardExtras { menu: Some(&mut menu), ..Default::default() };
            widgets::card_with(ui, c.into(), super::pages::CARD, false, None, &mut card_acts, extras);
        });
        acts.extend(card_acts);
        acts.extend(added);
    });
}

/// "Add to album list": the manual lists, and a new one.
pub fn add_to_menu(state: &AlbumListsState, ui: &mut Ui, c: &Card, acts: &mut Vec<Action>) {
    let Some(album) = album_input(c) else { return };
    ui.menu_button(crate::tr!("album-list-add-to"), |ui| {
        widgets::menu_body(ui, 200.0);
        for l in state.manual() {
            if widgets::menu_action(ui, Some(if l.contains(&album.browse_id) { icon::CHECK } else { icon::LIST_MUSIC }), &l.name) {
                acts.push(Action::AddToAlbumList(l.id.clone(), vec![album.clone()]));
            }
        }
        if state.manual().next().is_some() {
            widgets::menu_divider(ui);
        }
        if widgets::menu_action(ui, Some(icon::PLUS), crate::tr!("album-list-new")) {
            acts.push(Action::NewAlbumList { smart: false, albums: vec![album.clone()] });
        }
    });
}

// ------------------------------------------------------------------ A list's page

/// A list's page: its albums (a section a window, for a repeating one), with its rules
/// to edit or its albums to pick.
pub fn page(app: &mut App, ui: &mut Ui, id: &str) {
    if app.album_ui.editing.as_ref().is_some_and(|e| e.list.id != id) {
        // Left for another page: what wasn't saved goes.
        app.album_ui.editing = None;
    }
    if app.album_ui.picker.as_ref().is_some_and(|p| p.list != id) {
        app.album_ui.picker = None;
    }
    let s = &app.album_ui;
    let shown = s.editing.as_ref().map(|e| e.list.clone()).or_else(|| s.list(id).cloned());
    let Some(list) = shown else {
        ui.add_space(20.0);
        ui.label(RichText::new(crate::tr!("album-list-gone")).color(theme::text_dim()));
        return;
    };
    let editing = s.editing.is_some();
    // A draft shows what it would hold; a saved list what it holds.
    let sections = if editing { album_list::evaluate_matches(&list, &s.matches, now_unix()).unwrap_or_default() } else { s.sections.get(id).cloned().unwrap_or_default() };
    let shown_card = card(&list, &sections);
    let count = sections.iter().flat_map(|s| &s.albums).map(|m| m.album.browse_id.as_str()).collect::<HashSet<_>>().len();

    // ---- Header: the covers, its name and what it is, and its buttons.
    let mut edit = false;
    let mut pick = false;
    let mut delete_it = false;
    ui.horizontal(|ui| {
        let (img, _) = ui.allocate_exact_size(vec2(160.0, 160.0), egui::Sense::hover());
        widgets::paint_cover_kind(ui, img, &shown_card.cover_kind, &shown_card.thumbs, theme::card_radius(), 1.0);
        ui.add_space(22.0);
        ui.vertical(|ui| {
            ui.add_space(26.0);
            let kind = if list.is_smart() { crate::tr!("album-list-smart-kind") } else { crate::tr!("album-list-kind") };
            ui.label(RichText::new(kind.to_uppercase()).font(theme::semibold(12.0)).color(theme::text_dim()));
            ui.label(RichText::new(&list.name).font(theme::bold(34.0)).color(theme::text()));
            let mut about = vec![crate::tr!("album-list-count", count = count)];
            if list.series.is_some() {
                about.push(crate::tr!("album-list-sections", count = sections.len()));
            }
            ui.label(RichText::new(about.join(" • ")).font(theme::regular(13.5)).color(theme::text_faint()));
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
                let target = Target::AlbumList(list.id.clone());
                // What's shown plays (a draft's albums too, not saved yet); nothing shown, nothing to play.
                let playable = count > 0;
                if ui.add_enabled_ui(playable, |ui| pill(ui, crate::tr!("ui-play"), Some(icon::PLAY), true)).inner.clicked() && playable {
                    app.actions.push(Action::PlayCollection(target.clone(), false));
                }
                if ui.add_enabled_ui(playable, |ui| pill(ui, crate::tr!("ui-shuffle"), Some(icon::SHUFFLE), false)).inner.clicked() && playable {
                    app.actions.push(Action::PlayCollection(target.clone(), true));
                }
                if !editing && list.is_smart() && pill(ui, crate::tr!("smart-edit-rules"), Some(icon::SPARKLES), false).clicked() {
                    edit = true;
                }
                if !editing && !list.is_smart() && app.album_ui.picker.is_none() && pill(ui, crate::tr!("album-list-add-albums"), Some(icon::PLUS), false).clicked() {
                    pick = true;
                }
                if !editing {
                    let more = widgets::more_pill(ui, crate::tr!("ui-more-options"));
                    widgets::menu_popup(&more).show(|ui| {
                        widgets::menu_body(ui, 190.0);
                        if !list.is_smart() && widgets::menu_action(ui, Some(icon::SETTINGS), crate::tr!("album-list-rename")) {
                            edit = true;
                        }
                        if count > 0 {
                            if widgets::menu_action(ui, Some(icon::SKIP_FORWARD), crate::tr!("player-play-next")) {
                                app.actions.push(Action::QueueCollection(target.clone(), true));
                            }
                            if widgets::menu_action(ui, Some(icon::LIST_MUSIC), crate::tr!("ui-add-queue")) {
                                app.actions.push(Action::QueueCollection(target.clone(), false));
                            }
                        }
                        widgets::menu_divider(ui);
                        if widgets::menu_action(ui, Some(icon::TRASH_2), crate::tr!("ui-delete")) {
                            delete_it = true;
                        }
                    });
                }
            });
        });
    });
    ui.add_space(22.0);
    if delete_it {
        delete(app, &list.id);
        return;
    }
    if edit {
        app.album_ui.editing = Some(Editing::new(list.clone(), false));
    }
    if pick {
        app.album_ui.picker = Some(Picker { list: list.id.clone(), query: String::new(), picked: Vec::new() });
    }
    if app.album_ui.editing.is_some() {
        editor(app, ui);
        ui.add_space(18.0);
    } else if app.album_ui.picker.is_some() {
        picker(app, ui, &list);
        ui.add_space(18.0);
    }

    if count == 0 {
        let none = if list.is_smart() { crate::tr!("album-list-no-matches") } else { crate::tr!("album-list-empty") };
        ui.label(RichText::new(none).font(theme::regular(13.5)).color(theme::text_dim()));
        return;
    }
    let manual = !list.is_smart() && !editing;
    let mut change: Option<(usize, Option<usize>)> = None;
    for (si, section) in sections.iter().enumerate() {
        if list.series.is_some() {
            if section.albums.is_empty() {
                continue;
            }
            let title = crate::tr!("album-list-section", name = section.name.as_str(), count = section.albums.len());
            heading(ui, &title);
        }
        let cards: Vec<Card> = section.albums.iter().map(album_card).collect();
        let captions: Vec<String> = section.albums.iter().map(caption).collect();
        let g = super::arrive::group(ui, ("album-list", si));
        let last = cards.len().saturating_sub(1);
        let acts = &mut app.actions;
        super::pages::library_grid(ui, cards.len(), |ui, k| {
            let mut card_acts = Vec::new();
            let mut menu = |ui: &mut Ui| {
                if !manual {
                    return;
                }
                if k > 0 && widgets::menu_action(ui, Some(icon::CHEVRON_UP), crate::tr!("album-list-move-up")) {
                    change = Some((k, Some(k - 1)));
                }
                if k < last && widgets::menu_action(ui, Some(icon::CHEVRON_DOWN), crate::tr!("album-list-move-down")) {
                    change = Some((k, Some(k + 1)));
                }
                if widgets::menu_action(ui, Some(icon::X), crate::tr!("album-list-remove")) {
                    change = Some((k, None));
                }
            };
            let caption = (!captions[k].is_empty()).then_some(captions[k].as_str());
            super::arrive::item(ui, g, k, 16.0, |ui| {
                let extras = widgets::CardExtras { caption, menu: manual.then_some(&mut menu as &mut dyn FnMut(&mut Ui)), ..Default::default() };
                widgets::card_with(ui, (&cards[k]).into(), super::pages::CARD, false, None, &mut card_acts, extras);
            });
            acts.extend(card_acts);
        });
        ui.add_space(26.0);
    }
    if let Some((from, to)) = change {
        let mut changed = list.clone();
        let now = now_unix();
        match to {
            Some(to) => changed.move_item(from, to, now),
            None => {
                let id = changed.items.get(from).map(|i| i.album_id.clone()).unwrap_or_default();
                changed.remove(&id, now);
            }
        }
        save(app, &changed);
    }
}

// ------------------------------------------------------------------ Picking albums

/// A manual list's albums to pick: the saved albums not in it yet, found by title or
/// artist, ticked and added together.
fn picker(app: &mut App, ui: &mut Ui, list: &AlbumList) {
    let mut add = false;
    let mut cancel = false;
    let s = &mut app.album_ui;
    let Some(p) = s.picker.as_mut() else { return };
    let query = p.query.to_lowercase();
    let offered: Vec<&AlbumMatch> = s
        .matches
        .iter()
        .filter(|m| m.album.saved_at.is_some() && !list.contains(&m.album.browse_id))
        .filter(|m| query.is_empty() || m.album.title.to_lowercase().contains(&query) || m.album.artist.to_lowercase().contains(&query))
        .collect();
    settings_card(ui, |ui| {
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(crate::tr!("album-list-pick")).font(theme::semibold(15.0)).color(theme::text()));
            ui.add_space(12.0);
            ui.add(egui::TextEdit::singleline(&mut p.query).desired_width(260.0).hint_text(crate::tr!("album-list-pick-find")));
        });
        ui.add_space(10.0);
        if offered.is_empty() {
            ui.label(RichText::new(crate::tr!("album-list-pick-none")).font(theme::regular(13.0)).color(theme::text_dim()));
        }
        egui::ScrollArea::vertical().id_salt("album-pick").max_height(320.0).auto_shrink([false, true]).show(ui, |ui| {
            for m in &offered {
                let a = &m.album;
                let mut on = p.picked.contains(&a.browse_id);
                ui.horizontal(|ui| {
                    let (img, _) = ui.allocate_exact_size(vec2(40.0, 40.0), egui::Sense::hover());
                    let thumbs: Vec<Thumb> = a.art_url.iter().map(|url| Thumb { url: url.clone(), width: 226, height: 226 }).collect();
                    widgets::paint_cover(ui, img, &thumbs, theme::thumb_radius(), 1.0);
                    ui.add_space(8.0);
                    let label = format!("{}\n{}", a.title, [a.artist.clone(), a.year.map(|y| y.to_string()).unwrap_or_default()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" • "));
                    if ui.checkbox(&mut on, RichText::new(label).font(theme::regular(13.5)).color(theme::text())).changed() {
                        if on {
                            p.picked.push(a.browse_id.clone());
                        } else {
                            p.picked.retain(|id| *id != a.browse_id);
                        }
                    }
                });
                ui.add_space(4.0);
            }
        });
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = crate::tr!("album-list-pick-add", count = p.picked.len());
                if ui.add_enabled_ui(!p.picked.is_empty(), |ui| pill(ui, &label, None, true)).inner.clicked() {
                    add = true;
                }
                ui.add_space(6.0);
                if pill(ui, crate::tr!("ui-done"), None, false).clicked() {
                    cancel = true;
                }
            });
        });
        ui.add_space(10.0);
    });
    if add {
        let picked = app.album_ui.picker.as_mut().map(|p| std::mem::take(&mut p.picked)).unwrap_or_default();
        let albums: Vec<AlbumInput> = picked
            .iter()
            .filter_map(|id| app.album_ui.matches.iter().find(|m| &m.album.browse_id == id))
            .map(|m| AlbumInput { browse_id: m.album.browse_id.clone(), title: m.album.title.clone(), artist: m.album.artist.clone(), art_url: m.album.art_url.clone(), year: m.album.year })
            .collect();
        add_albums(app, &list.id, &albums);
    } else if cancel {
        app.album_ui.picker = None;
    }
}

fn add_albums(app: &mut App, list: &str, albums: &[AlbumInput]) {
    if let Err(e) = app.library_db.add_to_album_list(list, albums, now_unix()) {
        log::warn!("add to album list: {e:#}");
    }
    app.album_ui.mark_dirty();
}

// ------------------------------------------------------------------ Editing

/// A list's name, and a smart one's rules, order, limit and repeating window, with how
/// many albums they'd hold.
fn editor(app: &mut App, ui: &mut Ui) {
    let mut save_it = false;
    let mut cancel = false;
    let now = now_unix();
    let s = &mut app.album_ui;
    let genres = &s.genres;
    let matches = &s.matches;
    let Some(e) = s.editing.as_mut() else { return };
    let smart = e.list.is_smart();
    let valid = album_list::list_valid(&e.list, now);
    settings_card(ui, |ui| {
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(crate::tr!("smart-name-label")).font(theme::semibold(13.5)).color(theme::text()));
            ui.add(egui::TextEdit::singleline(&mut e.list.name).desired_width(260.0));
            if smart {
                ui.add_space(12.0);
                if widgets::chip(ui, crate::tr!("smart-match-all"), e.list.match_all).clicked() {
                    e.list.match_all = true;
                }
                if widgets::chip(ui, crate::tr!("smart-match-any"), !e.list.match_all).clicked() {
                    e.list.match_all = false;
                }
            }
        });
        if smart {
            ui.add_space(10.0);
            nodes(ui, &mut e.list.rules, genres, true);
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                add_buttons(ui, &mut e.list.rules);
                ui.add_space(12.0);
                ui.label(RichText::new(crate::tr!("smart-sort-by")).font(theme::regular(13.0)).color(theme::text_dim()));
                egui::ComboBox::from_id_salt("al-sort").selected_text(sort_label(e.list.sort_by)).show_ui(ui, |ui| {
                    for &sort in AlbumSort::ALL {
                        ui.selectable_value(&mut e.list.sort_by, sort, sort_label(sort));
                    }
                });
                if widgets::chip(ui, if e.list.sort_desc { "↓" } else { "↑" }, true).clicked() {
                    e.list.sort_desc = !e.list.sort_desc;
                }
                ui.add_space(12.0);
                let mut limited = e.list.limit.is_some();
                if ui.checkbox(&mut limited, crate::tr!("album-list-limit")).changed() {
                    e.list.limit = limited.then_some(25);
                }
                if let Some(limit) = e.list.limit.as_mut() {
                    ui.add(egui::DragValue::new(limit).range(1..=1000));
                }
            });
            ui.add_space(12.0);
            super::pages::divider(ui);
            ui.add_space(8.0);
            // ---- One section per period
            let mut on = e.list.series.is_some();
            setting_row(ui, crate::tr!("album-list-series"), Some(crate::tr!("album-list-series-desc")), |ui| {
                if toggle(ui, &mut on, crate::tr!("album-list-series")).changed() {
                    e.list.series = on.then(|| AlbumSeries::seasons(now));
                    e.labels = e.list.series.as_ref().map(|s| s.labels.join(", ")).unwrap_or_default();
                }
            });
            if let Some(series) = e.list.series.as_mut() {
                series_fields(ui, series, &mut e.labels);
            }
            ui.add_space(6.0);
            let preview = match album_list::evaluate_matches(&e.list, matches, now) {
                Ok(sections) if e.list.series.is_some() => {
                    let shown: Vec<String> = sections.iter().filter(|s| !s.albums.is_empty()).take(4).map(|s| format!("{} ({})", s.name, s.albums.len())).collect();
                    crate::tr!("album-list-series-makes", count = sections.len(), names = shown.join(", "))
                }
                Ok(sections) => crate::tr!("album-list-matches", count = sections.iter().map(|s| s.albums.len()).sum::<usize>()),
                Err(_) => crate::tr!("smart-series-invalid-anchor").to_owned(),
            };
            ui.label(RichText::new(preview).font(theme::regular(13.0)).color(theme::text_dim()));
        }
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled_ui(valid, |ui| pill(ui, crate::tr!("smart-save"), None, true)).inner.clicked() {
                    save_it = true;
                }
                ui.add_space(6.0);
                if pill(ui, crate::tr!("ui-cancel"), None, false).clicked() {
                    cancel = true;
                }
            });
        });
        ui.add_space(10.0);
    });
    if save_it {
        let Some(mut e) = app.album_ui.editing.take() else { return };
        e.list.name = e.list.name.trim().to_owned();
        e.list.updated_at = now;
        if !save(app, &e.list) {
            app.album_ui.editing = Some(e);
        }
    } else if cancel {
        let new = app.album_ui.editing.take().is_some_and(|e| e.new);
        if new {
            app.go(Page::Library(LibTab::Albums));
        }
    }
}

/// "+ Add rule" and "+ Add group", for the group `rules` are.
fn add_buttons(ui: &mut Ui, rules: &mut Vec<AlbumNode>) {
    if pill(ui, crate::tr!("smart-add-rule"), None, false).clicked() {
        rules.push(AlbumNode::Rule(AlbumField::Stars.default_rule()));
    }
    if pill(ui, crate::tr!("smart-add-group"), None, false).clicked() {
        rules.push(AlbumNode::Group(AlbumGroup { match_all: false, negate: false, rules: vec![AlbumNode::Rule(AlbumField::Genre.default_rule())] }));
    }
}

/// A group's rules, one a line, and its groups, each boxed with its own all or any and
/// Not. The last rule at the top can't be taken away.
fn nodes(ui: &mut Ui, rules: &mut Vec<AlbumNode>, genres: &[String], top: bool) {
    let mut remove: Option<usize> = None;
    let count = rules.len();
    for (i, node) in rules.iter_mut().enumerate() {
        ui.push_id(i, |ui| {
            let removable = !top || count > 1;
            match node {
                AlbumNode::Rule(rule) => {
                    ui.horizontal_wrapped(|ui| {
                        if widgets::chip(ui, crate::tr!("smart-not"), rule.negate).on_hover_text(crate::tr!("smart-not-hint")).clicked() {
                            rule.negate = !rule.negate;
                        }
                        rule_row(ui, rule, genres);
                        if removable && pill(ui, "×", None, false).clicked() {
                            remove = Some(i);
                        }
                    });
                }
                AlbumNode::Group(group) => {
                    egui::Frame::new()
                        .fill(theme::glass_panel(0.04))
                        .stroke(egui::Stroke::new(1.0, theme::glass_panel(0.10)))
                        .corner_radius(theme::panel_radius())
                        .inner_margin(egui::Margin { left: 14, right: 10, top: 8, bottom: 8 })
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal_wrapped(|ui| {
                                if widgets::chip(ui, crate::tr!("smart-not"), group.negate).on_hover_text(crate::tr!("smart-not-hint")).clicked() {
                                    group.negate = !group.negate;
                                }
                                if widgets::chip(ui, crate::tr!("smart-group-all"), group.match_all).clicked() {
                                    group.match_all = true;
                                }
                                if widgets::chip(ui, crate::tr!("smart-group-any"), !group.match_all).clicked() {
                                    group.match_all = false;
                                }
                                ui.add_space(8.0);
                                add_buttons(ui, &mut group.rules);
                                if removable && pill(ui, "×", None, false).clicked() {
                                    remove = Some(i);
                                }
                            });
                            ui.add_space(6.0);
                            nodes(ui, &mut group.rules, genres, false);
                        });
                }
            }
        });
        ui.add_space(4.0);
    }
    if let Some(i) = remove {
        rules.remove(i);
    }
}

/// A rule's field, then its operator and values, as the field takes them.
fn rule_row(ui: &mut Ui, rule: &mut album_list::AlbumRule, genres: &[String]) {
    egui::ComboBox::from_id_salt("al-field").selected_text(field_label(rule.field)).show_ui(ui, |ui| {
        for &f in AlbumField::ALL {
            if ui.selectable_label(rule.field == f, field_label(f)).clicked() && rule.field != f {
                *rule = album_list::AlbumRule { negate: rule.negate, ..f.default_rule() };
            }
        }
    });
    let before = rule.op;
    egui::ComboBox::from_id_salt("al-op").selected_text(op_label(rule.field, rule.op)).show_ui(ui, |ui| {
        for &op in rule.field.allowed_ops() {
            ui.selectable_value(&mut rule.op, op, op_label(rule.field, op));
        }
    });
    if rule.op != before {
        // A value made for the other operator that this one can't read starts afresh.
        match rule.op {
            RuleOp::InThis => rule.value = album_list::SEASON.to_owned(),
            RuleOp::InLastDays | RuleOp::NotInLastDays if crate::smart_playlist::Span::parse(&rule.value).is_none() => rule.value = "90".to_owned(),
            RuleOp::Between | RuleOp::After | RuleOp::Before if rule.field.is_date() && crate::smart_playlist::parse_date_start(&rule.value).is_none() => {
                rule.value = format_date(now_unix() - 90 * 86_400);
                rule.value2 = format_date(now_unix());
            }
            RuleOp::Between if rule.value2.trim().is_empty() => rule.value2 = rule.value.clone(),
            _ => {}
        }
    }
    let dim = |ui: &mut Ui, text: &str| {
        ui.label(RichText::new(text).font(theme::regular(13.0)).color(theme::text_dim()));
    };
    match (rule.field, rule.op) {
        (_, RuleOp::IsSet | RuleOp::IsNotSet) => {}
        (_, RuleOp::InLastDays | RuleOp::NotInLastDays) => span(ui, &mut rule.value, "al-span"),
        (_, RuleOp::InThis) => {
            let season = rule.value.trim().eq_ignore_ascii_case(album_list::SEASON);
            let unit = WindowUnit::from_key(&rule.value);
            let shown = if season { crate::tr!("album-list-period-season") } else { period_label(unit.unwrap_or(WindowUnit::Years)) };
            egui::ComboBox::from_id_salt("al-this").selected_text(shown).show_ui(ui, |ui| {
                if ui.selectable_label(season, crate::tr!("album-list-period-season")).clicked() {
                    rule.value = album_list::SEASON.to_owned();
                }
                for u in [WindowUnit::Weeks, WindowUnit::Months, WindowUnit::Years] {
                    if ui.selectable_label(!season && unit == Some(u), period_label(u)).clicked() {
                        rule.value = u.key().to_owned();
                    }
                }
            });
        }
        (AlbumField::Stars, _) => {
            stars(ui, &mut rule.value);
        }
        (AlbumField::Genre, op) => {
            let hint = if op == RuleOp::IsAnyOf { crate::tr!("album-list-genres-hint") } else { crate::tr!("album-list-genre-hint") };
            ui.add(egui::TextEdit::singleline(&mut rule.value).desired_width(180.0).hint_text(hint));
            // The genres known, to pick from (any of: added to those there).
            egui::ComboBox::from_id_salt("al-genres").selected_text("").width(24.0).show_ui(ui, |ui| {
                for g in genres.iter().take(40) {
                    if ui.selectable_label(false, g).clicked() {
                        rule.value = if op == RuleOp::IsAnyOf && !rule.value.trim().is_empty() { format!("{}, {g}", rule.value.trim().trim_end_matches(',')) } else { g.clone() };
                    }
                }
            });
        }
        (field, op) => {
            let hint = field.default_rule();
            let w = if field.is_date() { 110.0 } else if field == AlbumField::Artist { 180.0 } else { 70.0 };
            ui.add(egui::TextEdit::singleline(&mut rule.value).desired_width(w).hint_text(hint.value));
            if op == RuleOp::Between {
                dim(ui, "–");
                ui.add(egui::TextEdit::singleline(&mut rule.value2).desired_width(w).hint_text(hint.value2));
            }
            if field == AlbumField::LikedSongs {
                dim(ui, crate::tr!("album-list-songs"));
            }
        }
    }
}

/// Stars, 1-5, picked as stars.
fn stars(ui: &mut Ui, value: &mut String) {
    let n: u8 = value.trim().parse().unwrap_or(0);
    ui.spacing_mut().item_spacing.x = 2.0;
    for i in 1..=5u8 {
        let lit = i <= n;
        let resp = ui.add(egui::Label::new(RichText::new(if lit { "★" } else { "☆" }).font(theme::regular(18.0)).color(if lit { theme::text() } else { theme::text_faint() })).sense(egui::Sense::click()));
        if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            *value = i.to_string();
        }
    }
    ui.spacing_mut().item_spacing.x = 8.0;
}

/// A repeating list's window: the date it goes by, how long, from when, and its names.
fn series_fields(ui: &mut Ui, s: &mut AlbumSeries, labels: &mut String) {
    let label = |ui: &mut Ui, text: &str| {
        ui.label(RichText::new(text).font(theme::regular(13.0)).color(theme::text_dim()));
    };
    ui.horizontal_wrapped(|ui| {
        label(ui, crate::tr!("smart-series-by"));
        egui::ComboBox::from_id_salt("al-series-field").selected_text(field_label(s.field)).show_ui(ui, |ui| {
            for &f in AlbumField::DATES {
                ui.selectable_value(&mut s.field, f, field_label(f));
            }
        });
        ui.add_space(8.0);
        label(ui, crate::tr!("smart-series-every"));
        ui.add(egui::DragValue::new(&mut s.length).range(1..=1000));
        egui::ComboBox::from_id_salt("al-series-unit").selected_text(unit_label(s.unit)).show_ui(ui, |ui| {
            for u in WindowUnit::ALL {
                ui.selectable_value(&mut s.unit, u, unit_label(u));
            }
        });
        ui.add_space(8.0);
        label(ui, crate::tr!("smart-series-from"));
        ui.add(egui::TextEdit::singleline(&mut s.anchor).desired_width(110.0).hint_text("2025-12-01"));
    });
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        label(ui, crate::tr!("smart-series-labels"));
        edit_labels(labels, &mut s.labels, |text| ui.add(egui::TextEdit::singleline(text).desired_width(250.0).hint_text(crate::tr!("smart-series-labels-hint"))).changed());
        ui.add_space(8.0);
        label(ui, crate::tr!("smart-series-names"));
        ui.add(egui::TextEdit::singleline(&mut s.name_template).desired_width(170.0).hint_text("{label} {year}"));
        ui.add_space(8.0);
        label(ui, crate::tr!("smart-series-year"));
        egui::ComboBox::from_id_salt("al-series-year").selected_text(year_label(s.year_rule)).show_ui(ui, |ui| {
            for r in YearRule::ALL {
                ui.selectable_value(&mut s.year_rule, r, year_label(r));
            }
        });
    });
}

/// A frame of the names' text box: `edit` changes the text as typed, which stays as typed;
/// the names are read from it.
fn edit_labels(text: &mut String, labels: &mut Vec<String>, edit: impl FnOnce(&mut String) -> bool) {
    if edit(text) {
        *labels = text.split(',').map(|l| l.trim().to_owned()).filter(|l| !l.is_empty()).collect();
    }
}

fn field_label(f: AlbumField) -> &'static str {
    match f {
        AlbumField::Stars => crate::tr!("album-field-stars"),
        AlbumField::SavedDate => crate::tr!("album-field-saved-date"),
        AlbumField::LikedSongs => crate::tr!("album-field-liked-songs"),
        AlbumField::FirstLiked => crate::tr!("album-field-first-liked"),
        AlbumField::Artist => crate::tr!("smart-field-artist"),
        AlbumField::Year => crate::tr!("smart-field-release-year"),
        AlbumField::Genre => crate::tr!("album-field-genre"),
    }
}

fn op_label(field: AlbumField, op: RuleOp) -> &'static str {
    match (field, op) {
        (AlbumField::Stars, RuleOp::IsSet) => crate::tr!("smart-op-is-rated"),
        (AlbumField::Stars, RuleOp::IsNotSet) => crate::tr!("smart-op-is-not-rated"),
        (AlbumField::Year, RuleOp::Before) => crate::tr!("album-op-before-year"),
        (AlbumField::Year, RuleOp::After) => crate::tr!("album-op-after-year"),
        (AlbumField::Genre, RuleOp::IsAnyOf) => crate::tr!("album-op-any-genre"),
        _ => op_word(op),
    }
}

fn sort_label(s: AlbumSort) -> &'static str {
    match s {
        AlbumSort::SavedDate => crate::tr!("album-field-saved-date"),
        AlbumSort::FirstLiked => crate::tr!("album-field-first-liked"),
        AlbumSort::LikedSongs => crate::tr!("album-field-liked-songs"),
        AlbumSort::Stars => crate::tr!("album-field-stars"),
        AlbumSort::Title => crate::tr!("smart-field-title"),
        AlbumSort::Artist => crate::tr!("smart-field-artist"),
        AlbumSort::Year => crate::tr!("smart-field-release-year"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Link;

    fn album_card(subtitle: &str, links: &[&str]) -> Card {
        Card {
            title: "Mezzanine".into(),
            subtitle: subtitle.into(),
            thumbs: vec![Thumb { url: "https://art/small".into(), width: 60, height: 60 }, Thumb { url: "https://art/big".into(), width: 544, height: 544 }],
            cover_kind: CoverKind::Image,
            target: Target::Album("MPREb_m".into()),
            round: false,
            links: links.iter().map(|n| Link { name: (*n).into(), id: None }).collect(),
            album: None,
        }
    }

    fn saved(id: &str, year: i32) -> AlbumMatch {
        let album = ytm_core::album_list::SavedAlbum { browse_id: id.into(), title: id.into(), artist: "A".into(), year: Some(year), saved_at: Some(1_000), ..Default::default() };
        AlbumMatch { album, stars: None, liked_songs: 0, first_liked: None }
    }

    #[test]
    fn a_list_plays_its_albums_in_order_once_each_and_a_draft_plays_what_it_shows() {
        let now = now_unix();
        let mut s = AlbumListsState { matches: vec![saved("MPREb_a", 2001), saved("MPREb_b", 2010), saved("MPREb_c", 2020)], ..Default::default() };
        let mut manual = AlbumList::manual("al-m", "Mine", 1);
        manual.add(&["MPREb_c".into(), "MPREb_a".into(), "MPREb_gone".into()], 1);
        s.lists = vec![manual.clone()];
        s.sections = HashMap::from([("al-m".to_owned(), album_list::evaluate_matches(&manual, &s.matches, now).unwrap())]);
        assert_eq!(s.to_play("al-m", now), Some(("Mine".to_owned(), vec!["MPREb_c".to_owned(), "MPREb_a".to_owned()])));
        assert_eq!(s.to_play("al-nothing", now), None);
        // A new smart list not saved yet plays what its rules match now, oldest first.
        let mut draft = AlbumList::smart("al-new", "New", 1);
        draft.rules = vec![AlbumNode::Rule(album_list::AlbumRule::new(AlbumField::Year, RuleOp::After, "2005", ""))];
        draft.sort_by = AlbumSort::Year;
        draft.sort_desc = false;
        s.editing = Some(Editing::new(draft, true));
        assert_eq!(s.to_play("al-new", now), Some(("New".to_owned(), vec!["MPREb_b".to_owned(), "MPREb_c".to_owned()])));
        // A repeating list's album in two windows plays once.
        let mut repeating = s.editing.take().unwrap().list;
        repeating.rules.clear();
        repeating.series = Some(AlbumSeries { field: AlbumField::SavedDate, ..AlbumSeries::seasons(now) });
        let sections = vec![AlbumSection { albums: vec![saved("MPREb_a", 1)], ..Default::default() }, AlbumSection { albums: vec![saved("MPREb_a", 1), saved("MPREb_b", 1)], ..Default::default() }];
        s.lists.push(repeating.clone());
        s.sections.insert(repeating.id.clone(), sections);
        assert_eq!(s.to_play("al-new", now).unwrap().1, ["MPREb_a", "MPREb_b"]);
    }

    #[test]
    fn window_names_can_be_typed_a_letter_at_a_time() {
        let mut text = String::new();
        let mut labels = vec!["Winter".to_owned()];
        let typed = "Late Winter, Early Spring";
        for c in typed.chars() {
            edit_labels(&mut text, &mut labels, |t| {
                t.push(c);
                true
            });
        }
        // The space and the comma typed stay.
        assert_eq!(text, typed);
        assert_eq!(labels, ["Late Winter", "Early Spring"]);
        // A frame without typing leaves the text alone, trailing comma and all.
        text.push_str(", ");
        edit_labels(&mut text, &mut labels, |_| false);
        assert_eq!(text, "Late Winter, Early Spring, ");
    }

    #[test]
    fn a_library_album_card_gives_its_artist_year_and_biggest_cover() {
        let a = album_input(&album_card("Album • Massive Attack • 1998", &["Massive Attack"])).unwrap();
        assert_eq!((a.browse_id.as_str(), a.artist.as_str(), a.year, a.art_url.as_deref()), ("MPREb_m", "Massive Attack", Some(1998), Some("https://art/big")));
        // No links: the artist from the subtitle, after what kind of release it is.
        let a = album_input(&album_card("EP • Burial • 2007", &[])).unwrap();
        assert_eq!((a.artist.as_str(), a.year), ("Burial", Some(2007)));
        let a = album_input(&album_card("Burial", &[])).unwrap();
        assert_eq!((a.artist.as_str(), a.year), ("Burial", None));
        assert!(album_input(&Card { target: Target::Playlist("PL1".into()), ..album_card("", &[]) }).is_none());
    }
}
