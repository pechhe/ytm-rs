//! Listen Later: a personal backlog of songs and albums to listen to later, separate
//! from the immediate playback queue.
//!
//! Items stay in the list after being played: once a saved song (or all tracks of a saved
//! album) crosses the listen threshold, it automatically moves into the collapsible,
//! muted **Listened** section at the bottom.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use egui::{Align2, Color32, Rect, RichText, Sense, Ui, Vec2, pos2, vec2};
use ytm_core::listen_later::{
    ListenLaterAlbumTrack, ListenLaterItem, ListenLaterKind, SaveAlbumInput, SaveOutcome, SaveSongInput, album_entry_id,
    meets_listen_threshold, song_entry_id,
};

use super::widgets::{self, icon_at, pill};
use super::{Action, App};
use crate::backend::Req;
use crate::library_db::now_unix;
use crate::model::{Link, Target, Thumb, Track};
use crate::theme::{self, icon};

/// Presence of a song or album in Listen Later, used by menus and page headers everywhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemState {
    NotSaved,
    Unlistened,
    Listened,
}

/// Fast read-only lookup index published to `egui::Context` temp data each frame so any
/// song/album menu or page header can show the right Listen Later action without threading
/// extra parameters through every widget.
#[derive(Clone, Default)]
pub struct ListenLaterIndex {
    pub unlistened_songs: HashSet<String>,
    pub listened_songs: HashSet<String>,
    pub unlistened_albums: HashSet<String>,
    pub listened_albums: HashSet<String>,
    pub listened_album_tracks: HashSet<String>,
    pub unlistened_count: usize,
}

impl ListenLaterIndex {
    fn id() -> egui::Id {
        egui::Id::unique("listen-later-index")
    }

    pub fn song_state(&self, video_id: &str) -> ItemState {
        if self.unlistened_songs.contains(video_id) {
            ItemState::Unlistened
        } else if self.listened_songs.contains(video_id) {
            ItemState::Listened
        } else {
            ItemState::NotSaved
        }
    }

    pub fn album_state(&self, album_id: &str) -> ItemState {
        if self.unlistened_albums.contains(album_id) {
            ItemState::Unlistened
        } else if self.listened_albums.contains(album_id) {
            ItemState::Listened
        } else {
            ItemState::NotSaved
        }
    }

    fn from_items(items: &[ListenLaterItem]) -> Self {
        let mut idx = Self::default();
        for item in items {
            match (item.kind, item.is_listened()) {
                (ListenLaterKind::Song, false) => {
                    idx.unlistened_songs.insert(item.item_id.clone());
                    idx.unlistened_count += 1;
                }
                (ListenLaterKind::Song, true) => {
                    idx.listened_songs.insert(item.item_id.clone());
                }
                (ListenLaterKind::Album, false) => {
                    idx.unlistened_albums.insert(item.item_id.clone());
                    idx.unlistened_count += 1;
                    for tr in &item.tracks {
                        if tr.listened_at.is_some() {
                            idx.listened_album_tracks.insert(tr.video_id.clone());
                        }
                    }
                }
                (ListenLaterKind::Album, true) => {
                    idx.listened_albums.insert(item.item_id.clone());
                    for tr in &item.tracks {
                        if tr.listened_at.is_some() {
                            idx.listened_album_tracks.insert(tr.video_id.clone());
                        }
                    }
                }
            }
        }
        idx
    }
}

/// Look up the current Listen Later index from `ctx` temp data.
pub fn index(ctx: &egui::Context) -> Option<Arc<ListenLaterIndex>> {
    ctx.data(|d| d.get_temp::<Arc<ListenLaterIndex>>(ListenLaterIndex::id()))
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Filter {
    #[default]
    All,
    Songs,
    Albums,
}

pub struct ListenLaterState {
    pub items: Vec<ListenLaterItem>,
    pub dirty: bool,
    /// Collapsed by default so listened items stay tucked away at the bottom.
    show_listened: bool,
    filter: Filter,
    expanded_albums: HashSet<String>,
    /// Albums saved from a card whose tracklist was requested in the background.
    pending_album_tracks: HashSet<String>,
    index: Arc<ListenLaterIndex>,
    /// Playback generation already credited to Listen Later.
    heard_generation: Option<u64>,
}

impl Default for ListenLaterState {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            dirty: true,
            show_listened: false,
            filter: Filter::All,
            expanded_albums: HashSet::new(),
            pending_album_tracks: HashSet::new(),
            index: Arc::new(ListenLaterIndex::default()),
            heard_generation: None,
        }
    }
}

impl ListenLaterState {
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    pub fn unlistened_count(&self) -> usize {
        self.index.unlistened_count
    }

    pub fn album_state(&self, album_id: &str) -> ItemState {
        self.index.album_state(album_id)
    }

    pub fn refresh_if_dirty(&mut self, db: &ytm_core::library_db::LibraryDb) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        match db.list_listen_later() {
            Ok(items) => {
                self.index = Arc::new(ListenLaterIndex::from_items(&items));
                self.items = items;
            }
            Err(e) => log::warn!("listen later load: {e:#}"),
        }
    }
}

/// Keep the in-memory cache and per-frame context index fresh.
pub fn sync_index(app: &mut App, ctx: &egui::Context) {
    app.listen_later.refresh_if_dirty(&app.library_db);
    ctx.data_mut(|d| d.insert_temp(ListenLaterIndex::id(), app.listen_later.index.clone()));
}

/// Check every frame whether the currently playing track has crossed the listen threshold.
pub fn sync_playback(app: &mut App) {
    if !app.playing() || app.buffering {
        return;
    }
    if app.listen_later.heard_generation == Some(app.generation) {
        return;
    }
    let pos = app.audio.status.position().as_secs_f64();
    let dur_ms = app.audio.status.duration_ms.load(Ordering::Relaxed);
    let dur = (dur_ms > 0).then_some(dur_ms as f64 / 1000.0);
    if meets_listen_threshold(pos, dur, false) {
        record_current_heard(app);
    }
}

/// Called when a track finishes naturally (or skips to end via SponsorBlock) so short
/// tracks or tracks without a known duration still mark listened.
pub fn on_track_finished(app: &mut App) {
    if app.listen_later.heard_generation == Some(app.generation) {
        return;
    }
    record_current_heard(app);
}

fn record_current_heard(app: &mut App) {
    app.listen_later.heard_generation = Some(app.generation);
    let mut ids: Vec<String> = Vec::new();
    if let Some(shown) = app.heard_song() {
        ids.push(shown.id.clone());
        if let Some(other) = shown.stands_for.as_ref() {
            ids.push(other.clone());
        }
    }
    if let Some(cur) = app.queue.current()
        && !ids.iter().any(|id| id == &cur.id)
    {
        ids.push(cur.id.clone());
    }
    if ids.is_empty() {
        return;
    }
    let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
    match app.library_db.mark_listen_later_heard(&refs, now_unix()) {
        Ok(outcome) if outcome.any_changed() => {
            app.listen_later.mark_dirty();
        }
        Ok(_) => {}
        Err(e) => log::warn!("listen later mark heard: {e:#}"),
    }
}

