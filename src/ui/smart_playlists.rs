//! Smart playlists: kept here and listed with the others (marked with sparkles). Each is a
//! page of its songs, with its rules to edit, a plain-words Describe box (Apple's
//! on-device model, `crate::ai`), and a copy on YouTube Music kept in step. A series is one
//! smart playlist per repeating date window ("Winter 2026 · Liked", ...), grouped in the
//! sidebar under its own name.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use egui::{RichText, Ui, vec2};

use super::pages::{setting_row, settings_card, settings_section, toggle};
use super::widgets::{self, pill};
use super::{App, Page};
use crate::backend::Req;
use crate::library_db::{TrackRecord, TrackRecordExt, now_unix};
use crate::model::{Card, CoverKind, Target, Track};
use crate::smart_playlist::{
    ANY_PLAYLIST, Evaluator, Group, Library, LikeLevel, Node, Refresh, Rule, RuleField, RuleOp, SmartPlaylist, SortBy, SoundLevel, Source, Span, definition_revision, dependency_cycle, format_date,
};
use crate::theme::{self, icon};
use ytm_core::recipe::{Built, Recipe};
use ytm_core::series::{self, SmartSeries, WindowUnit, YearRule};

/// Seconds between looks at the library for what smart playlists hold now.
const RELOAD_EVERY: i64 = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TimeBoundary {
    interval: i64,
    day: Option<chrono::NaiveDate>,
    offset: Option<i32>,
}

impl TimeBoundary {
    fn at(now: i64) -> Self {
        let local = chrono::DateTime::from_timestamp(now, 0).map(|t| t.with_timezone(&chrono::Local));
        Self {
            interval: now.div_euclid(RELOAD_EVERY),
            day: local.map(|t| t.date_naive()),
            offset: local.map(|t| t.offset().local_minus_utc()),
        }
    }
}

#[derive(Default)]
struct MatchCache {
    // A generation is one immutable view of all saved definitions and library inputs.
    generation: u64,
    boundary: Option<TimeBoundary>,
    saved: HashMap<String, Vec<TrackRecord>>,
    draft: Option<DraftMatch>,
}

struct DraftMatch {
    generation: u64,
    boundary: TimeBoundary,
    revision: String,
    tracks: Vec<TrackRecord>,
}

impl MatchCache {
    fn refresh(&mut self, library: &Library, now: i64) {
        self.generation = self.generation.wrapping_add(1);
        self.boundary = Some(TimeBoundary::at(now));
        self.draft = None;
        let mut evaluator = Evaluator::new(library, now);
        self.saved = library.smart.iter().map(|p| {
            let tracks = evaluator.playlist(p).inspect_err(|e| log::warn!("smart playlist {}: {e:#}", p.id)).unwrap_or_default();
            (p.id.clone(), tracks)
        }).collect();
    }

    fn draft(&mut self, edit: &Editing, library: &Library, now: i64) -> &[TrackRecord] {
        let boundary = TimeBoundary::at(now);
        let revision = serde_json::to_string(&(&edit.playlist.id, definition_revision(&edit.playlist), &edit.series)).expect("serializable draft definition");
        if !self.draft.as_ref().is_some_and(|hit| hit.generation == self.generation && hit.boundary == boundary && hit.revision == revision) {
            let mut evaluator = Evaluator::new(library, now);
            let tracks = if let Some(s) = &edit.series {
                // Show the current window, with the draft's rules rather than its last saved ones.
                let p = &edit.playlist;
                let s = SmartSeries { rules: p.rules.clone(), match_all: p.match_all, sort_by: p.sort_by, sort_desc: p.sort_desc, limit: p.limit, output: p.output.clone(), ..s.clone() };
                s.expand(&library.tracks, now).ok().and_then(|p| p.into_iter().next()).map(|p| evaluator.live(&p)).transpose()
            } else {
                evaluator.live(&edit.playlist).map(Some)
            }.inspect_err(|e| log::warn!("smart playlist draft: {e:#}")).ok().flatten().unwrap_or_default();
            self.draft = Some(DraftMatch { generation: self.generation, boundary, revision, tracks });
        }
        &self.draft.as_ref().expect("draft evaluated").tracks
    }
}

#[derive(Default)]
pub struct SmartPlaylistsState {
    pub playlists: Vec<SmartPlaylist>,
    pub series: Vec<SmartSeries>,
    /// What rules match against: the library index, plays, playlists and the rest.
    pub library: Library,
    cards: Vec<Card>,
    /// The playlist (or series) whose rules are being edited, on its page.
    pub editing: Option<Editing>,
    /// Series shown open in the sidebar.
    pub open_series: HashSet<String>,
    describe: Describe,
    matches: MatchCache,
    dirty: bool,
    /// The local calendar day series last gained the windows that had started.
    series_day: Option<chrono::NaiveDate>,
    tracks_ready: bool,
    mirror_view: crate::smart_mirror::View,
    mirror_epoch: Option<u64>,
    account_scope: Option<(String, String)>,
    rotating_mirrors: HashSet<String>,
    mirroring: bool,
    generation: u64,
}

/// What the editor holds: a smart playlist's name, rules and order, and for a series its
/// window too (the rules then being every window's).
#[derive(Clone)]
pub struct Editing {
    pub playlist: SmartPlaylist,
    pub series: Option<SmartSeries>,
    /// Not saved yet: Cancel forgets it.
    pub new: bool,
    /// The series it was, when it was one (`series` its edit, or none if made a playlist).
    pub was_series: Option<String>,
}

/// Where the model's answer is left for the next frame to take.
type Answer = Arc<Mutex<Option<Result<Recipe, String>>>>;

#[derive(Default)]
struct Describe {
    text: String,
    running: Option<Answer>,
    note: Option<String>,
}

impl SmartPlaylistsState {
    pub fn new(db: &crate::library_db::LibraryDb) -> Self {
        let hidden = db.known_mirror_ids().inspect_err(|e| log::warn!("loading hidden smart mirrors: {e:#}")).unwrap_or_default();
        Self { mirror_view: crate::smart_mirror::View { hidden, ..Default::default() }, ..Self::default() }
    }

    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// Bring series up to date again (a library sync).
    pub fn synced(&mut self) {
        self.series_day = None;
        self.dirty = true;
    }

    /// A smart playlist's songs now.
    pub fn songs(&self, id: &str) -> Vec<Track> {
        self.matched(id).iter().map(TrackRecord::to_track).collect()
    }

    fn matched(&self, id: &str) -> &[TrackRecord] {
        self.matches.saved.get(id).map(Vec::as_slice).unwrap_or_default()
    }

    /// The YouTube Music copies of smart playlists: the smart one stands for each.
    pub fn mirrors(&self) -> &HashSet<String> {
        &self.mirror_view.hidden
    }

    pub fn is_mirror(&self, target: &Target) -> bool {
        matches!(target, Target::Playlist(id) if self.mirrors().contains(id))
    }

    /// The account's playlists as the app lists them: the copies of smart playlists out,
    /// and the smart ones in after Liked Music, a series' newest window first.
    pub fn with_smart(&self, cards: &[Card]) -> Vec<Card> {
        self.merge_cards(cards, self.cards.iter().cloned())
    }

    pub fn library_cards(&self, cards: &[Card]) -> Vec<Card> {
        let mut groups = HashSet::new();
        let smart = self.cards.iter().filter_map(|card| {
            let Some(id) = card_series(card).filter(|id| self.series_name(id).is_some()) else { return Some(card.clone()) };
            groups.insert(id).then(|| self.series_card(id))
        });
        self.merge_cards(cards, smart)
    }

    fn merge_cards(&self, cards: &[Card], smart: impl IntoIterator<Item = Card>) -> Vec<Card> {
        let mut out: Vec<Card> = cards.iter().filter(|c| !self.is_mirror(&c.target)).cloned().collect();
        let at = out.iter().position(|c| matches!(&c.target, Target::Playlist(id) if id == super::LIKED_MUSIC)).map_or(0, |i| i + 1);
        out.splice(at..at, smart);
        out
    }

    pub fn series_cards(&self, id: &str) -> impl Iterator<Item = &Card> {
        self.cards.iter().filter(move |card| card_series(card) == Some(id))
    }

