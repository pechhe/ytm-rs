//! Playlist suggestions for liked songs. The listener picks which of their playlists liked
//! songs are sorted into (a playlist page's "Use for suggestions"); each is learned from
//! the songs in it (`ytm_core::suggest`). Liking or loving a song then offers the best of
//! them above the player bar for a few seconds, and Library › To sort keeps the liked songs
//! in none of them, each with its suggestions. Nothing is ever added without a click.

use std::collections::{HashMap, HashSet};

use egui::{Align2, Pos2, RichText, Sense, Ui, vec2};
use ytm_core::suggest::{self, Liked, Profile, Reason, SongFacts, SortTarget, Suggestion};

use super::pages::{Rows, divider, section_label, setting_row, setting_row_wide, settings_section, toggle};
use super::widgets::{self, pill};
use super::{Action, App};
use crate::library_db::{TrackRecord, TrackRecordExt, track_input};
use crate::model::{Target, Thumb, Track};
use crate::theme::{self, icon};
use crate::backend::PlaylistAdd;

/// How long the offer stays after a like, unless the pointer is on it.
const PROMPT_SECS: f64 = 8.0;
/// A read of a target's songs that failed is tried again by itself this long after, once.
const RETRY_SECS: f64 = 30.0;
/// How long Added holds before the offer starts fading or the To sort row leaves.
const ADDED_SECS: f64 = 1.2;
const PROMPT_FADE_SECS: f64 = 0.4;

/// A read of a target's songs, from asking until all of them are here.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Read {
    /// Asked for. `retried`: the one retry by itself has been used.
    Reading { retried: bool },
    /// It ended, at `at`, without all of them.
    Failed { at: f64, retried: bool },
}

impl Read {
    const ASKED: Self = Self::Reading { retried: false };

    /// The read ended without all the songs.
    fn failed(self, now: f64) -> Self {
        match self {
            Self::Reading { retried } => Self::Failed { at: now, retried },
            failed => failed,
        }
    }

    fn failed_and_wake(self, ctx: &egui::Context, now: f64) -> Self {
        let failed = self.failed(now);
        if let Some(wait) = failed.retry_in(now) {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait));
        }
        failed
    }

    /// How long until it's tried again by itself; `None` when it won't be.
    fn retry_in(self, now: f64) -> Option<f64> {
        match self {
            Self::Failed { at, retried: false } => Some((at + RETRY_SECS - now).max(0.0)),
            _ => None,
        }
    }

    /// Asked for again: by itself (`auto`), or with Try again.
    fn retry(self, auto: bool) -> Self {
        match self {
            Self::Failed { retried, .. } => Self::Reading { retried: retried || auto },
            reading => reading,
        }
    }
}

#[derive(Default)]
pub struct Suggest {
    owner: String,
    pub targets: Vec<SortTarget>,
    profiles: Vec<Profile>,
    /// The targets or their songs changed: learned again before they're next used.
    stale: bool,
    enabled_at: Option<i64>,
    include_older: bool,
    dismissed: HashSet<String>,
    /// To sort as last worked out, before songs no longer liked are left out.
    rows: Option<Vec<Row>>,
    /// Keep the old rows for Added feedback, even when the next view needs rebuilding.
    rows_dirty: bool,
    prompt: Option<Prompt>,
    /// Reads of targets' songs asked for this run and not all here yet.
    reads: HashMap<String, Read>,
    /// Descriptions as typed, kept once the box is left.
    typing: HashMap<String, String>,
    /// Cached targets have had their refresh started this launch (for this account).
    launch_refreshed: bool,
    /// Songs just added from a suggestion this run.
    added: HashMap<String, Added>,
    next_add: u64,
    /// The latest unanswered attempt per song, even after its feedback expires.
    pending_adds: HashMap<String, u64>,
}

struct Added {
    playlist: String,
    at: f64,
    missing_from_read: bool,
}

struct Prompt {
    track: Track,
    suggestions: Vec<Suggestion>,
    /// When it was first drawn (`-1` until then); held while the pointer is on it.
    shown: f64,
    /// The song playing when it was liked: another song takes the offer away.
    generation: u64,
    // The card can still be fading after the row's Added feedback has been cleared.
    added: Option<(String, f64)>,
}

impl Prompt {
    fn fade_window(&self, duration: f64) -> Option<(f64, f64)> {
        if let Some((_, at)) = self.added {
            let start = at + ADDED_SECS;
            Some((start, start + duration))
        } else {
            let end = self.shown + PROMPT_SECS;
            (self.shown >= 0.0).then_some((end - duration, end))
        }
    }

    fn opacity(&self, now: f64, intro: f64, fade: f64) -> f32 {
        let shown = if self.added.is_some() || intro == 0.0 { 1.0 } else { theme::ease_out(((now - self.shown) / intro) as f32) };
        let remaining = match self.fade_window(fade) {
            Some((_, end)) if now >= end => 0.0,
            Some((start, end)) if now >= start => ((end - now) / fade) as f32,
            _ => 1.0,
        };
        shown * remaining
    }
}

fn prompt_fade_duration() -> f64 {
    if theme::anim_off() { 0.0 } else { theme::secs(PROMPT_FADE_SECS) }
}

pub(super) struct Row {
    track: Track,
    suggestions: Vec<Suggestion>,
}

impl Suggest {
    /// An offer is only for a song that is still liked.
    pub(super) fn unoffer(&mut self, unliked: impl FnOnce(&str) -> bool) {
        if self.prompt.as_ref().is_some_and(|p| unliked(&p.track.id)) {
            self.prompt = None;
        }
    }

    pub fn new(db: &crate::library_db::LibraryDb, scope: Option<&(String, String)>) -> Self {
        let owner = scope.map_or_else(String::new, |(account, channel)| format!("{account}:{channel}"));
        let mut s = Self { owner, ..Self::default() };
        if let Err(e) = db.sorting(&s.owner).claim_unowned() {
            log::warn!("claim sorting data: {e:#}");
        }
        s.reload(db);
        s
    }

    pub(super) fn reset_account(&mut self, db: &crate::library_db::LibraryDb, scope: Option<&(String, String)>) {
        *self = Self::new(db, scope);
    }

    fn reload(&mut self, db: &crate::library_db::LibraryDb) {
        let db = db.sorting(&self.owner);
        self.targets = db.sort_targets().inspect_err(|e| log::warn!("sorting targets: {e:#}")).unwrap_or_default();
        self.enabled_at = db.sort_enabled_at();
        self.include_older = db.sort_include_older();
        self.dismissed = db.sort_dismissed().unwrap_or_default();
        self.changed();
    }