// ------------------------------------------------------------------ Mutations

pub fn save_song(app: &mut App, track: &Track) {
    let input = song_input_from_track(track);
    match app.library_db.save_listen_later_song(&input, now_unix()) {
        Ok(SaveOutcome::Added) => {
            app.listen_later.mark_dirty();
            app.toast(crate::tr!("listen-later-added", title = track.title.as_str()));
        }
        Ok(SaveOutcome::MovedBack) => {
            app.listen_later.mark_dirty();
            app.toast(crate::tr!("listen-later-moved-back", title = track.title.as_str()));
        }
        Ok(SaveOutcome::AlreadySaved) => {
            app.toast(crate::tr!("listen-later-already-saved", title = track.title.as_str()));
        }
        Err(e) => log::warn!("save listen later song: {e:#}"),
    }
}

pub fn save_songs(app: &mut App, tracks: &[Track]) {
    if tracks.is_empty() {
        return;
    }
    if tracks.len() == 1 {
        save_song(app, &tracks[0]);
        return;
    }
    let now = now_unix();
    let mut changed = 0usize;
    for (i, t) in tracks.iter().enumerate() {
        let input = song_input_from_track(t);
        if let Ok(SaveOutcome::Added | SaveOutcome::MovedBack) = app.library_db.save_listen_later_song(&input, now + i as i64) {
            changed += 1;
        }
    }
    if changed > 0 {
        app.listen_later.mark_dirty();
        app.toast(crate::tr!("listen-later-added-many", count = changed));
    } else {
        app.toast(crate::tr!("listen-later-already-saved-many"));
    }
}

pub fn save_album(
    app: &mut App,
    album_id: String,
    title: String,
    artist: String,
    artist_id: Option<String>,
    art_url: Option<String>,
    tracks: Vec<Track>,
) {
    let mut resolved_tracks = tracks;
    let mut resolved_title = title;
    let mut resolved_artist = artist;
    let mut resolved_artist_id = artist_id;
    let mut resolved_art = art_url;

    // Reuse already-opened album metadata and tracks when present.
    if let Some(o) = app.opened(&album_id) {
        if resolved_title.is_empty() {
            resolved_title = o.c.title.clone();
        }
        if resolved_artist.is_empty() {
            resolved_artist = o.c.artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ");
        }
        if resolved_artist_id.is_none() {
            resolved_artist_id = o.c.artists.first().and_then(|a| a.id.clone());
        }
        if resolved_art.is_none() {
            resolved_art = o.c.thumbs.last().map(|t| t.url.clone());
        }
        if resolved_tracks.is_empty() && !o.c.tracks.is_empty() {
            resolved_tracks = o.c.tracks.clone();
        }
    }

    let need_tracks = resolved_tracks.is_empty();
    let input = SaveAlbumInput {
        album_id: album_id.clone(),
        title: resolved_title.clone(),
        artist: resolved_artist,
        artist_id: resolved_artist_id,
        art_url: resolved_art,
        tracks: album_tracks_from_tracks(&resolved_tracks),
    };
    match app.library_db.save_listen_later_album(&input, now_unix()) {
        Ok(SaveOutcome::Added) => {
            app.listen_later.mark_dirty();
            app.toast(crate::tr!("listen-later-added", title = resolved_title.as_str()));
        }
        Ok(SaveOutcome::MovedBack) => {
            app.listen_later.mark_dirty();
            app.toast(crate::tr!("listen-later-moved-back", title = resolved_title.as_str()));
        }
        Ok(SaveOutcome::AlreadySaved) => {
            app.listen_later.mark_dirty();
            app.toast(crate::tr!("listen-later-already-saved", title = resolved_title.as_str()));
        }
        Err(e) => {
            log::warn!("save listen later album: {e:#}");
            return;
        }
    }

    if need_tracks && app.listen_later.pending_album_tracks.insert(album_id.clone()) {
        app.backend.request(Req::PlayCollection { target: Target::Album(album_id) });
    }
}

/// Handle background album tracks arriving from `Resp::PlayQueue`. Returns `true` when
/// Listen Later requested them (so the caller does not also start playback).
pub fn on_play_queue_arrived(app: &mut App, target: &Target, tracks: &[Track]) -> bool {
    let Target::Album(album_id) = target else { return false };
    if !app.listen_later.pending_album_tracks.remove(album_id) {
        return false;
    }
    backfill_album_tracks(app, album_id, tracks);
    true
}

/// Silently backfill album tracks whenever an album already in Listen Later is opened.
pub fn backfill_album_tracks(app: &mut App, album_id: &str, tracks: &[Track]) {
    if tracks.is_empty() || app.listen_later.album_state(album_id) == ItemState::NotSaved {
        return;
    }
    let rows = album_tracks_from_tracks(tracks);
    if let Ok(true) = app.library_db.set_listen_later_album_tracks(album_id, &rows) {
        app.listen_later.mark_dirty();
    }
}

pub fn set_listened(app: &mut App, id: &str, listened: bool) {
    match app.library_db.set_listen_later_listened(id, listened, now_unix()) {
        Ok(true) => {
            app.listen_later.mark_dirty();
            app.toast(if listened {
                crate::tr!("listen-later-marked-listened")
            } else {
                crate::tr!("listen-later-marked-unlistened")
            });
        }
        Ok(false) => {}
        Err(e) => log::warn!("set listen later listened: {e:#}"),
    }
}

pub fn remove(app: &mut App, id: &str) {
    match app.library_db.remove_listen_later(id) {
        Ok(true) => {
            app.listen_later.expanded_albums.remove(id);
            app.listen_later.mark_dirty();
            app.toast(crate::tr!("listen-later-removed"));
        }
        Ok(false) => {}
        Err(e) => log::warn!("remove listen later: {e:#}"),
    }
}

pub fn clear_listened(app: &mut App) {
    match app.library_db.clear_listened_listen_later() {
        Ok(n) if n > 0 => {
            app.listen_later.mark_dirty();
            app.toast(crate::tr!("listen-later-cleared", count = n));
        }
        Ok(_) => {}
        Err(e) => log::warn!("clear listened listen later: {e:#}"),
    }
}

// ------------------------------------------------------------------ Conversions

fn song_input_from_track(track: &Track) -> SaveSongInput {
    SaveSongInput {
        video_id: track.id.clone(),
        title: track.title.clone(),
        artist: track.artist_line(),
        artist_id: track.artists.first().and_then(|a| a.id.clone()),
        album_name: track.album.as_ref().map(|a| a.name.clone()),
        album_id: track.album.as_ref().and_then(|a| a.id.clone()),
        duration_secs: track.duration,
        art_url: track.thumbs.last().map(|t| t.url.clone()),
        explicit: track.explicit,
        is_upload: track.is_upload(),
    }
}