    fn series_card(&self, id: &str) -> Card {
        let count = self.series_cards(id).count();
        // A member's first four distinct images are sufficient: if it has more,
        // those four already fill any slots left by the newer members.
        let arts = self.series_cards(id).flat_map(|card| match &card.cover_kind {
            CoverKind::Mosaic(arts) => arts.as_slice(),
            CoverKind::Image => &[],
        });
        Card {
            title: self.series_name(id).unwrap_or(id).to_owned(),
            subtitle: crate::tr!("smart-series-count", count = count),
            thumbs: Vec::new(),
            cover_kind: mosaic(arts.map(String::as_str)),
            target: Target::SmartSeries(id.to_owned()),
            round: false,
            links: Vec::new(),
            album: None,
        }
    }

    fn rebuild_cards(&mut self) {
        let mut smart: Vec<&SmartPlaylist> = self.playlists.iter().collect();
        // Plain ones first, newest first; then each series, newest window first.
        smart.sort_by(|a, b| {
            let (sa, sb) = (series::series_of(&a.id), series::series_of(&b.id));
            sa.cmp(&sb).then_with(|| if sa.is_some() { b.id.cmp(&a.id) } else { b.created_at.cmp(&a.created_at) })
        });
        self.cards = smart.into_iter().map(|p| card(p, self.matched(&p.id))).collect();
    }

    fn series_named(&self, id: &str) -> Option<&SmartSeries> {
        self.series.iter().find(|s| s.id == id)
    }

    /// A series' own name, which heads its playlists.
    pub fn series_name(&self, id: &str) -> Option<&str> {
        self.series_named(id).map(|s| s.name.as_str())
    }

    /// How many times the library has been read: album lists follow it.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    fn reload(&mut self, db: &crate::library_db::LibraryDb, now: i64) {
        self.generation += 1;
        self.series = db.list_smart_series().unwrap_or_default();
        self.tracks_ready = match db.library_scoped(now, self.account_scope.as_ref()) {
            Ok(library) => { self.library = library; true }
            Err(e) => { log::warn!("smart playlist library: {e:#}"); self.library = Library::default(); false }
        };
        self.playlists = if self.tracks_ready { self.library.smart.clone() } else { db.list_smart_playlists().unwrap_or_default() };
        self.reload_rotating_mirrors(db);
        self.matches.refresh(&self.library, now);
        self.rebuild_cards();
        self.dirty = false;
    }

    fn reload_rotating_mirrors(&mut self, db: &crate::library_db::LibraryDb) {
        self.rotating_mirrors = self.mirror_view.scope.as_ref().and_then(|scope| {
            db.rotating_mirrors_enabled(scope).inspect_err(|e| log::warn!("loading rotating mirror preferences: {e:#}")).ok()
        }).unwrap_or_default();
    }
}

fn card_series(card: &Card) -> Option<&str> {
    match &card.target {
        Target::Playlist(id) => series::series_of(id),
        _ => None,
    }
}

pub(super) fn mosaic<'a>(urls: impl IntoIterator<Item = &'a str>) -> CoverKind {
    let mut seen = HashSet::new();
    let arts = urls.into_iter().filter(|url| !url.is_empty())
        .filter(|url| seen.insert(crate::model::sized(url, 544))).take(4)
        .map(str::to_owned).collect();
    CoverKind::Mosaic(arts)
}

/// A smart playlist's card, for the sidebar and Library.
fn card(p: &SmartPlaylist, songs: &[TrackRecord]) -> Card {
    Card {
        title: p.name.clone(),
        subtitle: crate::tr!("smart-card-subtitle", count = songs.len()),
        thumbs: Vec::new(),
        cover_kind: mosaic(songs.iter().filter_map(|t| t.art_url.as_deref())),
        target: Target::Playlist(p.id.clone()),
        round: false,
        links: Vec::new(),
        album: None,
    }
}

/// Every frame: the library looked at again now and then (or when it changed), series
/// given their new windows once a day and after a sync, copies brought in step, and the
/// Describe box's answer taken.
pub fn logic(app: &mut App, ctx: &egui::Context, _now: f64) {
    let now = now_unix();
    let boundary = TimeBoundary::at(now);
    let s = &mut app.smart_ui;
    let epoch = app.backend.api().epoch();
    let changed_account = s.mirror_epoch != Some(epoch);
    if changed_account {
        s.mirror_epoch = Some(epoch);
        s.mirroring = false;
        s.mirror_view.scope = None;
        s.mirror_view.bound.clear();
        s.mirror_view.duplicates.clear();
        s.mirror_view.more = false;
    }
    let account_scope = app.backend.playlist_cache_scope();
    let scope_changed = s.account_scope != account_scope;
    s.account_scope = account_scope;
    let due = scope_changed || changed_account || s.dirty || s.matches.boundary != Some(boundary);
    if due {
        s.reload(&app.library_db, now);
        if s.series_day != boundary.day && s.tracks_ready {
            match app.library_db.update_series(now, None) {
                Ok((changed, _)) => {
                    s.series_day = boundary.day;
                    if !changed.is_empty() {
                        log::info!("series: {} playlists added or changed", changed.len());
                        s.reload(&app.library_db, now);
                    }
                }
                Err(e) => log::warn!("series: {e:#}"),
            }
        }
    }
    if (due || changed_account || s.mirror_view.more) && !s.mirroring && app.backend.is_logged_in() {
        s.mirroring = true;
        s.mirror_view.more = false;
        app.backend.request(Req::SyncSmartMirrors { db: app.library_db.clone(), epoch });
    }
    ctx.request_repaint_after(std::time::Duration::from_secs((RELOAD_EVERY - now.rem_euclid(RELOAD_EVERY)) as u64));
    let finished = app.smart_ui.describe.running.as_ref().and_then(|r| r.lock().unwrap().take());
    if let Some(result) = finished {
        app.smart_ui.describe.running = None;
        described(app, result);
    } else if app.smart_ui.describe.running.is_some() {
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
    }
}

pub fn mirrored(app: &mut App, epoch: u64, view: Option<crate::smart_mirror::View>) {
    if app.smart_ui.mirror_epoch == Some(epoch) && app.backend.api().epoch() == epoch {
        app.smart_ui.mirroring = false;
        if let Some(view) = view {
            let scope_changed = app.smart_ui.mirror_view.scope != view.scope;
            app.smart_ui.mirror_view = view;
            if scope_changed {
                app.smart_ui.reload_rotating_mirrors(&app.library_db);
                app.smart_ui.mark_dirty();
            }
        }
    }
}

/// A new smart playlist, opened with its rules to edit: liked (or loved) songs, newest first.
pub fn create(app: &mut App, name: &str) {
    let ts = now_unix();
    let sp = SmartPlaylist {
        id: format!("sp-{}", uuid::Uuid::new_v4()),
        name: if name.trim().is_empty() { crate::tr!("smart-default-name").to_owned() } else { name.trim().to_owned() },
        match_all: true,
        rules: vec![Node::Rule(RuleField::LikeLevel.default_rule())],
        sort_by: SortBy::LikedDate,
        sort_desc: true,
        limit: None,
        output: Default::default(),
        ytm_mirror_playlist_id: None,
        created_at: ts,
        updated_at: ts,
    };
    app.smart_ui.editing = Some(Editing { playlist: sp.clone(), series: None, new: true, was_series: None });
    app.smart_ui.describe = Describe::default();
    app.go(Page::Smart(sp.id));
}

/// Take a smart playlist away, with its copy; a series' window takes its whole series.
fn delete(app: &mut App, id: &str) {
    let result = match series::series_of(id) {
        Some(series) => app.library_db.delete_smart_series(series),
        None => app.library_db.delete_smart_playlist(id),
    };
    if let Err(e) = result {
        log::warn!("delete smart playlist {id}: {e:#}");
        return;
    }
    app.smart_ui.editing = None;
    app.smart_ui.reload(&app.library_db, now_unix());
    app.smart_ui.mark_dirty();
    app.go(Page::Library(super::LibTab::Playlists));
}

/// Start editing playlist `id`'s rules: a series' window edits its series.
fn edit(app: &mut App, sp: &SmartPlaylist) {
    let series = series::series_of(&sp.id).and_then(|sid| app.smart_ui.series_named(sid)).cloned();
    let playlist = match &series {
        Some(s) => SmartPlaylist { name: s.name.clone(), match_all: s.match_all, rules: s.rules.clone(), sort_by: s.sort_by, sort_desc: s.sort_desc, limit: s.limit, output: s.output.clone(), ..sp.clone() },
        None => sp.clone(),
    };
    app.smart_ui.editing = Some(Editing { was_series: series.as_ref().map(|s| s.id.clone()), playlist, series, new: false });
    app.smart_ui.describe = Describe::default();
}

