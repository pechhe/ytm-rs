//! Automatic YouTube Music writes use only local, account-scoped provenance. The
//! description marker is a locally generated nonce, never a snapshot playlist ID.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

use anyhow::{Context, Result};
use chrono::NaiveDate;
use ytm_core::series::{self, SmartSeries};

use crate::backend::Collection;
use crate::library_db::{LibraryDb, SmartMirror, TrackRecord, now_unix};
use crate::smart_playlist::{SmartPlaylist, evaluate};
use crate::ytm::{mirror::{Inspection, Remote}, playlist_title};
use crate::ytmapi::Api;

const RETRY: i64 = 600;
const DAY: i64 = 86_400;

#[derive(Default)]
pub(crate) struct View {
    pub bound: HashMap<String, String>,
    pub hidden: HashSet<String>,
    pub more: bool,
    pub scope: Option<(String, String)>,
    pub duplicates: HashMap<String, Vec<String>>,
}

pub(crate) trait MirrorRemote {
    async fn playlist_ids(&self) -> Result<Vec<String>>;
    async fn inspect(&self, id: &str) -> Result<Inspection>;
    async fn entries(&self, playlist: Collection, token: Option<String>) -> Result<Vec<(String, Option<String>)>>;
    async fn create(&self, title: &str, marker: &str) -> Result<String>;
    async fn edit(&self, id: &str, description: &str, title: Option<&str>, gone: &[(String, String)], new: &[String]) -> Result<()>;
    async fn delete(&self, id: &str) -> Result<()>;
}

#[derive(Default)]
pub(crate) struct Sync {
    epoch: Option<u64>,
    scope: Option<(String, String)>,
    inspected: HashMap<String, (u64, Option<NaiveDate>)>,
    retry_at: HashMap<String, i64>,
    resume: Option<String>,
}

impl Sync {
    pub async fn run(&mut self, api: &Api, db: &LibraryDb, epoch: u64) -> Result<View> {
        anyhow::ensure!(api.epoch() == epoch, "account changed");
        if self.epoch != Some(epoch) {
            *self = Self { epoch: Some(epoch), ..Self::default() };
        }
        let remote = Remote { api, epoch };
        if self.scope.is_none() {
            self.scope = Some(remote.scope().await?);
        }
        let scope = self.scope.as_ref().unwrap();
        let created = db.created_mirror_ids(scope)?;
        let now = now_unix();
        let day = series::local_date(now);
        let mut bindings: HashMap<_, _> = db.smart_mirrors(scope)?.into_iter().map(|m| (m.smart_id.clone(), m)).collect();
        let mut used = 0;
        const BUDGET: usize = 2;
        for m in bindings.values().filter(|m| m.pending_delete) {
            if used >= BUDGET { break; }
            if self.retry_at.get(&m.smart_id).is_some_and(|at| now < *at) { continue; }
            used += 1;
            match delete_pending(&remote, db, scope, m, &created, now).await.and_then(|done| {
                if done { db.forget_smart_mirror(scope, &m.smart_id)?; }
                Ok(done)
            }) {
                Ok(true) => { self.retry_at.remove(&m.smart_id); self.inspected.remove(&m.smart_id); }
                Ok(false) => { self.retry_at.insert(m.smart_id.clone(), now + RETRY); }
                Err(e) => {
                    log::warn!("pending mirror deletion {}: {e:#}", m.smart_id);
                    self.retry_at.insert(m.smart_id.clone(), now + RETRY);
                }
            }
        }
        let (playlists, tracks) = inputs(db, now).inspect_err(|e| log::warn!("skipping mirror sync: {e:#}")).unwrap_or_default();
        let mut more = false;
        let start = self.resume.take().and_then(|id| playlists.iter().position(|p| p.id == id)).unwrap_or(0);
        for p in playlists[start..].iter().chain(&playlists[..start]) {
            if used >= BUDGET {
                self.resume = Some(p.id.clone());
                break;
            }
            if self.retry_at.get(&p.id).is_some_and(|at| now < *at) {
                continue;
            }
            let title = playlist_title(&p.name);
            let ids = video_ids(p, &tracks, now);
            let hash = hash(&title, &ids);
            if self.inspected.get(&p.id) == Some(&(hash, day)) {
                continue;
            }
            used += 1;
            let mut m = bindings.remove(&p.id).unwrap_or_else(|| fresh(p.id.clone()));
            match sync(&remote, db, scope, &mut m, now, &title, &ids).await {
                Ok(Progress::Synced) => { self.inspected.insert(p.id.clone(), (hash, day)); self.retry_at.remove(&p.id); }
                Ok(Progress::Created) => {
                    self.inspected.remove(&p.id);
                    self.retry_at.remove(&p.id);
                    more = true;
                }
                Ok(Progress::Waiting) => { self.retry_at.insert(p.id.clone(), now + RETRY); }
                Err(e) => {
                    log::warn!("smart playlist {} mirror: {e:#}", p.id);
                    self.retry_at.insert(p.id.clone(), now + RETRY);
                }
            }
        }
        let mut view = View {
            more: more || used == BUDGET,
            scope: Some(scope.clone()),
            hidden: db.known_mirror_ids()?,
            ..View::default()
        };
        for m in db.smart_mirrors(scope)? {
            if let Some(id) = m.playlist_id
                && !m.pending_delete && self.inspected.contains_key(&m.smart_id)
            {
                view.bound.insert(m.smart_id, id);
            }
        }
        for (smart, id, _) in db.mirror_duplicates(scope)? {
            view.duplicates.entry(smart).or_default().push(id);
        }
        Ok(view)
    }

