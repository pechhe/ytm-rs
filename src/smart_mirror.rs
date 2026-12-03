//! Automatic mirror writes require a create receipt for the exact playlist ID.
//! Description markers only identify hidden copies and candidates for confirmed cleanup.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

use anyhow::{Context, Result};
use chrono::NaiveDate;
use tokio::sync::Mutex;
use ytm_core::series::{self, SmartSeries};

use crate::backend::Collection;
use crate::library_db::{LibraryDb, SmartMirror, now_unix};
use crate::smart_playlist::{Evaluator, Library, SmartPlaylist};
use crate::ytm::{mirror::{Inspection, Remote}, playlist_title};
use crate::ytmapi::Api;

const RETRY: i64 = 600;

#[derive(Default)]
pub(crate) struct View {
    pub bound: HashMap<String, String>,
    pub hidden: HashSet<String>,
    pub more: bool,
    pub duplicates: HashMap<String, Vec<ExtraCopy>>,
    pub scope: Option<(String, String)>,
}

#[derive(Clone)]
pub(crate) struct ExtraCopy {
    pub id: String,
    pub title: String,
    pub count: Option<u64>,
}

#[derive(Default)]
struct Discovery {
    completed: Option<Option<NaiveDate>>,
    failures: usize,
    retry_at: i64,
    extras: HashMap<String, ExtraCopy>,
}