    pub fn is_target(&self, id: &str) -> bool {
        self.targets.iter().any(|t| t.playlist_id == id)
    }

    fn launch_reads(&mut self, logged_in: bool) -> Vec<String> {
        if !logged_in || std::mem::replace(&mut self.launch_refreshed, true) {
            return Vec::new();
        }
        self.targets.iter().map(|t| t.playlist_id.clone()).collect()
    }

    /// The targets as learned now.
    fn profiles(&mut self, db: &crate::library_db::LibraryDb) -> &[Profile] {
        if self.stale {
            let db = db.sorting(&self.owner);
            self.profiles = self.targets.iter().map(|t| Profile::learn(t, &db.sort_target_songs(&t.playlist_id).unwrap_or_default())).collect();
            self.stale = false;
        }
        &self.profiles
    }

    fn changed(&mut self) {
        self.stale = true;
        self.rows_dirty = true;
    }

    fn reserve_add(&mut self) -> u64 {
        self.next_add += 1;
        self.next_add
    }

    fn added(&mut self, video_id: &str, playlist_id: &str, now: f64, attempt: u64) {
        self.pending_adds.insert(video_id.to_owned(), attempt);
        self.added.insert(video_id.to_owned(), Added { playlist: playlist_id.to_owned(), at: now, missing_from_read: false });
        if let Some(prompt) = self.prompt.as_mut().filter(|p| p.track.id == video_id) {
            prompt.added = Some((playlist_id.to_owned(), now));
        }
    }

    /// The playlist a song was just added to, while its button still says Added.
    fn adding(&self, video_id: &str, now: f64) -> Option<&str> {
        self.added.get(video_id).filter(|add| now - add.at < ADDED_SECS).map(|add| add.playlist.as_str())
    }

    /// Added, and done saying so: out of To sort until YouTube Music says otherwise.
    fn gone(&self, video_id: &str, now: f64) -> bool {
        self.added.get(video_id).is_some_and(|add| now - add.at >= ADDED_SECS)
    }

    fn reconcile_added(&mut self, list: &super::lists::Opened) {
        for add in self.added.values_mut().filter(|a| a.playlist == list.c.id) {
            add.missing_from_read = true;
        }
        for track in list.confirmed_tracks() {
            if let Some(add) = self.added.get_mut(&track.id).filter(|a| a.playlist == list.c.id) {
                add.missing_from_read = false;
            }
        }
    }

    /// A read can put a song back in To sort without cutting short its Added feedback.
    fn expire_missing_adds(&mut self, now: f64) -> Option<f64> {
        let mut next = None::<f64>;
        self.added.retain(|_, add| {
            if !add.missing_from_read {
                return true;
            }
            let wait = add.at + ADDED_SECS - now;
            if wait > 0.0 {
                next = Some(next.map_or(wait, |next| next.min(wait)));
                true
            } else {
                self.rows_dirty = true;
                false
            }
        });
        next
    }

    /// To sort worked out again: a song still saying Added keeps its place, though it's
    /// sorted by now. Past that, what's worked out is what's so.
    fn keep_adding(&mut self, old: Vec<Row>, mut rows: Vec<Row>, now: f64) -> Vec<Row> {
        self.added.retain(|id, add| now - add.at < ADDED_SECS || rows.iter().any(|r| &r.track.id == id));
        for (i, r) in old.into_iter().enumerate() {
            if self.adding(&r.track.id, now).is_some() {
                if let Some(at) = rows.iter().position(|n| n.track.id == r.track.id) {
                    rows.remove(at);
                }
                rows.insert(i.min(rows.len()), r);
            }
        }
        rows
    }

    fn update_rows(&mut self, db: &crate::library_db::LibraryDb, now: f64) {
        if self.rows.is_some() && !self.rows_dirty {
            return;
        }
        let old = self.rows.take().unwrap_or_default();
        let store = db.sorting(&self.owner);
        let new = store.sort_likes().unwrap_or_default();
        let older = if self.include_older { store.older_likes().unwrap_or_default() } else { Vec::new() };
        self.profiles(db);
        let liked = suggest::to_sort(new, older, self.enabled_at, &self.profiles, &self.dismissed, |_| true);
        let rows = liked.iter().map(|l| Row { track: track_of(l), suggestions: suggest::suggest(&self.profiles, &l.facts) }).collect();
        self.rows = Some(self.keep_adding(old, rows, now));
        self.rows_dirty = false;
    }

    /// A reply can change feedback only for the attempt it answers.
    pub(super) fn add_answered(&mut self, video_id: &str, attempt: u64, confirmed: bool) -> bool {
        if self.pending_adds.get(video_id) != Some(&attempt) {
            return false;
        }
        self.pending_adds.remove(video_id);
        if confirmed {
            if let Some(add) = self.added.get_mut(video_id) {
                add.missing_from_read = false;
            }
        } else {
            self.added.remove(video_id);
            if let Some(prompt) = self.prompt.as_mut().filter(|p| p.track.id == video_id) {
                prompt.added = None;
            }
        }
        true
    }
}

/// The reasons, in a line: "3 songs by Mira Vale, similar tempo (~92 BPM)".
pub(super) fn reasons(reasons: &[Reason]) -> String {
    // The three that say most: past those it's a paragraph.
    let reason = |r: &Reason, position: &str| match r {
        Reason::Artist { name, songs } => crate::tr!("suggest-reason-artist", count = *songs, artist = name.as_str(), position = position),
        Reason::Album { songs } => crate::tr!("suggest-reason-album", count = *songs, position = position),
        Reason::Tempo { bpm } => crate::tr!("suggest-reason-tempo", bpm = *bpm, position = position),
        Reason::Key { key } => crate::tr!("suggest-reason-key", key = key.as_str(), position = position),
        Reason::Era { from, to } => crate::tr!("suggest-reason-era", from = from.to_string(), to = to.to_string(), position = position),
        Reason::Words { word } => crate::tr!("suggest-reason-words", word = word.as_str(), position = position),
    };
    match reasons {
        [] => String::new(),
        [first] => reason(first, "first"),
        [first, second] => crate::tr!("suggest-reasons-two", first = reason(first, "first"), second = reason(second, "next")),
        [first, second, third, ..] => crate::tr!("suggest-reasons-three", first = reason(first, "first"), second = reason(second, "next"), third = reason(third, "next")),
    }
}