    pub async fn delete_duplicates(&mut self, api: &Api, db: &LibraryDb, epoch: u64, smart: &str, ids: &[String]) -> Result<()> {
        anyhow::ensure!(api.epoch() == epoch && self.epoch == Some(epoch), "account changed");
        let scope = self.scope.as_ref().context("account not verified")?;
        delete_duplicates(&Remote { api, epoch }, db, scope, smart, ids).await
    }
}

pub(crate) fn can_add_manually(db: &LibraryDb, id: &str) -> bool {
    matches!(db.is_known_mirror(id).inspect_err(|e| log::warn!("checking manual add target: {e:#}")), Ok(false))
}

fn inputs(db: &LibraryDb, now: i64) -> Result<(Vec<SmartPlaylist>, Vec<TrackRecord>)> {
    let tracks = db.all_tracks()?;
    let mut playlists = db.list_smart_playlists()?;
    let series: Vec<SmartSeries> = db.list_smart_series()?;
    let valid: HashSet<_> = series.iter().filter(|s| {
        let earliest = tracks.iter().filter_map(|t| s.field.timestamp(t)).min();
        s.windows_back(now, earliest).is_ok()
    }).map(|s| s.id.as_str()).collect();
    playlists.retain(|p| series::series_of(&p.id).is_none_or(|id| valid.contains(id)));
    Ok((playlists, tracks))
}

fn video_ids(p: &SmartPlaylist, tracks: &[TrackRecord], now: i64) -> Vec<String> {
    evaluate(p, tracks, now).into_iter().filter(|t| t.source != "spotify").map(|t| t.video_id).collect()
}

fn new_marker() -> String {
    format!("ytm-rs smart mirror: {}", uuid::Uuid::new_v4())
}

fn fresh(smart_id: String) -> SmartMirror {
    SmartMirror { smart_id, marker: String::new(), playlist_id: None, attempted_at: None, misses: 0, delete_id: None, pending_delete: false }
}

fn hash(title: &str, ids: &[String]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    title.hash(&mut h);
    ids.hash(&mut h);
    h.finish()
}

fn permits(playlist: &crate::backend::Collection, marker: &str) -> bool {
    playlist.owned && playlist.description.as_deref().is_some_and(|d| d.lines().any(|line| line == marker))
}

async fn inspect_bound(remote: &impl MirrorRemote, id: &str) -> Result<Inspection> {
    match remote.inspect(id).await? {
        Inspection::Unavailable if !remote.playlist_ids().await?.iter().any(|p| p == id) => Ok(Inspection::Missing),
        Inspection::Unavailable => anyhow::bail!("mirror still listed but cannot be read"),
        answer => Ok(answer),
    }
}

