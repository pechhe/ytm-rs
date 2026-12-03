//! Automatic YouTube Music writes use only local, account-scoped provenance. The
//! description marker is a locally generated nonce, never a snapshot playlist ID.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

use anyhow::{Context, Result};
use chrono::NaiveDate;
use ytm_core::series::{self, SmartSeries};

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
        let now = now_unix();
        let day = series::local_date(now);
        let mut bindings: HashMap<_, _> = db.smart_mirrors(scope)?.into_iter().map(|m| (m.smart_id.clone(), m)).collect();
        let mut used = 0;
        const BUDGET: usize = 2;
        for m in bindings.values().filter(|m| m.pending_delete) {
            if used >= BUDGET { break; }
            if self.retry_at.get(&m.smart_id).is_some_and(|at| now < *at) { continue; }
            used += 1;
            match delete(&remote, m, now).await.and_then(|done| {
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
        let mut view = View { more: more || used == BUDGET, ..View::default() };
        for m in db.smart_mirrors(scope)? {
            if let Some(id) = m.playlist_id {
                if !m.pending_delete && self.inspected.contains_key(&m.smart_id) {
                    view.bound.insert(m.smart_id, id.clone());
                }
                view.hidden.insert(id);
            }
        }
        Ok(view)
    }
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

fn fresh(smart_id: String) -> SmartMirror {
    SmartMirror { smart_id, marker: format!("ytm-rs smart mirror: {}", uuid::Uuid::new_v4()), playlist_id: None, attempted_at: None, misses: 0, reconcile: false, pending_delete: false }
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

async fn inspect_bound(remote: &Remote<'_>, id: &str) -> Result<Inspection> {
    match remote.inspect(id).await? {
        Inspection::Unavailable if !remote.playlist_ids().await?.iter().any(|p| p == id) => Ok(Inspection::Missing),
        Inspection::Unavailable => anyhow::bail!("mirror still listed but cannot be read"),
        answer => Ok(answer),
    }
}

/// A recovery scan covers the entire library and only accepts the exact, locally
/// generated nonce on owned playlists. An unreadable candidate can't prove absence.
async fn discover(remote: &Remote<'_>, marker: &str, except: Option<&str>) -> Result<Vec<String>> {
    let mut copies = Vec::new();
    let mut seen = HashSet::new();
    // The library is newest activity first; prefer the oldest listed when unbound.
    for id in remote.playlist_ids().await?.into_iter().rev() {
        if Some(id.as_str()) == except || !seen.insert(id.clone()) { continue; }
        match remote.inspect(&id).await? {
            Inspection::Found(p, _) if permits(&p, marker) => copies.push(id),
            Inspection::Found(_, _) | Inspection::Missing => {}
            Inspection::Unavailable => anyhow::bail!("incomplete mirror discovery"),
        }
    }
    Ok(copies)
}

async fn delete(remote: &Remote<'_>, m: &SmartMirror, now: i64) -> Result<bool> {
    let id = m.playlist_id.as_deref();
    if m.attempted_at.is_some() && (id.is_none() || m.reconcile) {
        let copies = discover(remote, &m.marker, id).await?;
        let found = !copies.is_empty();
        for copy in copies {
            delete_checked(remote, &copy, &m.marker).await?;
        }
        if id.is_none() && !found {
            // A create's reply was lost. Keep its tombstone so a late copy is cleaned up.
            return Ok(false);
        }
    }
    if let Some(id) = id {
        return Ok(delete_checked(remote, id, &m.marker).await? || !recent_create(m, now));
    }
    Ok(true)
}

async fn delete_checked(remote: &Remote<'_>, id: &str, marker: &str) -> Result<bool> {
    if let Inspection::Found(p, _) = inspect_bound(remote, id).await?
        && permits(&p, marker)
    {
        remote.delete(id).await?;
        return Ok(true);
    }
    Ok(false)
}

#[derive(PartialEq)]
enum Progress { Synced, Created, Waiting }

async fn sync(remote: &Remote<'_>, db: &LibraryDb, scope: &(String, String), m: &mut SmartMirror, now: i64, title: &str, ids: &[String]) -> Result<Progress> {
    if let Some(id) = m.playlist_id.as_deref() {
        match inspect_bound(remote, id).await? {
            Inspection::Found(playlist, token) if permits(&playlist, &m.marker) => {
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
                if m.reconcile {
                    for duplicate in discover(remote, &m.marker, Some(id)).await? {
                        delete_checked(remote, &duplicate, &m.marker).await?;
                    }
                }
                return Ok(Progress::Synced);
            }
            // Browse and the library can lag immediately after create, including across a restart.
            _ if recent_create(m, now) => return Ok(Progress::Waiting),
            _ => {
                // The old copy was deleted or is no longer ours. Never change it, even
                // if it later reappears. A fresh marker cannot accidentally reclaim it.
                *m = fresh(m.smart_id.clone());
                db.save_smart_mirror(scope, m)?;
            }
        }
    }
    if let Some(at) = m.attempted_at {
        let copies = discover(remote, &m.marker, None).await?;
        if let Some(id) = copies.into_iter().next() {
            m.playlist_id = Some(id);
            m.reconcile = true;
            db.save_smart_mirror(scope, m)?;
            return Ok(Progress::Created);
        }
        m.misses += 1;
        if !can_retry_create(at, m.misses, now) {
            db.save_smart_mirror(scope, m)?;
            return Ok(Progress::Waiting);
        }
        m.reconcile = true;
    }
    // Save intent before the non-idempotent request. A timeout or process exit can
    // leave this exact marker on a remote playlist even without returning its ID.
    m.attempted_at = Some(now);
    m.misses = 0;
    db.save_smart_mirror(scope, m)?;
    m.playlist_id = Some(remote.create(title, &m.marker).await?);
    db.save_smart_mirror(scope, m)?;
    Ok(Progress::Created)
}

fn recent_create(m: &SmartMirror, now: i64) -> bool {
    m.attempted_at.is_some_and(|at| now.saturating_sub(at) < RETRY)
}

fn can_retry_create(at: i64, misses: i64, now: i64) -> bool {
    now.saturating_sub(at) >= DAY && misses >= 3
}

fn mass_removal(removed: usize, total: usize) -> bool {
    removed > 20 && removed > total / 2
}

#[cfg(test)]
mod tests {
    use super::*;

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