pub(crate) trait MirrorRemote {
    async fn playlist_ids(&self) -> Result<Vec<String>>;
    async fn inspect(&self, id: &str) -> Result<Inspection>;
    async fn entries(&self, playlist: Collection, token: Option<String>) -> Result<Vec<(String, Option<String>)>>;
    async fn create(&self, title: &str, marker: &str, check: &WriteCheck<'_>) -> Result<String>;
    async fn edit(&self, id: &str, description: &str, title: Option<&str>, gone: &[(String, String)], new: &[String], check: &WriteCheck<'_>) -> Result<()>;
    async fn delete(&self, id: &str) -> Result<()>;
}

pub(crate) type WriteCheck<'a> = dyn Fn() -> Result<()> + std::marker::Sync + 'a;

#[derive(Default)]
pub(crate) struct Sync {
    epoch: Option<u64>,
    scope: Option<(String, String)>,
    inspected: HashMap<String, (u64, Option<NaiveDate>)>,
    retry_at: HashMap<String, i64>,
    resume: Option<String>,
    discovery: HashMap<(String, String), Discovery>,
}

pub(crate) async fn update(state: &Mutex<Sync>, api: &Api, db: &LibraryDb, epoch: u64) -> Result<View> {
    let remote = Remote { api, epoch };
    let (mut view, scope) = state.lock().await.run(&remote, db).await?;
    let now = now_unix();
    if let Err(e) = scan_if_due(state, &remote, db, &scope, series::local_date(now), now).await {
        log::warn!("scanning for extra smart mirror copies: {e:#}");
    }
    view.hidden = db.known_mirror_ids()?;
    view.scope = Some(scope.clone());
    if let Some(discovery) = state.lock().await.discovery.get(&scope) {
        for (smart, id, _) in db.mirror_duplicates(&scope)? {
            if let Some(extra) = discovery.extras.get(&id) {
                view.duplicates.entry(smart).or_default().push(extra.clone());
            }
        }
    }
    Ok(view)
}

impl Sync {
    async fn run(&mut self, remote: &Remote<'_>, db: &LibraryDb) -> Result<(View, (String, String))> {
        let Remote { api, epoch } = *remote;
        anyhow::ensure!(api.epoch() == epoch, "account changed");
        if self.epoch != Some(epoch) {
            *self = Self { epoch: Some(epoch), discovery: std::mem::take(&mut self.discovery), ..Self::default() };
        }
        if self.scope.is_none() {
            self.scope = Some(remote.scope().await?);
        }
        let scope = self.scope.as_ref().unwrap();
        let account = api.account().context("signed out")?;
        anyhow::ensure!(api.epoch() == epoch, "account changed");
        let cache_scope = (account.cache_id().to_owned(), account.channel().unwrap_or_default().to_owned());
        db.verify_smart_library_account(&cache_scope, scope)?;
        let scope = scope.clone();
        let view = self.sync_playlists(remote, db, &scope, &cache_scope, now_unix()).await?;
        Ok((view, scope))
    }

    async fn sync_playlists(&mut self, remote: &impl MirrorRemote, db: &LibraryDb, scope: &(String, String), cache_scope: &(String, String), now: i64) -> Result<View> {
        let day = series::local_date(now);
        let mut bindings: HashMap<_, _> = db.smart_mirrors(scope)?.into_iter().map(|m| (m.smart_id.clone(), m)).collect();
        let mut used = 0;
        const BUDGET: usize = 2;
        let (mut playlists, library) = inputs(db, now, Some(cache_scope)).inspect_err(|e| log::warn!("skipping mirror sync: {e:#}")).unwrap_or_default();
        let opted_in = db.rotating_mirrors_enabled(scope)?;
        playlists.retain(|p| !p.rotates_daily() || opted_in.contains(&p.id));
        // Keep dormant bindings in the DB and out of both sync and duplicate cleanup.
        let active: HashSet<_> = playlists.iter().map(|p| p.id.as_str()).collect();
        self.inspected.retain(|id, _| active.contains(id.as_str()));
        self.retry_at.retain(|id, _| active.contains(id.as_str()));
        let mut evaluator = Evaluator::new(&library, now);
        let mut more = false;
        let start = self.resume.take().and_then(|id| playlists.iter().position(|p| p.id == id)).unwrap_or(0);
        for p in playlists[start..].iter().chain(&playlists[..start]) {
            if used >= BUDGET {
                self.resume = Some(p.id.clone());
                break;
            }
            let rotation_scope = p.rotates_daily().then_some(scope);
            if self.retry_at.get(&p.id).is_some_and(|at| now < *at) { continue; }
            let title = playlist_title(&p.name);
            let ids = match video_ids(p, &mut evaluator) {
                Ok(ids) => ids,
                Err(e) => {
                    self.inspected.remove(&p.id);
                    log::warn!("skipping mirror of {}: {e:#}", p.id);
                    continue;
                }
            };
            let hash = hash(&title, &ids);
            if self.inspected.get(&p.id) == Some(&(hash, day)) { continue; }
            used += 1;
            let plan = Plan { title: &title, ids: &ids, rotation_scope };
            match sync(remote, db, scope, &p.id, bindings.remove(&p.id).as_ref(), plan).await {
                Ok(Progress::Synced) => { self.inspected.insert(p.id.clone(), (hash, day)); self.retry_at.remove(&p.id); }
                Ok(Progress::Created) => {
                    self.inspected.remove(&p.id);
                    self.retry_at.remove(&p.id);
                    more = true;
                }
                Ok(Progress::Waiting) => { self.retry_at.insert(p.id.clone(), now + RETRY); }
                Ok(Progress::Disabled) => { self.inspected.remove(&p.id); }
                Err(e) => {
                    log::warn!("smart playlist {} mirror: {e:#}", p.id);
                    self.retry_at.insert(p.id.clone(), now + RETRY);
                }
            }
        }
        let mut view = View { more: more || used == BUDGET, ..View::default() };
        for m in db.smart_mirrors(scope)? {
            if self.inspected.contains_key(&m.smart_id) {
                view.bound.insert(m.smart_id, m.playlist_id);
            }
        }
        Ok(view)
    }

    pub async fn delete_duplicates(&self, api: &Api, db: &LibraryDb, epoch: u64, smart: &str, ids: &[String]) -> Result<()> {
        anyhow::ensure!(api.epoch() == epoch && self.epoch == Some(epoch), "account changed");
        let scope = self.scope.as_ref().context("account not verified")?;
        delete_duplicates(&Remote { api, epoch }, db, scope, smart, ids).await
    }
}

pub(crate) fn can_add_manually(db: &LibraryDb, id: &str) -> bool {
    matches!(db.is_known_mirror(id).inspect_err(|e| log::warn!("checking add target: {e:#}")), Ok(false))
}

fn inputs(db: &LibraryDb, now: i64, scope: Option<&(String, String)>) -> Result<(Vec<SmartPlaylist>, Library)> {
    let library = db.library_scoped(now, scope)?;
    let tracks = &library.tracks;
    let mut playlists = library.smart.clone();
    let series: Vec<SmartSeries> = db.list_smart_series()?;
    let valid: HashSet<_> = series.iter().filter(|s| {
        let earliest = tracks.iter().filter_map(|t| s.field.timestamp(t)).min();
        s.windows_back(now, earliest).is_ok()
    }).map(|s| s.id.as_str()).collect();
    playlists.retain(|p| series::series_of(&p.id).is_none_or(|id| valid.contains(id)));
    Ok((playlists, library))
}

fn video_ids(p: &SmartPlaylist, evaluator: &mut Evaluator<'_>) -> Result<Vec<String>> {
    Ok(evaluator.playlist(p)?.into_iter().filter(|t| t.source != "spotify").map(|t| t.video_id).collect())
}

fn new_marker() -> String {
    format!("ytm-rs smart mirror: {}", uuid::Uuid::new_v4())
}

fn hash(title: &str, ids: &[String]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    title.hash(&mut h);
    ids.hash(&mut h);
    h.finish()
}

async fn scan_if_due(state: &Mutex<Sync>, remote: &impl MirrorRemote, db: &LibraryDb, scope: &(String, String), day: Option<NaiveDate>, now: i64) -> Result<()> {
    let nonces = db.mirror_nonces(scope)?;
    if nonces.is_empty() { return Ok(()); }
    if state.lock().await.discovery.get(scope).is_some_and(|scan| scan.completed == Some(day) || now < scan.retry_at) {
        return Ok(());
    }
    // Do not hold the Add lock during library requests, including continuations.
    let start = std::time::Instant::now();
    let mut extras = HashMap::new();
    let result = discover(remote, db, scope, &nonces, &mut extras).await;
    let mut state = state.lock().await;
    let scan = state.discovery.entry(scope.clone()).or_default();
    scan.extras = extras;
    if result.is_ok() {
        scan.completed = Some(day);
        scan.failures = 0;
        scan.retry_at = 0;
    } else {
        const DELAYS: [i64; 4] = [60, 300, 900, 3600];
        scan.retry_at = now + start.elapsed().as_secs() as i64 + DELAYS[scan.failures];
        scan.failures = (scan.failures + 1).min(DELAYS.len() - 1);
    }
    result
}

async fn discover(remote: &impl MirrorRemote, db: &LibraryDb, scope: &(String, String), nonces: &HashSet<String>, extras: &mut HashMap<String, ExtraCopy>) -> Result<()> {
    let bound: HashSet<_> = db.smart_mirrors(scope)?.into_iter().map(|m| m.playlist_id).collect();
    let mut failure = Ok(());
    for id in remote.playlist_ids().await?.into_iter().collect::<HashSet<_>>().difference(&bound) {
        let result = async {
            match remote.inspect(id).await? {
                Inspection::Found(p, token) => {
                    if let Some(marker) = p.description.as_deref().unwrap_or_default().lines().find(|line| nonces.contains(*line)) {
                        db.record_mirror_copy(scope, id, marker, p.owned)?;
                        if p.owned {
                            // A count lookup can fail without invalidating the copy's identity.
                            let extra = extras.entry(id.clone()).or_insert_with(|| ExtraCopy {
                                id: id.clone(), title: p.title.clone(), count: p.count,
                            });
                            if let Some(token) = token.filter(|_| extra.count.is_none()) {
                                extra.count = Some(remote.entries(*p, Some(token)).await?.len() as u64);
                            }
                        }
                    } else {
                        db.clear_mirror_duplicate(scope, id)?;
                    }
                }
                Inspection::Missing => db.clear_mirror_duplicate(scope, id)?,
                Inspection::Unavailable => anyhow::bail!("playlist unavailable"),
            }
            Ok(())
        }.await.with_context(|| format!("inspecting possible extra mirror {id}"));
        failure = failure.and(result);
    }
    failure
}

async fn delete_duplicates(remote: &impl MirrorRemote, db: &LibraryDb, scope: &(String, String), smart: &str, ids: &[String]) -> Result<()> {
    let nonces = db.mirror_nonces(scope)?;
    for (owner, id, marker) in db.mirror_duplicates(scope)? {
        if owner != smart || !ids.contains(&id) { continue; }
        match remote.inspect(&id).await? {
            Inspection::Found(p, _) if p.owned && p.description.as_deref().is_some_and(|d| d.lines().any(|line| line == marker)) => {
                remote.delete(&id).await?;
                db.clear_mirror_duplicate(scope, &id)?;
            }
            Inspection::Missing => db.clear_mirror_duplicate(scope, &id)?,
            Inspection::Found(p, _) => {
                if let Some(marker) = p.description.as_deref().unwrap_or_default().lines().find(|line| nonces.contains(*line)) {
                    db.record_mirror_copy(scope, &id, marker, p.owned)?;
                } else {
                    db.clear_mirror_duplicate(scope, &id)?;
                }
            }
            Inspection::Unavailable => anyhow::bail!("cannot verify extra mirror {id}"),
        }
    }
    Ok(())
}

#[derive(Debug, PartialEq)]
enum Progress { Synced, Created, Waiting, Disabled }

struct Plan<'a> {
    title: &'a str,
    ids: &'a [String],
    rotation_scope: Option<&'a (String, String)>,
}

fn rotation_allowed(db: &LibraryDb, smart: &str, rotation_scope: Option<&(String, String)>) -> Result<bool> {
    rotation_scope.map_or(Ok(true), |scope| db.rotating_mirror_enabled(scope, smart))
}

async fn sync(remote: &impl MirrorRemote, db: &LibraryDb, scope: &(String, String), smart: &str, bound: Option<&SmartMirror>, plan: Plan<'_>) -> Result<Progress> {
    let Plan { title, ids, rotation_scope } = plan;
    if !rotation_allowed(db, smart, rotation_scope)? { return Ok(Progress::Disabled); }
    let check = |expected| {
        anyhow::ensure!(rotation_allowed(db, smart, rotation_scope)?, "rotating mirror disabled");
        let current = db.smart_mirrors(scope)?.into_iter().find(|m| m.smart_id == smart);
        anyhow::ensure!(current.as_ref().map(|m| m.playlist_id.as_str()) == expected, "mirror binding changed");
        Ok(())
    };
    if let Some(m) = bound {
        let id = &m.playlist_id;
        match remote.inspect(id).await? {
            Inspection::Found(playlist, token) if playlist.owned => {
                let new_title = (playlist.title != title).then_some(title);
                let description = playlist.description.clone().unwrap_or_default();
                let entries = remote.entries(*playlist, token).await?;
                let wanted: HashSet<_> = ids.iter().map(String::as_str).collect();
                let gone = entries.iter().filter(|(t, _)| !wanted.contains(t.as_str())).map(|(t, set)| {
                    Ok((t.clone(), set.clone().context("missing mirror playlist entry ID")?))
                }).collect::<Result<Vec<_>>>()?;
                anyhow::ensure!(rotation_scope.is_some() || !mass_removal(gone.len(), entries.len()), "skipping mass removal of {} of {} entries", gone.len(), entries.len());
                let have: HashSet<_> = entries.iter().map(|(t, _)| t.as_str()).collect();
                let mut seen = HashSet::new();
                let new: Vec<_> = ids.iter().filter(|v| !have.contains(v.as_str()) && seen.insert(v.as_str())).cloned().collect();
                if !rotation_allowed(db, smart, rotation_scope)? { return Ok(Progress::Disabled); }
                remote.edit(id, &description, new_title, &gone, &new, &|| check(Some(id))).await?;
                return Ok(Progress::Synced);
            }
            Inspection::Missing => db.forget_smart_mirror(scope, smart)?,
            _ => return Ok(Progress::Waiting),
        }
    }
    if !rotation_allowed(db, smart, rotation_scope)? { return Ok(Progress::Disabled); }
    let marker = new_marker();
    // A lost reply can leave a copy even though no receipt was recorded.
    db.record_mirror_nonce(scope, smart, &marker)?;
    let id = remote.create(title, &marker, &|| check(None)).await?;
    db.record_mirror_create(scope, smart, &id)?;
    Ok(Progress::Created)
}

fn mass_removal(removed: usize, total: usize) -> bool {
    removed > 20 && removed > total / 2
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::path::PathBuf;

    use super::*;

    #[derive(Default)]
    struct MockRemote<'a> {
        rows: RefCell<Vec<(String, Option<String>)>>,
        created: RefCell<Vec<String>>,
        deleted: RefCell<Vec<String>>,
        edited: RefCell<Vec<String>>,
        inspected: RefCell<Vec<String>>,
        lost_reply: Cell<bool>,
        failed_read: Cell<bool>,
        failed_list: Cell<bool>,
        continued_entries: Cell<Option<usize>>,
        entries_with_ids: Cell<bool>,
        last_edit_counts: Cell<(usize, usize)>,
        failed_entries: Cell<bool>,
        scans: Cell<usize>,
        add_lock: Option<&'a Mutex<Sync>>,
        on_refusal: Option<&'a dyn Fn()>,
    }