/// Unreadable candidates don't invalidate positive matches, but can't prove absence.
async fn discover(remote: &impl MirrorRemote, marker: &str, except: Option<&str>) -> Result<(Vec<String>, bool)> {
    let mut copies = Vec::new();
    let mut seen = HashSet::new();
    let mut complete = true;
    // The library is newest activity first; prefer the oldest listed when unbound.
    for id in remote.playlist_ids().await?.into_iter().rev() {
        if Some(id.as_str()) == except || !seen.insert(id.clone()) { continue; }
        match remote.inspect(&id).await {
            Ok(Inspection::Found(p, _)) if permits(&p, marker) => copies.push(id),
            Ok(Inspection::Found(_, _) | Inspection::Missing) => {}
            Ok(Inspection::Unavailable) => complete = false,
            Err(e) => {
                log::debug!("mirror discovery could not inspect {id}: {e:#}");
                complete = false;
            }
        }
    }
    Ok((copies, complete))
}

fn has_nonce(marker: &str) -> bool {
    marker.strip_prefix("ytm-rs smart mirror: ").is_some_and(|nonce| uuid::Uuid::parse_str(nonce).is_ok())
}

async fn delete_pending(remote: &impl MirrorRemote, db: &LibraryDb, scope: &(String, String), m: &SmartMirror, created: &HashSet<String>, now: i64) -> Result<bool> {
    let Some(id) = m.playlist_id.as_deref() else {
        if m.attempted_at.is_none() { return Ok(true); }
        // A late result with no receipt or exact user-approved ID may only be hidden.
        let (copies, complete) = discover(remote, &m.marker, None).await?;
        db.record_mirror_copies(scope, m, &copies, complete)?;
        return Ok(false);
    };
    let receipt = created.contains(id);
    let explicit = m.delete_id.as_deref() == Some(id) && has_nonce(&m.marker);
    if receipt {
        return match remote.delete(id).await {
            Ok(()) => Ok(true),
            Err(_) if matches!(inspect_bound(remote, id).await?, Inspection::Missing) => {
                Ok(m.attempted_at.is_none_or(|at| now.saturating_sub(at) >= RETRY))
            }
            Err(e) => Err(e),
        };
    }
    if !explicit { return Ok(true); }
    match inspect_bound(remote, id).await? {
        Inspection::Found(p, _) if permits(&p, &m.marker) => {
            remote.delete(id).await?;
            Ok(true)
        }
        _ => Ok(m.attempted_at.is_none_or(|at| now.saturating_sub(at) >= RETRY)),
    }
}

async fn delete_duplicates(remote: &impl MirrorRemote, db: &LibraryDb, scope: &(String, String), smart: &str, ids: &[String]) -> Result<()> {
    let created = db.created_mirror_ids(scope)?;
    for (owner, id, marker) in db.mirror_duplicates(scope)? {
        if owner != smart || !ids.contains(&id) { continue; }
        match inspect_bound(remote, &id).await? {
            Inspection::Found(p, _) if created.contains(&id) || (has_nonce(&marker) && permits(&p, &marker)) => {
                remote.delete(&id).await?;
            }
            Inspection::Missing | Inspection::Found(_, _) => {}
            Inspection::Unavailable => unreachable!("inspect_bound handles unavailable"),
        }
        db.clear_mirror_duplicate(scope, &id)?;
    }
    Ok(())
}

#[derive(Debug, PartialEq)]
enum Progress { Synced, Created, Waiting }