/// A smart playlist's page: its songs, like any playlist's, and its rules to edit.
pub fn page(app: &mut App, ui: &mut Ui, id: &str, now: f64) {
    let editing_this = app.smart_ui.editing.as_ref().is_some_and(|e| e.playlist.id == id);
    if !editing_this && app.smart_ui.editing.is_some() {
        // Left for another page: what wasn't saved goes.
        app.smart_ui.editing = None;
    }
    let shown = match app.smart_ui.editing.as_ref() {
        Some(e) => Some(e.playlist.clone()),
        None => app.smart_ui.playlists.iter().find(|p| p.id == id).cloned(),
    };
    let Some(sp) = shown else {
        ui.add_space(20.0);
        ui.label(RichText::new(crate::tr!("smart-gone")).color(theme::text_dim()));
        return;
    };
    let editing = app.smart_ui.editing.is_some();
    let s = &mut app.smart_ui;
    let matched = match s.editing.as_ref() {
        Some(draft) => s.matches.draft(draft, &s.library, now_unix()),
        None => s.matched(id),
    };
    let cover = mosaic(matched.iter().filter_map(|t| t.art_url.as_deref()));
    let tracks: Vec<Track> = matched.iter().map(TrackRecord::to_track).collect();
    let in_series = series::series_of(id).and_then(|sid| app.smart_ui.series_named(sid)).map(|s| s.name.clone());

    // ---- Header: the cover, its name and what it is, and its buttons.
    ui.horizontal(|ui| {
        let (img, _) = ui.allocate_exact_size(vec2(160.0, 160.0), egui::Sense::hover());
        widgets::paint_cover_kind(ui, img, &cover, &[], theme::card_radius(), 1.0);
        ui.add_space(22.0);
        ui.vertical(|ui| {
            ui.add_space(26.0);
            ui.label(RichText::new(crate::tr!("smart-kind").to_uppercase()).font(theme::semibold(12.0)).color(theme::text_dim()));
            ui.label(RichText::new(&sp.name).font(theme::bold(34.0)).color(theme::text()));
            let mut about = vec![crate::tr!("smart-matched-count", count = tracks.len())];
            if let Some(s) = &in_series {
                about.push(crate::tr!("smart-in-series", name = s.as_str()));
            }
            // Not saved yet: nothing's copied.
            if app.smart_ui.playlists.iter().any(|p| p.id == sp.id) {
                let mirroring = !sp.rotates_daily() || app.smart_ui.rotating_mirrors.contains(&sp.id);
                about.push(if mirroring && app.smart_ui.mirror_view.bound.contains_key(&sp.id) {
                    crate::tr!("smart-copied").to_owned()
                } else if mirroring && app.logged_in {
                    crate::tr!("smart-copying").to_owned()
                } else {
                    crate::tr!("smart-local").to_owned()
                });
            }
            ui.label(RichText::new(about.join(" • ")).font(theme::regular(13.5)).color(theme::text_faint()));
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
                if pill(ui, crate::tr!("ui-play"), Some(icon::PLAY), true).clicked() && !tracks.is_empty() {
                    app.queue_source = None;
                    app.play_list(tracks.clone(), 0);
                }
                if pill(ui, crate::tr!("ui-shuffle"), Some(icon::SHUFFLE), false).clicked() && !tracks.is_empty() {
                    app.actions.push(super::Action::Shuffle(tracks.clone()));
                }
                if !editing && pill(ui, crate::tr!("smart-edit-rules"), Some(icon::SPARKLES), false).clicked() {
                    edit(app, &sp);
                }
                if !editing {
                    let more = widgets::more_pill(ui, crate::tr!("ui-more-options"));
                    let mut delete_it = false;
                    widgets::menu_popup(&more).show(|ui| {
                        widgets::menu_body(ui, 190.0);
                        let label = if in_series.is_some() { crate::tr!("smart-delete-series") } else { crate::tr!("ui-delete") };
                        if widgets::menu_action(ui, Some(icon::TRASH_2), label) {
                            delete_it = true;
                        }
                    });
                    if delete_it {
                        delete(app, &sp.id);
                    }
                }
            });
        });
    });
    ui.add_space(22.0);

    if let Some(copies) = app.smart_ui.mirror_view.duplicates.get(id)
        && !copies.is_empty() && app.smart_ui.mirror_epoch == Some(app.backend.api().epoch())
    {
        ui.horizontal(|ui| {
            ui.label(RichText::new(crate::tr!("smart-extra-copies", count = copies.len())).color(theme::text_dim()));
            if pill(ui, crate::tr!("ui-delete"), None, false).clicked() {
                app.dialog = Some(super::Dialog::ConfirmDeleteMirrorDuplicates {
                    epoch: app.backend.api().epoch(), smart: id.to_owned(), copies: copies.clone(),
                });
            }
        });
    }

    if !editing && sp.rotates_daily() {
        rotating_mirror_setting(app, ui, id);
        ui.add_space(18.0);
    }
    if editing {
        editor(app, ui);
        ui.add_space(18.0);
    }
    if tracks.is_empty() {
        ui.label(RichText::new(crate::tr!("smart-no-matches")).font(theme::regular(13.5)).color(theme::text_dim()));
    } else {
        super::pages::song_list(app, ui, &tracks, now);
    }
}

fn rotating_mirror_setting(app: &mut App, ui: &mut Ui, id: &str) {
    let title = crate::tr!("smart-rotating-mirror");
    let scope = app.smart_ui.mirror_view.scope.clone().filter(|_| app.smart_ui.mirror_epoch == Some(app.backend.api().epoch()));
    let mut on = app.smart_ui.rotating_mirrors.contains(id);
    let mut changed = false;
    settings_card(ui, |ui| {
        setting_row(ui, title, Some(crate::tr!("smart-rotating-mirror-desc")), |ui| {
            ui.add_enabled_ui(scope.is_some(), |ui| { changed = toggle(ui, &mut on, title).changed(); });
        });
    });
    if changed && let Some(scope) = scope {
        match app.library_db.set_rotating_mirror(&scope, id, on) {
            Ok(()) => {
                if on { app.smart_ui.rotating_mirrors.insert(id.to_owned()); }
                else { app.smart_ui.rotating_mirrors.remove(id); }
                app.smart_ui.mark_dirty();
            }
            Err(e) => {
                log::warn!("saving rotating mirror setting: {e:#}");
                app.toast(crate::tr!("smart-rotating-mirror-error"));
            }
        }
    }
}

/// Why Describe can't be used here, in words; none when it can.
fn unavailable() -> Option<&'static str> {
    use crate::ai::Unavailable;
    match crate::ai::availability() {
        Ok(()) => None,
        Err(Unavailable::Platform) => Some(crate::tr!("smart-ai-platform")),
        Err(Unavailable::Device) => Some(crate::tr!("smart-ai-device")),
        Err(Unavailable::NotEnabled) => Some(crate::tr!("smart-ai-off")),
        Err(Unavailable::NotReady) => Some(crate::tr!("smart-ai-downloading")),
        Err(Unavailable::Other) => Some(crate::tr!("smart-ai-other")),
    }
}

/// Ask the model for the description's recipe, on a thread of its own.
fn start_describe(app: &mut App) {
    let prompt = app.smart_ui.describe.text.trim().to_owned();
    if prompt.is_empty() || app.smart_ui.describe.running.is_some() {
        return;
    }
    let slot = Arc::new(Mutex::new(None));
    app.smart_ui.describe.running = Some(slot.clone());
    app.smart_ui.describe.note = None;
    let library = app.smart_ui.library.clone();
    std::thread::Builder::new()
        .name("describe".into())
        .spawn(move || {
            let result = crate::ai::describe(&prompt, library, now_unix()).map(|d| {
                log::info!("describe: {} questions asked", d.asked.len());
                d.recipe
            });
            *slot.lock().unwrap() = Some(result);
        })
        .ok();
}