/// A song as kept with a like: the track itself when it came with one, else rebuilt from
/// what the library has of it.
fn track_of(l: &Liked) -> Track {
    if let Some(t) = l.track_json.as_deref().and_then(|j| serde_json::from_str::<Track>(j).ok()) {
        return t;
    }
    let f = &l.facts;
    let record = TrackRecord {
        video_id: f.video_id.clone(),
        title: f.title.clone(),
        artist: f.artist.clone(),
        album: f.album.clone(),
        duration_secs: l.duration_secs,
        art_url: l.art_url.clone(),
        is_upload: false,
        liked_at: Some(l.liked_at),
        loved_at: None,
        first_seen_at: l.liked_at,
        play_count: 0,
        skip_count: 0,
        last_played_at: None,
        release_year: f.year,
        bpm: f.bpm,
        musical_key: f.key.clone(),
        beat_offset_ms: None,
        outro_cue_ms: None,
        intro_cue_ms: None,
        source: String::new(),
        spotify_uri: None,
        first_played_at: None,
        album_id: None,
        artist_id: None,
        first_artist: None,
        energy: None,
        bass: None,
    };
    let mut t = record.to_track();
    if t.thumbs.is_empty() {
        t.thumbs = l.art_url.iter().map(|u| Thumb { url: u.clone(), width: 226, height: 226 }).collect();
    }
    t
}

fn keep_membership(db: ytm_core::suggest::SortStore<'_>, list: &super::lists::Opened) -> anyhow::Result<()> {
    // Confirmed edits can change storage between reads, even if both reads get the same songs.
    let songs: Vec<_> = list.confirmed_tracks().map(track_input).collect();
    db.set_sort_target_songs(&list.c.id, &songs)
}

impl App {
    /// Sort liked songs into this playlist, or stop. Its songs are learned from the list
    /// when it's here whole, and asked for otherwise.
    pub(super) fn set_sort_target(&mut self, id: String, title: String, on: bool) {
        if self.account_epoch != self.backend.api().epoch() {
            return;
        }
        if let Err(e) = self.library_db.sorting(&self.suggest.owner).set_sort_target(&id, &title, on) {
            log::warn!("sorting target {id}: {e:#}");
            return;
        }
        self.suggest.reads.remove(&id);
        self.suggest.reload(&self.library_db);
        if on {
            if let Some(load) = self.lists.get(&id).filter(|o| o.complete).map(|o| o.load) {
                self.keep_sort_read(&id, load);
            } else {
                self.start_sort_read(&id);
            }
        }
    }

    pub(super) fn start_sort_read(&mut self, id: &str) {
        if self.logged_in && self.account_epoch == self.backend.api().epoch() {
            self.suggest.reads.entry(id.to_owned()).and_modify(|r| *r = r.retry(false)).or_insert(Read::ASKED);
            self.load_list(id, false, false);
        }
    }

    /// A successful full read, not an older copy after a failed refresh.
    pub(super) fn keep_sort_read(&mut self, id: &str, load: u64) {
        if self.account_epoch != self.backend.api().epoch() || !self.suggest.is_target(id) {
            return;
        }
        if let Some(list) = self.lists.get(id).filter(|o| o.complete && o.load == load) {
            self.suggest.reads.remove(id);
            match keep_membership(self.library_db.sorting(&self.suggest.owner), list) {
                Ok(()) => {
                    self.suggest.reconcile_added(list);
                    self.suggest.reload(&self.library_db);
                }
                Err(e) => log::warn!("sorting target {id}: {e:#}"),
            }
        }
    }

    /// Try again: ask for a target's songs whose read failed.
    fn retry_read(&mut self, id: &str, auto: bool) {
        if self.account_epoch != self.backend.api().epoch() {
            return;
        }
        if let Some(r) = self.suggest.reads.get_mut(id) {
            *r = r.retry(auto);
            self.load_list(id, false, false);
        }
    }

    /// Liked songs to sort, once there's somewhere to sort them.
    pub(super) fn note_likes(&mut self, tracks: &[Track]) {
        if self.account_epoch != self.backend.api().epoch() || self.suggest.targets.is_empty() {
            return;
        }
        let now = crate::library_db::now_unix();
        for t in tracks {
            let json = serde_json::to_string(t).ok();
            if let Err(e) = self.library_db.sorting(&self.suggest.owner).record_sort_like(&track_input(t), json.as_deref(), now) {
                log::warn!("like to sort {}: {e:#}", t.id);
            }
        }
        self.suggest.rows_dirty = true;
    }

    /// A song newly liked by itself: offer the playlists it fits best, if any fit well.
    pub(super) fn offer_targets(&mut self, track: &Track) {
        if self.account_epoch != self.backend.api().epoch() || self.suggest.targets.is_empty() {
            return;
        }
        let input = track_input(track);
        let facts = self.library_db.song_facts(&input).unwrap_or_else(|_| SongFacts { video_id: input.video_id.clone(), title: input.title.clone(), artist: input.artist.clone(), album: input.album.clone(), ..Default::default() });
        let suggestions = suggest::suggest(self.suggest.profiles(&self.library_db), &facts);
        self.suggest.prompt = (!suggestions.is_empty()).then(|| Prompt { track: track.clone(), suggestions, shown: -1.0, generation: self.generation, added: None });
    }

    /// Add the song to a target, as Add to playlist does. Its button says Added for a
    /// moment, then the offer closes and its To sort row leaves. Once YouTube Music takes
    /// it, it's learned there (`sorted_into`).
    fn sort_into(&mut self, playlist_id: String, track: Track, now: f64) {
        if !self.logged_in {
            return self.toast(crate::tr!("status-sign-in-edit"));
        }
        if self.account_epoch != self.backend.api().epoch() || !self.suggest.is_target(&playlist_id) || !self.liked.contains(&track.id) {
            return;
        }
        let attempt = self.suggest.reserve_add();
        // Its answer says "Added to playlist", as Add to playlist's does.
        if self.send_playlist_add(&playlist_id, std::slice::from_ref(&track), PlaylistAdd::Suggestion(attempt)) {
            self.suggest.added(&track.id, &playlist_id, now, attempt);
        }
    }

    /// Songs YouTube Music took into a playlist, from here or anywhere else in the app: in
    /// a target, they're sorted, and it's learned with them at once.
    pub(super) fn sorted_into(&mut self, playlist_id: &str, tracks: &[Track]) {
        if !self.suggest.is_target(playlist_id) {
            return;
        }
        let songs: Vec<_> = tracks.iter().map(track_input).collect();
        if let Err(e) = self.library_db.sorting(&self.suggest.owner).add_sort_target_songs(playlist_id, &songs) {
            log::warn!("sorting target {playlist_id}: {e:#}");
        }
        self.suggest.changed();
    }