fn album_tracks_from_tracks(tracks: &[Track]) -> Vec<ListenLaterAlbumTrack> {
    tracks
        .iter()
        .enumerate()
        .map(|(i, t)| ListenLaterAlbumTrack {
            position: i as i32,
            video_id: t.id.clone(),
            title: t.title.clone(),
            artist: t.artist_line(),
            artist_id: t.artists.first().and_then(|a| a.id.clone()),
            duration_secs: t.duration,
            art_url: t.thumbs.last().map(|u| u.url.clone()),
            explicit: t.explicit,
            listened_at: None,
        })
        .collect()
}

fn item_thumbs(art_url: Option<&str>) -> Vec<Thumb> {
    art_url
        .filter(|u| !u.is_empty())
        .map(|u| vec![Thumb { url: u.to_owned(), width: 226, height: 226 }])
        .unwrap_or_default()
}

fn song_item_to_track(item: &ListenLaterItem) -> Track {
    let artists = if item.artist.is_empty() {
        Vec::new()
    } else if item.artist_id.is_some() {
        vec![Link { name: item.artist.clone(), id: item.artist_id.clone() }]
    } else {
        item.artist.split(", ").map(|s| Link { name: s.to_owned(), id: None }).collect()
    };
    Track {
        id: item.item_id.clone(),
        title: item.title.clone(),
        artists,
        album: item.album_name.as_ref().map(|name| Link { name: name.clone(), id: item.album_id.clone() }),
        duration: item.duration_secs,
        thumbs: item_thumbs(item.art_url.as_deref()),
        explicit: item.explicit,
        upload: item.is_upload,
        ..Default::default()
    }
}

fn album_track_to_track(album: &ListenLaterItem, t: &ListenLaterAlbumTrack) -> Track {
    let artist_name = if t.artist.is_empty() { &album.artist } else { &t.artist };
    let artist_id = t.artist_id.clone().or_else(|| album.artist_id.clone());
    let artists = if artist_name.is_empty() {
        Vec::new()
    } else if artist_id.is_some() {
        vec![Link { name: artist_name.to_owned(), id: artist_id }]
    } else {
        artist_name.split(", ").map(|s| Link { name: s.to_owned(), id: None }).collect()
    };
    let art = t.art_url.as_deref().or(album.art_url.as_deref());
    Track {
        id: t.video_id.clone(),
        title: t.title.clone(),
        artists,
        album: Some(Link { name: album.title.clone(), id: Some(album.item_id.clone()) }),
        duration: t.duration_secs,
        thumbs: item_thumbs(art),
        explicit: t.explicit,
        ..Default::default()
    }
}

/// Unlistened tracks across the given items, for Play all / Shuffle / Add to queue.
fn collect_unlistened_tracks(items: &[&ListenLaterItem]) -> Vec<Track> {
    let mut out = Vec::new();
    for item in items {
        match item.kind {
            ListenLaterKind::Song => out.push(song_item_to_track(item)),
            ListenLaterKind::Album => {
                for t in item.tracks.iter().filter(|t| t.listened_at.is_none()) {
                    out.push(album_track_to_track(item, t));
                }
            }
        }
    }
    out
}

/// Sidebar label: includes the unlistened count when non-empty.
pub fn sidebar_label(app: &App) -> String {
    let n = app.listen_later.unlistened_count();
    if n > 0 {
        crate::tr!("listen-later-nav-count", count = n)
    } else {
        crate::tr!("listen-later-title").to_owned()
    }
}

// ------------------------------------------------------------------ Page UI