/// The model's recipe, put in the editor in place of its rules (and window).
fn described(app: &mut App, result: Result<Recipe, String>) {
    let Some(e) = app.smart_ui.editing.as_mut() else { return };
    let recipe = match result {
        Ok(r) => r,
        Err(why) => {
            log::warn!("describe: {why}");
            app.smart_ui.describe.note = Some(crate::tr!("smart-ai-failed").to_owned());
            return;
        }
    };
    let keep_name = !e.playlist.name.trim().is_empty() && e.playlist.name != crate::tr!("smart-default-name");
    let series_id = e.series.as_ref().map(|s| s.id.clone()).unwrap_or_else(|| format!("ss-{}", uuid::Uuid::new_v4()));
    let id = if recipe.series.is_some() { series_id } else { e.playlist.id.clone() };
    match recipe.build(&id, now_unix()) {
        Ok(Built::Playlist(p)) => {
            let name = if keep_name { e.playlist.name.clone() } else { p.name.clone() };
            e.playlist = SmartPlaylist { id: e.playlist.id.clone(), name, created_at: e.playlist.created_at, ytm_mirror_playlist_id: e.playlist.ytm_mirror_playlist_id.clone(), ..p };
            e.series = None;
        }
        Ok(Built::Series(s)) => {
            // The name given it stays; the model's is for one that has none of its own yet.
            let s = SmartSeries { name: if keep_name { e.playlist.name.clone() } else { s.name.clone() }, ..s };
            e.playlist.name = s.name.clone();
            e.playlist.match_all = s.match_all;
            e.playlist.rules = s.rules.clone();
            e.playlist.sort_by = s.sort_by;
            e.playlist.sort_desc = s.sort_desc;
            e.playlist.limit = s.limit;
            e.playlist.output = s.output.clone();
            e.series = Some(s);
        }
        Err(why) => {
            log::warn!("describe: unusable recipe: {why}");
            app.smart_ui.describe.note = Some(crate::tr!("smart-ai-failed").to_owned());
        }
    }
}

/// The rule editor: Describe it in words, or set its rules, order and window by hand.
fn editor(app: &mut App, ui: &mut Ui) {
    let mut save = false;
    let mut cancel = false;
    let mut describe = false;
    let why_not = unavailable();
    let running = app.smart_ui.describe.running.is_some();
    let tracks_for_preview = &app.smart_ui.library.tracks;
    let tracks_ready = app.smart_ui.tracks_ready;
    let mut valid = true;
    let Some(e) = app.smart_ui.editing.as_mut() else { return };
    let choices = Choices::new(&app.smart_ui.library, &app.smart_ui.series, e);
    let describe_state = &mut app.smart_ui.describe;
    settings_card(ui, |ui| {
        ui.add_space(12.0);
        // ---- Describe it
        ui.horizontal(|ui| {
            widgets::icon_at(ui, ui.cursor().min + vec2(9.0, 10.0), icon::SPARKLES, 16.0, theme::text());
            ui.add_space(24.0);
            ui.label(RichText::new(crate::tr!("smart-describe")).font(theme::semibold(15.0)).color(theme::text()));
        });
        ui.add_space(6.0);
        match why_not {
            Some(why) => {
                ui.label(RichText::new(why).font(theme::regular(13.0)).color(theme::text_dim()));
            }
            None => {
                ui.horizontal(|ui| {
                    let field = ui.add_enabled(
                        !running,
                        egui::TextEdit::singleline(&mut describe_state.text).desired_width((ui.available_width() - 150.0).max(160.0)).hint_text(crate::tr!("smart-describe-hint")),
                    );
                    let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if running {
                        widgets::loader(ui);
                        ui.label(RichText::new(crate::tr!("smart-describing")).font(theme::regular(13.0)).color(theme::text_dim()));
                    } else if pill(ui, crate::tr!("smart-describe-go"), Some(icon::SPARKLES), true).clicked() || enter {
                        describe = true;
                    }
                });
                if let Some(note) = &describe_state.note {
                    ui.add_space(4.0);
                    ui.label(RichText::new(note).font(theme::regular(12.5)).color(theme::text_dim()));
                }
            }
        }
        ui.add_space(12.0);
        super::pages::divider(ui);
        ui.add_space(12.0);

        // ---- Name, and all or any of the rules
        ui.horizontal(|ui| {
            ui.label(RichText::new(crate::tr!("smart-name-label")).font(theme::semibold(13.5)).color(theme::text()));
            ui.add(egui::TextEdit::singleline(&mut e.playlist.name).desired_width(260.0));
            ui.add_space(12.0);
            if widgets::chip(ui, crate::tr!("smart-match-all"), e.playlist.match_all).clicked() {
                e.playlist.match_all = true;
            }
            if widgets::chip(ui, crate::tr!("smart-match-any"), !e.playlist.match_all).clicked() {
                e.playlist.match_all = false;
            }
        });
        ui.add_space(10.0);
        nodes(ui, &mut e.playlist.rules, &choices, true);
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            add_buttons(ui, &mut e.playlist.rules);
            ui.add_space(12.0);
            ui.label(RichText::new(crate::tr!("smart-sort-by")).font(theme::regular(13.0)).color(theme::text_dim()));
            egui::ComboBox::from_id_salt("sp-sort").selected_text(sort_label(e.playlist.sort_by)).show_ui(ui, |ui| {
                for &s in SortBy::ALL {
                    ui.selectable_value(&mut e.playlist.sort_by, s, sort_label(s));
                }
            });
            if e.playlist.sort_by != SortBy::Shuffle && widgets::chip(ui, if e.playlist.sort_desc { "↓" } else { "↑" }, true).clicked() {
                e.playlist.sort_desc = !e.playlist.sort_desc;
            }
        });
        ui.add_space(10.0);
        output(ui, &mut e.playlist);
        ui.add_space(12.0);
        super::pages::divider(ui);
        ui.add_space(8.0);

        // ---- One playlist per period
        let mut on = e.series.is_some();
        setting_row(ui, crate::tr!("smart-series"), Some(crate::tr!("smart-series-desc")), |ui| {
            if toggle(ui, &mut on, crate::tr!("smart-series")).changed() {
                e.series = on.then(|| new_series(&e.playlist));
            }
        });
        if let Some(s) = e.series.as_mut() {
            series_fields(ui, s);
            ui.add_space(6.0);
            let preview = match s.expand(tracks_for_preview, now_unix()) {
                Err(err) => { valid = false; expansion_error(err) }
                Ok(_) if !tracks_ready => { valid = false; crate::tr!("smart-series-read-error").to_owned() }
                Ok(playlists) => {
                    let shown: Vec<&str> = playlists.iter().take(6).map(|p| p.name.as_str()).collect();
                    let more = if playlists.len() > shown.len() { ", …" } else { "" };
                    crate::tr!("smart-series-makes", count = playlists.len(), names = format!("{}{more}", shown.join(", ")))
                }
            };
            ui.label(RichText::new(preview).font(theme::regular(13.0)).color(theme::text_dim()));
        }
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled_ui(valid, |ui| pill(ui, crate::tr!("smart-save"), None, true)).inner.clicked() {
                    save = true;
                }
                ui.add_space(6.0);
                if pill(ui, crate::tr!("ui-cancel"), None, false).clicked() {
                    cancel = true;
                }
            });
        });
        ui.add_space(10.0);
    });
    if describe {
        start_describe(app);
    }
    if save {
        save_editing(app);
    } else if cancel {
        let new = app.smart_ui.editing.take().is_some_and(|e| e.new);
        if new {
            app.go(Page::Library(super::LibTab::Playlists));
        }
    }
}

fn expansion_error(err: series::ExpansionError) -> String {
    match err {
        series::ExpansionError::InvalidAnchor => crate::tr!("smart-series-invalid-anchor").to_owned(),
        series::ExpansionError::OutOfRange => crate::tr!("smart-series-out-of-range").to_owned(),
        series::ExpansionError::TooMany(n) => crate::tr!("smart-series-too-many", count = n, max = series::MAX_WINDOWS.to_string()),
    }
}

/// A series' window, from what the playlist is: liked songs a month at a time from this
/// month's first, each named by its month.
fn new_series(p: &SmartPlaylist) -> SmartSeries {
    let now = now_unix();
    SmartSeries {
        id: format!("ss-{}", uuid::Uuid::new_v4()),
        name: p.name.clone(),
        field: RuleField::LikedDate,
        length: 1,
        unit: WindowUnit::Months,
        anchor: series::local_date(now).map(|d| d.format("%Y-%m-01").to_string()).unwrap_or_else(|| format_date(now)),
        labels: Vec::new(),
        name_template: "{month} {year}".to_owned(),
        year_rule: YearRule::Midpoint,
        match_all: p.match_all,
        rules: p.rules.clone(),
        sort_by: p.sort_by,
        sort_desc: p.sort_desc,
        limit: p.limit,
        output: p.output.clone(),
        created_at: now,
        updated_at: now,
    }
}