    fn dismiss_sort(&mut self, video_id: &str) {
        if let Err(e) = self.library_db.sorting(&self.suggest.owner).dismiss_sort(video_id) {
            log::warn!("dismiss {video_id}: {e:#}");
        }
        self.suggest.dismissed.insert(video_id.to_owned());
        self.suggest.rows_dirty = true;
    }

    /// The songs to sort, each with its suggestions.
    fn rows_to_sort(&mut self, now: f64) -> Vec<&Row> {
        self.suggest.update_rows(&self.library_db, now);
        let (liked, suggest) = (&self.liked, &self.suggest);
        suggest.rows.as_deref().unwrap_or_default().iter().filter(|r| liked.contains(&r.track.id) && !suggest.gone(&r.track.id, now)).collect()
    }

    /// How many songs wait to be sorted, for Library's tab; None with no playlists to sort into.
    pub(super) fn waiting_to_sort(&mut self, now: f64) -> Option<usize> {
        (!self.suggest.targets.is_empty()).then(|| self.rows_to_sort(now).len())
    }
}

/// Each frame: expire the offer, and refresh the targets once at launch plus one retry
/// for each failed read.
pub(super) fn logic(app: &mut App, ctx: &egui::Context, now: f64) {
    if let Some(p) = &mut app.suggest.prompt {
        let hovered = ctx.memory(|m| m.area_rect(prompt_id())).zip(ctx.pointer_hover_pos()).is_some_and(|(r, p)| r.contains(p));
        if p.shown >= 0.0 && hovered && p.added.is_none() {
            p.shown = p.shown.max(now - 1.0);
        }
        let window = p.fade_window(prompt_fade_duration());
        if p.generation != app.generation || window.is_some_and(|(_, end)| now >= end) {
            app.suggest.prompt = None;
        } else if let Some((start, _)) = window {
            if now >= start {
                ctx.request_repaint();
            } else {
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(start - now));
            }
        }
    }
    if let Some(wait) = app.suggest.expire_missing_adds(now) {
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait));
    }
    let signed_in = app.logged_in && !app.suggest.owner.is_empty();
    for id in app.suggest.launch_reads(signed_in) {
        app.start_sort_read(&id);
    }
    let mut due = Vec::new();
    for (id, read) in &mut app.suggest.reads {
        if matches!(read, Read::Reading { .. }) && !app.lists.loading(id) {
            *read = read.failed_and_wake(ctx, now);
        } else if let Some(wait) = read.retry_in(now) {
            if wait == 0.0 {
                due.push(id.clone());
            } else {
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait));
            }
        }
    }
    for id in due {
        app.retry_read(&id, true);
    }
}

fn prompt_id() -> egui::Id {
    egui::Id::unique("sort-offer")
}

/// The offer after a like: where the toast shows, above the player bar (over the toast
/// when there's one), in the toast's own look.
pub(super) fn prompt(app: &mut App, ctx: &egui::Context, now: f64) {
    let Some(p) = &mut app.suggest.prompt else { return };
    let first_draw = p.shown < 0.0;
    if first_draw {
        p.shown = now;
    }
    let age = now - p.shown;
    let (track, suggestions) = (p.track.clone(), p.suggestions.clone());
    let adding = p.added.as_ref().map(|(id, _)| id.clone());
    let intro = if theme::anim_off() { 0.0 } else { theme::secs(0.25) };
    let t = p.opacity(now, intro, prompt_fade_duration());
    let tl = app.look().app.toast_look.clone();
    let screen = ctx.content_rect();
    let toast = app.toast.as_ref().filter(|(_, s)| *s >= 0.0).and_then(|_| ctx.memory(|m| m.area_rect(egui::Id::unique("toast"))));
    let bottom = toast.map_or(screen.bottom() - 104.0, |r| r.top() - 10.0);
    let mut picked = None;
    let mut dismissed = false;
    egui::Area::new(prompt_id())
        .order(egui::Order::Tooltip)
        .pivot(Align2::CENTER_BOTTOM)
        .fixed_pos(Pos2::new(screen.center().x, bottom + 14.0 * (1.0 - t)))
        .show(ctx, |ui| {
            ui.set_opacity(t);
            let radius = tl.radius.clamp(0.0, 40.0);
            let glass = app.look().app.glass.toast.filter(|_| crate::shader::glass_ready());
            if let (Some(g), Some(last)) = (glass, ctx.memory(|m| m.area_rect(prompt_id()))) {
                crate::shader::frost(ui.painter(), last, crate::shader::Frost { look: g, radius, opacity: t, fade: 0.0 });
            }
            egui::Frame::new()
                .fill(match glass {
                    Some(_) => theme::menu_fill(),
                    None => theme::menu_fill_solid(),
                })
                .stroke(egui::Stroke::new(tl.border[1], theme::glass(tl.border[0])))
                .corner_radius(radius as u8)
                .inner_margin(egui::Margin { left: 18, right: 8, top: 10, bottom: 10 })
                .shadow(egui::epaint::Shadow { offset: [0, 8], blur: 24, spread: 0, color: theme::shade(0.45) })
                .show(ui, |ui| {
                    ui.set_max_width(560.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 14.0;
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 3.0;
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 14.0;
                                let lead = crate::tr!("suggest-add-song", song = widgets::song_name(&track.title, false).as_ref());
                                ui.label(RichText::new(lead).font(theme::regular(14.0)).color(theme::text_dim()));
                                ui.spacing_mut().item_spacing.x = 8.0;
                                for (i, s) in suggestions.iter().enumerate() {
                                    if add_button(ui, s, i == 0, adding.as_deref()) {
                                        picked = Some(s.playlist_id.clone());
                                    }
                                }
                            });
                            if let Some(best) = suggestions.first() {
                                ui.label(RichText::new(reasons(&best.reasons)).font(theme::regular(12.5)).color(theme::text_faint()));
                            }
                        });
                        dismissed = widgets::icon_button(ui, icon::X, 14.0, crate::tr!("suggest-not-now"), false).clicked();
                    });
                });
        });
    if let Some(id) = picked {
        app.sort_into(id, track, now);
        ctx.request_repaint();
    } else if dismissed {
        app.suggest.prompt = None;
    }
    // Logic schedules the fade-out; the first draw also starts the intro.
    if first_draw || age < intro {
        ctx.request_repaint();
    }
}