pub fn page(app: &mut App, ui: &mut Ui, now: f64) {
    app.listen_later.refresh_if_dirty(&app.library_db);

    let items = app.listen_later.items.clone();
    let has_songs = items.iter().any(|i| i.kind == ListenLaterKind::Song);
    let has_albums = items.iter().any(|i| i.kind == ListenLaterKind::Album);
    if !has_songs && app.listen_later.filter == Filter::Songs {
        app.listen_later.filter = Filter::All;
    }
    if !has_albums && app.listen_later.filter == Filter::Albums {
        app.listen_later.filter = Filter::All;
    }
    let filter = app.listen_later.filter;

    let matches_filter = |item: &&ListenLaterItem| match filter {
        Filter::All => true,
        Filter::Songs => item.kind == ListenLaterKind::Song,
        Filter::Albums => item.kind == ListenLaterKind::Album,
    };

    let unlistened: Vec<&ListenLaterItem> = items.iter().filter(|i| !i.is_listened()).filter(matches_filter).collect();
    let listened: Vec<&ListenLaterItem> = items.iter().filter(|i| i.is_listened()).filter(matches_filter).collect();
    let total_unlistened = items.iter().filter(|i| !i.is_listened()).count();
    let total_listened = items.iter().filter(|i| i.is_listened()).count();

    let playing_song = app.playing_song();
    let playing_now = app.playing();
    let accent = app.accent_color();
    let mut acts: Vec<Action> = Vec::new();
    let mut toggle_expand: Option<String> = None;

    // ---- Playlist-style Hero Header (2×2 cover mosaic + title + unified action bar) ----
    let playable_tracks = collect_unlistened_tracks(&unlistened);
    let first_unloaded_album = unlistened
        .iter()
        .find(|i| i.kind == ListenLaterKind::Album && i.tracks.is_empty())
        .map(|i| Target::Album(i.item_id.clone()));

    let mut hero_covers: Vec<Vec<Thumb>> = Vec::new();
    let mut seen_art: HashSet<String> = HashSet::new();
    for item in items.iter().filter(|i| !i.is_listened()).chain(items.iter().filter(|i| i.is_listened())) {
        if let Some(url) = item.art_url.as_deref().filter(|u| !u.is_empty())
            && seen_art.insert(url.to_owned())
        {
            hero_covers.push(item_thumbs(Some(url)));
            if hero_covers.len() == 4 {
                break;
            }
        }
    }

    let look = &crate::preset::active();
    ui.add_space(12.0);
    ui.horizontal_top(|ui| {
        let art_size = 184.0;
        let (img, _) = ui.allocate_exact_size(Vec2::splat(art_size), Sense::hover());
        let radius = theme::card_radius() + 2.0;
        let [sy, sb, sa] = look.app.header_art_shadow.unwrap_or([0.0, 32.0, 0.42]);
        widgets::soft_shadow(ui, img.translate(vec2(0.0, sy)), 10.0, sb, sa);
        if hero_covers.len() >= 4 {
            let half = art_size * 0.5;
            let cells = [
                Rect::from_min_size(img.min, Vec2::splat(half)),
                Rect::from_min_size(pos2(img.min.x + half, img.min.y), Vec2::splat(half)),
                Rect::from_min_size(pos2(img.min.x, img.min.y + half), Vec2::splat(half)),
                Rect::from_min_size(pos2(img.min.x + half, img.min.y + half), Vec2::splat(half)),
            ];
            for (cell, thumbs) in cells.into_iter().zip(hero_covers.iter()) {
                widgets::paint_cover(ui, cell, thumbs, 4.0, 1.0);
            }
            ui.painter().rect_stroke(img, radius, egui::Stroke::new(1.0, theme::glass(0.16)), egui::StrokeKind::Inside);
        } else if let Some(first) = hero_covers.first() {
            widgets::paint_cover(ui, img, first, radius, 1.0);
        } else {
            ui.painter().rect_filled(img, radius, theme::with_alpha(accent, if theme::light() { 0.16 } else { 0.24 }));
            super::shell::vgradient(
                ui.painter(),
                img,
                theme::with_alpha(accent, if theme::light() { 0.22 } else { 0.34 }),
                theme::with_alpha(theme::card(), 0.25),
            );
            icon_at(ui, img.center(), icon::LIST_CHECKS, 52.0, if theme::light() { theme::deepen(accent, theme::card(), 4.0) } else { Color32::WHITE });
        }

        ui.add_space(24.0);
        ui.vertical(|ui| {
            ui.add_space(14.0);
            ui.label(
                RichText::new(crate::tr!("transfer-playlist").to_uppercase())
                    .font(theme::semibold(12.0))
                    .color(theme::text_dim()),
            );
            if super::comet::titles(app) {
                super::comet::mark(ui, super::comet::Mark::Later, crate::tr!("listen-later-title"), 52.0);
            } else {
                ui.label(
                    RichText::new(crate::tr!("listen-later-title"))
                        .font(theme::weighted(look.app.header_title_weight, look.app.header_title_px.min(44.0)))
                        .color(theme::text()),
                );
            }
            ui.add_space(4.0);
            let total_secs: u32 = playable_tracks.iter().filter_map(|t| t.duration).sum();
            let base_summary = if total_unlistened == 0 && total_listened == 0 {
                crate::tr!("listen-later-empty-sub").to_owned()
            } else if total_listened == 0 {
                crate::tr!("listen-later-summary-open", count = total_unlistened)
            } else {
                crate::tr!("listen-later-summary", open = total_unlistened, listened = total_listened)
            };
            let summary = if total_secs >= 60 {
                format!("{base_summary} • {}", crate::tr!("transfer-minutes", count = total_secs / 60))
            } else {
                base_summary
            };
            ui.label(RichText::new(summary).font(theme::regular(14.0)).color(theme::text_dim()));

            if !unlistened.is_empty() {
                ui.add_space(16.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(10.0, 8.0);
                    if pill(ui, crate::tr!("ui-play"), Some(icon::PLAY), true).clicked() {
                        if !playable_tracks.is_empty() {
                            acts.push(Action::Play(playable_tracks.clone(), 0));
                        } else if let Some(target) = first_unloaded_album.clone() {
                            acts.push(Action::PlayCollection(target, false));
                        }
                    }
                    if pill(ui, crate::tr!("ui-shuffle"), Some(icon::SHUFFLE), false).clicked() {
                        if !playable_tracks.is_empty() {
                            acts.push(Action::Shuffle(playable_tracks.clone()));
                        } else if let Some(target) = first_unloaded_album.clone() {
                            acts.push(Action::PlayCollection(target, true));
                        }
                    }
                    if !playable_tracks.is_empty() {
                        let all_dl = playable_tracks.iter().all(crate::downloads::is_listed);
                        let tip = if all_dl { crate::tr!("ui-downloaded") } else { crate::tr!("settings-download") };
                        if widgets::download_circle(ui, all_dl, tip).clicked() {
                            acts.push(Action::DownloadMany(None, crate::tr!("listen-later-title").to_owned(), Some(playable_tracks.clone())));
                        }
                    }
                    if pill(ui, crate::tr!("ui-add-queue"), Some(icon::LIST_MUSIC), false).clicked() {
                        if !playable_tracks.is_empty() {
                            for t in &playable_tracks {
                                acts.push(Action::Enqueue(t.clone()));
                            }
                        } else if let Some(target) = first_unloaded_album.clone() {
                            acts.push(Action::QueueCollection(target, false));
                        }
                    }
                });
            }
        });
    });

    // Filter chips (only when both songs and albums are present).
    if has_songs && has_albums {
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            for (f, label) in [
                (Filter::All, crate::tr!("listen-later-filter-all")),
                (Filter::Songs, crate::tr!("nav-songs")),
                (Filter::Albums, crate::tr!("nav-albums")),
            ] {
                if pill(ui, label, None, app.listen_later.filter == f).clicked() {
                    app.listen_later.filter = f;
                }
            }
        });
    }

    ui.add_space(18.0);

    // ---- Empty state ----
    if items.is_empty() {
        egui::Frame::new()
            .fill(theme::glass(0.04))
            .corner_radius(14.0)
            .inner_margin(egui::Margin::symmetric(24, 28))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.vertical_centered(|ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(36.0), Sense::hover());
                    icon_at(ui, r.center(), icon::LIST_CHECKS, 26.0, theme::text_faint());
                    ui.add_space(8.0);
                    ui.label(RichText::new(crate::tr!("listen-later-empty-title")).font(theme::semibold(16.0)).color(theme::text()));
                    ui.add_space(4.0);
                    ui.label(RichText::new(crate::tr!("listen-later-empty-hint")).font(theme::regular(13.5)).color(theme::text_dim()));
                });
            });
        return;
    }

    // ---- Unlistened ("To Listen") items ----
    let unlistened_songs: Vec<Track> = unlistened
        .iter()
        .filter(|i| i.kind == ListenLaterKind::Song)
        .map(|i| song_item_to_track(i))
        .collect();

    if unlistened.is_empty() {
        egui::Frame::new()
            .fill(theme::glass(0.035))
            .corner_radius(12.0)
            .inner_margin(egui::Margin::symmetric(18, 16))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
                    icon_at(ui, r.center(), icon::CHECK, 16.0, accent);
                    ui.add_space(6.0);
                    ui.label(RichText::new(crate::tr!("listen-later-caught-up")).font(theme::regular(14.0)).color(theme::text_dim()));
                });
            });
    } else {
        let mut song_cursor = 0usize;
        for item in &unlistened {
            match item.kind {
                ListenLaterKind::Song => {
                    let idx = song_cursor;
                    song_cursor += 1;
                    draw_song_row(
                        ui,
                        item,
                        &unlistened_songs,
                        idx,
                        false,
                        playing_song.is(&item.item_id),
                        playing_now,
                        accent,
                        now,
                        &mut acts,
                    );
                }
                ListenLaterKind::Album => {
                    let expanded = app.listen_later.expanded_albums.contains(&item.id);
                    if draw_album_row(ui, item, false, expanded, &playing_song, playing_now, accent, now, &mut acts) {
                        toggle_expand = Some(item.id.clone());
                    }
                }
            }
            ui.add_space(4.0);
        }
    }

    // ---- Collapsible Listened section at the bottom (hidden/greyed out) ----
    if !listened.is_empty() {
        ui.add_space(22.0);
        let (sep, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
        ui.painter().rect_filled(sep, 0.0, theme::glass(0.08));
        ui.add_space(12.0);

        let show = app.listen_later.show_listened;
        let row_w = ui.available_width();
        let mut toggle_section = false;
        let mut clear_clicked = false;
        ui.horizontal(|ui| {
            let toggle_w = (row_w - 130.0).max(160.0);
            let (hdr_rect, hdr_resp) = ui.allocate_exact_size(vec2(toggle_w, 32.0), Sense::click());
            let label = crate::tr!("listen-later-listened-heading", count = listened.len());
            let hdr_resp = widgets::named(hdr_resp, &label).on_hover_cursor(egui::CursorIcon::PointingHand);
            let h = theme::anim_bool(ui.ctx(), hdr_resp.id.with("h"), hdr_resp.hovered(), 0.15);
            if h > 0.0 {
                ui.painter().rect_filled(hdr_rect, 8.0, theme::glass(0.05 * h));
            }
            let fg = theme::lerp_color(theme::text_dim(), theme::text(), h);
            let chev = if show { icon::CHEVRON_DOWN } else { icon::CHEVRON_RIGHT };
            icon_at(ui, pos2(hdr_rect.left() + 14.0, hdr_rect.center().y), chev, 15.0, fg);
            ui.painter().text(
                pos2(hdr_rect.left() + 30.0, hdr_rect.center().y),
                Align2::LEFT_CENTER,
                label,
                theme::semibold(14.0),
                fg,
            );
            if hdr_resp.clicked() {
                toggle_section = true;
            }

            if show {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let clear_resp = widgets::pill(ui, crate::tr!("listen-later-clear-listened"), Some(icon::TRASH_2), false);
                    if clear_resp.clicked() {
                        clear_clicked = true;
                    }
                });
            }
        });

        if toggle_section {
            app.listen_later.show_listened = !app.listen_later.show_listened;
        }
        if clear_clicked {
            acts.push(Action::ClearListenedListenLater);
        }

        if app.listen_later.show_listened {
            ui.add_space(8.0);
            let listened_songs: Vec<Track> = listened
                .iter()
                .filter(|i| i.kind == ListenLaterKind::Song)
                .map(|i| song_item_to_track(i))
                .collect();
            let mut song_cursor = 0usize;
            for item in &listened {
                // Dim/grey out listened entries so they visibly stay in the list without competing with To Listen.
                ui.scope(|ui| {
                    ui.multiply_opacity(0.58);
                    match item.kind {
                        ListenLaterKind::Song => {
                            let idx = song_cursor;
                            song_cursor += 1;
                            draw_song_row(
                                ui,
                                item,
                                &listened_songs,
                                idx,
                                true,
                                playing_song.is(&item.item_id),
                                playing_now,
                                accent,
                                now,
                                &mut acts,
                            );
                        }
                        ListenLaterKind::Album => {
                            let expanded = app.listen_later.expanded_albums.contains(&item.id);
                            if draw_album_row(ui, item, true, expanded, &playing_song, playing_now, accent, now, &mut acts) {
                                toggle_expand = Some(item.id.clone());
                            }
                        }
                    }
                });
                ui.add_space(4.0);
            }
        }
    }

    if let Some(id) = toggle_expand
        && !app.listen_later.expanded_albums.remove(&id)
    {
        app.listen_later.expanded_albums.insert(id);
    }
    app.actions.extend(acts);
}