async fn sync(remote: &impl MirrorRemote, db: &LibraryDb, scope: &(String, String), m: &mut SmartMirror, now: i64, title: &str, ids: &[String]) -> Result<Progress> {
    if let Some(id) = m.playlist_id.as_deref()
        && let Inspection::Found(playlist, token) = remote.inspect(id).await?
        && permits(&playlist, &m.marker)
    {
        if m.misses != 0 {
            m.misses = 0;
            db.save_smart_mirror(scope, m)?;
        }
        let (copies, complete) = discover(remote, &m.marker, Some(id)).await?;
        db.record_mirror_copies(scope, m, &copies, complete)?;
        let new_title = (playlist.title != title).then_some(title);
        let description = playlist.description.clone().unwrap_or_default();
        let entries = remote.entries(*playlist, token).await?;
        let wanted: HashSet<_> = ids.iter().map(String::as_str).collect();
        let gone = entries.iter().filter(|(t, _)| !wanted.contains(t.as_str())).map(|(t, set)| {
            Ok((t.clone(), set.clone().context("missing mirror playlist entry ID")?))
        }).collect::<Result<Vec<_>>>()?;
        anyhow::ensure!(!mass_removal(gone.len(), entries.len()), "skipping mass removal of {} of {} entries", gone.len(), entries.len());
        let have: HashSet<_> = entries.iter().map(|(t, _)| t.as_str()).collect();
        let mut seen = HashSet::new();
        let new: Vec<_> = ids.iter().filter(|v| !have.contains(v.as_str()) && seen.insert(v.as_str())).cloned().collect();
        remote.edit(id, &description, new_title, &gone, &new).await?;
        return Ok(Progress::Synced);
    }

    if m.attempted_at.is_some() || m.playlist_id.is_some() {
        let (copies, complete) = discover(remote, &m.marker, None).await?;
        let created = db.created_mirror_ids(scope)?;
        let adopted = copies.iter().find(|id| Some(*id) == m.playlist_id.as_ref())
            .or_else(|| copies.iter().find(|id| created.contains(*id)))
            .or(copies.first());
        if let Some(id) = adopted {
            // Preserve the old ID in the hidden ledger as well as all newly found copies.
            db.record_mirror_copies(scope, m, &[], false)?;
            m.playlist_id = Some(id.clone());
            m.misses = 0;
            db.record_mirror_copies(scope, m, &copies, complete)?;
            db.save_smart_mirror(scope, m)?;
            return Ok(Progress::Created);
        }
        db.record_mirror_copies(scope, m, &copies, complete)?;
        if !complete {
            return Ok(Progress::Waiting);
        }
        // A previously bound copy gets a full recovery window from its first miss.
        if (m.playlist_id.is_some() && m.misses == 0) || m.attempted_at.is_none() {
            m.attempted_at = Some(now);
        }
        m.misses += 1;
        if !can_retry_create(m.attempted_at.unwrap(), m.misses, now) {
            db.save_smart_mirror(scope, m)?;
            return Ok(Progress::Waiting);
        }
    }
    // Persist a new nonce before each non-idempotent request. A lost reply can
    // leave this marker on a playlist even when we never received its ID.
    m.marker = new_marker();
    m.playlist_id = None;
    m.attempted_at = Some(now);
    m.misses = 0;
    db.save_smart_mirror(scope, m)?;
    let id = remote.create(title, &m.marker).await?;
    db.record_mirror_create(scope, &id)?;
    m.playlist_id = Some(id);
    db.save_smart_mirror(scope, m)?;
    Ok(Progress::Created)
}

fn can_retry_create(at: i64, misses: i64, now: i64) -> bool {
    now.saturating_sub(at) >= DAY && misses >= 3
}