/// A playlist to add a song to: "+ Late Night", as a pill, the best one filled. Once
/// it's added, "✓ Added" for a moment, and no more clicks.
fn add_button(ui: &mut Ui, s: &Suggestion, best: bool, adding: Option<&str>) -> bool {
    if adding == Some(s.playlist_id.as_str()) {
        pill(ui, crate::tr!("suggest-added"), Some(icon::CHECK), best);
        return false;
    }
    let resp = pill(ui, &s.title, Some(icon::PLUS), best).on_hover_text(reasons(&s.reasons));
    adding.is_none() && resp.clicked()
}

/// What a To sort row asked for.
enum Do {
    Add(String, Box<Track>),
    Dismiss(String),
}

/// Library › To sort: the playlists songs are sorted into, then the liked songs in none of them.
pub(super) fn page(app: &mut App, ui: &mut Ui, now: f64) {
    let mut todo = None;
    targets(app, ui);
    let rows = Rows::new(app, now);
    let liked = app.liked.clone();
    let list: Vec<(Track, Vec<Suggestion>)> = app.rows_to_sort(now).into_iter().map(|r| (r.track.clone(), r.suggestions.clone())).collect();
    if app.suggest.targets.is_empty() {
        return;
    }
    let count = crate::tr!("smart-matched-count", count = list.len());
    section_label(ui, crate::tr!("suggest-to-sort"), Some(&count));
    if list.is_empty() {
        widgets::note(ui, crate::tr!("suggest-nothing-to-sort"), theme::regular(14.0), theme::text_dim());
        return;
    }
    ui.add_space(10.0);
    let tracks: Vec<Track> = list.iter().map(|(t, _)| t.clone()).collect();
    let h = widgets::row_height(ui) + 50.0;
    let top = ui.cursor().top();
    let clip = ui.clip_rect();
    let first = (((clip.top() - top) / h).floor().max(0.0) as usize).min(list.len());
    let last = ((((clip.bottom() - top) / h).ceil().max(0.0)) as usize + 1).clamp(first, list.len());
    ui.add_space(first as f32 * h);
    for (i, (track, suggestions)) in list.iter().enumerate().take(last).skip(first) {
        ui.push_id(&track.id, |ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
            let mut row = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::top_down(egui::Align::Min)));
            if widgets::track_row(&mut row, track, &rows.opts(&liked, track, None, true), &mut app.actions).clicked() {
                let command = ui.input(|i| i.modifiers.command);
                app.actions.push(super::queue::row_click(command, track, Action::Play(tracks.clone(), i)));
            }
            // Under the song's name, past its cover.
            let line = egui::Rect::from_min_max(egui::pos2(rect.left() + 64.0, rect.bottom() - 48.0), egui::pos2(rect.right() - 8.0, rect.bottom() - 8.0));
            let adding = app.suggest.adding(&track.id, now);
            let mut sub = ui.new_child(egui::UiBuilder::new().max_rect(line).layout(egui::Layout::left_to_right(egui::Align::Center)));
            sub.spacing_mut().item_spacing.x = 8.0;
            if suggestions.is_empty() {
                sub.label(RichText::new(crate::tr!("suggest-no-match")).font(theme::regular(13.0)).color(theme::text_faint()));
            }
            for s in suggestions {
                if add_button(&mut sub, s, false, adding) {
                    todo = Some(Do::Add(s.playlist_id.clone(), Box::new(track.clone())));
                }
            }
            if let Some(best) = suggestions.first() {
                sub.add_space(4.0);
                let w = (sub.available_width() - 44.0).max(0.0);
                let g = widgets::galley(&sub, &reasons(&best.reasons), theme::regular(13.0), theme::text_faint(), w);
                sub.label(g);
            }
            sub.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::icon_button(ui, icon::X, 14.0, crate::tr!("suggest-dismiss"), false).clicked() {
                    todo = Some(Do::Dismiss(track.id.clone()));
                }
            });
        });
    }
    ui.add_space((list.len() - last) as f32 * h);
    // The row leaves once Added has been seen.
    if let Some(left) = app.suggest.added.values().map(|add| ADDED_SECS - (now - add.at)).filter(|l| *l > 0.0).reduce(f64::min) {
        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(left));
    }
    match todo {
        Some(Do::Add(id, track)) => app.sort_into(id, *track, now),
        Some(Do::Dismiss(id)) => app.dismiss_sort(&id),
        None => {}
    }
}

fn target_description(ui: &mut Ui, text: &mut String) -> egui::Response {
    super::dialogs::text_field(ui, crate::tr!("dialog-description"), text, false, crate::tr!("suggest-describe-hint"))
}