// ------------------------------------------------------------------ Row rendering

#[allow(clippy::too_many_arguments)]
fn draw_song_row(
    ui: &mut Ui,
    item: &ListenLaterItem,
    playlist: &[Track],
    playlist_index: usize,
    listened: bool,
    current: bool,
    playing: bool,
    accent: Color32,
    now: f64,
    acts: &mut Vec<Action>,
) {
    let row_h = 56.0;
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(w, row_h), Sense::click());
    if !ui.is_rect_visible(rect) {
        return;
    }

    let more_rect = Rect::from_center_size(pos2(rect.right() - 22.0, rect.center().y), Vec2::splat(30.0));
    let check_rect = Rect::from_center_size(pos2(more_rect.left() - 20.0, rect.center().y), Vec2::splat(30.0));
    let dur_right = check_rect.left() - 10.0;

    let more_id = ui.scope_id().with(("ll-song-more", &item.id));
    let check_id = ui.scope_id().with(("ll-song-check", &item.id));
    let menu_open = egui::Popup::is_id_open(ui.ctx(), more_id);

    let pointer_in = ui.input(|i| i.pointer.hover_pos()).is_some_and(|p| rect.contains(p));
    let hovered = resp.hovered() || pointer_in || menu_open;
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), hovered, 0.14);

    if h > 0.0 || current {
        let alpha = (0.06 * h + if current { 0.05 } else { 0.0 }).min(0.12);
        ui.painter().rect_filled(rect, 10.0, theme::glass(alpha));
    }

    // Cover art (40x40) with hover play / current equalizer overlay.
    let cover = Rect::from_center_size(pos2(rect.left() + 28.0, rect.center().y), Vec2::splat(40.0));
    let thumbs = item_thumbs(item.art_url.as_deref());
    widgets::paint_cover(ui, cover, &thumbs, theme::thumb_radius(), 1.0);
    if current {
        ui.painter().rect_filled(cover, theme::thumb_radius(), theme::shade(0.55));
        widgets::equalizer(ui, cover.shrink(11.0), now, playing, accent);
    } else if h > 0.05 {
        ui.painter().rect_filled(cover, theme::thumb_radius(), theme::shade(0.45 * h));
        widgets::play_triangle(ui, cover.center(), 6.5, Color32::WHITE.gamma_multiply(h));
    }

    // Duration string on the right.
    let dur_str = item.duration_secs.map(super::fmt_time).unwrap_or_default();
    let dur_w = if dur_str.is_empty() { 0.0 } else { 44.0 };
    if !dur_str.is_empty() {
        ui.painter().text(
            pos2(dur_right, rect.center().y),
            Align2::RIGHT_CENTER,
            &dur_str,
            theme::regular(12.5),
            theme::text_faint(),
        );
    }

    // Text column.
    let text_left = cover.right() + 12.0;
    let text_right = (dur_right - dur_w - 12.0).max(text_left + 40.0);
    let text_w = text_right - text_left;

    let title_col = if current {
        accent
    } else if listened {
        theme::text_dim()
    } else {
        theme::text()
    };
    let title_galley = widgets::galley_based(ui, &item.title, theme::semibold(14.0), title_col, text_w, widgets::ui_base());
    ui.painter().galley(pos2(text_left, rect.top() + 10.0), title_galley, title_col);

    let sub = match &item.album_name {
        Some(alb) if !alb.is_empty() && !item.artist.is_empty() => format!("{} · {}", item.artist, alb),
        _ => item.artist.clone(),
    };
    let sub_galley = widgets::galley_based(ui, &sub, theme::regular(12.5), theme::text_dim(), text_w, widgets::ui_base());
    ui.painter().galley(pos2(text_left, rect.top() + 31.0), sub_galley, theme::text_dim());

    // Quick toggle listened checkmark button.
    let check_tip = if listened {
        crate::tr!("listen-later-mark-unlistened")
    } else {
        crate::tr!("listen-later-mark-listened")
    };
    let check_resp = widgets::named(ui.interact(check_rect, check_id, Sense::click()), check_tip)
        .on_hover_text(check_tip)
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let show_check = listened || hovered || check_resp.hovered();
    if show_check {
        if check_resp.hovered() {
            ui.painter().rect_filled(check_rect, 7.0, theme::glass(0.16));
        }
        let col = if listened {
            accent
        } else if check_resp.hovered() {
            theme::text()
        } else {
            theme::text_faint()
        };
        icon_at(ui, check_rect.center(), icon::CHECK, 15.0, col);
    }
    if check_resp.clicked() {
        acts.push(Action::SetListenLaterListened { id: item.id.clone(), listened: !listened });
    }

    // Overflow `⋯` button + context menu.
    let more_resp = widgets::more_button(ui, more_rect, more_id, crate::tr!("ui-more-options"));
    let track = song_item_to_track(item);
    let draw_menu = |ui: &mut Ui, acts: &mut Vec<Action>| {
        widgets::menu_body(ui, crate::preset::active().app.menu_look.min_px);
        if widgets::menu_action(ui, Some(icon::PLAY), crate::tr!("ui-play")) {
            acts.push(Action::Play(playlist.to_vec(), playlist_index));
        }
        if widgets::menu_action(ui, Some(icon::SKIP_FORWARD), crate::tr!("player-play-next")) {
            acts.push(Action::PlayNext(track.clone()));
        }
        if widgets::menu_action(ui, Some(icon::LIST_MUSIC), crate::tr!("ui-add-queue")) {
            acts.push(Action::Enqueue(track.clone()));
        }
        widgets::menu_divider(ui);
        if widgets::menu_action(
            ui,
            Some(icon::CHECK),
            if listened {
                crate::tr!("listen-later-mark-unlistened")
            } else {
                crate::tr!("listen-later-mark-listened")
            },
        ) {
            acts.push(Action::SetListenLaterListened { id: item.id.clone(), listened: !listened });
        }
        if let Some(alb_id) = item.album_id.as_ref()
            && widgets::menu_action(ui, Some(icon::DISC_3), crate::tr!("player-go-to-album"))
        {
            acts.push(Action::Open(Target::Album(alb_id.clone())));
        }
        if let Some(go) = widgets::go_to_artist(&track)
            && widgets::menu_action(ui, Some(icon::USER), crate::tr!("player-go-to-artist"))
        {
            acts.push(go);
        }
        widgets::menu_divider(ui);
        if widgets::menu_action(ui, Some(icon::TRASH_2), crate::tr!("listen-later-remove")) {
            acts.push(Action::RemoveListenLater(item.id.clone()));
        }
    };
    widgets::menu_popup(&more_resp).show(|ui| draw_menu(ui, acts));
    widgets::context_popup(&resp).show(|ui| draw_menu(ui, acts));

    // Row click plays the song (unless a right-side button took the click).
    let click_pos = resp.interact_pointer_pos();
    let on_buttons = click_pos.is_some_and(|p| check_rect.contains(p) || more_rect.contains(p));
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.clicked() && !on_buttons {
        let play = Action::Play(playlist.to_vec(), playlist_index);
        acts.push(Action::Pick(track, Box::new(play)));
    }
}