fn mass_removal(removed: usize, total: usize) -> bool {
    removed > 20 && removed > total / 2
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::path::PathBuf;

    use super::*;

    #[derive(Default)]
    struct MockRemote {
        // Newest activity first, like YouTube Music. None is an unreadable playlist.
        rows: RefCell<Vec<(String, Option<String>)>>,
        created: RefCell<Vec<String>>,
        deleted: RefCell<Vec<String>>,
    }

    impl MockRemote {
        fn add(&self, id: &str, description: Option<&str>) {
            self.rows.borrow_mut().push((id.to_owned(), description.map(str::to_owned)));
        }
    }

    impl MirrorRemote for MockRemote {
        async fn playlist_ids(&self) -> Result<Vec<String>> {
            Ok(self.rows.borrow().iter().map(|(id, _)| id.clone()).collect())
        }

        async fn inspect(&self, id: &str) -> Result<Inspection> {
            Ok(match self.rows.borrow().iter().find(|(p, _)| p == id) {
                Some((_, Some(description))) => Inspection::Found(Box::new(Collection {
                    id: id.to_owned(), title: "Mirror".into(), description: Some(description.clone()), owned: true,
                    is_album: false, save_id: None, mix: None, subtitle: String::new(), artists: vec![], thumbs: vec![],
                    tracks: vec![], set_ids: vec![], count: None, sorts: vec![],
                }), None),
                Some((_, None)) => Inspection::Unavailable,
                None => Inspection::Missing,
            })
        }

        async fn entries(&self, _: Collection, _: Option<String>) -> Result<Vec<(String, Option<String>)>> { Ok(vec![]) }

        async fn create(&self, _: &str, marker: &str) -> Result<String> {
            self.created.borrow_mut().push(marker.to_owned());
            let id = format!("PLcreated{}", self.created.borrow().len());
            self.add(&id, Some(marker));
            Ok(id)
        }

        async fn edit(&self, _: &str, _: &str, _: Option<&str>, _: &[(String, String)], _: &[String]) -> Result<()> { Ok(()) }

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

    fn mirror(db: &LibraryDb, id: Option<&str>) -> SmartMirror {
        let p = db.list_smart_playlists().unwrap().remove(0);
        let mut m = fresh(p.id);
        m.playlist_id = id.map(str::to_owned);
        m.attempted_at = Some(1);
        m.marker = new_marker();
        db.save_smart_mirror(&scope(), &m).unwrap();
        m
    }

    #[tokio::test]
    async fn bound_wins_and_discovered_copies_stay_hidden_after_restart() {
        let dir = Scratch::new();
        let db = LibraryDb::open(&dir.0).unwrap();
        let remote = MockRemote::default();
        let mut m = mirror(&db, Some("PLbound"));
        let s = scope();
        db.record_mirror_create(&s, "PLreceipt").unwrap();
        remote.add("PLbound", Some(&m.marker));
        remote.add("PLreceipt", Some(&m.marker));
        remote.add("PLhandmade", Some(&format!("my notes\n{}", m.marker)));
        assert_eq!(sync(&remote, &db, &s, &mut m, DAY, "Mirror", &[]).await.unwrap(), Progress::Synced);
        assert_eq!(m.playlist_id.as_deref(), Some("PLbound"));
        assert_eq!(db.mirror_duplicates(&s).unwrap().into_iter().map(|(_, id, _)| id).collect::<Vec<_>>(), ["PLhandmade", "PLreceipt"]);
        assert!(remote.deleted.borrow().is_empty());
        assert_eq!(db.created_mirror_ids(&s).unwrap(), HashSet::from(["PLreceipt".into()]));
        db.record_mirror_create(&s, "PLunbound_receipt").unwrap();
        db.delete_smart_playlist(&m.smart_id).unwrap();
        drop(db);

        let db = LibraryDb::open(&dir.0).unwrap();
        assert_eq!(db.known_mirror_ids().unwrap(), HashSet::from(["PLbound".into(), "PLreceipt".into(), "PLhandmade".into(), "PLunbound_receipt".into()]));
        for id in db.known_mirror_ids().unwrap() {
            assert!(!can_add_manually(&db, &id));
        }
        assert!(can_add_manually(&db, "PLother"));
    }

    #[tokio::test]
    async fn missing_bound_recovers_preferring_receipt_then_oldest() {
        for (receipt, expected) in [(true, "PLnewer"), (false, "PLolder")] {
            let dir = Scratch::new();
            let db = LibraryDb::open(&dir.0).unwrap();
            let remote = MockRemote::default();
            let mut m = mirror(&db, Some("PLgone"));
            let s = scope();
            remote.add("PLnewer", Some(&m.marker));
            remote.add("PLolder", Some(&m.marker));
            if receipt { db.record_mirror_create(&s, "PLnewer").unwrap(); }
            assert_eq!(sync(&remote, &db, &s, &mut m, DAY, "Mirror", &[]).await.unwrap(), Progress::Created);
            assert_eq!(m.playlist_id.as_deref(), Some(expected));
            assert!(remote.created.borrow().is_empty() && remote.deleted.borrow().is_empty());
            assert_eq!(db.mirror_duplicates(&s).unwrap().len(), 1);
            assert!(db.known_mirror_ids().unwrap().contains("PLgone"));
        }
    }

    #[tokio::test]
    async fn recreation_waits_for_both_limits_without_counting_incomplete_scans() {
        for bound in [None, Some("PLgone")] {
            let dir = Scratch::new();
            let db = LibraryDb::open(&dir.0).unwrap();
            let remote = MockRemote::default();
            let mut m = mirror(&db, bound);
            let marker = m.marker.clone();
            let first = if bound.is_some() { 10 * DAY } else { 1 };
            let s = scope();
            remote.add("PLunreadable", None);
            assert_eq!(sync(&remote, &db, &s, &mut m, first, "Mirror", &[]).await.unwrap(), Progress::Waiting);
            assert_eq!(m.misses, 0);
            remote.rows.borrow_mut().clear();
            for now in [first, first + DAY - 1] {
                assert_eq!(sync(&remote, &db, &s, &mut m, now, "Mirror", &[]).await.unwrap(), Progress::Waiting);
            }
            assert_eq!(m.misses, 2);
            assert!(remote.created.borrow().is_empty());
            assert_eq!(sync(&remote, &db, &s, &mut m, first + DAY, "Mirror", &[]).await.unwrap(), Progress::Created);
            assert_ne!(m.marker, marker);
            assert!(has_nonce(&m.marker));
            assert_eq!(db.created_mirror_ids(&s).unwrap(), HashSet::from(["PLcreated1".into()]));
        }
    }

    #[tokio::test]
    async fn pending_delete_only_targets_the_exact_authorized_id_even_with_unreadable_neighbors() {
        for (receipt, clicked, should_delete) in [(false, false, false), (false, true, true), (true, false, true)] {
            let dir = Scratch::new();
            let db = LibraryDb::open(&dir.0).unwrap();
            let remote = MockRemote::default();
            let m = mirror(&db, Some("PLbound"));
            let s = scope();
            if receipt { db.record_mirror_create(&s, "PLbound").unwrap(); }
            remote.add("PLbound", if receipt { None } else { Some(&m.marker) });
            remote.add("PLhandmade", Some(&m.marker));
            remote.add("PLunreadable", None);
            if clicked {
                db.delete_smart_with_mirror(&m.smart_id, false, Some(&s)).unwrap();
            } else {
                db.delete_smart_playlist(&m.smart_id).unwrap();
            }
            let pending = db.smart_mirrors(&s).unwrap().remove(0);
            assert!(pending.pending_delete);
            assert!(delete_pending(&remote, &db, &s, &pending, &db.created_mirror_ids(&s).unwrap(), DAY).await.unwrap());
            assert_eq!(!remote.deleted.borrow().is_empty(), should_delete);
            assert!(remote.deleted.borrow().iter().all(|id| id == "PLbound"));
        }
    }

    #[tokio::test]
    async fn confirmed_extra_deletion_only_targets_selected_duplicates_not_the_binding() {
        let dir = Scratch::new();
        let db = LibraryDb::open(&dir.0).unwrap();
        let remote = MockRemote::default();
        let mut m = mirror(&db, Some("PLbound"));
        for id in ["PLbound", "PLselected", "PLunselected"] { remote.add(id, Some(&m.marker)); }
        let s = scope();
        sync(&remote, &db, &s, &mut m, DAY, "Mirror", &[]).await.unwrap();
        delete_duplicates(&remote, &db, &s, &m.smart_id, &["PLbound".into(), "PLselected".into()]).await.unwrap();
        assert_eq!(*remote.deleted.borrow(), ["PLselected"]);
        assert_eq!(db.mirror_duplicates(&s).unwrap()[0].1, "PLunselected");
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
    fn ambiguous_create_waits_for_both_a_day_and_three_complete_misses() {
        assert!(!can_retry_create(10, 3, DAY + 9));
        assert!(!can_retry_create(10, 2, DAY + 10));
        assert!(can_retry_create(10, 3, DAY + 10));
    }

    #[test]
    fn track_read_error_cannot_be_an_empty_match() {
        let dir = std::env::temp_dir().join(format!("ytm-{}-scratch", uuid::Uuid::new_v4()));
        let db = LibraryDb::open(&dir).unwrap();
        let mut p = crate::smart_playlist::starter_presets(0).remove(0);
        p.rules.clear();
        db.upsert_smart_playlist(&p).unwrap();
        let (playlists, tracks) = inputs(&db, 0).unwrap();
        let stored = playlists.iter().find(|playlist| playlist.id == p.id).unwrap();
        assert!(video_ids(stored, &tracks, 0).is_empty());
        rusqlite::Connection::open(dir.join("library.db")).unwrap().execute("DROP TABLE tracks", []).unwrap();
        assert!(inputs(&db, 0).is_err());
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