/// A series' window: the date it goes by, how long, where windows start, their names.
fn series_fields(ui: &mut Ui, s: &mut SmartSeries) {
    let label = |ui: &mut Ui, text: &str| {
        ui.label(RichText::new(text).font(theme::regular(13.0)).color(theme::text_dim()));
    };
    ui.horizontal_wrapped(|ui| {
        label(ui, crate::tr!("smart-series-by"));
        egui::ComboBox::from_id_salt("series-field").selected_text(field_label(s.field)).show_ui(ui, |ui| {
            for &f in RuleField::DATES {
                ui.selectable_value(&mut s.field, f, field_label(f));
            }
        });
        ui.add_space(8.0);
        label(ui, crate::tr!("smart-series-every"));
        ui.add(egui::DragValue::new(&mut s.length).range(1..=1000));
        egui::ComboBox::from_id_salt("series-unit").selected_text(unit_label(s.unit)).show_ui(ui, |ui| {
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
        let mut labels = s.labels.join(", ");
        if ui.add(egui::TextEdit::singleline(&mut labels).desired_width(250.0).hint_text(crate::tr!("smart-series-labels-hint"))).changed() {
            s.labels = labels.split(',').map(|l| l.trim().to_owned()).filter(|l| !l.is_empty()).collect();
        }
        ui.add_space(8.0);
        label(ui, crate::tr!("smart-series-names"));
        ui.add(egui::TextEdit::singleline(&mut s.name_template).desired_width(170.0).hint_text("{label} {year}"));
        ui.add_space(8.0);
        label(ui, crate::tr!("smart-series-year"));
        egui::ComboBox::from_id_salt("series-year").selected_text(year_label(s.year_rule)).show_ui(ui, |ui| {
            for r in YearRule::ALL {
                ui.selectable_value(&mut s.year_rule, r, year_label(r));
            }
        });
    });
}

fn field_label(value: RuleField) -> &'static str {
    match value {
        RuleField::LikedDate => crate::tr!("smart-field-liked-date"),
        RuleField::LovedDate => crate::tr!("smart-field-loved-date"),
        RuleField::LikeLevel => crate::tr!("smart-field-like-level"),
        RuleField::PlayCount => crate::tr!("smart-field-play-count"),
        RuleField::RecentPlays => crate::tr!("smart-field-recent-plays"),
        RuleField::SkipCount => crate::tr!("smart-field-skip-count"),
        RuleField::SkipRate => crate::tr!("smart-field-skip-rate"),
        RuleField::LastPlayed => crate::tr!("smart-field-last-played"),
        RuleField::FirstPlayed => crate::tr!("smart-field-first-played"),
        RuleField::Playlist => crate::tr!("smart-field-playlist"),
        RuleField::Source => crate::tr!("smart-field-source"),
        RuleField::AlbumRating => crate::tr!("smart-field-album-rating"),
        RuleField::Title => crate::tr!("smart-field-title"),
        RuleField::Artist => crate::tr!("smart-field-artist"),
        RuleField::Album => crate::tr!("smart-field-album"),
        RuleField::DurationSecs => crate::tr!("smart-field-duration-secs"),
        RuleField::ReleaseYear => crate::tr!("smart-field-release-year"),
        RuleField::Bpm => crate::tr!("smart-field-bpm"),
        RuleField::MusicalKey => crate::tr!("smart-field-musical-key"),
        RuleField::Energy => crate::tr!("smart-field-energy"),
        RuleField::Bass => crate::tr!("smart-field-bass"),
        RuleField::IsUpload => crate::tr!("smart-field-is-upload"),
    }
}

fn op_label(field: RuleField, value: RuleOp) -> &'static str {
    match (field, value) {
        (RuleField::AlbumRating, RuleOp::IsSet) => crate::tr!("smart-op-is-rated"),
        (RuleField::AlbumRating, RuleOp::IsNotSet) => crate::tr!("smart-op-is-not-rated"),
        (RuleField::Source, RuleOp::IsIn) => crate::tr!("smart-op-is-from"),
        (RuleField::Source, RuleOp::IsNotIn) => crate::tr!("smart-op-is-not-from"),
        _ => op_word(value),
    }
}

pub(super) fn op_word(value: RuleOp) -> &'static str {
    match value {
        RuleOp::InLastDays => crate::tr!("smart-op-in-last-days"),
        RuleOp::NotInLastDays => crate::tr!("smart-op-not-in-last-days"),
        RuleOp::InThis => crate::tr!("smart-op-in-this"),
        RuleOp::IsIn => crate::tr!("smart-op-is-in"),
        RuleOp::IsNotIn => crate::tr!("smart-op-is-not-in"),
        RuleOp::Between => crate::tr!("smart-op-between"),
        RuleOp::After => crate::tr!("smart-op-after"),
        RuleOp::Before => crate::tr!("smart-op-before"),
        RuleOp::IsSet => crate::tr!("smart-op-is-set"),
        RuleOp::IsNotSet => crate::tr!("smart-op-is-not-set"),
        RuleOp::GreaterOrEqual => crate::tr!("smart-op-greater-or-equal"),
        RuleOp::LessOrEqual => crate::tr!("smart-op-less-or-equal"),
        RuleOp::Equals => crate::tr!("smart-op-equals"),
        RuleOp::Contains => crate::tr!("smart-op-contains"),
        RuleOp::NotContains => crate::tr!("smart-op-not-contains"),
        RuleOp::HarmonicCompatible => crate::tr!("smart-op-harmonic-compatible"),
        RuleOp::IsTrue => crate::tr!("smart-op-is-true"),
        RuleOp::IsFalse => crate::tr!("smart-op-is-false"),
        RuleOp::IsAnyOf => crate::tr!("smart-op-is-any-of"),
    }
}

fn sort_label(value: SortBy) -> &'static str {
    match value {
        SortBy::LikedDate => crate::tr!("smart-field-liked-date"),
        SortBy::LovedDate => crate::tr!("smart-field-loved-date"),
        SortBy::PlayCount => crate::tr!("smart-field-play-count"),
        SortBy::RecentPlays => crate::tr!("smart-field-recent-plays"),
        SortBy::SkipCount => crate::tr!("smart-field-skip-count"),
        SortBy::SkipRate => crate::tr!("smart-field-skip-rate"),
        SortBy::LastPlayed => crate::tr!("smart-field-last-played"),
        SortBy::FirstPlayed => crate::tr!("smart-field-first-played"),
        SortBy::Title => crate::tr!("smart-field-title"),
        SortBy::Artist => crate::tr!("smart-field-artist"),
        SortBy::Album => crate::tr!("smart-field-album"),
        SortBy::AlbumRating => crate::tr!("smart-field-album-rating"),
        SortBy::Shuffle => crate::tr!("smart-sort-shuffle"),
        SortBy::Bpm => crate::tr!("smart-field-bpm"),
        SortBy::Energy => crate::tr!("smart-field-energy"),
        SortBy::Bass => crate::tr!("smart-field-bass"),
        SortBy::DurationSecs => crate::tr!("smart-sort-duration-secs"),
        SortBy::ReleaseYear => crate::tr!("smart-field-release-year"),
    }
}

pub(super) fn unit_label(u: WindowUnit) -> &'static str {
    match u {
        WindowUnit::Days => crate::tr!("smart-unit-days"),
        WindowUnit::Weeks => crate::tr!("smart-unit-weeks"),
        WindowUnit::Months => crate::tr!("smart-unit-months"),
        WindowUnit::Years => crate::tr!("smart-unit-years"),
    }
}

pub(super) fn year_label(r: YearRule) -> &'static str {
    match r {
        YearRule::Midpoint => crate::tr!("smart-year-midpoint"),
        YearRule::Start => crate::tr!("smart-year-start"),
        YearRule::End => crate::tr!("smart-year-end"),
    }
}

/// What the rule editor offers to pick from: the playlists a rule can name, and the
/// Spotify playlists and stations songs came from.
struct Choices {
    /// Id and name: smart playlists (not the one being edited), then YouTube Music ones.
    playlists: Vec<(String, String)>,
    origins: Vec<(Source, String)>,
}

impl Choices {
    fn new(library: &Library, series: &[SmartSeries], e: &Editing) -> Self {
        let me = e.series.as_ref().map_or(e.playlist.id.as_str(), |s| s.id.as_str());
        let mine = |id: &str| id == me || series::series_of(id) == Some(me);
        let mut playlists: Vec<(String, String)> = library.smart.iter().filter(|p| !mine(&p.id)).map(|p| {
            let name = match series::series_of(&p.id).and_then(|sid| series.iter().find(|s| s.id == sid)) {
                Some(s) if !p.name.contains(&s.name) => format!("{} · {}", s.name, p.name),
                _ => p.name.clone(),
            };
            (p.id.clone(), name)
        }).collect();
        playlists.extend(library.playlists.iter().map(|p| (p.id.clone(), p.title.clone())));
        let mut origins: Vec<(Source, String)> = library.origins.values().flatten().filter(|o| !o.name.is_empty()).map(|o| (o.source, o.name.clone())).collect();
        origins.sort_by_key(|o| (o.1.to_lowercase(), o.0.key()));
        origins.dedup();
        Choices { playlists, origins }
    }
}