/// Draw a grouped saved album row, optionally showing its inline track progress list.
/// Returns `true` if the user clicked to expand/collapse its inline tracklist.
#[allow(clippy::too_many_arguments)]
fn draw_album_row(
    ui: &mut Ui,
    item: &ListenLaterItem,
    listened: bool,
    expanded: bool,
    playing_song: &widgets::PlayingSong,
    playing_now: bool,
    accent: Color32,
    now: f64,
    acts: &mut Vec<Action>,
) -> bool {
    let mut toggled = false;
    let total = item.total_track_count();
    let heard = item.listened_track_count();
    let any_track_playing = item.tracks.iter().any(|t| playing_song.is(&t.video_id));

    let row_h = 68.0;
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(w, row_h), Sense::click());
    if !ui.is_rect_visible(rect) {
        return false;
    }

    let more_rect = Rect::from_center_size(pos2(rect.right() - 22.0, rect.center().y), Vec2::splat(30.0));
    let expand_rect = (!item.tracks.is_empty()).then(|| {
        Rect::from_center_size(pos2(more_rect.left() - 20.0, rect.center().y), Vec2::splat(30.0))
    });
    let check_anchor = expand_rect.map_or(more_rect.left(), |r| r.left());
    let check_rect = Rect::from_center_size(pos2(check_anchor - 20.0, rect.center().y), Vec2::splat(30.0));

    let more_id = ui.scope_id().with(("ll-alb-more", &item.id));
    let check_id = ui.scope_id().with(("ll-alb-check", &item.id));
    let expand_id = ui.scope_id().with(("ll-alb-exp", &item.id));
    let play_id = ui.scope_id().with(("ll-alb-play", &item.id));
    let menu_open = egui::Popup::is_id_open(ui.ctx(), more_id);

    let pointer_in = ui.input(|i| i.pointer.hover_pos()).is_some_and(|p| rect.contains(p));
    let hovered = resp.hovered() || pointer_in || menu_open;
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), hovered, 0.14);

    let bg_alpha = 0.035 + 0.055 * h + if any_track_playing { 0.04 } else { 0.0 };
    ui.painter().rect_filled(rect, 11.0, theme::glass(bg_alpha));

    // Cover art (52x52) with clickable Play overlay (resumes from first unlistened track).
    let cover = Rect::from_center_size(pos2(rect.left() + 34.0, rect.center().y), Vec2::splat(52.0));
    let thumbs = item_thumbs(item.art_url.as_deref());
    widgets::paint_cover(ui, cover, &thumbs, theme::thumb_radius(), 1.0);
    let play_resp = widgets::named(ui.interact(cover, play_id, Sense::click()), crate::tr!("ui-play"))
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if any_track_playing {
        ui.painter().rect_filled(cover, theme::thumb_radius(), theme::shade(0.55));
        widgets::equalizer(ui, cover.shrink(14.0), now, playing_now, accent);
    } else if h > 0.05 || play_resp.hovered() {
        let a = h.max(if play_resp.hovered() { 1.0 } else { 0.0 });
        ui.painter().rect_filled(cover, theme::thumb_radius(), theme::shade(0.45 * a));
        widgets::play_triangle(ui, cover.center(), 8.0, Color32::WHITE.gamma_multiply(a));
    }

    let play_album = |from_start: bool, acts: &mut Vec<Action>| {
        if !item.tracks.is_empty() {
            let tracks: Vec<Track> = item.tracks.iter().map(|t| album_track_to_track(item, t)).collect();
            let start = if from_start { 0 } else { item.first_unlistened_index() };
            acts.push(Action::Play(tracks, start));
        } else {
            acts.push(Action::PlayCollection(Target::Album(item.item_id.clone()), false));
        }
    };
    if play_resp.clicked() {
        play_album(listened, acts);
    }

    // Text column with Album badge, title, artist, and progress line.
    let text_left = cover.right() + 14.0;
    let controls_left = check_rect.left();
    let text_w = (controls_left - 12.0 - text_left).max(60.0);

    let title_col = if any_track_playing {
        accent
    } else if listened {
        theme::text_dim()
    } else {
        theme::text()
    };
    let title_galley = widgets::galley_based(ui, &item.title, theme::semibold(14.5), title_col, text_w, widgets::ui_base());
    ui.painter().galley(pos2(text_left, rect.top() + 10.0), title_galley, title_col);

    // Subtitle: "Album · Artist · 3/10 listened"
    let progress_text = if total == 0 {
        crate::tr!("listen-later-album-badge").to_owned()
    } else if heard == 0 {
        crate::tr!("listen-later-album-tracks", count = total)
    } else if listened || heard >= total {
        crate::tr!("listen-later-album-done", count = total)
    } else {
        crate::tr!("listen-later-album-progress", heard = heard, total = total)
    };
    let sub = if item.artist.is_empty() {
        progress_text
    } else {
        format!("{} · {}", item.artist, progress_text)
    };
    let sub_galley = widgets::galley_based(ui, &sub, theme::regular(12.5), theme::text_dim(), text_w, widgets::ui_base());
    ui.painter().galley(pos2(text_left, rect.top() + 31.0), sub_galley, theme::text_dim());

    // Thin progress bar underneath when partially listened (and not yet done).
    if total > 0 && heard > 0 && !listened {
        let bar_w = text_w.min(180.0);
        let bar = Rect::from_min_size(pos2(text_left, rect.bottom() - 10.0), vec2(bar_w, 3.0));
        ui.painter().rect_filled(bar, 1.5, theme::glass(0.14));
        let frac = (heard as f32 / total as f32).clamp(0.0, 1.0);
        let fill = Rect::from_min_size(bar.min, vec2(bar_w * frac, 3.0));
        ui.painter().rect_filled(fill, 1.5, accent);
    }

    // Inline expand button for album tracks.
    if let Some(er) = expand_rect {
        let exp_tip = if expanded {
            crate::tr!("listen-later-hide-tracks")
        } else {
            crate::tr!("listen-later-show-tracks")
        };
        let exp_resp = widgets::named(ui.interact(er, expand_id, Sense::click()), exp_tip)
            .on_hover_text(exp_tip)
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if exp_resp.hovered() {
            ui.painter().rect_filled(er, 7.0, theme::glass(0.16));
        }
        let col = if exp_resp.hovered() || expanded { theme::text() } else { theme::text_dim() };
        icon_at(ui, er.center(), if expanded { icon::CHEVRON_DOWN } else { icon::CHEVRON_RIGHT }, 15.0, col);
        if exp_resp.clicked() {
            toggled = true;
        }
    }

    // Quick mark listened / unlistened button.
    let check_tip = if listened {
        crate::tr!("listen-later-mark-unlistened")
    } else {
        crate::tr!("listen-later-mark-listened")
    };
    let check_resp = widgets::named(ui.interact(check_rect, check_id, Sense::click()), check_tip)
        .on_hover_text(check_tip)
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if listened || hovered || check_resp.hovered() {
        if check_resp.hovered() {
            ui.painter().rect_filled(check_rect, 7.0, theme::glass(0.16));
        }
        let col = if listened {
            accent
        } else if check_resp.hovered() {
            theme::text()
        } else {
            theme::text_faint()
        };
        icon_at(ui, check_rect.center(), icon::CHECK, 15.0, col);
    }
    if check_resp.clicked() {
        acts.push(Action::SetListenLaterListened { id: item.id.clone(), listened: !listened });
    }

    // Overflow `⋯` menu + context menu.
    let more_resp = widgets::more_button(ui, more_rect, more_id, crate::tr!("ui-more-options"));
    let draw_menu = |ui: &mut Ui, acts: &mut Vec<Action>| {
        widgets::menu_body(ui, crate::preset::active().app.menu_look.min_px);
        let resume_label = if !listened && heard > 0 && heard < total {
            crate::tr!("listen-later-resume-album")
        } else {
            crate::tr!("ui-play")
        };
        if widgets::menu_action(ui, Some(icon::PLAY), resume_label) {
            play_album(listened, acts);
        }
        if !listened && heard > 0 && widgets::menu_action(ui, Some(icon::PLAY), crate::tr!("listen-later-play-from-start")) {
            play_album(true, acts);
        }
        if widgets::menu_action(ui, Some(icon::SHUFFLE), crate::tr!("ui-shuffle-play")) {
            if !item.tracks.is_empty() {
                let tracks: Vec<Track> = item.tracks.iter().map(|t| album_track_to_track(item, t)).collect();
                acts.push(Action::Shuffle(tracks));
            } else {
                acts.push(Action::PlayCollection(Target::Album(item.item_id.clone()), true));
            }
        }
        if widgets::menu_action(ui, Some(icon::SKIP_FORWARD), crate::tr!("player-play-next")) {
            acts.push(Action::QueueCollection(Target::Album(item.item_id.clone()), true));
        }
        if widgets::menu_action(ui, Some(icon::LIST_MUSIC), crate::tr!("ui-add-queue")) {
            acts.push(Action::QueueCollection(Target::Album(item.item_id.clone()), false));
        }
        widgets::menu_divider(ui);
        if widgets::menu_action(ui, Some(icon::DISC_3), crate::tr!("player-go-to-album")) {
            acts.push(Action::Open(Target::Album(item.item_id.clone())));
        }
        if widgets::menu_action(
            ui,
            Some(icon::CHECK),
            if listened {
                crate::tr!("listen-later-mark-unlistened")
            } else {
                crate::tr!("listen-later-mark-listened")
            },
        ) {
            acts.push(Action::SetListenLaterListened { id: item.id.clone(), listened: !listened });
        }
        widgets::menu_divider(ui);
        if widgets::menu_action(ui, Some(icon::TRASH_2), crate::tr!("listen-later-remove")) {
            acts.push(Action::RemoveListenLater(item.id.clone()));
        }
    };
    widgets::menu_popup(&more_resp).show(|ui| draw_menu(ui, acts));
    widgets::context_popup(&resp).show(|ui| draw_menu(ui, acts));

    // Clicking the album row body opens the album page.
    let click_pos = resp.interact_pointer_pos();
    let on_controls = click_pos.is_some_and(|p| {
        cover.contains(p)
            || check_rect.contains(p)
            || more_rect.contains(p)
            || expand_rect.is_some_and(|r| r.contains(p))
    });
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.clicked() && !on_controls {
        acts.push(Action::Open(Target::Album(item.item_id.clone())));
    }

    // Optional inline expanded tracklist showing per-track listened state.
    if expanded && !item.tracks.is_empty() {
        let all_tracks: Vec<Track> = item.tracks.iter().map(|t| album_track_to_track(item, t)).collect();
        ui.add_space(2.0);
        egui::Frame::new()
            .inner_margin(egui::Margin { left: 32, right: 8, top: 2, bottom: 6 })
            .show(ui, |ui| {
                for (i, t) in item.tracks.iter().enumerate() {
                    let t_heard = t.listened_at.is_some();
                    let t_current = playing_song.is(&t.video_id);
                    let (tr_rect, tr_resp) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
                    let tr_resp = tr_resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                    if tr_resp.hovered() || t_current {
                        ui.painter().rect_filled(tr_rect, 7.0, theme::glass(if t_current { 0.08 } else { 0.05 }));
                    }
                    let lead = pos2(tr_rect.left() + 14.0, tr_rect.center().y);
                    if t_current {
                        widgets::equalizer(ui, Rect::from_center_size(lead, Vec2::splat(14.0)), now, playing_now, accent);
                    } else if t_heard {
                        icon_at(ui, lead, icon::CHECK, 13.0, theme::with_alpha(accent, 0.75));
                    } else {
                        ui.painter().text(lead, Align2::CENTER_CENTER, format!("{}", i + 1), theme::regular(12.0), theme::text_faint());
                    }
                    let dur = t.duration_secs.map(super::fmt_time).unwrap_or_default();
                    if !dur.is_empty() {
                        ui.painter().text(
                            pos2(tr_rect.right() - 10.0, tr_rect.center().y),
                            Align2::RIGHT_CENTER,
                            &dur,
                            theme::regular(12.0),
                            theme::text_faint(),
                        );
                    }
                    let title_x = tr_rect.left() + 30.0;
                    let title_w = (tr_rect.right() - 56.0 - title_x).max(40.0);
                    let col = if t_current {
                        accent
                    } else if t_heard {
                        theme::text_faint()
                    } else {
                        theme::text()
                    };
                    let g = widgets::galley_based(ui, &t.title, theme::regular(13.0), col, title_w, widgets::ui_base());
                    ui.painter().galley(pos2(title_x, tr_rect.center().y - g.size().y / 2.0), g, col);
                    if tr_resp.clicked() {
                        acts.push(Action::Play(all_tracks.clone(), i));
                    }
                }
            });
    }

    toggled
}