    impl MockRemote<'_> {
        fn add(&self, id: &str, description: Option<&str>) {
            self.rows.borrow_mut().push((id.to_owned(), description.map(str::to_owned)));
        }

        fn check_add_lock(&self) {
            if let Some(lock) = self.add_lock { assert!(lock.try_lock().is_ok()); }
        }
    }

    impl MirrorRemote for MockRemote<'_> {
        async fn playlist_ids(&self) -> Result<Vec<String>> {
            self.check_add_lock();
            self.scans.set(self.scans.get() + 1);
            anyhow::ensure!(!self.failed_list.get(), "library unavailable");
            Ok(self.rows.borrow().iter().map(|(id, _)| id.clone()).collect())
        }

        async fn inspect(&self, id: &str) -> Result<Inspection> {
            self.check_add_lock();
            self.inspected.borrow_mut().push(id.to_owned());
            anyhow::ensure!(!self.failed_read.get(), "network error");
            Ok(match self.rows.borrow().iter().find(|(p, _)| p == id) {
                Some((_, Some(description))) => Inspection::Found(Box::new(Collection {
                    id: id.to_owned(), title: "Mirror".into(), description: Some(description.clone()), owned: true,
                    is_album: false, save_id: None, mix: None, subtitle: String::new(), artists: vec![], thumbs: vec![],
                    tracks: vec![], set_ids: vec![], count: None, sorts: vec![],
                }), (self.continued_entries.get().is_some() || self.failed_entries.get()).then(|| "NEXT".into())),
                Some((_, None)) => Inspection::Unavailable,
                None => Inspection::Missing,
            })
        }

        async fn entries(&self, _: Collection, _: Option<String>) -> Result<Vec<(String, Option<String>)>> {
            self.check_add_lock();
            anyhow::ensure!(!self.failed_entries.get(), "playlist entries unavailable");
            Ok((0..self.continued_entries.get().unwrap_or_default()).map(|i| (i.to_string(), self.entries_with_ids.get().then(|| format!("set-{i}")))).collect())
        }

        async fn create(&self, _: &str, marker: &str, check: &WriteCheck<'_>) -> Result<String> {
            check()?;
            self.created.borrow_mut().push(marker.to_owned());
            let id = format!("PLcreated{}", self.created.borrow().len());
            anyhow::ensure!(!self.lost_reply.replace(false), "create reply lost");
            self.add(&id, Some(marker));
            Ok(id)
        }

        async fn edit(&self, id: &str, _: &str, _: Option<&str>, removed: &[(String, String)], added: &[String], check: &WriteCheck<'_>) -> Result<()> {
            let refused = Cell::new(false);
            Api::retry_signed_in("browse/edit_playlist", || async {
                check()?;
                if let Some(on_refusal) = self.on_refusal.filter(|_| !refused.replace(true)) {
                    on_refusal();
                    anyhow::bail!(crate::ytmapi::ApiError { status: 403, msg: String::new() });
                }
                self.edited.borrow_mut().push(id.to_owned());
                self.last_edit_counts.set((removed.len(), added.len()));
                Ok(())
            }).await
        }

        async fn delete(&self, id: &str) -> Result<()> {
            self.deleted.borrow_mut().push(id.to_owned());
            self.rows.borrow_mut().retain(|(p, _)| p != id);
            Ok(())
        }
    }

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            Self(std::env::temp_dir().join(format!("ytm-mirror-{}-scratch", uuid::Uuid::new_v4())))
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
    }

    fn scope() -> (String, String) { ("account".to_owned(), "channel".to_owned()) }

    fn smart(db: &LibraryDb) -> String { db.list_smart_playlists().unwrap().remove(0).id }

    async fn sync_one(remote: &MockRemote<'_>, db: &LibraryDb, smart: &str) -> Result<Progress> {
        let s = scope();
        let bound = db.smart_mirrors(&s)?.into_iter().find(|m| m.smart_id == smart);
        sync(remote, db, &s, smart, bound.as_ref(), Plan { title: "Renamed", ids: &["wanted".into()], rotation_scope: None }).await
    }

    #[tokio::test]
    async fn copied_marker_never_authorizes_edit_even_for_a_legacy_binding() {
        let dir = Scratch::new();
        let db = LibraryDb::open(&dir.0).unwrap();
        let smart = smart(&db);
        let marker = new_marker();
        let s = scope();
        rusqlite::Connection::open(dir.0.join("library.db")).unwrap().execute(
            "INSERT INTO local_smart_mirrors (account, channel, smart_id, playlist_id, marker) VALUES (?1, ?2, ?3, 'PLhandmade', ?4)",
            rusqlite::params![s.0, s.1, smart, marker],
        ).unwrap();
        drop(db);
        let db = LibraryDb::open(&dir.0).unwrap();
        let remote = MockRemote::default();
        remote.add("PLhandmade", Some(&marker));
        scan_if_due(&Mutex::default(), &remote, &db, &s, None, 0).await.unwrap();
        assert_eq!(db.mirror_duplicates(&s).unwrap(), [(smart.clone(), "PLhandmade".into(), marker)]);
        assert_eq!(sync_one(&remote, &db, &smart).await.unwrap(), Progress::Created);
        // The receipt, not the presence of our marker, authorizes editing the new ID.
        remote.rows.borrow_mut().retain(|(id, _)| id != "PLcreated1");
        remote.add("PLcreated1", Some("changed description"));
        assert_eq!(sync_one(&remote, &db, &smart).await.unwrap(), Progress::Synced);
        assert_eq!(*remote.edited.borrow(), ["PLcreated1"]);
        assert!(remote.deleted.borrow().is_empty());
    }

    #[tokio::test]
    async fn missing_bound_is_checked_directly_and_recreated_with_a_receipt() {
        let dir = Scratch::new();
        let db = LibraryDb::open(&dir.0).unwrap();
        let smart = smart(&db);
        let s = scope();
        db.record_mirror_create(&s, &smart, "PLgone").unwrap();
        let remote = MockRemote::default();
        assert_eq!(sync_one(&remote, &db, &smart).await.unwrap(), Progress::Created);
        assert_eq!(*remote.inspected.borrow(), ["PLgone"]);
        assert_eq!(remote.scans.get(), 0);
        assert_eq!(db.smart_mirrors(&s).unwrap()[0].playlist_id, "PLcreated1");
        assert!(remote.edited.borrow().is_empty() && remote.deleted.borrow().is_empty());
    }

    #[tokio::test]
    async fn inconclusive_bound_check_does_not_write_or_scan() {
        let dir = Scratch::new();
        let db = LibraryDb::open(&dir.0).unwrap();
        let smart = smart(&db);
        let s = scope();
        db.record_mirror_create(&s, &smart, "PLunavailable").unwrap();
        let remote = MockRemote::default();
        remote.add("PLunavailable", None);
        assert_eq!(sync_one(&remote, &db, &smart).await.unwrap(), Progress::Waiting);
        remote.failed_read.set(true);
        assert!(sync_one(&remote, &db, &smart).await.is_err());
        assert_eq!(db.smart_mirrors(&s).unwrap()[0].playlist_id, "PLunavailable");
        assert_eq!(remote.scans.get(), 0);
        assert!(remote.created.borrow().is_empty() && remote.edited.borrow().is_empty() && remote.deleted.borrow().is_empty());
    }

    #[tokio::test]
    async fn late_copy_from_old_nonce_stays_hidden_and_blocked_after_restart() {
        let dir = Scratch::new();
        let db = LibraryDb::open(&dir.0).unwrap();
        let smart = smart(&db);
        let s = scope();
        let remote = MockRemote::default();
        remote.lost_reply.set(true);
        assert!(sync_one(&remote, &db, &smart).await.is_err());
        assert!(db.smart_mirrors(&s).unwrap().is_empty());
        assert_eq!(sync_one(&remote, &db, &smart).await.unwrap(), Progress::Created);
        drop(db);
        let db = LibraryDb::open(&dir.0).unwrap();
        let old = remote.created.borrow()[0].clone();
        remote.add("PLlate", Some(&old));
        scan_if_due(&Mutex::default(), &remote, &db, &s, None, 0).await.unwrap();
        assert_eq!(db.mirror_duplicates(&s).unwrap(), [(smart, "PLlate".into(), old)]);
        drop(db);
        let db = LibraryDb::open(&dir.0).unwrap();
        assert!(db.known_mirror_ids().unwrap().contains("PLlate"));
        assert!(!can_add_manually(&db, "PLlate"));
        assert!(!can_add_manually(&db, "PLcreated2"));
        assert!(can_add_manually(&db, "PLother"));
    }

    #[tokio::test]
    async fn scan_runs_once_per_day_without_holding_the_add_lock() {
        let dir = Scratch::new();
        let db = LibraryDb::open(&dir.0).unwrap();
        let state = Mutex::default();
        let s = scope();
        let remote = MockRemote { add_lock: Some(&state), ..MockRemote::default() };
        let marker = new_marker();
        db.record_mirror_nonce(&s, &smart(&db), &marker).unwrap();
        remote.add("PLextra", Some(&marker));
        for day in [None, None, NaiveDate::from_ymd_opt(2026, 1, 1)] {
            scan_if_due(&state, &remote, &db, &s, day, 0).await.unwrap();
        }
        assert_eq!(remote.scans.get(), 2);
        assert_eq!(*remote.inspected.borrow(), ["PLextra", "PLextra"]);
    }

    #[tokio::test]
    async fn failed_and_partial_discovery_retry_with_backoff_and_hide_a_late_copy() {
        let dir = Scratch::new();
        let db = LibraryDb::open(&dir.0).unwrap();
        let s = scope();
        let state = Mutex::default();
        let remote = MockRemote::default();
        let marker = new_marker();
        db.record_mirror_nonce(&s, &smart(&db), &marker).unwrap();
        remote.failed_list.set(true);
        assert!(scan_if_due(&state, &remote, &db, &s, None, 0).await.is_err());
        remote.failed_list.set(false);
        remote.add("PLunavailable", None);
        remote.add("PLlate", Some(&marker));
        scan_if_due(&state, &remote, &db, &s, None, 59).await.unwrap();
        assert_eq!(remote.scans.get(), 1);
        assert!(can_add_manually(&db, "PLlate"));
        assert!(scan_if_due(&state, &remote, &db, &s, None, 60).await.is_err());
        assert!(db.known_mirror_ids().unwrap().contains("PLlate"));
        assert!(!can_add_manually(&db, "PLlate"));
        remote.rows.borrow_mut().retain(|(id, _)| id != "PLunavailable");
        scan_if_due(&state, &remote, &db, &s, None, 359).await.unwrap();
        assert_eq!(remote.scans.get(), 2);
        for now in [360, 361] {
            scan_if_due(&state, &remote, &db, &s, None, now).await.unwrap();
        }
        assert_eq!(remote.scans.get(), 3);
    }

    #[tokio::test]
    async fn disproven_marker_only_id_is_released_but_receipt_stays_protected() {
        let dir = Scratch::new();
        let db = LibraryDb::open(&dir.0).unwrap();
        let s = scope();
        let smart = smart(&db);
        let marker = new_marker();
        db.record_mirror_nonce(&s, &smart, &marker).unwrap();
        db.record_mirror_create(&s, &smart, "PLreceipt").unwrap();
        db.forget_smart_mirror(&s, &smart).unwrap(); // Even an unbound receipt stays protected.
        let remote = MockRemote::default();
        for id in ["PLreleased", "PLreceipt"] { remote.add(id, Some(&marker)); }
        let state = Mutex::default();
        scan_if_due(&state, &remote, &db, &s, None, 0).await.unwrap();
        assert!(!can_add_manually(&db, "PLreleased"));
        remote.rows.borrow_mut().clear();
        for id in ["PLreleased", "PLreceipt"] { remote.add(id, Some("ordinary playlist")); }
        scan_if_due(&state, &remote, &db, &s, NaiveDate::from_ymd_opt(2026, 1, 1), 86400).await.unwrap();
        assert_eq!(db.known_mirror_ids().unwrap(), HashSet::from(["PLreceipt".into()]));
        assert!(can_add_manually(&db, "PLreleased"));
        assert!(!can_add_manually(&db, "PLreceipt"));
        assert!(db.mirror_duplicates(&s).unwrap().is_empty());
    }

    #[tokio::test]
    async fn opted_out_and_removed_rotating_mirrors_make_no_remote_calls() {
        use ytm_core::smart_playlist::Refresh;
        let dir = Scratch::new();
        let db = LibraryDb::open(&dir.0).unwrap();
        let s = scope();
        let remote = MockRemote::default();
        let mut presets = db.list_smart_playlists().unwrap().into_iter();
        let mut rotating = presets.next().unwrap();
        for p in presets {
            db.delete_smart_playlist(&p.id).unwrap();
        }
        rotating.output.refresh = Refresh::Daily;
        db.upsert_smart_playlist(&rotating).unwrap();
        let removed = "removed@window";
        db.upsert_smart_playlist(&SmartPlaylist { id: removed.into(), ..rotating.clone() }).unwrap();
        for (smart, id) in [(rotating.id.as_str(), "PLoptedOut"), (removed, "PLremoved")] {
            db.set_rotating_mirror(&s, smart, true).unwrap();
            db.record_mirror_create(&s, smart, id).unwrap();
            remote.add(id, Some("Mirror"));
        }
        db.set_rotating_mirror(&s, &rotating.id, false).unwrap();
        db.delete_smart_playlist("removed@window").unwrap();
        let mut sync = Sync::default();
        sync.inspected.insert("removed@window".into(), (0, None));
        sync.inspected.insert(rotating.id.clone(), (0, None));
        assert!(sync.sync_playlists(&remote, &db, &s, &s, 0).await.unwrap().bound.is_empty());
        assert!(remote.inspected.borrow().is_empty());
        assert!(remote.created.borrow().is_empty() && remote.edited.borrow().is_empty() && remote.deleted.borrow().is_empty());
        assert_eq!(remote.scans.get(), 0);
        assert_eq!(db.smart_mirrors(&s).unwrap().len(), 2);
        assert!(!db.rotating_mirror_enabled(&s, "removed@window").unwrap());
    }

    #[tokio::test]
    async fn extra_copy_count_uses_continued_entries_without_requiring_them() {
        let dir = Scratch::new();
        let db = LibraryDb::open(&dir.0).unwrap();
        let s = scope();
        let smart = smart(&db);
        let marker = new_marker();
        db.record_mirror_nonce(&s, &smart, &marker).unwrap();
        let remote = MockRemote::default();
        remote.add("PLextra", Some(&marker));
        remote.continued_entries.set(Some(2));
        let nonces = db.mirror_nonces(&s).unwrap();
        let mut extras = HashMap::new();
        discover(&remote, &db, &s, &nonces, &mut extras).await.unwrap();
        assert_eq!(extras["PLextra"].count, Some(2));

        extras.clear();
        remote.failed_entries.set(true);
        assert!(discover(&remote, &db, &s, &nonces, &mut extras).await.is_err());
        assert_eq!(extras["PLextra"].count, None);
        assert_eq!(db.mirror_duplicates(&s).unwrap()[0].1, "PLextra");
    }

    #[tokio::test]
    async fn confirmed_extra_deletion_only_targets_selected_duplicates_not_the_binding() {
        let dir = Scratch::new();
        let db = LibraryDb::open(&dir.0).unwrap();
        let smart = smart(&db);
        let s = scope();
        let remote = MockRemote::default();
        sync_one(&remote, &db, &smart).await.unwrap();
        for id in ["PLselected", "PLunselected"] { remote.add(id, Some(&remote.created.borrow()[0])); }
        scan_if_due(&Mutex::default(), &remote, &db, &s, None, 0).await.unwrap();
        delete_duplicates(&remote, &db, &s, &smart, &["PLcreated1".into(), "PLselected".into()]).await.unwrap();
        assert_eq!(*remote.deleted.borrow(), ["PLselected"]);
        assert_eq!(db.mirror_duplicates(&s).unwrap()[0].1, "PLunselected");
    }

    #[tokio::test]
    async fn only_opted_in_rotating_lists_can_replace_all_songs() {
        let dir = Scratch::new();
        let db = LibraryDb::open(&dir.0).unwrap();
        let mut p = db.list_smart_playlists().unwrap().remove(0);
        p.sort_by = crate::smart_playlist::SortBy::Shuffle;
        p.limit = Some(30);
        db.upsert_smart_playlist(&p).unwrap();
        assert!(p.rotates_daily());
        let s = scope();
        let remote = MockRemote::default();
        let ids: Vec<_> = (30..60).map(|i| i.to_string()).collect();
        let rotating = || Plan { title: "Daily", ids: &ids, rotation_scope: Some(&s) };
        assert_eq!(sync(&remote, &db, &s, &p.id, None, rotating()).await.unwrap(), Progress::Disabled);
        assert!(remote.created.borrow().is_empty());
        db.record_mirror_create(&s, &p.id, "PLold").unwrap();
        let bound = db.smart_mirrors(&s).unwrap().remove(0);
        remote.add("PLold", Some("copy"));
        remote.continued_entries.set(Some(30));
        remote.entries_with_ids.set(true);
        assert_eq!(sync(&remote, &db, &s, &p.id, Some(&bound), rotating()).await.unwrap(), Progress::Disabled);
        assert!(remote.inspected.borrow().is_empty());
        db.set_rotating_mirror(&s, &p.id, true).unwrap();
        assert!(!db.rotating_mirror_enabled(&(s.0.clone(), "different-channel".into()), &p.id).unwrap());
        assert_eq!(sync(&remote, &db, &s, &p.id, Some(&bound), rotating()).await.unwrap(), Progress::Synced);
        assert_eq!(remote.last_edit_counts.get(), (30, 30));
        let non_rotating = Plan { rotation_scope: None, ..rotating() };
        let error = sync(&remote, &db, &s, &p.id, Some(&bound), non_rotating).await.unwrap_err();
        assert!(error.to_string().contains("mass removal"));
        db.set_rotating_mirror(&s, &p.id, false).unwrap();
        assert_eq!(sync(&remote, &db, &s, &p.id, Some(&bound), rotating()).await.unwrap(), Progress::Disabled);
        assert_eq!(remote.edited.borrow().len(), 1);
        assert!(remote.deleted.borrow().is_empty());
        assert_eq!(db.smart_mirrors(&s).unwrap()[0].playlist_id, "PLold");
    }

    #[tokio::test(start_paused = true)]
    async fn mirror_edit_cannot_send_after_opt_out_or_binding_change() {
        let dir = Scratch::new();
        let db = LibraryDb::open(&dir.0).unwrap();
        let smart = smart(&db);
        let s = scope();
        for opt_out in [true, false] {
            db.set_rotating_mirror(&s, &smart, true).unwrap();
            db.record_mirror_create(&s, &smart, "PLold").unwrap();
            let bound = db.smart_mirrors(&s).unwrap().remove(0);
            let revoke = || if opt_out {
                db.set_rotating_mirror(&s, &smart, false).unwrap();
            } else {
                db.record_mirror_create(&s, &smart, "PLreplacement").unwrap();
            };
            let remote = MockRemote { on_refusal: Some(&revoke), ..Default::default() };
            remote.add("PLold", Some("copy"));
            let plan = Plan { title: "Daily", ids: &["wanted".into()], rotation_scope: Some(&s) };
            assert!(sync(&remote, &db, &s, &smart, Some(&bound), plan).await.is_err());
            assert!(remote.edited.borrow().is_empty());
        }
    }

    #[test]
    fn mass_removal_requires_more_than_both_limits() {
        assert!(!mass_removal(20, 20));
        assert!(!mass_removal(21, 42));
        assert!(!mass_removal(21, 100));
        assert!(mass_removal(21, 41));
        assert!(mass_removal(51, 100));
    }

    #[test]
    fn track_read_error_cannot_be_an_empty_match() {
        let dir = Scratch::new();
        let db = LibraryDb::open(&dir.0).unwrap();
        let mut p = crate::smart_playlist::starter_presets(0).remove(0);
        p.rules.clear();
        db.upsert_smart_playlist(&p).unwrap();
        let (playlists, library) = inputs(&db, 0, None).unwrap();
        let stored = playlists.iter().find(|playlist| playlist.id == p.id).unwrap();
        assert!(video_ids(stored, &mut Evaluator::new(&library, 0)).unwrap().is_empty());
        rusqlite::Connection::open(dir.0.join("library.db")).unwrap().execute("DROP TABLE tracks", []).unwrap();
        assert!(inputs(&db, 0, None).is_err());
    }
}