/// "+ Add rule" and "+ Add group", for the group `rules` are.
fn add_buttons(ui: &mut Ui, rules: &mut Vec<Node>) {
    if pill(ui, crate::tr!("smart-add-rule"), None, false).clicked() {
        rules.push(Node::Rule(RuleField::LikeLevel.default_rule()));
    }
    if pill(ui, crate::tr!("smart-add-group"), None, false).clicked() {
        rules.push(Node::Group(Group { match_all: false, negate: false, rules: vec![Node::Rule(RuleField::Artist.default_rule())] }));
    }
}

/// A group's rules, one a line, and its groups, each boxed and indented with its own
/// all or any, Not, and buttons. The last rule at the top can't be taken away.
fn nodes(ui: &mut Ui, rules: &mut Vec<Node>, choices: &Choices, top: bool) {
    let mut remove: Option<usize> = None;
    let count = rules.len();
    for (i, node) in rules.iter_mut().enumerate() {
        ui.push_id(i, |ui| {
            let removable = !top || count > 1;
            match node {
                Node::Rule(rule) => {
                    ui.horizontal_wrapped(|ui| {
                        if widgets::chip(ui, crate::tr!("smart-not"), rule.negate).on_hover_text(crate::tr!("smart-not-hint")).clicked() {
                            rule.negate = !rule.negate;
                        }
                        rule_row(ui, rule, choices);
                        if removable && pill(ui, "×", None, false).clicked() {
                            remove = Some(i);
                        }
                    });
                }
                Node::Group(group) => {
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
                            nodes(ui, &mut group.rules, choices, false);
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
fn rule_row(ui: &mut Ui, rule: &mut Rule, choices: &Choices) {
    egui::ComboBox::from_id_salt("sp-field").selected_text(field_label(rule.field)).show_ui(ui, |ui| {
        for &f in RuleField::ALL {
            if ui.selectable_label(rule.field == f, field_label(f)).clicked() && rule.field != f {
                *rule = Rule { negate: rule.negate, ..f.default_rule() };
            }
        }
    });
    if rule.field == RuleField::LikeLevel {
        like_levels(ui, rule);
        return;
    }
    if matches!(rule.field, RuleField::Energy | RuleField::Bass) {
        sound_levels(ui, rule);
        return;
    }
    let ops = rule.field.allowed_ops();
    let before = rule.op;
    egui::ComboBox::from_id_salt("sp-op").selected_text(op_label(rule.field, rule.op)).show_ui(ui, |ui| {
        for &op in ops {
            ui.selectable_value(&mut rule.op, op, op_label(rule.field, op));
        }
    });
    if rule.op != before {
        // A value made for the other operator that this one can't read starts afresh.
        match rule.op {
            RuleOp::InThis if WindowUnit::from_key(&rule.value).is_none() => rule.value = WindowUnit::Months.key().to_owned(),
            RuleOp::InLastDays | RuleOp::NotInLastDays if Span::parse(&rule.value).is_none() => rule.value = "30".to_owned(),
            RuleOp::Between | RuleOp::After | RuleOp::Before if rule.field.is_date() && crate::smart_playlist::parse_date_start(&rule.value).is_none() => {
                rule.value = format_date(now_unix() - 30 * 86_400);
                rule.value2 = format_date(now_unix());
            }
            _ => {}
        }
    }
    let dim = |ui: &mut Ui, text: &str| {
        ui.label(RichText::new(text).font(theme::regular(13.0)).color(theme::text_dim()));
    };
    match (rule.field, rule.op) {
        (RuleField::Playlist, _) => playlist_pick(ui, rule, choices),
        (RuleField::Source, _) => source_pick(ui, rule, choices),
        (RuleField::RecentPlays, _) => {
            ui.add(egui::TextEdit::singleline(&mut rule.value).desired_width(48.0));
            dim(ui, crate::tr!("smart-recent-in-last"));
            span(ui, &mut rule.value2, "sp-recent");
        }
        (_, RuleOp::InLastDays | RuleOp::NotInLastDays) => span(ui, &mut rule.value, "sp-span"),
        (_, RuleOp::InThis) => {
            let unit = WindowUnit::from_key(&rule.value).unwrap_or(WindowUnit::Months);
            egui::ComboBox::from_id_salt("sp-this").selected_text(period_label(unit)).show_ui(ui, |ui| {
                for u in [WindowUnit::Weeks, WindowUnit::Months, WindowUnit::Years] {
                    if ui.selectable_label(unit == u, period_label(u)).clicked() {
                        rule.value = u.key().to_owned();
                    }
                }
            });
        }
        (_, op) => {
            let hint = rule.field.default_rule();
            if op.needs_value() {
                ui.add(egui::TextEdit::singleline(&mut rule.value).desired_width(if rule.field.is_date() { 110.0 } else { 90.0 }).hint_text(hint.value));
            }
            if op.needs_value2() {
                dim(ui, "–");
                ui.add(egui::TextEdit::singleline(&mut rule.value2).desired_width(if rule.field.is_date() { 110.0 } else { 90.0 }).hint_text(hint.value2));
            }
            match rule.field {
                RuleField::SkipRate => dim(ui, "%"),
                RuleField::AlbumRating if op.needs_value() => dim(ui, crate::tr!("smart-stars")),
                _ => {}
            }
        }
    }
}

/// A stretch of time back from now: a count and its unit, written into `value`.
pub(super) fn span(ui: &mut Ui, value: &mut String, salt: &str) {
    let mut s = Span::parse(value).unwrap_or(Span { count: 30, unit: WindowUnit::Days });
    let mut changed = ui.add(egui::DragValue::new(&mut s.count).range(1..=9999)).changed();
    egui::ComboBox::from_id_salt(salt).selected_text(unit_label(s.unit)).show_ui(ui, |ui| {
        for u in WindowUnit::ALL {
            changed |= ui.selectable_value(&mut s.unit, u, unit_label(u)).changed();
        }
    });
    if changed || Span::parse(value).is_none() {
        *value = if s.unit == WindowUnit::Days { s.count.to_string() } else { s.value() };
    }
}

/// A Playlist rule's playlist: any of mine, or one by name.
fn playlist_pick(ui: &mut Ui, rule: &mut Rule, choices: &Choices) {
    let id = rule.value.trim().to_owned();
    let shown = if id == ANY_PLAYLIST {
        crate::tr!("smart-any-playlist").to_owned()
    } else {
        choices.playlists.iter().find(|(p, _)| *p == id).map(|(_, name)| name.clone()).unwrap_or_else(|| if rule.value2.is_empty() { id.clone() } else { rule.value2.clone() })
    };
    egui::ComboBox::from_id_salt("sp-playlist").selected_text(shown).width(220.0).show_ui(ui, |ui| {
        if ui.selectable_label(id == ANY_PLAYLIST, crate::tr!("smart-any-playlist")).clicked() {
            rule.value = ANY_PLAYLIST.to_owned();
            rule.value2.clear();
        }
        for (pid, name) in &choices.playlists {
            if ui.selectable_label(id == *pid, name).clicked() {
                rule.value = pid.clone();
                rule.value2 = name.clone();
            }
        }
    })
    .response
    .on_hover_text(crate::tr!("smart-playlist-hint"));
}

/// A Source rule's source, and which Spotify playlist or station (any, when none).
fn source_pick(ui: &mut Ui, rule: &mut Rule, choices: &Choices) {
    let source = Source::from_key(&rule.value).unwrap_or(Source::Spotify);
    egui::ComboBox::from_id_salt("sp-source").selected_text(source_label(source)).show_ui(ui, |ui| {
        for s in Source::ALL {
            if ui.selectable_label(source == s, source_label(s)).clicked() && source != s {
                rule.value = s.key().to_owned();
                rule.value2.clear();
            }
        }
    });
    let names: Vec<&str> = choices.origins.iter().filter(|(s, _)| *s == source).map(|(_, n)| n.as_str()).collect();
    if source == Source::Upload || (names.is_empty() && rule.value2.is_empty()) {
        return;
    }
    let shown = if rule.value2.is_empty() { crate::tr!("smart-origin-any") } else { rule.value2.as_str() };
    egui::ComboBox::from_id_salt("sp-origin").selected_text(shown).width(200.0).show_ui(ui, |ui| {
        if ui.selectable_label(rule.value2.is_empty(), crate::tr!("smart-origin-any")).clicked() {
            rule.value2.clear();
        }
        for name in names {
            if ui.selectable_label(rule.value2 == name, name).clicked() {
                rule.value2 = name.to_owned();
            }
        }
    });
}

/// What's done with the matching songs: caps by count, length and artist, DJ Mix order,
/// and whether the list changes as the library does or once a day.
fn output(ui: &mut Ui, p: &mut SmartPlaylist) {
    let dim = |ui: &mut Ui, text: &str| {
        ui.label(RichText::new(text).font(theme::regular(13.0)).color(theme::text_dim()));
    };
    fn cap<T: egui::emath::Numeric>(ui: &mut Ui, value: &mut Option<T>, on_value: T, label: &str, max: T) {
        let mut on = value.is_some();
        if widgets::chip(ui, label, on).clicked() {
            on = !on;
            *value = on.then_some(on_value);
        }
        if let Some(v) = value {
            ui.add(egui::DragValue::new(v).range(T::from_f64(1.0)..=max));
        }
    }
    ui.horizontal_wrapped(|ui| {
        dim(ui, crate::tr!("smart-limit"));
        cap(ui, &mut p.limit, 25usize, crate::tr!("smart-limit-songs"), 10_000);
        cap(ui, &mut p.output.max_minutes, 60u32, crate::tr!("smart-limit-minutes"), 100_000);
        cap(ui, &mut p.output.per_artist, 2usize, crate::tr!("smart-per-artist"), 1000);
        ui.add_space(12.0);
        if widgets::chip(ui, crate::tr!("smart-dj-order"), p.output.dj_order).clicked() {
            p.output.dj_order = !p.output.dj_order;
        }
        ui.add_space(12.0);
        for (refresh, label) in [(Refresh::Live, crate::tr!("smart-refresh-live")), (Refresh::Daily, crate::tr!("smart-refresh-daily"))] {
            if widgets::chip(ui, label, p.output.refresh == refresh).clicked() {
                p.output.refresh = refresh;
            }
        }
    });
}

fn source_label(s: Source) -> &'static str {
    match s {
        Source::Spotify => crate::tr!("smart-source-spotify"),
        Source::Upload => crate::tr!("smart-source-upload"),
        Source::Radio => crate::tr!("smart-source-radio"),
    }
}

pub(super) fn period_label(u: WindowUnit) -> &'static str {
    match u {
        WindowUnit::Days => crate::tr!("smart-period-day"),
        WindowUnit::Weeks => crate::tr!("smart-period-week"),
        WindowUnit::Months => crate::tr!("smart-period-month"),
        WindowUnit::Years => crate::tr!("smart-period-year"),
    }
}

/// Like Level's value: "Liked or loved" (the usual one) first, then each level on its own,
/// any of which can be picked together.
fn like_levels(ui: &mut Ui, rule: &mut Rule) {
    rule.op = RuleOp::IsAnyOf;
    let mut set = LikeLevel::set(&rule.value);
    let both = set.len() == 2 && set.contains(&LikeLevel::Liked) && set.contains(&LikeLevel::Loved);
    if widgets::chip(ui, crate::tr!("smart-level-liked-or-loved"), both).clicked() {
        set = vec![LikeLevel::Liked, LikeLevel::Loved];
    }
    ui.label(RichText::new(crate::tr!("smart-level-or")).font(theme::regular(12.5)).color(theme::text_faint()));
    for level in LikeLevel::ALL {
        let label = match level {
            LikeLevel::NotLiked => crate::tr!("smart-level-not-liked"),
            LikeLevel::Liked => crate::tr!("smart-level-liked"),
            LikeLevel::Loved => crate::tr!("smart-level-loved"),
        };
        let on = set.contains(&level) && !both;
        if widgets::chip(ui, label, on).clicked() {
            if both {
                set = vec![level];
            } else if on {
                set.retain(|l| *l != level);
            } else {
                set.push(level);
            }
        }
    }
    if set.is_empty() {
        set = vec![LikeLevel::Liked, LikeLevel::Loved];
    }
    rule.value = LikeLevel::value(&set);
}

/// An Energy or Bass rule's levels: any of low, medium and high, at least one.
fn sound_levels(ui: &mut Ui, rule: &mut Rule) {
    rule.op = RuleOp::IsAnyOf;
    let mut set = SoundLevel::set(&rule.value);
    for level in SoundLevel::ALL {
        let label = match (rule.field, level) {
            (RuleField::Bass, SoundLevel::Low) => crate::tr!("smart-bass-low"),
            (RuleField::Bass, SoundLevel::Medium) => crate::tr!("smart-bass-medium"),
            (RuleField::Bass, SoundLevel::High) => crate::tr!("smart-bass-high"),
            (_, SoundLevel::Low) => crate::tr!("smart-sound-low"),
            (_, SoundLevel::Medium) => crate::tr!("smart-sound-medium"),
            (_, SoundLevel::High) => crate::tr!("smart-sound-high"),
        };
        let on = set.contains(&level);
        if widgets::chip(ui, label, on).on_hover_text(crate::tr!("smart-sound-hint")).clicked() {
            if !on {
                set.push(level);
            } else if set.len() > 1 {
                set.retain(|l| *l != level);
            }
        }
    }
    if set.is_empty() {
        set = vec![SoundLevel::High];
    }
    rule.value = SoundLevel::value(&set);
}

/// Save what's being edited: a playlist, or a series (made again, its windows added or
/// gone), and the playlist it was before when it's become a series or the other way.
fn save_editing(app: &mut App) {
    let Some(e) = app.smart_ui.editing.clone() else { return };
    let now = now_unix();
    let db = app.library_db.clone();
    let mut p = e.playlist;
    p.updated_at = now;
    // A playlist can't be made of songs from itself, however far round.
    let key = e.series.as_ref().map_or(p.id.as_str(), |s| s.id.as_str());
    if let Some(cycle) = dependency_cycle(key, &p.rules, &app.smart_ui.playlists) {
        let names: Vec<&str> = cycle.iter().map(|id| if id == key { p.name.as_str() } else { app.smart_ui.series_name(id).or_else(|| app.smart_ui.playlists.iter().find(|q| &q.id == id).map(|q| q.name.as_str())).unwrap_or(id) }).collect();
        app.toast(crate::tr!("smart-cycle", path = names.join(" → ")));
        return;
    }
    let open = match e.series {
        Some(mut s) => {
            s.name = p.name.clone();
            s.match_all = p.match_all;
            s.rules = p.rules.clone();
            s.sort_by = p.sort_by;
            s.sort_desc = p.sort_desc;
            s.limit = p.limit;
            s.output = p.output.clone();
            s.updated_at = now;
            let replaces = (!e.new && series::series_of(&p.id).is_none()).then_some(p.id.as_str());
            match db.save_smart_series(&s, now, replaces) {
                Ok(first) => first,
                Err(err) => {
                    log::warn!("series {}: {err:#}", s.id);
                    let msg = err.downcast_ref::<series::ExpansionError>().map(|e| expansion_error(*e))
                        .unwrap_or_else(|| crate::tr!("smart-series-save-error").to_owned());
                    app.toast(msg);
                    app.smart_ui.mark_dirty();
                    return;
                }
            }
        }
        None => {
            // A series made one playlist: its windows go, and this stands for them.
            if e.was_series.is_some() {
                p.id = format!("sp-{}", uuid::Uuid::new_v4());
                p.ytm_mirror_playlist_id = None;
                p.created_at = now;
            }
            if let Err(err) = db.save_smart_playlist(&p, e.was_series.as_deref()) {
                log::warn!("smart playlist {}: {err:#}", p.id);
                app.toast(crate::tr!("smart-save-error"));
                return;
            }
            p.id
        }
    };
    app.smart_ui.editing = None;
    app.smart_ui.reload(&db, now);
    app.smart_ui.mark_dirty();
    if app.page != Page::Smart(open.clone()) {
        app.go(Page::Smart(open));
    }
}

/// Settings › Advanced: dates from Google Takeout, and the library to and from the iPhone app.
pub fn settings(app: &mut App, ui: &mut Ui) {
    settings_section(ui, crate::tr!("smart-takeout-title"), None, None, |ui| {
        setting_row(ui, crate::tr!("smart-takeout-likes"), Some(crate::tr!("smart-takeout-likes-desc")), |ui| {
            if pill(ui, crate::tr!("smart-import-csv"), Some(icon::FOLDER_OPEN), false).clicked()
                && let Some(path) = rfd::FileDialog::new().add_filter("CSV", &["csv"]).pick_file()
            {
                match app.library_db.import_takeout_liked_csv(&path) {
                    Ok(stats) => {
                        app.smart_ui.mark_dirty();
                        app.toast(crate::tr!("smart-takeout-likes-done", count = stats.likes_imported));
                    }
                    Err(e) => app.toast(format!("{e:#}")),
                }
            }
        });
        setting_row(ui, crate::tr!("smart-takeout-history"), Some(crate::tr!("smart-takeout-history-desc")), |ui| {
            if pill(ui, crate::tr!("smart-import-json"), Some(icon::FOLDER_OPEN), false).clicked()
                && let Some(path) = rfd::FileDialog::new().add_filter("JSON", &["json"]).pick_file()
            {
                match app.library_db.import_takeout_watch_history_json(&path) {
                    Ok(stats) => {
                        app.smart_ui.mark_dirty();
                        app.toast(crate::tr!("smart-takeout-history-done", count = stats.plays_imported));
                    }
                    Err(e) => app.toast(format!("{e:#}")),
                }
            }
        });
        setting_row(ui, crate::tr!("smart-ios-sync"), Some(crate::tr!("smart-ios-sync-desc")), |ui| {
            ui.horizontal(|ui| {
                if pill(ui, crate::tr!("smart-sync-export"), Some(icon::UPLOAD), false).clicked()
                    && let Some(path) = rfd::FileDialog::new().set_file_name("ytm-rs-sync.json").add_filter("JSON", &["json"]).save_file()
                {
                    match app.library_db.export_sync_snapshot().and_then(|s| Ok(serde_json::to_string_pretty(&s)?)) {
                        Ok(json) => match std::fs::write(&path, json) {
                            Ok(()) => app.toast(crate::tr!("smart-sync-exported")),
                            Err(e) => app.toast(format!("{e:#}")),
                        },
                        Err(e) => app.toast(format!("{e:#}")),
                    }
                }
                ui.add_space(6.0);
                if pill(ui, crate::tr!("smart-sync-import"), Some(icon::FOLDER_OPEN), false).clicked()
                    && let Some(path) = rfd::FileDialog::new().add_filter("JSON", &["json"]).pick_file()
                {
                    match std::fs::read_to_string(&path)
                        .map_err(anyhow::Error::from)
                        .and_then(|s| Ok(serde_json::from_str::<crate::library_db::SyncSnapshot>(&s)?))
                        .and_then(|snap| app.library_db.merge_sync_snapshot(&snap))
                    {
                        Ok(n) => {
                            app.folders_cache = app.library_db.list_folders().unwrap_or_default();
                            app.loved = super::ratings::Loved::load(&app.library_db);
                            app.album_stars = app.library_db.album_ratings().unwrap_or_default().into_iter().map(|r| (r.browse_id, r.stars)).collect();
                            app.smart_ui.mark_dirty();
                            app.radio.captures_changed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            app.radio.alerts.reload();
                            app.toast(crate::tr!("smart-sync-imported", count = n));
                        }
                        Err(e) => app.toast(format!("{e:#}")),
                    }
                }
            });
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sp(id: &str, mirror: Option<&str>) -> SmartPlaylist {
        SmartPlaylist {
            id: id.into(),
            name: id.into(),
            match_all: true,
            rules: Vec::new(),
            sort_by: SortBy::LikedDate,
            sort_desc: true,
            limit: None,
            output: Default::default(),
            ytm_mirror_playlist_id: mirror.map(Into::into),
            created_at: 0,
            updated_at: 0,
        }
    }

    fn playlist_card(id: &str) -> Card {
        Card { title: id.into(), subtitle: String::new(), thumbs: Vec::new(), cover_kind: Default::default(), target: Target::Playlist(id.into()), round: false, links: Vec::new(), album: None }
    }

    #[test]
    fn smart_playlists_list_after_liked_music_and_stand_for_their_copies() {
        let mut s = SmartPlaylistsState { playlists: vec![sp("sp-a", Some("PLmine")), sp("ss-x@2025-12-01", None), sp("ss-x@2026-03-01", None)], ..Default::default() };
        s.rebuild_cards();
        s.mirror_view.hidden.insert("PLcopy".into());
        let cards = [playlist_card("LM"), playlist_card("PLmine"), playlist_card("PLcopy")];
        let ids: Vec<String> = s.with_smart(&cards).into_iter().map(|c| match c.target { Target::Playlist(id) => id, _ => String::new() }).collect();
        assert_eq!(ids, ["LM", "sp-a", "ss-x@2026-03-01", "ss-x@2025-12-01", "PLmine"]);
    }

    #[test]
    fn mosaic_uses_the_first_four_distinct_arts() {
        let first = "https://lh3.googleusercontent.com/one=w120-h120";
        let duplicate = "https://lh3.googleusercontent.com/one=w226-h226";
        assert_eq!(mosaic(["", first, duplicate, "two", "three", "four", "five"]), mosaic([first, "two", "three", "four"]));
    }

    #[test]
    fn library_collapses_a_series_but_keeps_its_members_in_order() {
        let series = SmartSeries {
            id: "ss-x".into(), name: "Liked by season".into(), field: RuleField::LikedDate,
            length: 3, unit: WindowUnit::Months, anchor: "2025-12-01".into(), labels: Vec::new(),
            name_template: "{start}".into(), year_rule: YearRule::default(), match_all: true, rules: Vec::new(),
            sort_by: SortBy::LikedDate, sort_desc: true, limit: None, output: Default::default(), created_at: 0, updated_at: 0,
        };
        let mut s = SmartPlaylistsState {
            series: vec![series],
            playlists: vec![sp("sp-a", None), sp("ss-x@2025-12-01", None), sp("ss-x@2026-03-01", None)],
            ..Default::default()
        };
        s.rebuild_cards();
        // The cached member cards are newest-first, even if an older one was saved first.
        s.cards[0].cover_kind = mosaic(["loose"]);
        s.cards[1].cover_kind = mosaic(["winter", "shared"]);
        s.cards[2].cover_kind = mosaic(["shared", "fall", "spring", "extra"]);
        let cards = s.library_cards(&[playlist_card("LM"), playlist_card("PLmine")]);
        assert_eq!(cards.iter().map(|c| c.target.clone()).collect::<Vec<_>>(), [
            Target::Playlist("LM".into()), Target::Playlist("sp-a".into()), Target::SmartSeries("ss-x".into()), Target::Playlist("PLmine".into()),
        ]);
        assert_eq!(cards[2].cover_kind, mosaic(["winter", "shared", "fall", "spring"]));
        assert_eq!(s.series_cards("ss-x").map(|c| c.title.as_str()).collect::<Vec<_>>(), ["ss-x@2026-03-01", "ss-x@2025-12-01"]);
    }

    #[test]
    fn draft_matches_are_reused_until_the_definition_library_or_clock_changes() {
        let mut cache = MatchCache::default();
        let mut library = Library::default();
        let mut edit = Editing { playlist: sp("sp-draft", None), series: None, new: true, was_series: None };
        assert!(cache.draft(&edit, &library, 1).is_empty());
        let track: TrackRecord = serde_json::from_value(serde_json::json!({
            "video_id":"A", "title":"Song", "artist":"Band", "is_upload":false,
            "first_seen_at":1, "play_count":0, "skip_count":0, "source":"ytm"
        })).unwrap();
        library.tracks.push(track);
        assert!(cache.draft(&edit, &library, 2).is_empty());
        assert_eq!(cache.draft(&edit, &library, RELOAD_EVERY).len(), 1);
        edit.playlist.limit = Some(0);
        assert!(cache.draft(&edit, &library, RELOAD_EVERY).is_empty());
        edit.playlist.limit = None;
        assert_eq!(cache.draft(&edit, &library, RELOAD_EVERY).len(), 1);
        library.tracks.clear();
        cache.refresh(&library, RELOAD_EVERY);
        assert!(cache.draft(&edit, &library, RELOAD_EVERY).is_empty());
    }

    #[test]
    fn like_levels_default_to_liked_or_loved() {
        assert_eq!(RuleField::LikeLevel.default_rule().value, LikeLevel::LIKED_OR_LOVED);
    }
}