/// Menu action helper used in song menus across the app (`widgets::song_actions_rest`).
pub fn song_menu_action(ui: &mut Ui, t: &Track, acts: &mut Vec<Action>) {
    let state = index(ui.ctx()).map_or(ItemState::NotSaved, |idx| idx.song_state(&t.id));
    match state {
        ItemState::NotSaved => {
            if widgets::menu_action(ui, Some(icon::LIST_CHECKS), crate::tr!("listen-later-save")) {
                acts.push(Action::SaveListenLaterSong(t.clone()));
            }
        }
        ItemState::Unlistened => {
            if widgets::menu_action(ui, Some(icon::CHECK), crate::tr!("listen-later-remove-short")) {
                acts.push(Action::RemoveListenLater(song_entry_id(&t.id)));
            }
        }
        ItemState::Listened => {
            if widgets::menu_action(ui, Some(icon::LIST_CHECKS), crate::tr!("listen-later-save-again")) {
                acts.push(Action::SaveListenLaterSong(t.clone()));
            }
        }
    }
}

/// Menu action helper used in album card menus across the app (`widgets::card_menu`).
pub fn album_card_menu_action(
    ui: &mut Ui,
    album_id: &str,
    title: &str,
    subtitle: &str,
    thumbs: &[Thumb],
    acts: &mut Vec<Action>,
) {
    let state = index(ui.ctx()).map_or(ItemState::NotSaved, |idx| idx.album_state(album_id));
    match state {
        ItemState::NotSaved => {
            if widgets::menu_action(ui, Some(icon::LIST_CHECKS), crate::tr!("listen-later-save")) {
                acts.push(Action::SaveListenLaterAlbum {
                    id: album_id.to_owned(),
                    title: title.to_owned(),
                    artist: album_artist_from_subtitle(subtitle),
                    artist_id: None,
                    art_url: thumbs.last().map(|t| t.url.clone()),
                    tracks: Vec::new(),
                });
            }
        }
        ItemState::Unlistened => {
            if widgets::menu_action(ui, Some(icon::CHECK), crate::tr!("listen-later-remove-short")) {
                acts.push(Action::RemoveListenLater(album_entry_id(album_id)));
            }
        }
        ItemState::Listened => {
            if widgets::menu_action(ui, Some(icon::LIST_CHECKS), crate::tr!("listen-later-save-again")) {
                acts.push(Action::SaveListenLaterAlbum {
                    id: album_id.to_owned(),
                    title: title.to_owned(),
                    artist: album_artist_from_subtitle(subtitle),
                    artist_id: None,
                    art_url: thumbs.last().map(|t| t.url.clone()),
                    tracks: Vec::new(),
                });
            }
        }
    }
}