/// The playlists songs are sorted into, each with its description, and adding another.
fn targets(app: &mut App, ui: &mut Ui) {
    let mut removed = None;
    let mut older = app.suggest.include_older;
    let candidates: Vec<(String, String)> = app
        .playlists_to_add_to("")
        .into_iter()
        .filter_map(|c| match c.target {
            Target::Playlist(id) if !app.suggest.is_target(&id) => Some((id, c.title)),
            _ => None,
        })
        .collect();
    let mut added = None;
    let mut retry = None;
    let note = if app.suggest.targets.is_empty() { crate::tr!("suggest-targets-empty") } else { crate::tr!("suggest-targets-note") };
    settings_section(ui, crate::tr!("suggest-targets"), None, Some(note), |ui| {
        for (i, t) in app.suggest.targets.clone().iter().enumerate() {
            if i > 0 {
                divider(ui);
            }
            ui.push_id(&t.playlist_id, |ui| {
                let songs = app.suggest.profiles.iter().find(|p| p.playlist_id == t.playlist_id).map_or(0, |p| p.songs);
                let failed = matches!(app.suggest.reads.get(&t.playlist_id), Some(Read::Failed { .. }));
                let desc = if failed {
                    crate::tr!("suggest-read-failed").to_owned()
                } else if t.synced_at.is_none() && songs == 0 {
                    crate::tr!("suggest-learning").to_owned()
                } else {
                    crate::tr!("suggest-learned", count = songs)
                };
                let mut buttons = |ui: &mut Ui| {
                    if widgets::icon_button(ui, icon::X, 14.0, crate::tr!("suggest-stop-using"), false).clicked() {
                        removed = Some((t.playlist_id.clone(), t.title.clone()));
                    }
                    if failed && pill(ui, crate::tr!("ui-try-again"), None, false).clicked() {
                        retry = Some(t.playlist_id.clone());
                    }
                };
                let text = app.suggest.typing.entry(t.playlist_id.clone()).or_insert_with(|| t.description.clone());
                let controls = if failed { 440.0 } else { 340.0 };
                let title_width = ui.available_width() - controls - ui.spacing().item_spacing.x;
                let edit = if title_width >= 220.0 {
                    ui.horizontal(|ui| {
                        ui.allocate_ui_with_layout(vec2(title_width, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                            setting_row_wide(ui, &t.title, Some(desc.as_str()), 0.0, |_| {});
                        });
                        ui.allocate_ui_with_layout(vec2(controls, 0.0), egui::Layout::right_to_left(egui::Align::Min), |ui| {
                            buttons(ui);
                            ui.allocate_ui_with_layout(vec2(ui.available_width(), 0.0), egui::Layout::top_down(egui::Align::Min), |ui| target_description(ui, text)).inner
                        }).inner
                    }).inner
                } else {
                    setting_row(ui, &t.title, Some(desc.as_str()), buttons);
                    target_description(ui, text)
                };
                if edit.lost_focus() && text.trim() != t.description {
                    if let Err(e) = app.library_db.sorting(&app.suggest.owner).set_sort_target_description(&t.playlist_id, text) {
                        log::warn!("describe {}: {e:#}", t.playlist_id);
                    }
                    app.suggest.reload(&app.library_db);
                }
                ui.add_space(8.0);
            });
        }
        if !app.suggest.targets.is_empty() {
            divider(ui);
            setting_row(ui, crate::tr!("suggest-include-older"), Some(crate::tr!("suggest-include-older-desc")), |ui| {
                toggle(ui, &mut older, crate::tr!("suggest-include-older"));
            });
        }
    });
    ui.add_space(12.0);
    if !candidates.is_empty() {
        let add = pill(ui, crate::tr!("suggest-add-target"), Some(icon::LIST_PLUS), false);
        widgets::menu_popup(&add).show(|ui| {
            widgets::menu_body(ui, 240.0);
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                for (id, title) in &candidates {
                    if widgets::menu_action(ui, Some(icon::LIST_MUSIC), title) {
                        added = Some((id.clone(), title.clone()));
                    }
                }
            });
        });
    }
    if let Some((id, title)) = removed {
        app.suggest.typing.remove(&id);
        app.set_sort_target(id, title, false);
    }
    if let Some((id, title)) = added {
        app.set_sort_target(id, title, true);
    }
    if let Some(id) = retry {
        app.retry_read(&id, false);
    }
    if older != app.suggest.include_older {
        if let Err(e) = app.library_db.sorting(&app.suggest.owner).set_sort_include_older(older) {
            log::warn!("include older likes: {e:#}");
        }
        app.suggest.include_older = older;
        app.suggest.rows_dirty = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Link;

    #[test]
    fn description_uses_the_shared_fields_edit_rect() {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let description = target_description(ui, &mut String::new());
                let shared = super::super::dialogs::text_field(ui, crate::tr!("dialog-description"), &mut String::new(), false, crate::tr!("suggest-describe-hint"));
                assert_eq!(description.rect.size(), shared.rect.size());
            });
        });
        output.textures_delta.clear();
    }

    #[test]
    fn reasons_read_as_one_line() {
        let line = reasons(&[Reason::Artist { name: "Mira Vale".into(), songs: 3 }, Reason::Tempo { bpm: 92 }, Reason::Key { key: "8A".into() }, Reason::Era { from: 2019, to: 2021 }]);
        assert_eq!(line, "3 songs by Mira Vale, similar tempo (~92 BPM), key fits (8A)");
        assert_eq!(reasons(&[Reason::Artist { name: "Mira Vale".into(), songs: 1 }]), "A song by Mira Vale");
        assert_eq!(reasons(&[Reason::Words { word: "slow".into() }]), "Fits “slow”");
        assert_eq!(reasons(&[Reason::Tempo { bpm: 92 }, Reason::Album { songs: 1 }]), "Similar tempo (~92 BPM), a song from its album");
        assert_eq!(crate::tr!("suggest-reason-tempo", bpm = 92, position = "first"), "Similar tempo (~92 BPM)");
        assert_eq!(crate::tr!("suggest-reasons-two", first = "A", second = "B"), "A, B");
        assert_eq!(reasons(&[]), "");
    }

    #[test]
    fn an_added_song_says_so_then_leaves_unless_it_wasnt_added() {
        let mut s = Suggest::default();
        s.added("v1", "PL1", 100.0, 1);
        // Its button says Added, and the row stays while it does.
        assert_eq!(s.adding("v1", 100.5), Some("PL1"));
        assert!(!s.gone("v1", 100.5));
        assert_eq!(s.adding("v2", 100.5), None);
        // Then the row leaves.
        assert_eq!(s.adding("v1", 101.3), None);
        assert!(s.gone("v1", 101.3));
        // YouTube Music didn't add it: it's to sort again.
        assert!(s.add_answered("v1", 1, false));
        assert!(!s.gone("v1", 101.3));
        assert_eq!(s.adding("v1", 101.3), None);
    }

    #[test]
    fn a_late_failure_does_not_clear_a_newer_add_after_a_read_restored_the_row() {
        let mut s = Suggest::default();
        s.added("v", "PL1", 0.0, 1);
        // A complete read of PL1 didn't find the song. The row can return even
        // though the first edit has not answered yet.
        s.added.get_mut("v").unwrap().missing_from_read = true;
        assert!(s.expire_missing_adds(1.3).is_none());
        assert!(!s.gone("v", 1.3));

        s.added("v", "PL2", 1.4, 2);
        assert!(!s.add_answered("v", 1, false)); // PL1's late failure.
        assert_eq!(s.adding("v", 1.5), Some("PL2"));
        assert!(s.add_answered("v", 2, false));
        assert_eq!(s.adding("v", 1.5), None);
    }

    #[test]
    fn only_the_current_success_can_override_a_read_of_the_same_playlist() {
        let mut s = Suggest::default();
        s.added("v", "PL1", 0.0, 1);
        s.added.get_mut("v").unwrap().missing_from_read = true;
        assert!(s.expire_missing_adds(1.3).is_none());

        s.added("v", "PL1", 1.4, 2);
        s.added.get_mut("v").unwrap().missing_from_read = true;
        assert!(!s.add_answered("v", 1, true));
        assert!(s.added["v"].missing_from_read);
        assert!(s.add_answered("v", 2, true));
        assert!(!s.added["v"].missing_from_read);
    }

    #[test]
    fn unlike_only_clears_the_offer_for_that_song() {
        let mut state = Suggest {
            prompt: Some(Prompt { track: Track { id: "v".into(), ..Default::default() }, suggestions: vec![], shown: 0.5, generation: 1, added: None }),
            ..Default::default()
        };
        state.unoffer(|id| id == "other");
        assert!(state.prompt.is_some());
        state.unoffer(|id| id == "v");
        assert!(state.prompt.is_none());
    }

    #[test]
    fn prompt_holds_added_then_fades_then_expires() {
        let mut state = Suggest {
            prompt: Some(Prompt { track: Track { id: "v".into(), ..Default::default() }, suggestions: vec![], shown: 0.5, generation: 1, added: None }),
            ..Default::default()
        };
        let fade = PROMPT_FADE_SECS;
        assert_eq!(state.prompt.as_ref().unwrap().fade_window(fade), Some((8.1, 8.5)));
        state.added("v", "PL1", 1.0, 1);
        assert_eq!(state.adding("v", 2.19), Some("PL1"));
        assert_eq!(state.prompt.as_ref().unwrap().opacity(2.19, 0.25, fade), 1.0);
        // A quick confirmation may have removed the row without removing the card.
        state.keep_adding(Vec::new(), Vec::new(), 2.4);
        assert!(state.added.is_empty());
        let prompt = state.prompt.as_ref().unwrap();
        let (start, end) = prompt.fade_window(fade).unwrap();
        assert_eq!(start, 2.2);
        assert!((prompt.opacity(2.4, 0.25, fade) - 0.5).abs() < 1e-6);
        assert!(2.4 < end);
        assert_eq!(prompt.opacity(end, 0.25, fade), 0.0);
        assert_eq!(prompt.fade_window(0.0), Some((2.2, 2.2)));
    }

    #[test]
    fn switching_accounts_drops_the_old_offer_and_added_feedback() {
        let dir = std::env::temp_dir().join(format!("ytm-sort-{}", uuid::Uuid::new_v4()));
        let db = crate::library_db::LibraryDb::open(&dir).unwrap();
        let scope_a = ("a".to_owned(), String::new());
        let scope_b = ("b".to_owned(), String::new());
        db.sorting("a:").set_sort_target("PL1", "A", true).unwrap();
        db.sorting("b:").set_sort_target("PL2", "B", true).unwrap();
        let mut state = Suggest::new(&db, Some(&scope_a));
        state.prompt = Some(Prompt { track: Track::default(), suggestions: vec![], shown: 0.0, generation: 1, added: None });
        state.added("v", "PL1", 0.0, 1);
        state.reset_account(&db, Some(&scope_b));
        assert!(state.prompt.is_none() && state.added.is_empty());
        assert!(!state.is_target("PL1") && state.is_target("PL2"));
        state.reset_account(&db, Some(&scope_a));
        assert!(state.prompt.is_none() && state.added.is_empty());
        assert!(state.is_target("PL1") && !state.is_target("PL2"));
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_unconfirmed_add_is_still_to_sort_after_db_replay() {
        use crate::backend::Collection;
        use super::super::lists::Lists;

        let dir = std::env::temp_dir().join(format!("ytm-sort-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let track = Track { id: "v".into(), title: "Song".into(), ..Default::default() };
        let id = "PL1";
        let mut lists = Lists::default();
        let start = lists.load(id, false, false).unwrap();
        let empty = Collection {
            id: id.into(), is_album: false, save_id: None, mix: None, title: id.into(), subtitle: String::new(),
            artists: vec![], description: None, thumbs: vec![], tracks: vec![], set_ids: vec![], count: Some(0), owned: true, sorts: vec![],
        };
        lists.arrived(start.load, empty, false, &[]).unwrap();
        {
            let db = crate::library_db::LibraryDb::open(&dir).unwrap();
            db.sorting("").set_sort_target(id, "Late Night", true).unwrap();
            db.sorting("").record_sort_like(&track_input(&track), None, crate::library_db::now_unix()).unwrap();
            lists.added(id, std::slice::from_ref(&track));
            assert_eq!(lists.get(id).unwrap().c.tracks.len(), 1);
            keep_membership(db.sorting(""), lists.get(id).unwrap()).unwrap();
        }
        {
            let db = crate::library_db::LibraryDb::open(&dir).unwrap();
            let mut state = Suggest::new(&db, None);
            state.update_rows(&db, 0.0);
            assert_eq!(state.rows.as_ref().unwrap()[0].track.id, "v");
            lists.confirm_add(id, &["v".to_owned()], &[track]);
            keep_membership(db.sorting(""), lists.get(id).unwrap()).unwrap();
        }
        let db = crate::library_db::LibraryDb::open(&dir).unwrap();
        let mut state = Suggest::new(&db, None);
        state.update_rows(&db, 0.0);
        assert!(state.rows.as_ref().unwrap().is_empty());
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_second_empty_read_reconciles_a_confirmed_add_after_external_removal() {
        use crate::backend::Collection;
        use super::super::lists::Lists;

        let dir = std::env::temp_dir().join(format!("ytm-sort-{}", uuid::Uuid::new_v4()));
        let db = crate::library_db::LibraryDb::open(&dir).unwrap();
        let store = db.sorting("");
        let song = track_input(&Track { id: "v".into(), title: "Song".into(), ..Default::default() });
        let id = "PL1";
        store.set_sort_target(id, "Late Night", true).unwrap();
        store.record_sort_like(&song, None, crate::library_db::now_unix()).unwrap();
        let empty = || Collection {
            id: id.into(), is_album: false, save_id: None, mix: None, title: id.into(), subtitle: String::new(),
            artists: vec![], description: None, thumbs: vec![], tracks: vec![], set_ids: vec![], count: Some(0), owned: true, sorts: vec![],
        };
        let mut lists = Lists::default();
        let start = lists.load(id, false, false).unwrap();
        lists.arrived(start.load, empty(), false, &[]).unwrap();
        keep_membership(db.sorting(""), lists.get(id).unwrap()).unwrap();

        let mut state = Suggest::new(&db, None);
        state.added("v", id, 0.0, 1);
        store.add_sort_target_songs(id, &[song]).unwrap();
        state.update_rows(&db, 0.0);
        assert!(state.rows.as_ref().unwrap().is_empty());

        let refresh = lists.load(id, false, true).unwrap();
        lists.arrived(refresh.load, empty(), false, &[]).unwrap();
        let list = lists.get(id).unwrap();
        keep_membership(db.sorting(""), list).unwrap();
        state.reconcile_added(list);
        state.reload(&db);
        assert!(state.expire_missing_adds(1.0).is_some());
        assert_eq!(state.adding("v", 1.0), Some(id));
        assert!(state.expire_missing_adds(1.3).is_none());
        state.update_rows(&db, 1.3);
        assert!(!state.gone("v", 1.3));
        assert_eq!(state.rows.as_ref().unwrap().iter().map(|r| r.track.id.as_str()).collect::<Vec<_>>(), ["v"]);
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_fast_confirmation_does_not_cut_short_added() {
        let dir = std::env::temp_dir().join(format!("ytm-sort-{}", uuid::Uuid::new_v4()));
        let db = crate::library_db::LibraryDb::open(&dir).unwrap();
        db.sorting("").set_sort_target("PL1", "Late Night", true).unwrap();
        let track = Track { id: "v".into(), title: "Song".into(), ..Default::default() };
        let song = track_input(&track);
        db.sorting("").record_sort_like(&song, None, crate::library_db::now_unix()).unwrap();
        let mut s = Suggest::new(&db, None);
        s.update_rows(&db, 100.0);
        assert_eq!(s.rows.as_ref().unwrap().len(), 1);
        s.added("v", "PL1", 100.0, 1);
        db.sorting("").add_sort_target_songs("PL1", &[song]).unwrap();
        s.changed();
        s.update_rows(&db, 100.2);
        assert_eq!(s.rows.as_ref().unwrap()[0].track.id, "v");
        assert_eq!(s.adding("v", 101.19), Some("PL1"));
        assert!(s.gone("v", 101.21));
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_song_saying_added_keeps_its_row_when_to_sort_is_worked_out_again() {
        let row = |id: &str| Row { track: Track { id: id.into(), ..Default::default() }, suggestions: Vec::new() };
        let ids = |rows: &[Row]| rows.iter().map(|r| r.track.id.clone()).collect::<Vec<_>>();
        let mut s = Suggest::default();
        s.added("b", "PL1", 100.0, 1);
        // YouTube Music took it at once: it's sorted, but still says Added, in its place.
        let rows = s.keep_adding(vec![row("a"), row("b"), row("c")], vec![row("a"), row("c")], 100.5);
        assert_eq!(ids(&rows), ["a", "b", "c"]);
        // Done saying so: worked out again, it's gone, and so is what was kept for it.
        let rows = s.keep_adding(rows, vec![row("a"), row("c")], 101.5);
        assert_eq!(ids(&rows), ["a", "c"]);
        assert!(s.added.is_empty());
    }

    #[test]
    fn launch_refreshes_even_a_fresh_snapshot_without_removing_it() {
        let dir = std::env::temp_dir().join(format!("ytm-sort-{}", uuid::Uuid::new_v4()));
        let db = crate::library_db::LibraryDb::open(&dir).unwrap();
        db.sorting("").set_sort_target("PL1", "Late Night", true).unwrap();
        db.sorting("").set_sort_target_songs("PL1", &[]).unwrap();
        let mut s = Suggest::new(&db, None);
        assert!(s.targets[0].synced_at.is_some());
        assert!(s.launch_reads(false).is_empty());
        assert_eq!(s.launch_reads(true), ["PL1"]);
        assert!(s.launch_reads(true).is_empty());
        assert!(s.is_target("PL1"));
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn failing_a_read_wakes_an_idle_app_once() {
        let ctx = egui::Context::default();
        let delays = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let received = delays.clone();
        ctx.set_request_repaint_callback(move |request| received.lock().unwrap().push(request.delay));
        Read::ASKED.failed_and_wake(&ctx, 100.0);
        assert_eq!(*delays.lock().unwrap(), [std::time::Duration::from_secs(30)]);
        Read::ASKED.failed(100.0).retry(true).failed_and_wake(&ctx, 140.0);
        assert_eq!(delays.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_failed_read_is_tried_again_by_itself_once_and_by_hand_any_time() {
        let failed = Read::ASKED.failed(100.0);
        assert_eq!(failed, Read::Failed { at: 100.0, retried: false });
        // Reading, it isn't due; failed, it's due 30 s on.
        assert_eq!(Read::ASKED.retry_in(100.0), None);
        assert_eq!(failed.retry_in(110.0), Some(20.0));
        assert_eq!(failed.retry_in(131.0), Some(0.0));
        // Tried again by itself, it fails for good: no more by itself.
        let again = failed.retry(true);
        assert_eq!(again, Read::Reading { retried: true });
        let given_up = again.failed(140.0);
        assert_eq!(given_up.retry_in(1_000.0), None);
        // Try again still asks; its failure stays given up.
        assert_eq!(given_up.retry(false), Read::Reading { retried: true });
        assert_eq!(given_up.retry(false).failed(200.0).retry_in(1_000.0), None);
        // Try again before the retry by itself: that one's still to come if this fails.
        let by_hand = failed.retry(false);
        assert_eq!(by_hand, Read::ASKED);
        assert_eq!(by_hand.failed(150.0).retry_in(150.0), Some(30.0));
        // A failure counts once: failing again doesn't move its time, and retrying a read
        // under way changes nothing.
        assert_eq!(failed.failed(500.0), failed);
        assert_eq!(Read::ASKED.retry(true), Read::ASKED);
    }

    #[test]
    fn a_like_kept_without_its_track_is_rebuilt_from_the_library() {
        let liked = Liked {
            facts: SongFacts { video_id: "v".into(), title: "Low Light".into(), artist: "Mira Vale, Red Atlas".into(), album: Some("Umber".into()), ..Default::default() },
            liked_at: 5,
            track_json: None,
            art_url: Some("https://example.com/a.jpg".into()),
            duration_secs: Some(187),
        };
        let t = track_of(&liked);
        assert_eq!((t.id.as_str(), t.title.as_str(), t.artist_line(), t.duration), ("v", "Low Light", "Mira Vale, Red Atlas".to_owned(), Some(187)));
        assert_eq!(t.album.map(|a| a.name), Some("Umber".into()));
        assert_eq!(t.thumbs.len(), 1);
        // Kept with its track, that's the one used.
        let kept = Track { id: "v".into(), title: "Kept".into(), artists: vec![Link { name: "X".into(), id: Some("UC1".into()) }], ..Default::default() };
        let t = track_of(&Liked { track_json: serde_json::to_string(&kept).ok(), ..liked });
        assert_eq!(t, kept);
    }
}