/// Extract an album's artist name from card subtitles like "Album · Artist · 2024" or "Artist · 2024".
fn album_artist_from_subtitle(subtitle: &str) -> String {
    let parts: Vec<&str> = subtitle.split(" · ").map(str::trim).filter(|s| !s.is_empty()).collect();
    for part in &parts {
        let lower = part.to_ascii_lowercase();
        let is_kind = matches!(lower.as_str(), "album" | "ep" | "single");
        let is_year = part.len() == 4 && part.chars().all(|c| c.is_ascii_digit());
        if !is_kind && !is_year {
            return (*part).to_owned();
        }
    }
    subtitle.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_artist_from_album_card_subtitles() {
        assert_eq!(album_artist_from_subtitle("Album · Daft Punk · 2001"), "Daft Punk");
        assert_eq!(album_artist_from_subtitle("EP · Burial · 2013"), "Burial");
        assert_eq!(album_artist_from_subtitle("2024 · Jamie xx"), "Jamie xx");
        assert_eq!(album_artist_from_subtitle("Floating Points"), "Floating Points");
    }

    #[test]
    fn index_tracks_unlistened_and_listened_items_separately() {
        let items = vec![
            ListenLaterItem {
                id: song_entry_id("s1"),
                kind: ListenLaterKind::Song,
                item_id: "s1".into(),
                title: "S1".into(),
                artist: "A".into(),
                artist_id: None,
                album_name: None,
                album_id: None,
                duration_secs: None,
                art_url: None,
                explicit: false,
                is_upload: false,
                added_at: 10,
                listened_at: None,
                track_count: 0,
                tracks: Vec::new(),
            },
            ListenLaterItem {
                id: album_entry_id("alb1"),
                kind: ListenLaterKind::Album,
                item_id: "alb1".into(),
                title: "Alb1".into(),
                artist: "A".into(),
                artist_id: None,
                album_name: None,
                album_id: Some("alb1".into()),
                duration_secs: None,
                art_url: None,
                explicit: false,
                is_upload: false,
                added_at: 5,
                listened_at: Some(20),
                track_count: 2,
                tracks: Vec::new(),
            },
        ];
        let idx = ListenLaterIndex::from_items(&items);
        assert_eq!(idx.unlistened_count, 1);
        assert_eq!(idx.song_state("s1"), ItemState::Unlistened);
        assert_eq!(idx.song_state("other"), ItemState::NotSaved);
        assert_eq!(idx.album_state("alb1"), ItemState::Listened);
    }
}
