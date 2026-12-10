//! Copy a Spotify playlist, or Liked Songs, into YouTube Music (spot2ytm, built in).
//!
//! A transfer runs on the network runtime while the app keeps playing: read the
//! Spotify playlist, search YouTube Music for every song a few at a time, search the
//! doubtful ones again, let the user review what's still doubtful, then create a
//! private playlist or like the songs. The UI reads the shared [`Job`] each frame.
//! Progress is saved as it goes, so quitting or losing the connection never repeats work.

mod albums;
mod recording;
pub mod spotify;

#[cfg(test)]
mod matching_live;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use albums::Albums;
use anyhow::{Context, Result, bail};
use futures_util::{StreamExt, stream};

use crate::model::Track as YtTrack;
use crate::ytm;
use crate::ytmapi::Api;
use spotify::{Source, Track};

/// Doubtful songs looked up at once for review (two signed-in searches each). More gets
/// the account rate limited on long lists.
const CONCURRENCY: usize = 8;
/// Songs matched at once. Their searches are signed out (see `search_song`), so they
/// don't count against the account; YouTube refuses some in short bursts, and more at
/// once keeps the rest going meanwhile (16 matched about a third faster than 8).
const SEARCHES: usize = 16;
/// The most songs a YouTube Music playlist holds; longer lists are split into parts.
const PLAYLIST_MAX: usize = 5000;
/// How often progress is written while searching or liking.
const SAVE_EVERY: Duration = Duration::from_secs(5);
/// The credential the Spotify sign-in (`sp_dc` cookie) is saved under.
pub(crate) const VAULT: &str = "spotify sp_dc";

#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum MetadataWriteStage {
    BeforeWrite,
    AfterBaselineCheck,
}

/// How a song came out of the search.
#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Search {
    Pending,
    Found(YtTrack),
    /// A result whose title or artist doesn't match; offered for review.
    Unsure(YtTrack),
    Missing,
    /// Left out during the review.
    Skipped,
}

impl Search {
    pub fn track(&self) -> Option<&YtTrack> {
        match self {
            Search::Found(t) | Search::Unsure(t) => Some(t),
            _ => None,
        }
    }
}

/// Where the songs go.
#[derive(Clone, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
pub enum Dest {
    /// A new private playlist with this name.
    Playlist(String),
    /// The account's Liked Music.
    Liked,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Phase {
    Reading,
    Searching,
    /// Searching the doubtful songs again, with videos.
    Checking,
    /// Waiting for the user to go through `doubts`.
    Review,
    Saving,
    Done,
    Failed(String),
}

impl Phase {
    pub fn running(&self) -> bool {
        !matches!(self, Phase::Done | Phase::Failed(_))
    }
}

/// A song the user picks for: the alternatives found for it and what they chose.
pub struct Doubt {
    pub index: usize,
    pub candidates: Vec<YtTrack>,
    /// Which candidates are videos rather than songs.
    pub videos: Vec<bool>,
    pub decision: Option<Decision>,
    /// A matched song opened for a change: its alternatives are still being searched.
    pub loading: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Decision {
    Keep,
    Pick(usize),
    Skip,
    /// User chose a local audio file to upload on miss.
    Upload,
}

/// A queued local-file upload attached to a Spotify track during review.
#[derive(Clone, Debug)]
pub struct QueuedMissUpload {
    pub track_index: usize,
    pub path: PathBuf,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub cover_url: Option<String>,
    pub liked_at: Option<i64>,
}

/// One item in an Import All / Import Folder / multi-select batch.
#[derive(Clone, Debug)]
pub struct BatchItem {
    pub source: Source,
    pub dest: Dest,
    pub folder_uri: Option<String>,
    pub folder_name: Option<String>,
    pub folder_parent_uri: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct BatchState {
    pub total: usize,
    pub completed: usize,
    pub current_folder: Option<(String, String, Option<String>)>,
    pub remaining: std::collections::VecDeque<BatchItem>,
    pub auto_keep_doubts: bool,
}

pub struct Summary {
    pub added: usize,
    /// Songs that matched the same YouTube Music song as an earlier one.
    pub duplicates: usize,
    /// Liked Music only: songs that were liked already.
    pub already: usize,
    pub playlists: Vec<String>,
    pub elapsed: Duration,
}

pub struct Job {
    /// Adding to Liked Music waits for likes or unlikes the app is still sending.
    pub waiting: bool,
    pub source: Source,
    pub name: String,
    pub dest: Dest,
    pub phase: Phase,
    /// Spotify songs read, of the total.
    pub read: (usize, usize),
    pub read_secs: Option<f32>,
    pub tracks: Vec<Track>,
    pub results: Vec<Search>,
    /// Removed songs and podcast episodes in the Spotify playlist.
    pub not_songs: usize,
    /// When the current search pass started, and how many songs it had left then.
    search_started: Option<(Instant, usize)>,
    pub doubts: Vec<Doubt>,
    albums: Arc<Albums>,
    /// Liking or adding: done, of the total.
    pub saving: (usize, usize),
    /// Liking again the songs YouTube Music dropped: done, of how many.
    pub redo: Option<(usize, usize)>,
    pub summary: Option<Summary>,
    pub paused: bool,
    started: Instant,
    /// Playlists already created, so a resumed transfer doesn't make them twice.
    created: Vec<String>,
    /// Songs added to those playlists so far (a batch at a time).
    added: usize,
    /// Songs this transfer has liked so far.
    liked: usize,
    /// The review is done; a resumed transfer goes straight to adding.
    reviewed: bool,
}

impl Job {
    fn new(source: Source, dest: Dest) -> Self {
        Self {
            name: String::new(), source, dest, phase: Phase::Reading, read: (0, 0), read_secs: None,
            tracks: Vec::new(), results: Vec::new(), not_songs: 0, search_started: None,
            doubts: Vec::new(), albums: Arc::default(), saving: (0, 0), redo: None, waiting: false, summary: None,
            paused: false, started: Instant::now(), created: Vec::new(), added: 0, liked: 0, reviewed: false,
        }
    }

    pub fn searched(&self) -> usize {
        self.results.iter().filter(|r| **r != Search::Pending).count()
    }

    pub fn count(&self, f: impl Fn(&Search) -> bool) -> usize {
        self.results.iter().filter(|r| f(r)).count()
    }

    /// Seconds left in the search, from the pace so far.
    pub fn eta(&self) -> Option<u64> {
        let (at, left_then) = self.search_started?;
        let left = self.results.len() - self.searched();
        let done = left_then.saturating_sub(left);
        let secs = at.elapsed().as_secs_f64();
        (done >= 8 && secs > 1.0).then(|| (left as f64 * secs / done as f64).ceil() as u64)
    }

    /// The doubt shown now: the first without a decision.
    pub fn current_doubt(&self) -> Option<usize> {
        self.doubts.iter().position(|d| d.decision.is_none())
    }
}

/// Whether a Spotify playlist is someone's liked songs under another name, which the
/// transfer offers to add to Liked Music instead of a playlist.
/// Deterministic folder id stored in LibraryDb for a Spotify folder URI.
pub fn folder_db_id(uri: &str) -> String {
    format!("sp-folder:{}", uri.trim())
}

pub fn is_likes(name: &str) -> bool {
    let n = name.trim().to_lowercase();
    matches!(n.as_str(), "liked songs" | "likes")
}

/// The Spotify side: the signed-in account and its library.
#[derive(Clone)]
pub enum Account {
    /// Signed in, not read yet (read when the transfer page or Settings first shows it).
    Unknown,
    SignedOut,
    Loading,
    SignedIn { name: String, library: Vec<spotify::Entry>, folders: Vec<spotify::Folder> },
    Failed(String),
}

/// A transfer that stopped part way, from an earlier run.
#[derive(Clone)]
pub struct Resumable {
    pub source: Source,
    pub name: String,
    pub dest: Dest,
    pub searched: usize,
    pub total: usize,
}

/// A pasted playlist link and what it turned out to be (`None` while it's looked up).
pub type Lookup = (String, Option<Result<spotify::Entry, String>>);

pub struct Transfer {
    pub job: Mutex<Option<Job>>,
    pub account: Mutex<Account>,
    pub resumable: Mutex<Option<Resumable>>,
    pub lookup: Mutex<Option<Lookup>>,
    pub batch: Mutex<BatchState>,
    /// Local files chosen for upload-on-miss during the active review.
    pub miss_uploads: Mutex<Vec<QueuedMissUpload>>,
    /// Spotify sign-in window open.
    pub signing_in: AtomicBool,
    /// Bumped on every sign-in or sign-out, so a slow account read can't undo a newer one.
    account_gen: std::sync::atomic::AtomicU64,
    cancel: AtomicBool,
    /// The YouTube Music sign-in and channel the running job goes to (`Api::epoch`).
    pinned: Mutex<Option<(Arc<Api>, u64)>>,
    job_changed: tokio::sync::Notify,
    data_dir: PathBuf,
    db: Arc<crate::library_db::LibraryDb>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

/// The progress file: everything needed to pick a transfer up again.
#[derive(serde::Serialize, serde::Deserialize)]
struct Saved {
    version: u32,
    key: String,
    name: String,
    dest: Dest,
    tracks: Vec<Track>,
    results: Vec<Search>,
    not_songs: usize,
    created: Vec<String>,
    #[serde(default)]
    added: usize,
    #[serde(default)]
    liked: usize,
    #[serde(default)]
    reviewed: bool,
}

const SAVED_VERSION: u32 = 1;

impl Transfer {
    pub fn new(data_dir: &Path, wake: Arc<dyn Fn() + Send + Sync>, db: Arc<crate::library_db::LibraryDb>) -> Arc<Self> {
        let this = Arc::new(Self {
            job: Mutex::new(None),
            account: Mutex::new(if crate::vault::get(VAULT, data_dir).is_some() { Account::Unknown } else { Account::SignedOut }),
            lookup: Mutex::new(None),
            resumable: Mutex::new(None),
            batch: Mutex::new(BatchState::default()),
            miss_uploads: Mutex::new(Vec::new()),
            signing_in: AtomicBool::new(false),
            account_gen: Default::default(),
            cancel: AtomicBool::new(false),
            pinned: Mutex::new(None),
            job_changed: tokio::sync::Notify::new(),
            data_dir: data_dir.to_owned(),
            db,
            wake,
        });
        *this.resumable.lock().unwrap() = this.find_resumable();
        this
    }

    fn dir(&self) -> PathBuf {
        self.data_dir.join("transfers")
    }

    fn find_resumable(&self) -> Option<Resumable> {
        let newest = std::fs::read_dir(self.dir()).ok()?.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "json")).max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok())?;
        let s: Saved = serde_json::from_slice(&std::fs::read(newest.path()).ok()?).ok()?;
        let source = Source::from_key(&s.key);
        Some(Resumable {
            source,
            name: s.name,
            dest: s.dest,
            searched: s.results.iter().filter(|r| **r != Search::Pending).count(),
            total: s.tracks.len(),
        })
    }

    fn wake(&self) {
        (self.wake)()
    }

    pub fn running(&self) -> bool {
        self.job.lock().unwrap().as_ref().is_some_and(|j| j.phase.running())
    }

    /// Sign the Spotify side in or out; `None` signs out.
    pub fn set_cookie(self: &Arc<Self>, sp_dc: Option<String>, rt: &crate::backend::Backend) {
        match sp_dc {
            Some(c) => {
                if let Err(e) = crate::vault::set(VAULT, &self.data_dir, c.as_bytes()) {
                    *self.account.lock().unwrap() = Account::Failed(crate::tr!("transfer-error-save-sign-in", error = e.to_string()));
                    return;
                }
                self.load_account(rt);
            }
            None => {
                self.account_gen.fetch_add(1, Ordering::Relaxed);
                crate::vault::delete(VAULT, &self.data_dir);
                crate::login::forget(&self.spotify_profile());
                *self.account.lock().unwrap() = Account::SignedOut;
            }
        }
    }

    /// Where the Spotify sign-in window keeps its browser profile.
    pub fn spotify_profile(&self) -> PathBuf {
        self.data_dir.join("webview-spotify")
    }

    fn cookie(&self) -> Option<String> {
        crate::vault::get(VAULT, &self.data_dir).and_then(|b| String::from_utf8(b).ok())
    }

    /// Read the signed-in Spotify account and its playlists.
    pub fn load_account(self: &Arc<Self>, rt: &crate::backend::Backend) {
        let Some(cookie) = self.cookie() else {
            *self.account.lock().unwrap() = Account::SignedOut;
            return;
        };
        *self.account.lock().unwrap() = Account::Loading;
        let generation = self.account_gen.fetch_add(1, Ordering::Relaxed) + 1;
        let this = self.clone();
        rt.spawn(async move {
            let res = async {
                let client = spotify::Client::connect(Some(&cookie), &this.data_dir).await?;
                client.account().await
            }
            .await;
            let mut account = this.account.lock().unwrap();
            if this.account_gen.load(Ordering::Relaxed) != generation {
                return; // signed out or in again meanwhile
            }
            *account = match res {
                Ok(a) => Account::SignedIn { name: a.name, library: a.library, folders: a.folders },
                Err(e) if e.is::<spotify::SignedOut>() => {
                    crate::vault::delete(VAULT, &this.data_dir);
                    Account::Failed(e.to_string())
                }
                Err(e) => {
                    log::warn!("spotify account: {e:#}");
                    Account::Failed(crate::tr!("transfer-error-read-library", error = e.to_string()))
                }
            };
            drop(account);
            this.wake();
        });
    }

    /// Whether a Spotify sign-in is saved: only read, so one Spotify would turn down is
    /// kept (reading the account, `load_account`, drops it).
    pub fn saved(&self) -> bool {
        self.cookie().is_some()
    }

    /// Read the account the first time something shows it.
    pub fn ensure_account(self: &Arc<Self>, rt: &crate::backend::Backend) {
        if matches!(*self.account.lock().unwrap(), Account::Unknown) {
            self.load_account(rt);
        }
    }

    /// Look up a pasted playlist link (once per link), so the page can show what it is.
    pub fn look_up(self: &Arc<Self>, rt: &crate::backend::Backend, link: &str) {
        let link = link.trim().to_owned();
        {
            let mut slot = self.lookup.lock().unwrap();
            if slot.as_ref().is_some_and(|(l, _)| *l == link) {
                return;
            }
            let source = match Source::parse(&link) {
                Ok(s) => s,
                Err(e) => {
                    *slot = (!link.is_empty()).then(|| (link, Some(Err(e.to_string()))));
                    return;
                }
            };
            if source == Source::Liked {
                let entry = spotify::Entry { source, name: crate::tr!("transfer-liked-songs").into(), owner: String::new(), count: None, art: None, folder_uri: None, folder_name: None };
                *slot = Some((link, Some(Ok(entry))));
                return;
            }
            *slot = Some((link.clone(), None));
        }
        let this = self.clone();
        rt.spawn(async move {
            let res = async {
                let Source::Playlist(id) = Source::parse(&link)? else { unreachable!() };
                let client = spotify::Client::connect(this.cookie().as_deref(), &this.data_dir).await?;
                client.playlist_info(&id).await
            }
            .await
            .map_err(|e| e.to_string());
            let mut slot = this.lookup.lock().unwrap();
            if slot.as_ref().is_some_and(|(l, _)| *l == link) {
                *slot = Some((link, Some(res)));
            }
            drop(slot);
            this.wake();
        });
    }

    pub fn set_paused(&self, paused: bool) {
        if let Some(j) = self.job.lock().unwrap().as_mut() {
            j.paused = paused;
        }
        self.job_changed.notify_one();
    }

    /// Stop the transfer (and any remaining batch) and forget its progress.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        *self.batch.lock().unwrap() = BatchState::default();
        self.miss_uploads.lock().unwrap().clear();
        self.job_changed.notify_one();
    }

    /// Queue a local audio file for Upload-on-Miss during review.
    pub fn queue_miss_upload(&self, doubt: usize, path: PathBuf, title: String, artist: String, album: Option<String>) {
        let mut guard = self.job.lock().unwrap();
        let Some(job) = guard.as_mut() else { return };
        let Some(d) = job.doubts.get_mut(doubt) else { return };
        let idx = d.index;
        let sp = &job.tracks[idx];
        let liked_at = sp.added_at.as_deref().and_then(crate::library_db::parse_iso_timestamp);
        let cover_url = sp.art.clone();
        {
            let mut uploads = self.miss_uploads.lock().unwrap();
            uploads.retain(|u| u.track_index != idx);
            uploads.push(QueuedMissUpload { track_index: idx, path, title, artist, album, cover_url, liked_at });
        }
        d.decision = Some(Decision::Upload);
        if job.current_doubt().is_none() {
            self.job_changed.notify_one();
        }
    }

    /// Start a batch transfer (Import All, Import Folder, or multi-select).
    pub fn start_batch(self: &Arc<Self>, rt: &crate::backend::Backend, items: Vec<BatchItem>, auto_keep_doubts: bool) {
        if self.running() || items.is_empty() {
            return;
        }
        // Also sync all known Spotify folders into LibraryDb so folder hierarchy is preserved.
        if let Account::SignedIn { folders, .. } = &*self.account.lock().unwrap() {
            for f in folders {
                let parent_id = f.parent_uri.as_deref().map(folder_db_id);
                let _ = self.db.upsert_folder(&folder_db_id(&f.uri), &f.name, parent_id.as_deref(), Some(&f.uri));
            }
        }
        let mut remaining: std::collections::VecDeque<BatchItem> = items.into_iter().collect();
        let total = remaining.len();
        let Some(first) = remaining.pop_front() else { return };
        let current_folder = first.folder_uri.as_ref().zip(first.folder_name.as_ref()).map(|(u, n)| (u.clone(), n.clone(), first.folder_parent_uri.clone()));
        *self.batch.lock().unwrap() = BatchState { total, completed: 0, current_folder, remaining, auto_keep_doubts };
        self.start_internal(rt, first.source, first.dest, false);
    }

    /// Close a finished or failed transfer, back to the start screen.
    pub fn dismiss(&self) {
        let mut job = self.job.lock().unwrap();
        if job.as_ref().is_some_and(|j| !j.phase.running()) {
            *job = None;
        }
    }

    /// Record a review decision for the current doubt.
    pub fn decide(&self, doubt: usize, decision: Decision) {
        let mut guard = self.job.lock().unwrap();
        let Some(job) = guard.as_mut() else { return };
        if let Some(d) = job.doubts.get_mut(doubt) {
            d.decision = Some(decision);
            if job.current_doubt().is_none() {
                self.job_changed.notify_one();
            }
        }
    }

    /// Decide a doubt with a song found by hand (a search outside the candidates): it joins
    /// the candidates and is picked.
    pub fn decide_with(&self, doubt: usize, track: YtTrack) {
        {
            let mut guard = self.job.lock().unwrap();
            let Some(job) = guard.as_mut().filter(|j| j.phase == Phase::Review) else { return };
            let Some(d) = job.doubts.get_mut(doubt) else { return };
            let k = match d.candidates.iter().position(|c| c.id == track.id) {
                Some(k) => k,
                None => {
                    // Search results without an album are videos.
                    d.videos.push(track.album.is_none());
                    d.candidates.push(track);
                    d.candidates.len() - 1
                }
            };
            d.loading = false;
            d.decision = Some(Decision::Pick(k));
            if job.current_doubt().is_none() {
                self.job_changed.notify_one();
            }
        }
        self.wake();
    }

    /// Open a song that matched for a change: it joins the review (its current match is
    /// kept unless another is picked) and its alternatives are searched. Returns its place
    /// in the review.
    pub fn edit_match(self: &Arc<Self>, rt: &crate::backend::Backend, index: usize) -> Option<usize> {
        let (track, albums) = {
            let mut guard = self.job.lock().unwrap();
            let job = guard.as_mut()?;
            if let Some(k) = job.doubts.iter().position(|d| d.index == index) {
                return Some(k);
            }
            let track = job.tracks.get(index)?.clone();
            job.doubts.push(Doubt { index, candidates: Vec::new(), videos: Vec::new(), decision: None, loading: true });
            (track, job.albums.clone())
        };
        let (this, api) = (self.clone(), rt.api());
        rt.spawn(async move {
            let found = candidates(&api, &albums, &track).await;
            if let Some(job) = this.job.lock().unwrap().as_mut()
                && let Some(d) = job.doubts.iter_mut().find(|d| d.index == index)
            {
                (d.candidates, d.videos) = found.rows.into_iter().unzip();
                d.loading = false;
            }
            this.wake();
        });
        Some(self.job.lock().unwrap().as_ref()?.doubts.len() - 1)
    }

    /// Confirm the current match for a single song directly from the song list.
    /// Works during Searching, Checking, and Review so obvious matches can be approved inline.
    pub fn confirm_row(&self, index: usize) {
        {
            let mut guard = self.job.lock().unwrap();
            let Some(job) = guard.as_mut() else { return };
            if let Some(Search::Unsure(t)) = job.results.get(index).cloned() {
                job.results[index] = Search::Found(t);
            } else {
                return;
            }
            if let Some(d) = job.doubts.iter_mut().find(|d| d.index == index) {
                d.decision = Some(Decision::Keep);
            }
            if job.phase == Phase::Review && job.current_doubt().is_none() {
                self.job_changed.notify_one();
            }
        }
        self.save();
        self.wake();
    }

    /// Skip a single doubtful or missing song directly from the song list.
    pub fn skip_row(&self, index: usize) {
        {
            let mut guard = self.job.lock().unwrap();
            let Some(job) = guard.as_mut() else { return };
            if !matches!(job.results.get(index), Some(Search::Unsure(_) | Search::Missing)) {
                return;
            }
            job.results[index] = Search::Skipped;
            if let Some(d) = job.doubts.iter_mut().find(|d| d.index == index) {
                d.decision = Some(Decision::Skip);
            }
            if job.phase == Phase::Review && job.current_doubt().is_none() {
                self.job_changed.notify_one();
            }
        }
        self.save();
        self.wake();
    }

    /// Confirm every song currently marked as needing a look (leaving missing songs for review).
    pub fn confirm_all_unsure(&self) -> usize {
        let confirmed = {
            let mut guard = self.job.lock().unwrap();
            let Some(job) = guard.as_mut() else { return 0 };
            let mut count = 0usize;
            for i in 0..job.results.len() {
                if let Search::Unsure(t) = &job.results[i] {
                    job.results[i] = Search::Found(t.clone());
                    if let Some(d) = job.doubts.iter_mut().find(|d| d.index == i) {
                        d.decision = Some(Decision::Keep);
                    }
                    count += 1;
                }
            }
            if count > 0 && job.phase == Phase::Review && job.current_doubt().is_none() {
                self.job_changed.notify_one();
            }
            count
        };
        if confirmed > 0 {
            self.save();
            self.wake();
        }
        confirmed
    }

    /// Keep the current picks for every song not reviewed yet.
    pub fn finish_review(&self) {
        let mut guard = self.job.lock().unwrap();
        let Some(job) = guard.as_mut() else { return };
        for d in &mut job.doubts {
            d.decision.get_or_insert(Decision::Keep);
        }
        self.job_changed.notify_one();
    }

    /// Start a single transfer; `resume` picks up the saved progress for the same source and
    /// destination, otherwise it starts over.
    pub fn start(self: &Arc<Self>, rt: &crate::backend::Backend, source: Source, dest: Dest, resume: bool) {
        if self.running() {
            return;
        }
        // Preserve folder assignment if this single playlist belongs to a Spotify folder.
        let folder = match &*self.account.lock().unwrap() {
            Account::SignedIn { library, folders, .. } => library.iter().find(|e| e.source == source).and_then(|e| {
                let uri = e.folder_uri.clone()?;
                let f = folders.iter().find(|f| f.uri == uri);
                Some((uri, f.map(|x| x.name.clone()).or_else(|| e.folder_name.clone()).unwrap_or_default(), f.and_then(|x| x.parent_uri.clone())))
            }),
            _ => None,
        };
        *self.batch.lock().unwrap() = BatchState { total: 1, completed: 0, current_folder: folder, remaining: Default::default(), auto_keep_doubts: false };
        self.start_internal(rt, source, dest, resume);
    }

    fn start_internal(self: &Arc<Self>, rt: &crate::backend::Backend, source: Source, dest: Dest, resume: bool) {
        if !resume {
            self.forget(&source);
        }
        self.cancel.store(false, Ordering::Relaxed);
        self.miss_uploads.lock().unwrap().clear();
        *self.resumable.lock().unwrap() = None;
        *self.job.lock().unwrap() = Some(Job::new(source, dest));
        let (this, api, http) = (self.clone(), rt.api(), rt.http());
        let rt_clone = rt.clone();
        let ratings = rt.transfer_ratings();
        *self.pinned.lock().unwrap() = Some((api.clone(), ratings.epoch()));
        rt.spawn(async move {
            let res = this.run(&api, &http, &ratings).await;
            let mut next_item: Option<BatchItem> = None;
            {
                let mut guard = this.job.lock().unwrap();
                if let Some(job) = guard.as_mut() {
                    match res {
                        Ok(()) => {
                            let mut batch = this.batch.lock().unwrap();
                            batch.completed += 1;
                            if let Some(next) = batch.remaining.pop_front() {
                                batch.current_folder = next.folder_uri.as_ref().zip(next.folder_name.as_ref()).map(|(u, n)| (u.clone(), n.clone(), next.folder_parent_uri.clone()));
                                next_item = Some(next);
                            }
                        }
                        Err(_) if this.cancel.load(Ordering::Relaxed) => {
                            this.forget(&job.source);
                            *guard = None;
                        }
                        Err(e) => {
                            log::warn!("spotify transfer: {e:#}");
                            let saved = !job.tracks.is_empty();
                            job.phase = Phase::Failed(if saved { crate::tr!("transfer-error-progress-saved", error = e.to_string()) } else { e.to_string() });
                            drop(guard);
                            *this.resumable.lock().unwrap() = this.find_resumable();
                        }
                    }
                }
            }
            if let Some(next) = next_item {
                this.start_internal(&rt_clone, next.source, next.dest, false);
            }
            this.wake();
        });
    }

    fn path(&self, source: &Source) -> PathBuf {
        self.dir().join(format!("{}.json", source.key()))
    }

    fn forget(&self, source: &Source) {
        let _ = std::fs::remove_file(self.path(source));
    }

    /// Throw away a stopped transfer's progress.
    pub fn discard_saved(&self, source: &Source) {
        self.forget(source);
        *self.resumable.lock().unwrap() = self.find_resumable();
    }

    fn save(&self) {
        let saved = {
            let guard = self.job.lock().unwrap();
            let Some(j) = guard.as_ref() else { return };
            if j.tracks.is_empty() {
                return;
            }
            Saved {
                version: SAVED_VERSION,
                key: j.source.key().into_owned(),
                name: j.name.clone(),
                dest: j.dest.clone(),
                tracks: j.tracks.clone(),
                results: j.results.clone(),
                not_songs: j.not_songs,
                created: j.created.clone(),
                added: j.added,
                liked: j.liked,
                reviewed: j.reviewed,
            }
        };
        let path = self.path(&Source::from_key(&saved.key));
        let write = || -> Result<()> {
            std::fs::create_dir_all(self.dir())?;
            let tmp = path.with_extension("json.tmp");
            std::fs::write(&tmp, serde_json::to_vec(&saved)?)?;
            std::fs::rename(&tmp, &path)?;
            Ok(())
        };
        if let Err(e) = write() {
            log::warn!("couldn't save transfer progress: {e:#}");
        }
    }

    fn load_saved(&self, source: &Source) -> Option<Saved> {
        let s: Saved = serde_json::from_slice(&std::fs::read(self.path(source)).ok()?).ok()?;
        (s.version == SAVED_VERSION && s.key == source.key() && s.results.len() == s.tracks.len()).then_some(s)
    }

    fn with_job<R>(&self, f: impl FnOnce(&mut Job) -> R) -> R {
        f(self.job.lock().unwrap().as_mut().expect("transfer job"))
    }

    fn paused(&self) -> Result<bool> {
        if self.cancel.load(Ordering::Relaxed) {
            bail!("cancelled");
        }
        // The rest would go to another account or channel than the part done.
        if self.pinned.lock().unwrap().as_ref().is_some_and(|(api, epoch)| api.epoch() != *epoch) {
            bail!(crate::tr!("transfer-error-account-changed"));
        }
        Ok(self.with_job(|j| j.paused))
    }

    /// Cancelled: stop. Paused: wait here.
    async fn checkpoint(&self) -> Result<()> {
        while self.paused()? {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        Ok(())
    }

    /// The Spotify playlist, or Liked Songs, to copy.
    async fn read_spotify(&self, source: &Source) -> Result<spotify::Playlist> {
        let cookie = self.cookie();
        anyhow::ensure!(cookie.is_some() || *source != Source::Liked, crate::tr!("transfer-error-liked-signed-out"));
        let client = spotify::Client::connect(cookie.as_deref(), &self.data_dir).await?;
        let progress = |done: usize, total: usize| {
            self.with_job(|j| j.read = (done, total));
            self.wake();
        };
        match source {
            Source::Playlist(id) => client.playlist(id, progress).await,
            Source::Liked => client.liked(progress).await,
            Source::Nts(_) => unreachable!("an NTS tracklist isn't read from Spotify"),
        }
    }

    async fn run(&self, api: &Arc<Api>, http: &reqwest::Client, ratings: &crate::backend::TransferRatings) -> Result<()> {
        anyhow::ensure!(api.account().is_some(), crate::tr!("transfer-youtube-sign-in"));
        let source = self.with_job(|j| j.source.clone());

        // ---- read the Spotify side, or pick up saved progress (for the same destination)
        let dest = self.with_job(|j| j.dest.clone());
        match self.load_saved(&source).filter(|s| s.dest == dest) {
            Some(s) => self.with_job(|j| {
                j.read = (s.tracks.len(), s.tracks.len());
                j.name = s.name;
                j.tracks = s.tracks;
                j.results = s.results;
                j.not_songs = s.not_songs;
                j.created = s.created;
                j.added = s.added;
                j.liked = s.liked;
                j.reviewed = s.reviewed;
            }),
            None => {
                let t = Instant::now();
                let mut playlist = match &source {
                    Source::Nts(path) => from_tracklist(&crate::radio::nts::read_episode(http, &self.data_dir, path).await?)?,
                    _ => self.read_spotify(&source).await?,
                };
                // Dev hook: YTM_TRANSFER_LIMIT=<n> keeps the first n songs.
                if let Some(n) = std::env::var("YTM_TRANSFER_LIMIT").ok().and_then(|n| n.parse().ok()) {
                    playlist.tracks.truncate(n);
                }
                self.with_job(|j| {
                    j.read_secs = Some(t.elapsed().as_secs_f32());
                    j.read = (playlist.tracks.len(), playlist.tracks.len());
                    j.results = vec![Search::Pending; playlist.tracks.len()];
                    j.name = playlist.name;
                    j.tracks = playlist.tracks;
                    j.not_songs = playlist.skipped;
                });
                self.save();
            }
        }

        // ---- search YouTube Music; a pass that hits network trouble leaves songs pending for the next
        let albums = self.with_job(|j| {
            j.phase = Phase::Searching;
            j.albums.clone()
        });
        let albums = albums.as_ref();
        self.wake();
        for pass in 0..3 {
            if pass > 0 {
                tokio::time::sleep(Duration::from_secs(3 * pass)).await;
            }
            if self.search_pass(api, albums).await? == 0 {
                break;
            }
        }
        let pending = self.with_job(|j| j.count(|r| *r == Search::Pending));
        anyhow::ensure!(pending == 0, crate::tr!("transfer-error-not-searched", count = pending));

        // ---- search the doubtful songs again, with videos, for the review
        let doubtful: Vec<usize> = self.with_job(|j| {
            j.phase = Phase::Checking;
            if j.reviewed {
                return Vec::new();
            }
            (0..j.results.len()).filter(|&i| matches!(j.results[i], Search::Unsure(_) | Search::Missing)).collect()
        });
        self.wake();
        let tracks: Vec<Track> = self.with_job(|j| doubtful.iter().map(|&i| j.tracks[i].clone()).collect());
        let mut found: Vec<_> = stream::iter(doubtful.iter().copied().zip(tracks))
            .map(|(i, t)| async move {
                if self.checkpoint().await.is_err() {
                    return (i, ReviewCandidates::default());
                }
                (i, candidates(api, albums, &t).await)
            })
            .buffer_unordered(CONCURRENCY)
            .collect()
            .await;
        self.checkpoint().await?;
        found.sort_by_key(|(i, _)| *i);
        self.with_job(|j| {
            for (i, cands) in found {
                // Respect any inline confirm/skip the user already made while scanning or checking.
                if !matches!(j.results[i], Search::Unsure(_) | Search::Missing) {
                    continue;
                }
                // YouTube's results vary between searches, so the second one often has the exact song,
                // or at least a likelier pick than the first.
                let t = &j.tracks[i];
                if let Some(hit) = cands.automatic_pick(t) {
                    j.results[i] = Search::Found(hit.clone());
                    continue;
                }
                if let Some(hit) = cands.default_pick(t, j.results[i].track()) {
                    j.results[i] = Search::Unsure(hit.clone());
                }
                let (candidates, videos) = cands.rows.into_iter().unzip();
                j.doubts.push(Doubt { index: i, candidates, videos, decision: None, loading: false });
            }
        });
        self.save();

        // ---- the user goes through what's still doubtful
        let auto_keep = self.batch.lock().unwrap().auto_keep_doubts;
        if self.with_job(|j| !j.doubts.is_empty()) {
            if !auto_keep {
                self.with_job(|j| j.phase = Phase::Review);
                self.wake();
                while self.with_job(|j| j.current_doubt().is_some()) {
                    self.job_changed.notified().await;
                    self.checkpoint().await?;
                }
            }
            self.with_job(|j| {
                for d in std::mem::take(&mut j.doubts) {
                    match d.decision {
                        Some(Decision::Pick(k)) if k < d.candidates.len() => j.results[d.index] = Search::Found(d.candidates[k].clone()),
                        Some(Decision::Skip) | Some(Decision::Upload) => j.results[d.index] = Search::Skipped,
                        _ => {}
                    }
                }
            });
        }
        self.with_job(|j| j.reviewed = true);
        self.save();

        // ---- add them
        self.with_job(|j| j.phase = Phase::Saving);
        self.wake();
        let (ids, picked, dest) = self.with_job(|j| {
            if j.dest == Dest::Playlist(String::new()) {
                j.dest = Dest::Playlist(match j.source {
                    Source::Nts(_) => j.name.clone(),
                    _ => crate::tr!("transfer-from-spotify", name = j.name.as_str()),
                });
            }
            let mut seen = HashSet::new();
            let ids: Vec<String> = j.results.iter().filter_map(Search::track).filter(|t| seen.insert(t.id.clone())).map(|t| t.id.clone()).collect();
            (ids, j.results.iter().filter(|r| r.track().is_some()).count(), j.dest.clone())
        });
        let miss_uploads: Vec<QueuedMissUpload> = std::mem::take(&mut *self.miss_uploads.lock().unwrap());
        anyhow::ensure!(!ids.is_empty() || !miss_uploads.is_empty(), crate::tr!("transfer-error-none-found"));
        let duplicates = picked.saturating_sub(ids.len());
        // Dev hook: YTM_TRANSFER_DRY=1 does everything but add the songs.
        let dry = std::env::var_os("YTM_TRANSFER_DRY").is_some();
        let mut skipped_ratings = HashSet::new();
        let (playlists, already) = match &dest {
            _ if dry => (Vec::new(), 0),
            Dest::Playlist(title) => {
                if ids.is_empty() {
                    let created = ytm::create_playlist(api, title, None).await.context(crate::tr!("transfer-error-create"))?;
                    (vec![created], 0)
                } else {
                    (self.create_playlists(api, title, &ids).await?, 0)
                }
            }
            Dest::Liked => {
                let (already, skipped) = self.like_all(api, ratings, &ids).await?;
                skipped_ratings = skipped;
                (Vec::new(), already)
            }
        };

        // ---- Persist rich Spotify metadata (liked_at, album, release_year, uri) into LibraryDb
        let is_liked = dest == Dest::Liked;
        let (from, pairs): (String, Vec<(Track, YtTrack)>) = self.with_job(|j| {
            let pairs = j.tracks
                .iter()
                .zip(j.results.iter())
                .filter_map(|(sp, res)| res.track().map(|yt| (sp.clone(), yt.clone())))
                .collect();
            (j.name.clone(), pairs)
        });
        // An NTS tracklist has none of Spotify's (when liked or added, album, release year)
        // to keep; its songs came from a radio show, as the songs "What's this song?" names.
        let origin = if matches!(source, Source::Nts(_)) {
            crate::smart_playlist::Source::Radio
        } else {
            self.persist_spotify_metadata(
                &pairs, ratings, &skipped_ratings,
                #[cfg(test)]
                |_| {},
            );
            crate::smart_playlist::Source::Spotify
        };
        for (_, yt) in &pairs {
            let _ = self.db.record_origin(&yt.id, origin, &from);
        }

        // ---- Persist imported Spotify folder hierarchy and assign created YTM playlists
        if !dry && !playlists.is_empty() {
            let folder = self.batch.lock().unwrap().current_folder.clone();
            if let Some((folder_uri, folder_name, parent_uri)) = folder {
                let fid = folder_db_id(&folder_uri);
                let pid = parent_uri.as_deref().map(folder_db_id);
                let _ = self.db.upsert_folder(&fid, &folder_name, pid.as_deref(), Some(&folder_uri));
                for pl_id in &playlists {
                    let _ = self.db.assign_playlist_to_folder(&fid, pl_id);
                }
            }
        }

        // ---- Process any Upload-on-Miss local files queued during review
        let mut uploaded_now = 0usize;
        if !dry && !miss_uploads.is_empty() {
            let target_pl = playlists.first().cloned();
            let mut any_pending = false;
            for item in miss_uploads {
                let req = crate::uploader::UploadRequest {
                    epoch: ratings.epoch(),
                    path: item.path,
                    meta: crate::uploader::TagMetadata {
                        title: item.title,
                        artist: item.artist,
                        album: item.album,
                        cover_url: item.cover_url,
                    },
                    dest_playlist_id: target_pl.clone(),
                    like_after: is_liked,
                    liked_at: item.liked_at,
                };
                match crate::uploader::upload_with_post_actions(api, http, &self.db, req).await {
                    Ok(crate::uploader::UploadOutcome::LinkedExisting(_)) => uploaded_now += 1,
                    Ok(crate::uploader::UploadOutcome::QueuedPending(_)) => {
                        uploaded_now += 1;
                        any_pending = true;
                    }
                    Err(e) => log::warn!("upload-on-miss failed: {e:#}"),
                }
            }
            if any_pending {
                let wake = self.wake.clone();
                crate::uploader::spawn_pending_watcher(api.clone(), self.db.clone(), move |_| wake());
            }
        }

        let elapsed = self.with_job(|j| j.started.elapsed());
        self.with_job(|j| {
            let added = if dest == Dest::Liked && !dry { j.liked + uploaded_now } else { ids.len() + uploaded_now };
            j.summary = Some(Summary { added, duplicates, already, playlists, elapsed });
            j.phase = Phase::Done;
        });
        self.forget(&source);
        Ok(())
    }

    /// One pass over the pending songs; returns how many are still pending (failed).
    async fn search_pass(&self, api: &Api, albums: &Albums) -> Result<usize> {
        let todo: Vec<(usize, Track)> = self.with_job(|j| {
            let todo: Vec<(usize, Track)> = (0..j.tracks.len()).filter(|&i| j.results[i] == Search::Pending).map(|i| (i, j.tracks[i].clone())).collect();
            j.search_started = Some((Instant::now(), todo.len()));
            todo
        });
        let mut results = stream::iter(todo)
            .map(|(i, t)| async move {
                if let Err(e) = self.checkpoint().await {
                    return (i, Err(e));
                }
                (i, search_song(api, albums, &t).await)
            })
            .buffer_unordered(SEARCHES);
        let (mut failed, mut last_save, mut last_wake) = (0, Instant::now(), Instant::now());
        while let Some((i, res)) = results.next().await {
            self.checkpoint().await?;
            let result = match res {
                Ok(Some((t, true))) => Search::Found(t),
                Ok(Some((t, false))) => Search::Unsure(t),
                Ok(None) => Search::Missing,
                Err(e) if signed_out(&e) => return Err(e.context(crate::tr!("transfer-error-signed-out"))),
                Err(e) => {
                    log::debug!("transfer search: {e:#}");
                    failed += 1;
                    Search::Pending
                }
            };
            self.with_job(|j| j.results[i] = result);
            if last_save.elapsed() > SAVE_EVERY {
                self.save();
                last_save = Instant::now();
            }
            // Repaint about 8 times a second, not once a song.
            if last_wake.elapsed() > Duration::from_millis(120) {
                self.wake();
                last_wake = Instant::now();
            }
        }
        self.save();
        self.wake();
        Ok(failed)
    }

    /// Create the playlist (parts of 5,000 for longer lists) and add the songs a batch at
    /// a time. Progress is saved after each step, so a retry never makes a second
    /// playlist or adds a batch twice.
    async fn create_playlists(&self, api: &Api, title: &str, ids: &[String]) -> Result<Vec<String>> {
        const BATCH: usize = 200;
        let parts: Vec<&[String]> = ids.chunks(PLAYLIST_MAX).collect();
        self.with_job(|j| j.saving = (j.added.min(ids.len()), ids.len()));
        for (n, part) in parts.iter().enumerate() {
            let base = n * PLAYLIST_MAX;
            let id = match self.with_job(|j| j.created.get(n).cloned()) {
                Some(id) => id,
                None => {
                    self.checkpoint().await?;
                    let part_title = if parts.len() > 1 { format!("{title} ({})", n + 1) } else { title.to_owned() };
                    let first = &part[..part.len().min(BATCH)];
                    // Not retried here: one that timed out may still have made the playlist.
                    let id = ytm::create_playlist_with(api, &part_title, first).await.context(crate::tr!("transfer-error-create"))?;
                    self.with_job(|j| {
                        j.created.push(id.clone());
                        j.added = base + first.len();
                        j.saving.0 = j.added;
                    });
                    self.save();
                    self.wake();
                    id
                }
            };
            loop {
                let done = self.with_job(|j| j.added.saturating_sub(base)).min(part.len());
                if done == part.len() {
                    break;
                }
                self.checkpoint().await?;
                let batch = &part[done..(done + BATCH).min(part.len())];
                // Adding skips songs already in the playlist, so a repeated batch is harmless.
                retry(|| ytm::add_videos(api, &id, batch, ytm::Duplicates::Skip)).await.context(crate::tr!("transfer-error-add"))?;
                self.with_job(|j| {
                    j.added = base + done + batch.len();
                    j.saving.0 = j.added;
                });
                self.save();
                self.wake();
            }
        }
        Ok(self.with_job(|j| j.created.clone()))
    }

    fn persist_spotify_metadata(
        &self, pairs: &[(Track, YtTrack)],
        ratings: &crate::backend::TransferRatings, skipped_ratings: &HashSet<String>,
        #[cfg(test)] mut on_stage: impl FnMut(MetadataWriteStage),
    ) {
        for (sp, yt) in pairs {
            let imported_at = sp.added_at.as_deref().and_then(crate::library_db::parse_iso_timestamp);
            let artist_str = if !yt.artist_line().is_empty() { yt.artist_line() } else { sp.artist_line() };
            let album = sp.album.as_deref().or_else(|| yt.album.as_ref().map(|a| a.name.as_str()));
            let art_url = yt.thumbs.last().map(|t| t.url.as_str()).or(sp.art.as_deref());
            #[cfg(test)]
            on_stage(MetadataWriteStage::BeforeWrite);
            let _ = self.db.record_spotify_import(
                &yt.id,
                &yt.title,
                &artist_str,
                album,
                yt.duration.or(sp.duration),
                art_url,
                // Even an ID that never needed a like may have been in a stale Liked Music read.
                || {
                    let liked_at = imported_at.filter(|_| !skipped_ratings.contains(&yt.id) && !ratings.user_changed(&yt.id));
                    #[cfg(test)]
                    on_stage(MetadataWriteStage::AfterBaselineCheck);
                    liked_at
                },
                sp.release_year,
                sp.uri.as_deref(),
                // Matched catalog tracks must not be indexed as uploads.
                false,
            );
            // Spotify's genres go with the album the song was matched on.
            if let Some(album) = spotify_album(sp, yt) {
                let _ = self.db.add_spotify_genres(&album, &sp.genres);
            }
            // If Spotify matched a messy YouTube/label upload (e.g. "Wallace - Tokyo Street [MULEMUSIQ288]"
            // uploaded by "Electronic Love Collective"), preserve Spotify's clean metadata as a
            // local display override without touching playback IDs.
            let sp_artist = sp.artist_line();
            if crate::display_meta::should_save_spotify_override(
                &sp.name,
                &sp_artist,
                &yt.title,
                &yt.artist_line(),
                yt.album.is_some(),
            ) {
                let _ = self.db.set_display_override_if_absent(
                    &yt.id,
                    Some(&sp.name),
                    Some(&sp_artist),
                    sp.album.as_deref(),
                );
            }
        }
        crate::display_meta::sync_from_db(&self.db);
    }

    /// Don't overlap app batches while transferring likes, but let them run during a
    /// pause. Recheck the pause/account after waiting for the lock as well.
    async fn like_checkpoint(&self, turn: &mut Option<tokio::sync::MutexGuard<'static, ()>>) -> Result<()> {
        loop {
            if self.paused()? {
                *turn = None;
                self.checkpoint().await?;
            }
            if turn.is_some() {
                return Ok(());
            }
            *turn = self.lock_likes().await?;
        }
    }

    /// Yield a deferred turn on pause, and stop immediately on cancel.
    async fn like_interrupted(&self) -> Result<()> {
        while !self.paused()? {
            self.job_changed.notified().await;
        }
        Ok(())
    }

    async fn lock_likes(&self) -> Result<Option<tokio::sync::MutexGuard<'static, ()>>> {
        if let Ok(turn) = crate::backend::LIKES.try_lock() {
            return Ok(Some(turn));
        }
        self.with_job(|j| j.waiting = true);
        self.wake();
        let turn = tokio::select! {
            interrupt = self.like_interrupted() => interrupt.map(|()| None),
            turn = crate::backend::LIKES.lock() => Ok(Some(turn)),
        };
        self.with_job(|j| j.waiting = false);
        turn
    }

    /// Like every song that isn't liked yet, oldest first, so Liked Music ends up in
    /// Spotify's order (newest at the top). Returns how many were liked before the
    /// transfer and the IDs skipped out of respect for user ratings. Resuming
    /// skips what's liked by then, this transfer's likes included.
    async fn like_all(&self, api: &Api, ratings: &crate::backend::TransferRatings, ids: &[String]) -> Result<(usize, HashSet<String>)> {
        let mut turn = None;
        self.like_checkpoint(&mut turn).await?;
        let read_liked = || async {
            let lm = retry(|| ytm::playlist(api, "LM", true, Some(20_000))).await.context(crate::tr!("transfer-error-read-liked"))?;
            anyhow::Ok(lm.tracks.into_iter().map(|t| t.id).collect::<HashSet<String>>())
        };
        let liked = read_liked().await?;
        let todo: Vec<&String> = ids.iter().rev().filter(|id| !liked.contains(*id)).collect();
        log::debug!("transfer: {} matched, Liked Music lists {}, {} of the matched already in it, {} to like", ids.len(), liked.len(), ids.len() - todo.len(), todo.len());
        let earlier = self.with_job(|j| {
            j.saving = (j.liked, j.liked + todo.len());
            j.liked
        });
        let mut last_save = Instant::now();
        let mut skipped = HashSet::new();
        for id in &todo {
            if self.like_one(api, ratings, &mut turn, id, true).await? {
                tokio::time::sleep(crate::backend::LIKE_GAP).await;
            } else {
                skipped.insert(*id);
                self.with_job(|j| j.saving.1 -= 1);
            }
            if last_save.elapsed() > SAVE_EVERY {
                self.save();
                last_save = Instant::now();
            }
        }
        // Look again: YouTube Music drops some likes it answered as taken, and songs unliked
        // just before were skipped above as liked. Like what's missing once more. (Songs
        // that can't be played are liked but never listed; liking them again is harmless.)
        // Again while that gets anywhere (unplayable songs stay missing).
        let (mut gone, mut before) = (0, usize::MAX);
        for round in 0..3 {
            tokio::time::sleep(Duration::from_secs(2)).await;
            self.like_checkpoint(&mut turn).await?;
            let now = read_liked().await?;
            let missing: Vec<&String> = ids.iter().rev().filter(|id| !now.contains(*id) && !skipped.contains(*id)).collect();
            if round == 0 {
                // Of those, the ones skipped as liked count as liked by this transfer now.
                gone = missing.iter().filter(|id| liked.contains(**id)).count();
                self.with_job(|j| j.saving.1 += gone);
            }
            log::debug!("transfer: re-check {round}: Liked Music lists {}, {} missing ({gone} skipped as liked)", now.len(), missing.len());
            if missing.is_empty() || missing.len() >= before {
                break;
            }
            before = missing.len();
            self.with_job(|j| j.redo = Some((0, missing.len())));
            self.wake();
            for (i, id) in missing.iter().enumerate() {
                let count = round == 0 && liked.contains(*id);
                if self.like_one(api, ratings, &mut turn, id, count).await? {
                    tokio::time::sleep(crate::backend::LIKE_GAP).await;
                } else {
                    skipped.insert(*id);
                    if count {
                        self.with_job(|j| j.saving.1 -= 1);
                    }
                }
                self.with_job(|j| j.redo = Some((i + 1, missing.len())));
            }
        }
        self.with_job(|j| j.redo = None);
        self.save();
        Ok(((ids.len() - todo.len() - gone).saturating_sub(earlier), skipped.into_iter().cloned().collect()))
    }

    /// Like one song; `count`: it adds to the transfer's liked songs (not when it's one
    /// liked once already that YouTube Music dropped). False when a user rating wins.
    async fn like_one(
        &self, api: &Api, ratings: &crate::backend::TransferRatings,
        turn: &mut Option<tokio::sync::MutexGuard<'static, ()>>, id: &str, count: bool,
    ) -> Result<bool> {
        let (mut tries, mut hung) = (0, 0);
        loop {
            self.like_checkpoint(turn).await?;
            let Some(crate::backend::TransferLike { done, waits }) = ratings.try_like(id) else {
                log::info!("transfer: skipped {id}: you changed this rating or an edit is still pending");
                return Ok(false);
            };
            if !waits.is_empty() {
                // Older discovering batches may need LIKES. Keep our place in the
                // rating queue, not the lock; pause/Stop drops that place too.
                *turn = None;
                tokio::select! {
                    interrupt = self.like_interrupted() => {
                        interrupt?;
                        continue;
                    }
                    () = crate::backend::wait_for_rating_writes(waits) => {}
                }
                *turn = self.lock_likes().await?;
                if self.paused()? || turn.is_none() {
                    continue;
                }
                if ratings.user_changed(id) {
                    log::info!("transfer: skipped {id}: you changed this rating or an edit is still pending");
                    return Ok(false);
                }
            }
            // Refusals are held seconds before they're answered: send a slow one again
            // right away (it isn't a refusal yet, so no pause).
            let sent = tokio::time::timeout(crate::backend::LIKE_WAIT, ytm::set_like(api, ratings.epoch(), id, true)).await;
            drop(done);
            let Ok(sent) = sent else {
                log::debug!("like {id}: no answer in {:?}; sending it again", crate::backend::LIKE_WAIT);
                hung += 1;
                if hung == 10 {
                    bail!(crate::tr!("transfer-error-not-answering"));
                }
                continue;
            };
            tries += 1;
            match sent {
                Ok(()) => break,
                Err(e) if signed_out(&e) => return Err(e.context(crate::tr!("transfer-error-signed-out"))),
                Err(e) if tries < 4 => {
                    log::debug!("like {id}: {e:#}");
                    tokio::time::sleep(Duration::from_millis(800 * tries)).await;
                }
                Err(e) => return Err(e.context(crate::tr!("transfer-error-like"))),
            }
        }
        if count {
            self.with_job(|j| {
                j.liked += 1;
                j.saving.0 = j.liked;
            });
        }
        self.wake();
        let n = self.with_job(|j| j.liked);
        if count && n.is_multiple_of(25) {
            log::debug!("transfer: {n} liked");
        }
        Ok(true)
    }
}

/// An NTS episode's tracklist as a playlist to copy: each row that names a song, as a song
/// search looks for it (see `ytm_core::nts::song_of`); the rest (unreleased "ID"s) left
/// out, as Spotify's removed songs are. Named as the playlist made of it will be.
fn from_tracklist(ep: &ytm_core::nts::Episode) -> Result<spotify::Playlist> {
    let tracks: Vec<Track> = ep
        .tracklist
        .iter()
        .filter_map(ytm_core::nts::song_of)
        .map(|song| Track { name: song.title, artists: song.artists, ..Track::default() })
        .collect();
    anyhow::ensure!(!tracks.is_empty(), crate::tr!("transfer-error-no-tracklist"));
    Ok(spotify::Playlist { name: ep.playlist_name(), skipped: ep.tracklist.len() - tracks.len(), tracks })
}

/// A signed-in request, tried up to three times: YouTube Music now and then refuses one
/// (a 403 or a timeout) and takes the same request a moment later.
async fn retry<T, F: std::future::Future<Output = Result<T>>>(mut f: impl FnMut() -> F) -> Result<T> {
    let mut tries = 0;
    loop {
        tries += 1;
        match f().await {
            Err(e) if tries < 3 && !signed_out(&e) => {
                log::debug!("transfer: {e:#}; retrying");
                tokio::time::sleep(Duration::from_millis(1000 * tries)).await;
            }
            r => return r,
        }
    }
}

fn signed_out(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.downcast_ref::<crate::ytmapi::ApiError>().is_some_and(|a| a.status == 401))
}

/// What to search for, best first: the plain title and the main artist, the way a
/// person types it ("GO The Kid LAROI"), then everything Spotify lists. YouTube Music
/// answers a query full of "(feat. ...)" and every featured artist with the featured
/// artist's other songs, not the song.
fn queries(t: &Track) -> Vec<String> {
    let title = plain_title(&t.name);
    let first = t.artists.first().map(String::as_str).unwrap_or_default();
    let mut out = vec![format!("{title} {first}").trim().to_owned()];
    let full = format!("{} {}", t.name, t.artists.join(" ")).trim().to_owned();
    if !out.contains(&full) {
        out.push(full);
    }
    out
}

/// The title without "(feat. ...)", "[Remastered]" or " - 2011 Remaster".
fn plain_title(s: &str) -> &str {
    let cut = s.find(['(', '[']).into_iter().chain(s.find(" - ")).min().unwrap_or(s.len());
    match s[..cut].trim() {
        "" => s.trim(),
        t => t,
    }
}

/// The best result for a Spotify track, and whether it's surely the same song.
/// Look on the named album before using search: Songs search can omit catalog tracks
/// that the album page lists. YouTube's top hit is sometimes another song by the same
/// artist or someone's cover, so search results are ranked by title and artist and the top hit only
/// wins ties. The fuller query runs only when the plain one finds nothing sure.
///
/// Searched signed out first: YouTube refuses far fewer of those (about 1 in 20 against
/// a quarter or more of an account's when it's busy), and a refusal costs only that
/// search. Signed-out results miss some major-label releases, so a song still not
/// found surely gets one signed-in search before settling.
async fn search_song(api: &Api, albums: &Albums, t: &Track) -> Result<Option<(YtTrack, bool)>> {
    search_with_album(t, albums.find(api, t, false).await, search_song_by_title(api, t)).await
}

async fn search_with_album(
    t: &Track,
    album: albums::AlbumRows,
    title_search: impl Future<Output = Result<Option<(YtTrack, bool)>>>,
) -> Result<Option<(YtTrack, bool)>> {
    match album.rows.as_slice() {
        [song] if !album.incomplete && !song.has_video() => Ok(Some((song.clone(), true))),
        // An album can list the official video without its song. Give the song
        // search the chance to find that version before falling back to the video.
        [video] if !album.incomplete => Ok(match title_search.await {
            Ok(Some((hit, true))) if !hit.has_video() => Some((hit, true)),
            _ => Some((video.clone(), true)),
        }),
        [] => title_search.await.map(|found| found.map(|(hit, clean)| (hit, clean && !album.incomplete))),
        rows => Ok(preferred_default(rows.iter(), t).map(|hit| (hit.clone(), false))),
    }
}

async fn search_song_by_title(api: &Api, t: &Track) -> Result<Option<(YtTrack, bool)>> {
    let mut hits: Vec<YtTrack> = Vec::new();
    let add = |hits: &mut Vec<YtTrack>, found: Vec<YtTrack>| {
        let new: Vec<YtTrack> = found.into_iter().filter(|h| !hits.iter().any(|x| x.id == h.id)).collect();
        hits.extend(new);
    };
    let queries = queries(t);
    for q in &queries {
        let found = match ytm::search_songs_in_english(api, q, false).await {
            Ok(found) => found,
            // Refused even after retries: the account's search may still answer.
            Err(e) => {
                log::debug!("transfer: signed-out search refused ({e:#}); searching signed in");
                ytm::search_songs_in_english(api, q, true).await?
            }
        };
        add(&mut hits, found);
        if let Some(b) = best(&hits, t).filter(|(_, sure)| *sure) {
            return Ok(Some(b));
        }
    }
    if api.account().is_some() {
        match ytm::search_songs_in_english(api, &queries[0], true).await {
            Ok(found) => add(&mut hits, found),
            Err(e) if hits.is_empty() => return Err(e),
            Err(e) => log::debug!("transfer: signed-in search: {e:#}"),
        }
    }
    Ok(best(&hits, t))
}

fn best(hits: &[YtTrack], t: &Track) -> Option<(YtTrack, bool)> {
    // max_by_key keeps the last of equal scores, so walk from the bottom up.
    let hit = hits.iter().rev().max_by_key(|h| score(h, t))?;
    Some((hit.clone(), matches(hit, t)))
}

#[derive(Default)]
struct ReviewCandidates {
    rows: Vec<(YtTrack, bool)>,
    album_uncertain: bool,
}

// Prefer songs to videos only among matching recordings, not when the audio is a different version.
fn default_rank(hit: &YtTrack, t: &Track) -> (bool, bool, (i32, bool, bool, i32, i32)) {
    let score @ (_, matching_song, matching_recording, ..) = score(hit, t);
    (matching_recording, matching_song, score)
}

fn preferred_default<'a>(rows: impl DoubleEndedIterator<Item = &'a YtTrack>, t: &Track) -> Option<&'a YtTrack> {
    rows.rev().max_by_key(|hit| default_rank(hit, t))
}

impl ReviewCandidates {
    fn default_pick(&self, t: &Track, current: Option<&YtTrack>) -> Option<&YtTrack> {
        preferred_default(self.rows.iter().map(|(hit, _)| hit), t)
            .filter(|hit| current.is_none_or(|cur| default_rank(hit, t) > default_rank(cur, t)))
    }

    fn automatic_pick(&self, t: &Track) -> Option<&YtTrack> {
        if self.album_uncertain {
            return None;
        }
        // Display order pins the album rows. Automatic picks still favor songs.
        self.rows.iter().rev().map(|(h, _)| h).max_by_key(|h| score(h, t)).filter(|h| matches(h, t))
    }
}

/// Include the album rows even if neither of the review searches returns them.
async fn candidates(api: &Api, albums: &Albums, t: &Track) -> ReviewCandidates {
    let q = queries(t).swap_remove(0);
    candidates_with(t, |wait| albums.find(api, t, wait), ytm::search_songs_in_english(api, &q, true), ytm::search_tracks_signed_in(api, &q, ytm::Filter::Videos)).await
}

async fn candidates_with<A: Future<Output = albums::AlbumRows>>(
    t: &Track,
    album: impl FnOnce(bool) -> A,
    songs: impl Future<Output = Result<Vec<YtTrack>>>,
    videos: impl Future<Output = Result<Vec<YtTrack>>>,
) -> ReviewCandidates {
    // These tracks are already doubtful: give a transient album lookup its
    // single retry before committing them to review, alongside the searches.
    let (album, songs, videos) = tokio::join!(album(true), songs, videos);
    let mut choices = rank_candidates(album.rows, songs.unwrap_or_default(), videos.unwrap_or_default(), t);
    choices.album_uncertain |= album.incomplete;
    choices
}

fn rank_candidates(album: Vec<YtTrack>, songs: Vec<YtTrack>, videos: Vec<YtTrack>, t: &Track) -> ReviewCandidates {
    use std::cmp::Reverse;

    let mut out: Vec<(YtTrack, bool)> = album.into_iter().map(|h| { let video = h.has_video(); (h, video) }).collect();
    let pinned = out.len();
    let mut append = |hits: Vec<YtTrack>, limit, video| {
        let mut added = 0;
        for mut hit in hits {
            if out.iter().any(|(h, _)| h.id == hit.id) {
                continue;
            }
            hit.video |= video;
            let is_video = hit.has_video();
            out.push((hit, is_video));
            added += 1;
            if added == limit {
                break;
            }
        }
    };
    append(songs, 5, false);
    append(videos, 3, true);
    out[pinned..].sort_by_key(|(h, _)| Reverse(score(h, t)));
    ReviewCandidates { rows: out, album_uncertain: pinned > 1 }
}

/// Whether a result is surely the track: its title, recording, and artists (or, when
/// YouTube writes the main artist in another script, the same length to a few seconds).
fn matches(hit: &YtTrack, t: &Track) -> bool {
    matches_with_title(hit, t, title_score(hit, t))
}

fn matches_with_title(hit: &YtTrack, t: &Track, title: i32) -> bool {
    let same_length = gap(hit, t).is_some_and(|g| g <= 3);
    title > 0 && !too_long_or_short(hit, t) && (!hit.has_video() || (same_length && title == 4))
        && (artist_matches(hit, t) || (same_length && other_script(hit, t))) && recording::same_recording(hit, t)
}

/// 4 for the same title, 3 for one a letter or so off ("Mais Que Nada" for "Mas Que
/// Nada"), 2 when one holds the other. YouTube writes Japanese and other titles as
/// "はつこい - Hatsukoi": either half may be the Spotify title.
fn title_score(hit: &YtTrack, t: &Track) -> i32 {
    let exact = recording::exact_title(&t.name);
    let want = base_title(&t.name);
    let parts = std::iter::once(hit.title.as_str()).chain(hit.title.split(" - "));
    parts
        .map(|part| {
            let exact_part = recording::exact_title(part);
            if !exact.is_empty() && exact_part == exact {
                return 4;
            }
            let got = base_title(part);
            // Fuzzy title matching must not erase Japanese voicing (even inside an
            // unrecognized parenthetical that the Latin heuristic would drop).
            match () {
                _ if want.is_empty() || got.is_empty() || !exact.is_ascii() || !exact_part.is_ascii() => 0,
                _ if want == got => 4,
                _ if similar(&want, &got) => 3,
                _ if want.contains(&got) || got.contains(&want) => 2,
                _ => 0,
            }
        })
        .max()
        .unwrap_or(0)
}

/// At most one edit per seven letters, for titles of six letters or more.
fn similar(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let longest = a.len().max(b.len());
    if a.len().min(b.len()) < 6 || a.len().abs_diff(b.len()) * 7 > longest {
        return false;
    }
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut diag = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let next = (diag + (ca != cb) as usize).min(row[j] + 1).min(row[j + 1] + 1);
            diag = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()] * 7 <= longest
}

fn artist_matches(hit: &YtTrack, t: &Track) -> bool {
    t.artists.first().is_some_and(|a| same_artist(hit, recording::primary_name(a)))
}

/// Whether a result credits this artist: by name, give or take "The" and a typo, or as
/// part of a group ("The Miracles" for "Smokey Robinson & The Miracles").
fn same_artist(hit: &YtTrack, artist: &str) -> bool {
    let name = |s: &str| {
        let s = s.trim();
        norm(s.get(..4).filter(|p| p.eq_ignore_ascii_case("the ")).map_or(s, |_| &s[4..]))
    };
    let (want, line) = (name(artist), norm(&hit.artist_line()));
    let members: Vec<String> = recording::artist_names(artist).map(name).collect();
    !want.is_empty()
        && (line.contains(&want)
            || hit.artists.iter().map(|a| name(recording::primary_name(&a.name))).any(|got| similar(&want, &got) || (members.len() > 1 && members.contains(&got))))
}

/// One side names the artist in Latin letters and the other doesn't ("Junko Yagami" and
/// "八神純子"), so the names can't be compared.
fn other_script(hit: &YtTrack, t: &Track) -> bool {
    let latin = |s: &str| s.chars().any(|c| c.is_ascii_alphabetic());
    latin(&t.artist_line()) != latin(&hit.artist_line())
}

/// How many seconds apart the two lengths are, when both are known.
fn gap(hit: &YtTrack, t: &Track) -> Option<u32> {
    Some(hit.duration?.abs_diff(t.duration?))
}

/// A different recording (a live take, an extended mix), not just another master.
fn too_long_or_short(hit: &YtTrack, t: &Track) -> bool {
    gap(hit, t).is_some_and(|g| g > 30.max(t.duration.unwrap_or(0) / 5))
}

/// Lowercase alphanumerics, with "(feat. ...)" / " - Remastered" style suffixes cut off.
/// A title that starts with brackets keeps them: "(Sittin' On) the Dock of the Bay".
fn base_title(s: &str) -> String {
    let s = s.trim();
    let from = if s.starts_with(['(', '[']) { s.find([')', ']']).map_or(s.len(), |i| i + 1) } else { 0 };
    let rest = &s[from..];
    let cut = rest.find(['(', '[']).into_iter().chain(rest.find(" - ")).min().map_or(s.len(), |i| from + i);
    norm(&s[..cut])
}

/// Lowercase letters and digits, with accents dropped ("RŮDE" is "rude") and full-width
/// forms made plain. Japanese voicing marks stay: they change the word.
fn norm(s: &str) -> String {
    use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};
    use unicode_script::{Script, UnicodeScript};
    let mut latin = false;
    s.replace('&', "and").nfkd().filter(|&c| {
        if is_combining_mark(c) {
            return !latin;
        }
        latin = c.script() == Script::Latin;
        c.is_alphanumeric()
    }).flat_map(char::to_lowercase).nfc().collect()
}

fn score(hit: &YtTrack, t: &Track) -> (i32, bool, bool, i32, i32) {
    let title = title_score(hit, t);
    let mut score = title;
    for (i, artist) in t.artists.iter().enumerate() {
        if same_artist(hit, artist) {
            score += if i == 0 { 3 } else { 1 };
        }
    }
    // The length only says something about a song with the title (or the title in another script).
    score += match gap(hit, t) {
        Some(0..=3) if title > 0 => 3,
        Some(4..=10) if title > 0 => 1,
        _ if too_long_or_short(hit, t) => -3,
        _ => 0,
    };
    // An unrelated song can't be rescued by artist, length or version bonuses.
    // Leave room for a credible spelling variant to beat someone else's cover,
    // but prefer the exact title when both versions are credible.
    let matched = matches_with_title(hit, t, title);
    (title.min(3), matched && !hit.has_video(), matched, title, score)
}

/// The album a matched song is on, to keep Spotify's genres with: only when Spotify gave
/// some and the match names its album's page.
fn spotify_album(sp: &Track, yt: &YtTrack) -> Option<ytm_core::album_list::AlbumInput> {
    let album = yt.album.as_ref()?;
    let id = album.id.as_deref().filter(|id| id.starts_with("MPRE"))?;
    (!sp.genres.is_empty()).then(|| ytm_core::album_list::AlbumInput {
        browse_id: id.to_owned(),
        title: album.name.clone(),
        artist: yt.artists.first().map(|a| a.name.clone()).unwrap_or_default(),
        art_url: yt.thumbs.last().map(|t| t.url.clone()),
        year: sp.release_year,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::LIKES_TEST;
    use crate::library_db::LibraryDbDesktopExt;
    use crate::model::Link;
    use serde_json::{Value, json};

    fn liked_page<'a>(ids: impl IntoIterator<Item = &'a str>) -> Value {
        let rows: Vec<_> = ids.into_iter().map(|id| json!({"musicResponsiveListItemRenderer": {
            "playlistItemData": {"videoId": id},
            "flexColumns": [{"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": id}]}}}]
        }})).collect();
        json!({"contents": {"twoColumnBrowseResultsRenderer": {
            "tabs": [{"tabRenderer": {"content": {"sectionListRenderer": {"contents": [{"musicResponsiveHeaderRenderer": {
                "title": {"runs": [{"text": "Liked Music"}]}
            }}]}}}}],
            "secondaryContents": {"sectionListRenderer": {"contents": [{"musicPlaylistShelfRenderer": {"contents": rows}}]}}
        }}})
    }

    /// A song row of a search answer, as YouTube Music sends it.
    fn song_row(id: &str, title: &str, artist: &str) -> Value {
        let run = |t: &str| json!({"text": t});
        json!({"musicResponsiveListItemRenderer": {
            "playlistItemData": {"videoId": id},
            "flexColumns": [
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [run(title)]}}},
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [run(artist), run(" • "), run("3:58")]}}}
            ]
        }})
    }

    #[tokio::test]
    async fn an_nts_tracklist_is_matched_and_saved_as_a_private_playlist_named_for_the_episode() {
        let dir = std::env::temp_dir().join(format!("ytm-transfer-nts-{}", uuid::Uuid::new_v4()));
        let path = "/shows/soup-to-nuts/episodes/soup-to-nuts-mai-lihn-4th-december-2026";
        // The episode as its page read it: the transfer reads it from there, not from NTS.
        let episode = json!({
            "name": "Soup To Nuts w/ Maï-Linh", "show_alias": "soup-to-nuts", "episode_alias": "soup-to-nuts-mai-lihn-4th-december-2026",
            "broadcast": "2026-12-04T11:00:00+00:00",
            "embeds": {"tracklist": {"results": [
                {"artist": "Vince Watson", "title": "Renaissance", "offset": 380},
                {"artist": "ID", "title": "ID", "offset": 600},
                {"artist": "Basement Jaxx", "title": "Urban Haze", "offset": 940},
                {"artist": "Nobody Known", "title": "Never Released", "offset": 1200}
            ]}}
        });
        crate::radio::nts::keep_for_test(&dir, &ytm_core::nts::episode_url(path).unwrap(), &episode.to_string());
        let transfer = Transfer::new(&dir, Arc::new(|| {}), crate::library_db::LibraryDb::open(&dir).unwrap());
        *transfer.job.lock().unwrap() = Some(Job::new(Source::Nts(path.into()), Dest::Playlist(String::new())));
        // The stub: nothing reaches YouTube Music, and only one playlist may be made.
        let created = Arc::new(Mutex::new(Vec::new()));
        let api = Arc::new(Api::mocked({
            let created = created.clone();
            move |endpoint, body, _| match endpoint {
                "search" => {
                    let q = body["query"].as_str().unwrap_or_default();
                    let rows: Vec<Value> = [("v-renaissance", "Renaissance", "Vince Watson"), ("v-urban-haze", "Urban Haze", "Basement Jaxx")]
                        .into_iter()
                        .filter(|(_, title, _)| q.contains(title))
                        .map(|(id, title, artist)| song_row(id, title, artist))
                        .collect();
                    Ok(json!({"contents": {"tabbedSearchResultsRenderer": {"tabs": [{"tabRenderer": {"content": {"sectionListRenderer": {"contents": [{"musicShelfRenderer": {"contents": rows}}]}}}}]}}}))
                }
                "playlist/create" => {
                    created.lock().unwrap().push(body.clone());
                    Ok(json!({"status": "STATUS_SUCCEEDED", "playlistId": "PL-made"}))
                }
                _ => Ok(json!({})),
            }
        }));
        api.switch_mock_account("A");
        let ratings = crate::backend::TransferRatings::mocked(api.epoch());
        // The one song not found waits for a look, as a Spotify one would: left out.
        let http = reqwest::Client::new();
        let run = transfer.run(&api, &http, &ratings);
        let review = async {
            while transfer.with_job(|j| j.phase != Phase::Review) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert_eq!(transfer.with_job(|j| j.doubts.iter().map(|d| j.tracks[d.index].name.clone()).collect::<Vec<_>>()), ["Never Released"]);
            transfer.decide(0, Decision::Skip);
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(20), async { tokio::join!(run, review) }).await.expect("the transfer must finish");
        result.unwrap();
        let made = created.lock().unwrap().clone();
        assert_eq!(made, [json!({"title": "Soup To Nuts w/ Maï-Linh · Dec 4, 2026", "description": "", "privacyStatus": "PRIVATE", "videoIds": ["v-renaissance", "v-urban-haze"]})]);
        transfer.with_job(|j| {
            assert_eq!(j.phase, Phase::Done);
            // The "ID" row names no song: left out, not searched for.
            assert_eq!((j.tracks.len(), j.not_songs), (3, 1));
            assert_eq!(j.summary.as_ref().unwrap().playlists, ["PL-made"]);
        });
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_nts_episode_is_filed_and_picked_up_by_its_own_key() {
        let source = Source::Nts("/shows/soup-to-nuts/episodes/soup-to-nuts-mai-lihn-4th-december-2026".into());
        assert_eq!(source.key(), "nts.soup-to-nuts.soup-to-nuts-mai-lihn-4th-december-2026");
        assert_eq!(Source::from_key(&source.key()), source);
        assert_eq!(Source::from_key("liked"), Source::Liked);
        assert_eq!(Source::from_key("37i9dQZF1DXcBWIGoYBM5M"), Source::Playlist("37i9dQZF1DXcBWIGoYBM5M".into()));
        let none = ytm_core::nts::Episode { tracklist: vec![ytm_core::nts::TrackRow { artist: "ID".into(), title: "ID".into(), offset_s: None }], ..Default::default() };
        assert!(from_tracklist(&none).is_err());
    }

    fn test_transfer() -> Arc<Transfer> {
        let dir = std::env::temp_dir().join(format!("ytm-transfer-ratings-{}", uuid::Uuid::new_v4()));
        let transfer = Transfer::new(&dir, Arc::new(|| {}), crate::library_db::LibraryDb::open(&dir).unwrap());
        *transfer.job.lock().unwrap() = Some(Job::new(Source::Liked, Dest::Liked));
        transfer
    }

    #[tokio::test(start_paused = true)]
    async fn discovering_batch_defers_unrelated_transfer_likes() {
        let _serial = LIKES_TEST.lock().await;
        let transfer = test_transfer();
        let first_like = Arc::new(tokio::sync::Notify::new());
        let listed = Arc::new(Mutex::new(HashSet::from(["unlike".to_owned()])));
        let api = Api::mocked({
            let (first_like, listed) = (first_like.clone(), listed.clone());
            move |endpoint, body, _| {
                let mut listed = listed.lock().unwrap();
                if endpoint == "browse" {
                    return Ok(liked_page(listed.iter().map(String::as_str)));
                }
                if endpoint == "next" {
                    return Ok(json!({}));
                }
                let id = body["target"]["videoId"].as_str().unwrap();
                match endpoint {
                    "like/like" => {
                        listed.insert(id.to_owned());
                        first_like.notify_one();
                    }
                    "like/removelike" => assert!(listed.remove(id)),
                    _ => panic!("unexpected request: {endpoint} {id}"),
                }
                Ok(json!({"status": "STATUS_SUCCEEDED"}))
            }
        });
        api.switch_mock_account("A");
        let ratings = crate::backend::TransferRatings::mocked(api.epoch());
        let ids: Vec<_> = (0..100).map(|i| format!("song{i}")).collect();
        let (result, ()) = tokio::time::timeout(Duration::from_secs(60), async {
            tokio::join!(transfer.like_all(&api, &ratings, &ids), async {
                first_like.notified().await;
                let batch = ratings.mock_batch_unlike("unlike");
                let (done, failed, _) = crate::backend::like_many(
                    &api, ratings.epoch(), vec!["unlike".into()], false, &Default::default(), |_, _| {},
                ).await;
                assert_eq!(done, ["unlike"]);
                assert!(failed.is_empty());
                drop(batch);
            })
        }).await.expect("the batch and transfer must both finish");
        assert_eq!(result.unwrap(), (0, HashSet::new()));
        assert_eq!(transfer.with_job(|j| j.saving), (100, 100));
        assert_eq!(*listed.lock().unwrap(), ids.into_iter().collect());
        std::fs::remove_dir_all(&transfer.data_dir).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn stopping_a_deferred_like_does_not_wait_for_discovery() {
        let _serial = LIKES_TEST.lock().await;
        let transfer = test_transfer();
        let api = Api::mocked(|endpoint, _, _| panic!("unexpected request: {endpoint}"));
        api.switch_mock_account("A");
        let ratings = crate::backend::TransferRatings::mocked(api.epoch());
        let discovery = ratings.mock_batch_unlike("unlike");
        let mut turn = None;
        let mut like = std::pin::pin!(transfer.like_one(&api, &ratings, &mut turn, "song", true));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(like.as_mut().poll(&mut cx).is_pending());
        assert!(crate::backend::LIKES.try_lock().is_ok(), "discovery must be able to run");
        transfer.cancel();
        let error = tokio::time::timeout(Duration::from_secs(1), like).await
            .expect("Stop must interrupt the wait even with discovery still pending").unwrap_err();
        assert_eq!(error.to_string(), "cancelled");
        assert!(ratings.try_like("song").is_some(), "Stop must release the song's queue position");
        drop(discovery);
        std::fs::remove_dir_all(&transfer.data_dir).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn successive_discoveries_cannot_starve_a_deferred_like() {
        let _serial = LIKES_TEST.lock().await;
        let transfer = test_transfer();
        let api = Api::mocked(|endpoint, body, _| {
            assert_eq!(endpoint, "like/like");
            assert_eq!(body["target"]["videoId"], "song");
            Ok(json!({"status": "STATUS_SUCCEEDED"}))
        });
        api.switch_mock_account("A");
        let ratings = crate::backend::TransferRatings::mocked(api.epoch());
        let mut discovery = ratings.mock_batch_unlike("unlike");
        let mut turn = None;
        let mut like = std::pin::pin!(transfer.like_one(&api, &ratings, &mut turn, "song", true));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(like.as_mut().poll(&mut cx).is_pending());

        let mut completed = false;
        // Allow no moment without a discovery reservation. The current song must
        // finish after its predecessors, not after an endless stream of newcomers.
        for i in 0..100 {
            let later = ratings.mock_batch_unlike(&format!("unlike{i}"));
            drop(discovery);
            discovery = later;
            if let std::task::Poll::Ready(result) = like.as_mut().poll(&mut cx) {
                completed = result.unwrap();
                break;
            }
        }
        assert!(completed, "new discoveries must not repeatedly defer the same like");
        assert_eq!(transfer.with_job(|j| j.liked), 1);
        drop(discovery);
        std::fs::remove_dir_all(&transfer.data_dir).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn verification_after_pause_does_not_restore_a_confirmed_unlike() {
        let _serial = LIKES_TEST.lock().await;
        let transfer = test_transfer();
        let paused = Arc::new(tokio::sync::Notify::new());
        let sent = Arc::new(Mutex::new(Vec::new()));
        let api = Api::mocked({
            let (transfer, paused, sent) = (transfer.clone(), paused.clone(), sent.clone());
            let state = Mutex::new((true, false, false));
            move |endpoint, body, _| {
                let mut state = state.lock().unwrap();
                if endpoint == "browse" {
                    if !state.2 {
                        state.2 = true;
                        transfer.with_job(|j| j.paused = true);
                        paused.notify_one();
                    }
                    return Ok(liked_page(state.0.then_some("song").into_iter().chain(state.1.then_some("new"))));
                }
                let id = body["target"]["videoId"].as_str().unwrap();
                sent.lock().unwrap().push((endpoint.to_owned(), id.to_owned()));
                match (endpoint, id) {
                    ("like/removelike", "song") => state.0 = false,
                    ("like/like", "new") => state.1 = true,
                    ("like/like", "song") => state.0 = true,
                    _ => panic!("unexpected request: {endpoint} {id}"),
                }
                Ok(json!({"status": "STATUS_SUCCEEDED"}))
            }
        });
        api.switch_mock_account("A");
        let ratings = crate::backend::TransferRatings::mocked(api.epoch());
        let ids = ["song".into(), "new".into()];
        let transfer_and_unlike = async {
            tokio::join!(transfer.like_all(&api, &ratings, &ids), async {
                paused.notified().await;
                let _turn = crate::backend::LIKES.lock().await;
                let unlike = ratings.mock_unlike("song");
                ytm::set_like(&api, ratings.epoch(), "song", false).await.unwrap();
                drop(unlike);
                transfer.with_job(|j| j.paused = false);
            })
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(8), transfer_and_unlike).await
            .expect("the pause must let ratings run");
        assert_eq!(*sent.lock().unwrap(), [("like/removelike".into(), "song".into()), ("like/like".into(), "new".into())]);
        let (already, skipped) = result.unwrap();
        assert_eq!(already, 0);
        assert_eq!(transfer.with_job(|j| j.saving), (1, 1));

        let yt = YtTrack { id: "song".into(), title: "Track".into(), ..Default::default() };
        transfer.db.upsert_ytm_track(&yt, false, Some(true)).unwrap();
        transfer.db.upsert_ytm_track(&yt, false, Some(false)).unwrap();
        let sp = Track { added_at: Some("2024-01-01T00:00:00Z".into()), release_year: Some(2023), ..Default::default() };
        transfer.persist_spotify_metadata(&[(sp, yt)], &ratings, &skipped, |_| {});
        let tracks = transfer.db.all_tracks().unwrap();
        assert_eq!(tracks[0].liked_at, None);
        assert_eq!(crate::smart_playlist::LikeLevel::of(&tracks[0]), crate::smart_playlist::LikeLevel::NotLiked);
        assert_eq!(tracks[0].release_year, Some(2023));
        std::fs::remove_dir_all(&transfer.data_dir).unwrap();
    }

    #[test]
    fn spotify_genres_are_kept_with_the_album_the_song_was_matched_on() {
        let transfer = test_transfer();
        let ratings = crate::backend::TransferRatings::mocked(1);
        let album = Link { name: "Mezzanine".into(), id: Some("MPREb_mezz".into()) };
        let song = YtTrack { id: "song".into(), title: "Teardrop".into(), artists: vec![Link { name: "Massive Attack".into(), id: None }], album: Some(album), ..Default::default() };
        let sp = Track { genres: vec!["Trip Hop".into(), "electronica".into()], release_year: Some(1998), ..Default::default() };
        let no_album = YtTrack { id: "other".into(), title: "Other".into(), ..Default::default() };
        transfer.persist_spotify_metadata(&[(sp.clone(), song), (sp, no_album)], &ratings, &HashSet::new(), |_| {});
        let albums = transfer.db.saved_albums().unwrap();
        assert_eq!(albums.len(), 1, "only an album with a page");
        assert_eq!((albums[0].browse_id.as_str(), albums[0].artist.as_str(), albums[0].year, albums[0].saved_at), ("MPREb_mezz", "Massive Attack", Some(1998), None));
        assert_eq!(albums[0].genres.spotify, ["trip hop", "electronica"]);
        std::fs::remove_dir_all(&transfer.data_dir).unwrap();
    }

    #[test]
    fn spotify_metadata_cannot_overwrite_an_unlike_committed_just_before_its_write() {
        let transfer = test_transfer();
        let ratings = crate::backend::TransferRatings::mocked(1);
        let song = YtTrack { id: "song".into(), title: "Song".into(), ..Default::default() };
        let sp = Track { added_at: Some("2024-01-01T00:00:00Z".into()), release_year: Some(2023), ..Default::default() };
        transfer.db.upsert_ytm_track(&song, false, Some(true)).unwrap();
        let mut loved = crate::ui::Loved::load(&transfer.db);
        transfer.persist_spotify_metadata(&[(sp, song.clone())], &ratings, &HashSet::new(), |stage| {
            if stage == MetadataWriteStage::BeforeWrite {
                let _turn = ratings.try_mock_unlike(&song.id).expect("ratings must remain reservable before SQLite");
                loved.confirm_unliked(&transfer.db, std::slice::from_ref(&song.id)).unwrap();
            }
        });
        let tracks = transfer.db.all_tracks().unwrap();
        assert_eq!(tracks[0].liked_at, None, "Spotify metadata must not put the like back");
        assert_eq!(tracks[0].release_year, Some(2023));
        std::fs::remove_dir_all(&transfer.data_dir).unwrap();
    }

    #[test]
    fn non_playing_unlike_reserved_after_the_spotify_baseline_check_clears_the_imported_like() {
        use crate::smart_playlist::LikeLevel;

        let transfer = test_transfer();
        let ratings = crate::backend::TransferRatings::mocked(1);
        let song = YtTrack { id: "song".into(), title: "Song".into(), ..Default::default() };
        let sp = Track { added_at: Some("2024-01-01T00:00:00Z".into()), release_year: Some(2023), ..Default::default() };
        let mut unlike = None;
        transfer.persist_spotify_metadata(&[(sp, song.clone())], &ratings, &HashSet::new(), |stage| {
            if stage == MetadataWriteStage::AfterBaselineCheck {
                unlike = Some(ratings.try_mock_unlike(&song.id).expect("ratings must remain reservable during SQLite writes"));
            }
        });
        let _turn = unlike.expect("the unlike must be reserved before the import commits");
        assert_eq!(LikeLevel::of(&transfer.db.all_tracks().unwrap()[0]), LikeLevel::Liked);

        let mut loved = crate::ui::Loved::load(&transfer.db);
        loved.confirm_unliked(&transfer.db, std::slice::from_ref(&song.id)).unwrap();
        let tracks = transfer.db.all_tracks().unwrap();
        assert_eq!(LikeLevel::of(&tracks[0]), LikeLevel::NotLiked);
        assert_eq!(tracks[0].release_year, Some(2023));
        std::fs::remove_dir_all(&transfer.data_dir).unwrap();
    }

    #[test]
    fn spotify_metadata_contending_for_sqlite_does_not_block_rating_reservations() {
        use std::sync::mpsc;
        use std::time::Duration;

        let transfer = test_transfer();
        let ratings = crate::backend::TransferRatings::mocked(1);
        let song = YtTrack { id: "song".into(), title: "Song".into(), ..Default::default() };
        let sp = Track { added_at: Some("2024-01-01T00:00:00Z".into()), ..Default::default() };
        let mut conn = rusqlite::Connection::open(transfer.data_dir.join("library.db")).unwrap();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).unwrap();

        let reserved = std::thread::scope(|scope| {
            let (writing, at_write) = mpsc::sync_channel(0);
            let (reserve, reserved) = mpsc::channel();
            let (transfer, ratings) = (&transfer, &ratings);
            scope.spawn(move || {
                transfer.persist_spotify_metadata(&[(sp, song)], ratings, &HashSet::new(), |stage| {
                    if stage == MetadataWriteStage::BeforeWrite {
                        writing.send(()).unwrap();
                    }
                });
            });
            at_write.recv().unwrap();
            scope.spawn(move || {
                let _turn = ratings.mock_unlike("unrelated");
                reserve.send(()).unwrap();
            });
            // The SQLite writer is still held, so progress here cannot depend on it.
            let result = reserved.recv_timeout(Duration::from_secs(1));
            tx.rollback().unwrap();
            result
        });
        reserved.expect("rating reservation waited for the Spotify metadata write");
        assert!(transfer.db.all_tracks().unwrap()[0].liked_at.is_some());
        std::fs::remove_dir_all(&transfer.data_dir).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn stale_liked_music_does_not_restore_a_local_unlike_on_import() {
        let _serial = LIKES_TEST.lock().await;
        let transfer = test_transfer();
        let song = YtTrack { id: "song".into(), title: "Song".into(), ..Default::default() };
        transfer.db.upsert_ytm_track(&song, false, Some(true)).unwrap();
        transfer.with_job(|j| {
            j.tracks = vec![Track { added_at: Some("2024-01-01T00:00:00Z".into()), release_year: Some(2023), ..Default::default() }];
            j.results = vec![Search::Found(song.clone())];
        });
        transfer.save();

        let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let first_read = Arc::new(tokio::sync::Notify::new());
        let api = Arc::new(Api::mocked({
            let (reads, first_read) = (reads.clone(), first_read.clone());
            move |endpoint, body, _| match endpoint {
                "browse" => {
                    reads.fetch_add(1, Ordering::Relaxed);
                    first_read.notify_one();
                    Ok(liked_page(["song"]))
                }
                "like/removelike" => {
                    assert_eq!(body["target"]["videoId"], "song");
                    Ok(json!({"status": "STATUS_SUCCEEDED"}))
                }
                _ => panic!("unexpected request: {endpoint}"),
            }
        }));
        api.switch_mock_account("A");
        let ratings = crate::backend::TransferRatings::mocked(api.epoch());
        let http = reqwest::Client::new();
        let (result, ()) = tokio::time::timeout(Duration::from_secs(8), async {
            tokio::join!(transfer.run(&api, &http, &ratings), async {
                first_read.notified().await;
                let unlike = ratings.mock_unlike("song");
                ytm::set_like(&api, ratings.epoch(), "song", false).await.unwrap();
                transfer.db.upsert_ytm_track(&song, false, Some(false)).unwrap();
                drop(unlike);
            })
        }).await.expect("the transfer and unlike must finish");
        result.unwrap();
        assert_eq!(reads.load(Ordering::Relaxed), 2, "both Liked Music reads were stale");
        let tracks = transfer.db.all_tracks().unwrap();
        assert_eq!(tracks[0].liked_at, None);
        assert_eq!(crate::smart_playlist::LikeLevel::of(&tracks[0]), crate::smart_playlist::LikeLevel::NotLiked);
        assert_eq!(tracks[0].release_year, Some(2023));
        std::fs::remove_dir_all(&transfer.data_dir).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn transfer_does_not_wait_on_an_in_flight_ui_unlike() {
        let _serial = LIKES_TEST.lock().await;
        let transfer = test_transfer();
        let sent = Arc::new(Mutex::new(Vec::new()));
        let api = Api::mocked({
            let sent = sent.clone();
            move |endpoint, body, _| {
                if endpoint == "browse" {
                    return Ok(liked_page([]));
                }
                sent.lock().unwrap().push((endpoint.to_owned(), body["target"]["videoId"].as_str().unwrap().to_owned()));
                Ok(json!({"status": "STATUS_SUCCEEDED"}))
            }
        });
        api.switch_mock_account("A");
        let ratings = crate::backend::TransferRatings::mocked(api.epoch());
        let unlike = ratings.mock_unlike("song");
        // An already active edit is older than the job, so only the active
        // reservation, not the generation check, protects it.
        let ratings = ratings.snapshot_for_test();
        ytm::set_like(&api, ratings.epoch(), "song", false).await.unwrap();
        let ids = ["song".into()];
        let result = tokio::time::timeout(Duration::from_secs(8), transfer.like_all(&api, &ratings, &ids)).await
            .expect("the transfer must finish without waiting for the unlike");
        assert_eq!(*sent.lock().unwrap(), [("like/removelike".into(), "song".into())]);
        assert_eq!(result.unwrap(), (0, HashSet::from(["song".into()])));
        assert_eq!(transfer.with_job(|j| j.saving), (0, 0));
        drop(unlike);
        std::fs::remove_dir_all(&transfer.data_dir).unwrap();
    }

    #[tokio::test]
    async fn pausing_a_likes_transfer_yields_to_app_ratings() {
        let _serial = LIKES_TEST.lock().await;
        let dir = std::env::temp_dir().join(format!("ytm-transfer-pause-{}", std::process::id()));
        {
            let transfer = Transfer::new(&dir, Arc::new(|| {}), crate::library_db::LibraryDb::open(&dir).unwrap());
            *transfer.job.lock().unwrap() = Some(Job::new(Source::Liked, Dest::Liked));
            let mut turn = None;
            transfer.like_checkpoint(&mut turn).await.unwrap();
            transfer.with_job(|j| j.paused = true);
            let mut paused = std::pin::pin!(transfer.like_checkpoint(&mut turn));
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            assert!(paused.as_mut().poll(&mut cx).is_pending());
            assert!(crate::backend::LIKES.try_lock().is_ok(), "ratings can take the lock while the transfer is parked");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn hit(title: &str, artists: &str) -> YtTrack {
        YtTrack {
            id: title.into(),
            title: title.into(),
            artists: vec![Link { name: artists.into(), id: None }],
            ..Default::default()
        }
    }

    fn track(name: &str, artists: &[&str]) -> Track {
        Track { name: name.into(), artists: artists.iter().map(|a| a.to_string()).collect(), ..Default::default() }
    }

    #[test]
    fn ranking() {
        let pick = |t: &Track, hits: Vec<YtTrack>| best(&hits, t).unwrap().0.id;
        // Another song by the same artist on top.
        let t = track("One Dance", &["Drake", "Wizkid", "Kyla"]);
        assert_eq!(pick(&t, vec![hit("Passionfruit", "Drake"), hit("One Dance", "Drake, Wizkid & Kyla")]), "One Dance");
        // A cover or edit by someone else.
        let t = track("No Lie", &["Sean Paul", "Dua Lipa"]);
        assert_eq!(pick(&t, vec![hit("No Lie (Relax Edit)", "Release"), hit("No Lie", "Sean Paul & Dua Lipa")]), "No Lie");
        // Ties go to YouTube's own order.
        let t = track("Numb", &["Linkin Park"]);
        let (a, mut b) = (hit("Numb", "Linkin Park"), hit("Numb", "Linkin Park"));
        b.id = "second".into();
        assert_eq!(pick(&t, vec![a, b]), "Numb");
        // Only a different song by the same artist: picked, but flagged for review.
        let t = track("Chimp", &["Juice WRLD"]);
        assert!(!best(&[hit("Lucid Dreams", "Juice WRLD")], &t).unwrap().1);
        assert!(best(&[hit("Chimp", "Juice WRLD")], &t).unwrap().1);
        // Original-script titles with the romanized one after a dash, and "&" for "and".
        assert!(best(&[hit("死ぬのがいいわ - Shinunoga E-Wa", "Fujii Kaze")], &track("Shinunoga E-Wa", &["Fujii Kaze"])).unwrap().1);
        let t = track("Silk & Cologne (EI8HT & Offset) - Spider-Verse Remix", &["EI8HT", "Offset"]);
        assert!(best(&[hit("Silk and Cologne (Spider-Verse Remix)", "EI8HT & Offset")], &t).unwrap().1);
    }

    fn timed(mut h: YtTrack, id: &str, secs: u32) -> YtTrack {
        h.id = id.into();
        h.duration = Some(secs);
        h
    }

    fn track_of(name: &str, artists: &[&str], secs: u32) -> Track {
        Track { duration: Some(secs), ..track(name, artists) }
    }

    #[test]
    fn ranking_with_lengths() {
        let pick = |t: &Track, hits: Vec<YtTrack>| best(&hits, t).map(|(h, sure)| (h.id, sure)).unwrap();
        // The 1967 single, not a 4:35 compilation recording or a smooth-jazz cover.
        let t = track_of("Respect", &["Aretha Franklin"], 147);
        let hits = vec![timed(hit("Respect", "Aretha Franklin"), "long", 275), timed(hit("Respect", "Smooth Jazz All Stars"), "cover", 180), timed(hit("Respect (Mono)", "Aretha Franklin"), "mono", 146)];
        assert_eq!(pick(&t, hits), ("mono".into(), true));
        // Only a recording of a very different length: picked, but flagged.
        assert!(!best(&[timed(hit("Respect", "Aretha Franklin"), "long", 275)], &t).unwrap().1);
        // A spelling a letter off by the right artist beats the exact title by someone else.
        let t = track_of("Mas Que Nada", &["Sergio Mendes & Brasil '66"], 159);
        let hits = vec![timed(hit("Mas Que Nada", "Styline, Raul Mendes"), "styline", 275), timed(hit("Mais Que Nada", "Sergio Mendes & Brasil '66"), "real", 159)];
        assert_eq!(pick(&t, hits), ("real".into(), true));
        // Accents: "RŮDE" is "Rude.".
        assert!(best(&[hit("Loneliness", "Rude.")], &track("Loneliness", &["RŮDE"])).unwrap().1);
        // The artist in another script, with the same length.
        let t = track_of("夜空のイヤリング", &["Junko Yagami"], 238);
        assert_eq!(pick(&t, vec![timed(hit("夜空のイヤリング", "八神純子"), "a", 239)]), ("a".into(), true));
        // ...but not someone else's song of the same name and length in the same script.
        let t = track_of("Come To Me", &["ITSA THEIS"], 250);
        assert!(!pick(&t, vec![timed(hit("Come To Me", "itsnottheis"), "a", 251)]).1);
        // A cover with the English title vs the artist's own "原題 - English title".
        let t = track_of("Fleeting Lullaby", &["Ado"], 173);
        let hits = vec![timed(hit("Fleeting Lullaby (from \"One Piece Film: Red\")", "AmaLee"), "cover", 173), timed(hit("ウタカタララバイ - Fleeting Lullaby", "Ado"), "ado", 174)];
        assert_eq!(pick(&t, hits), ("ado".into(), true));
        // The remix Spotify names, not the original.
        let t = track_of("You're My Angel - Hypnose Remix Edit", &["Styles & Breeze", "Hypnose"], 170);
        let hits = vec![timed(hit("You're My Angel", "Styles & Breeze"), "orig", 315), timed(hit("You're My Angel (Hypnose Remix Edit)", "Styles & Breeze"), "remix", 171)];
        assert_eq!(pick(&t, hits), ("remix".into(), true));
        // A length alone doesn't make an unrelated song likelier than the artist's others.
        let t = track_of("Friends Die", &["F1guss"], 205);
        let hits = vec![timed(hit("Burn", "F1guss"), "same artist", 218), timed(hit("Stolen", "ABress"), "same length", 205)];
        assert_eq!(pick(&t, hits), ("same artist".into(), false));
    }

    #[test]
    fn song_title_beats_an_unrelated_song_by_the_artist() {
        let t = track_of("Cheap Hotel", &["FKA twigs"], 212);
        let wrong = timed(hit("Ultraviolet", "FKA twigs"), "TrRLNmcp4NE", 188);
        let song = timed(hit("Cheap Hotel", "FKA twigs"), "1FlambHOszQ", 213);
        let video = YtTrack { video: true, ..timed(hit("Cheap Hotel", "FKA twigs"), "video", 212) };
        assert_eq!(best(&[wrong.clone(), video.clone(), song.clone()], &t), Some((song, true)));
        assert_eq!(best(&[wrong, video.clone()], &t), Some((video, true)));
        let exact = timed(hit("Cheap Hotel", "FKA twigs"), "exact", 219);
        let different = timed(hit("Cheap Hotels", "FKA twigs"), "similar", 212);
        assert_eq!(best(&[different, exact.clone()], &t), Some((exact, true)));
    }

    #[test]
    fn featured_artist_can_be_in_the_title_or_byline() {
        let t = track_of("Levitating (feat. DaBaby)", &["Dua Lipa", "DaBaby"], 203);
        let solo = timed(hit("Levitating", "Dua Lipa"), "solo", 203);
        let byline = timed(hit("Levitating", "Dua Lipa, DaBaby"), "byline", 203);
        assert_eq!(best(&[solo.clone(), byline.clone()], &t), Some((byline, true)));
        assert!(matches(&hit("Levitating [ft. DaBaby]", "Dua Lipa"), &t));
        assert!(!matches(&solo, &t));
    }

    #[test]
    fn recording_qualifiers_gate_clean_songs_and_videos() {
        let original = track_of("Cheap Hotel", &["FKA twigs"], 212);
        for title in ["Cheap Hotel - Live", "Cheap Hotel (Remix)", "Cheap Hotel Pt. 2", "Cheap Hotel Part II", "Cheap Hotel (Demo)", "Cheap Hotel (Radio Edit)", "Cheap Hotel (Acoustic Version)", "Cheap Hotel - Instrumental", "Cheap Hotel (Extended Mix)", "Cheap Hotel - Remastered 2011 / Live", "Cheap Hotel (Live at Wembley)", "Cheap Hotel Live in London", "Cheap Hotel Version 2", "Cheap Hotel (Pt. 2: Encore)"] {
            let song = timed(hit(title, "FKA twigs"), "variant", 212);
            assert!(!matches(&song, &original), "{title}");
            assert!(!matches(&YtTrack { video: true, ..song }, &original), "video: {title}");
        }
        let live = track_of("Cheap Hotel - Live", &["FKA twigs"], 212);
        assert!(matches(&timed(hit("Cheap Hotel (Live)", "FKA twigs"), "live", 212), &live));
        let remix = track_of("Cheap Hotel (X Remix)", &["FKA twigs"], 212);
        assert!(!matches(&timed(hit("Cheap Hotel (Y Remix)", "FKA twigs"), "other-remix", 212), &remix));
        let part = track_of("Cheap Hotel Pt. 2", &["FKA twigs"], 212);
        assert!(matches(&timed(hit("Cheap Hotel (Part II)", "FKA twigs"), "part", 212), &part));
    }

    #[test]
    fn explicit_remixers_match_exactly_in_both_directions() {
        let alex_titles = ["Song (Alex Remix)", "Song - Remix by Alex", "Song (Remixed by Alex)", "Song Remixed by Alex"];
        for alex in alex_titles {
            let source = track_of(alex, &["Artist", "Alex"], 212);
            for same in alex_titles {
                assert!(matches(&hit(same, "Artist"), &source), "{alex} vs {same}");
                assert!(matches(&hit(same, "Artist, Alex"), &track_of(alex, &["Artist"], 212)), "{same} vs {alex}");
            }
            for other in ["Song", "Song (Remixed by Sam)", "Song (Remix by Alex Jr.)"] {
                assert!(!matches(&hit(other, "Artist"), &source), "{alex} vs {other}");
                assert!(!matches(&hit(alex, "Artist"), &track_of(other, &["Artist"], 212)), "{other} vs {alex}");
            }
        }
    }

    #[test]
    fn normalization_preserves_non_latin_marks() {
        assert_ne!(norm("カラス"), norm("ガラス"));
        assert_ne!(recording::exact_title("カラス"), recording::exact_title("ガラス"));
        assert_eq!(norm("ガラス"), norm("カ\u{3099}ラス"));
        assert_ne!(norm("दिन"), norm("दन"));
        assert_eq!(norm("Café RŮDE"), norm("Cafe Rude"));
        let t = track_of("カラスカラスカラス", &["Artist"], 212);
        assert!(!matches(&timed(hit("ガラスカラスカラス", "Artist"), "voiced", 212), &t));
        assert!(!matches(&hit("Title (ガラス)", "Artist"), &track("Title (カラス)", &["Artist"])));
    }

    #[test]
    fn guests_must_match_on_both_sides() {
        let duet = track_of("Levitating", &["Dua Lipa", "DaBaby"], 203);
        let solo = track_of("Levitating", &["Dua Lipa"], 203);
        assert!(!matches(&hit("Levitating", "Dua Lipa"), &duet));
        assert!(!matches(&hit("Levitating (with DaBaby)", "Dua Lipa"), &solo));
        assert!(!matches(&hit("Levitating", "Dua Lipa, DaBaby Jr."), &duet));
        assert!(!matches(&hit("Levitating", "Someone Else, DaBaby"), &duet));
        assert!(matches(&hit("Levitating (with DaBaby)", "Dua Lipa"), &duet));
        assert!(matches(&hit("Levitating", "Dua Lipa feat. DaBaby"), &duet));
        assert!(matches(&hit("Levitating", "Dua Lipa, DaBaby"), &track("Levitating", &["Dua Lipa ft. DaBaby"])));
        let title_only = track_of("Levitating feat. DaBaby", &["Dua Lipa"], 203);
        assert!(matches(&hit("Levitating", "Dua Lipa, DaBaby"), &title_only));
        assert!(!matches(&hit("Levitating", "Dua Lipa, DaBaby & Third Artist"), &duet));
    }

    #[test]
    fn compound_result_credits_cannot_add_an_uncredited_guest() {
        let solo = track_of("Levitating", &["Dua Lipa"], 203);
        let duet = track_of("Levitating", &["Dua Lipa", "DaBaby"], 203);
        for byline in ["Dua Lipa and DaBaby", "Dua Lipa & DaBaby", "Dua Lipa X DaBaby", "Dua Lipa, DaBaby"] {
            let combined = hit("Levitating", byline);
            assert!(!matches(&combined, &solo), "{byline}");
            assert!(matches(&combined, &duet), "{byline}");
            let compound = track_of("Levitating", &[byline], 203);
            assert!(matches(&combined, &compound), "{byline}");
            assert!(matches(&hit("Levitating", "Dua Lipa"), &compound), "{byline}");
            assert!(matches(&hit("Levitating", "Dua Lipa feat. DaBaby"), &compound), "{byline}");
        }
        assert!(!matches(&hit("Levitating", "DaBaby and Dua Lipa"), &solo));
        assert!(!matches(&hit("Levitating", "Dua Lipa Jr. and DaBaby"), &solo));
        let mut linked = hit("Levitating", "Dua Lipa and DaBaby");
        linked.artists[0].id = Some("linked-act".into());
        assert!(!matches(&linked, &solo));
    }

    #[test]
    fn compound_act_cannot_hide_an_unknown_first_credit() {
        let title = "The Tracks of My Tears";
        let source = track_of(title, &["Smokey Robinson & The Miracles"], 175);
        let member = timed(hit(title, "The Miracles"), "member", 175);
        assert!(matches(&member, &source));

        let mut extra = member;
        extra.artists.insert(0, Link { name: "Marvin Gaye".into(), id: None });
        assert!(!matches(&extra, &source));
        extra.artists.reverse();
        assert!(!matches(&extra, &source));
        assert!(!matches(&timed(hit(title, "Marvin Gaye, The Miracles"), "combined", 175), &source));
    }

    #[test]
    fn review_pins_the_album_video_and_keeps_distinct_ids() {
        let t = track_of("Cheap Hotel", &["FKA twigs"], 212);
        let album = YtTrack { video: true, ..timed(hit("Cheap Hotel", "FKA twigs"), "album", 212) };
        let song = timed(hit("Cheap Hotel", "FKA twigs"), "song", 212);
        let other = timed(hit("Cheap Hotel", "FKA twigs"), "other", 212);
        let choices = rank_candidates(vec![album.clone()], vec![song.clone(), song.clone(), other], vec![album], &t);
        assert_eq!(choices.automatic_pick(&t), Some(&song));
        assert_eq!(choices.rows.iter().map(|(h, video)| (h.id.as_str(), *video)).collect::<Vec<_>>(), [("album", true), ("song", false), ("other", false)]);
    }

    #[test]
    fn ambiguous_album_default_prefers_a_song_without_reordering_review() {
        let t = track_of("Cheap Hotel", &["FKA twigs"], 212);
        let video = YtTrack { video: true, ..timed(hit("Cheap Hotel", "FKA twigs"), "a-video", 212) };
        let song = timed(hit("Cheap Hotel", "FKA twigs"), "b-song", 213);
        let wrong = timed(hit("Ultraviolet", "FKA twigs"), "c-wrong-title", 212);
        assert_eq!(preferred_default([video.clone(), song.clone()].iter(), &t), Some(&song));
        let choices = rank_candidates(vec![video.clone(), song.clone()], vec![wrong.clone()], vec![], &t);
        assert_eq!(choices.rows[0].0, video);
        assert!(choices.automatic_pick(&t).is_none());
        assert_eq!(choices.default_pick(&t, Some(&video)), Some(&song));
        let choices = rank_candidates(vec![video.clone()], vec![wrong], vec![], &t);
        assert_eq!(choices.default_pick(&t, None), Some(&video));
    }

    #[tokio::test]
    async fn ambiguous_album_default_keeps_matching_video_over_wrong_recordings() {
        let t = track_of("Cheap Hotel", &["FKA twigs"], 212);
        let first = YtTrack { video: true, ..timed(hit("Cheap Hotel", "FKA twigs"), "a-video", 212) };
        let second = YtTrack { id: "b-video".into(), ..first.clone() };
        let album = vec![first.clone(), second];
        let picked = search_with_album(&t, albums::AlbumRows { rows: album.clone(), incomplete: false }, async { Ok(None) }).await.unwrap();
        assert_eq!(picked, Some((first.clone(), false)));

        for (title, byline) in [("Cheap Hotel (Live)", "FKA twigs"), ("Cheap Hotel", "FKA twigs, Another Artist")] {
            let wrong = timed(hit(title, byline), "wrong-song", 212);
            let choices = rank_candidates(album.clone(), vec![wrong], vec![], &t);
            assert_eq!(choices.default_pick(&t, Some(&first)), None, "{title}: {byline}");
        }
    }

    #[test]
    fn bracketed_titles_and_groups() {
        assert_eq!(base_title("(Sittin' On) the Dock of the Bay"), "sittinonthedockofthebay");
        assert_eq!(base_title("(Love Is Like A) Heat Wave (Mono) - 2005 Remaster"), "loveislikeaheatwave");
        assert_eq!(base_title("Respect (Mono)"), "respect");
        assert!(best(&[hit("I Left My Heart in San Francisco", "Tony Bennett")], &track("(I Left My Heart) In San Francisco", &["Tony Bennett"])).unwrap().1);
        assert!(best(&[hit("Wonderful World", "Sam Cooke")], &track("(What A) Wonderful World", &["Sam Cooke"])).unwrap().1);
        assert!(best(&[hit("Who's Lovin' You", "Jackson 5")], &track("Who's Lovin' You", &["The Jackson 5"])).unwrap().1);
        assert!(best(&[hit("The Tracks of My Tears", "The Miracles")], &track("The Tracks Of My Tears", &["Smokey Robinson & The Miracles"])).unwrap().1);
        assert!(best(&[hit("A Natural Woman", "Aretha Frankiln")], &track("A Natural Woman", &["Aretha Franklin"])).unwrap().1);
        // Someone else whose name is in the group's isn't the group.
        assert!(!best(&[hit("Black Magic Woman", "Madeaux")], &track("Black Magic Woman", &["Santana"])).unwrap().1);
        assert!(!best(&[hit("Found a Way", "Drake")], &track("Found a Way", &["Drake Bell"])).unwrap().1);
    }

    #[test]
    fn near_titles() {
        assert!(similar("masquenada", "maisquenada"));
        assert!(!similar("loveme", "loveyou"));
        assert!(!similar("numb", "numa"));
    }

    #[test]
    fn plain_queries() {
        assert_eq!(queries(&track("GO (feat. Juice WRLD)", &["The Kid LAROI", "Juice WRLD"]))[0], "GO The Kid LAROI");
        assert_eq!(queries(&track("Drunk And Nasty (feat. Sharc)", &["Pi'erre Bourne", "Sharc"]))[0], "Drunk And Nasty Pi'erre Bourne");
        assert_eq!(queries(&track("Numb", &["Linkin Park"])), vec!["Numb Linkin Park"]);
        assert_eq!(plain_title("Wonderwall - Remastered"), "Wonderwall");
        assert_eq!(plain_title("(What's the Story) Morning Glory?"), "(What's the Story) Morning Glory?");
    }

    #[test]
    fn likes_playlists() {
        for name in ["Liked Songs", "likes", " Likes ", "LIKED SONGS"] {
            assert!(is_likes(name), "{name}");
        }
        for name in ["Liked Songs 2", "Vibe", "My likes mix", "Liked Music"] {
            assert!(!is_likes(name), "{name}");
        }
    }
}

#[cfg(test)]
mod live {
    /// A signed-in session's health: the validity check the app signs out on, a signed-in
    /// request, a cookie rotation, then both again.
    /// `YTM_DATA_DIR=<profile> cargo test --release -- --ignored session_live --nocapture`
    #[tokio::test]
    #[ignore]
    async fn session_live() {
        let dir = std::path::PathBuf::from(std::env::var("YTM_DATA_DIR").unwrap());
        let api = crate::ytmapi::Api::new(&dir);
        let a = api.account().expect("no session in the vault");
        let names = |c: &str| c.split(';').filter_map(|kv| kv.trim().split_once('=').map(|(k, _)| k.to_owned())).collect::<Vec<_>>().join(",");
        println!("cookies: {}", names(&a.cookie));
        for round in 0..2 {
            let a = api.account().unwrap();
            match api.session_from_cookie(&a.cookie).await {
                Ok(_) => println!("[{round}] youtube.com check: signed in"),
                Err(e) => println!("[{round}] youtube.com check: {e:#}"),
            }
            match api.call("browse", serde_json::json!({"browseId": "FEmusic_liked_playlists"}), true).await {
                Ok(v) => println!("[{round}] signed-in browse: logged_out={}", crate::ytmapi::logged_out(&v)),
                Err(e) => println!("[{round}] signed-in browse: {e:#}"),
            }
            if round == 0 {
                match api.rotate().await {
                    Ok(()) => println!("rotate: ok; cookies now {}", names(&api.account().unwrap().cookie)),
                    Err(e) => println!("rotate: {e:#}"),
                }
            }
        }
    }

    /// The bulk paths end to end on a test account: searches the way a transfer does,
    /// likes everything found the way a selection or transfer does, then unlikes it all,
    /// checking Liked Music after each and timing them.
    /// `YTM_DATA_DIR=<test profile> cargo test --release -- --ignored bulk_live --nocapture`
    #[tokio::test]
    #[ignore]
    async fn bulk_live() {
        use futures_util::{StreamExt, stream};
        use std::time::Instant;
        let _ = env_logger::builder().filter_level(log::LevelFilter::Warn).filter_module("ytm_rs::ytmapi", log::LevelFilter::Info).try_init();
        let dir = std::path::PathBuf::from(std::env::var("YTM_DATA_DIR").unwrap());
        let api = crate::ytmapi::Api::new(&dir);
        assert!(api.account().is_some(), "no session in the vault");
        let n: usize = std::env::var("YTM_BULK_N").ok().and_then(|v| v.parse().ok()).unwrap_or(150);
        async fn listed(api: &crate::ytmapi::Api) -> std::collections::HashSet<String> {
            crate::ytm::playlist(api, "LM", true, None).await.map(|p| p.tracks.into_iter().map(|t| t.id).collect()).unwrap_or_default()
        }

        // Songs to work with, from a few searches.
        let mut tracks: Vec<super::Track> = Vec::new();
        for q in ["drake", "taylor swift", "the weeknd", "kendrick lamar", "billie eilish", "travis scott", "sza", "bad bunny", "doja cat", "post malone", "ariana grande", "frank ocean", "tyler the creator", "lana del rey", "j cole"] {
            for t in crate::ytm::search_songs(&api, q, false).await.unwrap_or_default() {
                if tracks.len() < n && !tracks.iter().any(|x| x.name == t.title) {
                    tracks.push(super::Track { name: t.title.clone(), artists: t.artists.iter().map(|a| a.name.clone()).collect(), ..Default::default() });
                }
            }
        }
        println!("{} songs to search", tracks.len());

        // Search as a transfer does: SEARCHES songs at once.
        let t = Instant::now();
        let albums = super::Albums::default();
        let found: Vec<String> = stream::iter(tracks.iter())
            .map(|tr| super::search_song(&api, &albums, tr))
            .buffer_unordered(super::SEARCHES)
            .filter_map(|r| async move { r.ok().flatten().map(|(t, _)| t.id) })
            .collect()
            .await;
        let mut ids: Vec<String> = Vec::new();
        for id in found {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        println!("search: {} found of {} in {:.1}s ({:.2} s/song), paused now: {}", ids.len(), tracks.len(), t.elapsed().as_secs_f32(), t.elapsed().as_secs_f32() / tracks.len().max(1) as f32, api.limited());

        let before = listed(&api).await.len();
        let t = Instant::now();
        let (done, failed, _) = crate::backend::like_many(&api, api.epoch(), ids.clone(), true, &Default::default(), |_, _| {}).await;
        let now = listed(&api).await;
        let have = ids.iter().filter(|id| now.contains(*id)).count();
        println!("like: {} taken, {} refused in {:.1}s ({:.2} s/song); Liked Music {} -> {}, {have} of {} listed", done.len(), failed.len(), t.elapsed().as_secs_f32(), t.elapsed().as_secs_f32() / ids.len().max(1) as f32, before, now.len(), ids.len());

        let t = Instant::now();
        let (done, failed, _) = crate::backend::like_many(&api, api.epoch(), ids.clone(), false, &Default::default(), |_, _| {}).await;
        let now = listed(&api).await;
        let left = ids.iter().filter(|id| now.contains(*id)).count();
        println!("unlike: {} taken, {} refused in {:.1}s ({:.2} s/song); Liked Music now {}, {left} of {} still listed", done.len(), failed.len(), t.elapsed().as_secs_f32(), t.elapsed().as_secs_f32() / ids.len().max(1) as f32, now.len(), ids.len());
    }

    /// Unlikes everything in Liked Music the way a selection does, and checks.
    /// `YTM_DATA_DIR=<test profile> cargo test --release -- --ignored unlike_all_live --nocapture`
    #[tokio::test]
    #[ignore]
    async fn unlike_all_live() {
        let dir = std::path::PathBuf::from(std::env::var("YTM_DATA_DIR").unwrap());
        let api = crate::ytmapi::Api::new(&dir);
        let ids: Vec<String> = crate::ytm::playlist(&api, "LM", true, None).await.unwrap().tracks.into_iter().map(|t| t.id).collect();
        let t = std::time::Instant::now();
        let (done, failed, _) = crate::backend::like_many(&api, api.epoch(), ids.clone(), false, &Default::default(), |_, _| {}).await;
        let left = crate::ytm::playlist(&api, "LM", true, None).await.map(|p| p.tracks.len()).unwrap_or(usize::MAX);
        println!("unlike all: {} listed, {} taken, {} refused in {:.1}s; Liked Music now lists {left}", ids.len(), done.len(), failed.len(), t.elapsed().as_secs_f32());
    }

    /// Read-only, signed out: how often YouTube Music refuses searches sent as the app sends
    /// them against ones with a browser's headers, alternating, from this connection.
    /// `cargo test --release -- --ignored refusals_live --nocapture`
    #[tokio::test]
    #[ignore]
    async fn refusals_live() {
        let dir = std::env::temp_dir().join("ytm-rs-refusals-test");
        let api = crate::ytmapi::Api::new(&dir);
        let visitor = api.visitor_data(false).await.unwrap();
        let http = crate::proxy::http();
        let queries = ["drake", "sza", "adele", "queen", "abba", "eminem", "rihanna", "beyonce", "coldplay", "muse"];
        let (mut ours, mut browser) = ((0, 0), (0, 0));
        for i in 0..40 {
            let q = format!("{} {}", queries[i % queries.len()], i);
            let body = serde_json::json!({"query": q, "context": {"client": {"clientName": "WEB_REMIX", "clientVersion": "1.20261027.10.00", "hl": "en", "gl": "US", "visitorData": visitor}}});
            let as_app = i % 2 == 0;
            let mut req = http.post("https://music.youtube.com/youtubei/v1/search?prettyPrint=false").json(&body).header("Origin", "https://music.youtube.com").header("X-Goog-Visitor-Id", &visitor);
            req = if as_app {
                req.header("User-Agent", crate::webmusic::UA).header("X-Origin", "https://music.youtube.com").header("Referer", "https://music.youtube.com").header("X-YouTube-Client-Name", "67").header("X-YouTube-Client-Version", "1.20261027.10.00").header("Cookie", "SOCS=CAISAiAD")
            } else {
                req.header("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:140.0) Gecko/20100101 Firefox/140.0")
                    .header("Accept-Language", "en-US,en;q=0.5")
                    .header("Referer", "https://music.youtube.com/")
                    .header("X-Goog-Api-Format-Version", "1")
                    .header("X-YouTube-Client-Name", "67")
                    .header("X-YouTube-Client-Version", "1.20261027.10.00")
                    .header("Cookie", "SOCS=CAISAiAD")
            };
            let status = req.send().await.map(|r| r.status().as_u16()).unwrap_or(0);
            let slot = if as_app { &mut ours } else { &mut browser };
            slot.0 += 1;
            if status == 403 {
                slot.1 += 1;
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
        println!("as the app: {} of {} refused; as a browser: {} of {} refused", ours.1, ours.0, browser.1, browser.0);
    }

    /// Read-only, signed out: matches songs from a saved transfer the way a transfer's
    /// first pass does, and times it. `YTM_MATCH_N` songs (200) after `YTM_MATCH_SKIP` (0),
    /// `YTM_CONC` at once (`SEARCHES`).
    /// `YTM_SAVED=<transfers/x.json> cargo test --release -- --ignored match_speed_live --nocapture`
    #[tokio::test]
    #[ignore]
    async fn match_speed_live() {
        use futures_util::{StreamExt, stream};
        let file = std::env::var("YTM_SAVED").unwrap();
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        let n: usize = std::env::var("YTM_MATCH_N").ok().and_then(|v| v.parse().ok()).unwrap_or(200);
        let tracks: Vec<super::Track> = serde_json::from_value(v["tracks"].clone()).unwrap();
        let tracks: Vec<super::Track> = tracks.into_iter().filter(|t| !t.local).skip(std::env::var("YTM_MATCH_SKIP").ok().and_then(|v| v.parse().ok()).unwrap_or(0)).take(n).collect();
        let _ = env_logger::builder().filter_level(log::LevelFilter::Warn).filter_module("ytm_rs::ytmapi", log::LevelFilter::Info).is_test(false).try_init();
        let api = crate::ytmapi::Api::new(&std::env::temp_dir().join("ytm-rs-match-speed"));
        assert!(api.account().is_none());
        let t0 = std::time::Instant::now();
        let albums = super::Albums::default();
        let results: Vec<_> = stream::iter(tracks.iter()).map(|t| super::search_song(&api, &albums, t)).buffer_unordered(std::env::var("YTM_CONC").ok().and_then(|v| v.parse().ok()).unwrap_or(super::SEARCHES)).collect().await;
        let sure = results.iter().filter(|r| matches!(r, Ok(Some((_, true))))).count();
        let unsure = results.iter().filter(|r| matches!(r, Ok(Some((_, false))) | Ok(None))).count();
        let failed = results.iter().filter(|r| r.is_err()).count();
        let secs = t0.elapsed().as_secs_f32();
        println!("{} songs in {secs:.1}s ({:.2} s/song): {sure} sure, {unsure} not sure (these get one signed-in search), {failed} failed", tracks.len(), secs / tracks.len() as f32);
    }

    /// Read-only, signed out: artist thumbnail links from a search.
    /// `cargo test --release -- --ignored artist_thumbs_live --nocapture`
    #[tokio::test]
    #[ignore]
    async fn artist_thumbs_live() {
        let dir = std::env::temp_dir().join("ytm-rs-thumbs-test");
        let api = crate::ytmapi::Api::new(&dir);
        for c in crate::ytm::search_cards(&api, "drake", crate::ytm::Filter::Artists, false).await.unwrap().iter().take(5) {
            println!("{}: {:?}", c.title, c.thumbs.iter().map(|t| format!("{}x{} {}", t.width, t.height, t.url)).collect::<Vec<_>>());
        }
    }

    /// Read-only: what music.youtube.com does from a Liked Music row's menu and like button.
    /// `YTM_DATA_DIR=<profile> cargo test --release -- --ignored liked_menu_live --nocapture`
    #[tokio::test]
    #[ignore]
    async fn liked_menu_live() {
        let dir = std::path::PathBuf::from(std::env::var("YTM_DATA_DIR").unwrap());
        let api = crate::ytmapi::Api::new(&dir);
        assert!(api.account().is_some(), "no session in the vault");
        let v = api.call("browse", serde_json::json!({ "browseId": "VLLM" }), true).await.unwrap();
        let shelf = &v["contents"]["twoColumnBrowseResultsRenderer"]["secondaryContents"]["sectionListRenderer"]["contents"][0];
        let shelf = if shelf["musicPlaylistShelfRenderer"].is_null() { &shelf["musicShelfRenderer"] } else { &shelf["musicPlaylistShelfRenderer"] };
        let row = &shelf["contents"][0]["musicResponsiveListItemRenderer"];
        println!("playlistItemData: {}", row["playlistItemData"]);
        for item in row["menu"]["menuRenderer"]["items"].as_array().into_iter().flatten() {
            let (kind, r) = item.as_object().and_then(|o| o.iter().next()).unwrap();
            let text = r["text"]["runs"][0]["text"].as_str().unwrap_or("?");
            let ep = if r["serviceEndpoint"].is_null() { &r["navigationEndpoint"] } else { &r["serviceEndpoint"] };
            println!("{kind} {text:?}: {}", serde_json::to_string(ep).unwrap().chars().take(400).collect::<String>());
        }
        for b in row["menu"]["menuRenderer"]["topLevelButtons"].as_array().into_iter().flatten() {
            println!("top button: {}", serde_json::to_string(b).unwrap().chars().take(600).collect::<String>());
        }
    }

    /// On a test account: likes songs from a radio, then takes them out of Liked Music three
    /// ways, 20 each (fast unlikes, one playlist edit, unlikes 400 ms apart), and watches
    /// what Liked Music lists after each.
    /// `YTM_DATA_DIR=<test profile> cargo test --release -- --ignored removal_methods_live --nocapture`
    #[tokio::test]
    #[ignore]
    async fn removal_methods_live() {
        use std::time::{Duration, Instant};
        let dir = std::path::PathBuf::from(std::env::var("YTM_DATA_DIR").unwrap());
        let api = crate::ytmapi::Api::new(&dir);
        assert!(api.account().is_some(), "no session in the vault");
        async fn liked(api: &crate::ytmapi::Api) -> crate::backend::Collection {
            crate::ytm::playlist(api, "LM", true, None).await.unwrap()
        }
        async fn watch(api: &crate::ytmapi::Api, ids: &[String], t: Instant) {
            for _ in 0..8 {
                tokio::time::sleep(Duration::from_secs(4)).await;
                let now: Vec<String> = liked(api).await.tracks.into_iter().map(|t| t.id).collect();
                let left = ids.iter().filter(|id| now.contains(id)).count();
                println!("  {:>5.1}s: {left} of {} still listed (Liked Music lists {})", t.elapsed().as_secs_f32(), ids.len(), now.len());
                if left == 0 {
                    return;
                }
            }
        }
        let mut songs: Vec<String> = Vec::new();
        for q in ["drake", "taylor swift", "the weeknd", "kendrick lamar", "billie eilish", "travis scott"] {
            for t in crate::ytm::search_songs(&api, q, true).await.unwrap() {
                if !songs.contains(&t.id) {
                    songs.push(t.id);
                }
            }
        }
        songs.truncate(60);
        println!("liking {} songs, 500 ms apart", songs.len());
        for id in songs.iter().rev() {
            crate::ytm::set_like(&api, api.epoch(), id, true).await.unwrap();
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        let t = Instant::now();
        watch(&api, &[], t).await;
        for _ in 0..8 {
            let now: Vec<String> = liked(&api).await.tracks.into_iter().map(|t| t.id).collect();
            let have = songs.iter().filter(|id| now.contains(id)).count();
            println!("  {:>5.1}s: {have} of {} liked songs listed", t.elapsed().as_secs_f32(), songs.len());
            if have == songs.len() {
                break;
            }
            tokio::time::sleep(Duration::from_secs(4)).await;
        }
        let lm = liked(&api).await;
        let set_of = |id: &str| lm.tracks.iter().position(|t| t.id == id).and_then(|i| lm.set_ids[i].clone());
        let (a, rest) = songs.split_at(20.min(songs.len()));
        let (b, c) = rest.split_at(20.min(rest.len()));

        println!("A: {} unlikes, no gap", a.len());
        let t = Instant::now();
        for id in a {
            if let Err(e) = crate::ytm::set_like(&api, api.epoch(), id, false).await {
                println!("  unlike {id}: {e:#}");
            }
        }
        println!("  sent in {:.1}s", t.elapsed().as_secs_f32());
        watch(&api, a, t).await;

        let items: Vec<(String, String)> = b.iter().filter_map(|id| Some((id.clone(), set_of(id)?))).collect();
        println!("B: one Liked Music edit removing {} ({} had entry ids)", b.len(), items.len());
        let t = Instant::now();
        match crate::ytm::remove_videos(&api, "LM", &items).await {
            Ok(()) => println!("  edit taken in {:.1}s", t.elapsed().as_secs_f32()),
            Err(e) => println!("  edit: {e:#}"),
        }
        watch(&api, b, t).await;

        println!("C: {} unlikes, 400 ms apart", c.len());
        let t = Instant::now();
        for id in c {
            if let Err(e) = crate::ytm::set_like(&api, api.epoch(), id, false).await {
                println!("  unlike {id}: {e:#}");
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
        println!("  sent in {:.1}s", t.elapsed().as_secs_f32());
        watch(&api, c, t).await;
    }

    /// How YouTube Music takes a run of unlikes: unlikes the newest `YTM_LAG_N` liked songs
    /// `YTM_LAG_GAP` ms apart, watches Liked Music, then likes them again oldest first so
    /// the order is as before.
    /// `YTM_DATA_DIR=<profile> cargo test --release -- --ignored unlike_lag_live --nocapture`
    #[tokio::test]
    #[ignore]
    async fn unlike_lag_live() {
        use std::time::{Duration, Instant};
        let dir = std::path::PathBuf::from(std::env::var("YTM_DATA_DIR").unwrap());
        let api = crate::ytmapi::Api::new(&dir);
        assert!(api.account().is_some(), "no session in the vault");
        let n: usize = std::env::var("YTM_LAG_N").ok().and_then(|v| v.parse().ok()).unwrap_or(20);
        let gap = Duration::from_millis(std::env::var("YTM_LAG_GAP").ok().and_then(|v| v.parse().ok()).unwrap_or(0));
        async fn listed(api: &crate::ytmapi::Api) -> anyhow::Result<Vec<String>> {
            Ok(crate::ytm::playlist(api, "LM", true, None).await?.tracks.into_iter().map(|t| t.id).collect())
        }
        // YTM_LAG_MODE=edit: one edit of the Liked Music playlist taking the entries out.
        let edit = std::env::var("YTM_LAG_MODE").is_ok_and(|m| m == "edit");
        let lm = crate::ytm::playlist(&api, "LM", true, None).await.unwrap();
        let before: Vec<String> = lm.tracks.iter().map(|t| t.id.clone()).collect();
        let pick: Vec<String> = before.iter().take(n).cloned().collect();
        let sets: Vec<(String, String)> = lm.tracks.iter().zip(&lm.set_ids).take(n).filter_map(|(t, s)| Some((t.id.clone(), s.clone()?))).collect();
        println!("Liked Music lists {}; {} of the newest {n} have entry ids", before.len(), sets.len());
        let t = Instant::now();
        if edit {
            println!("one playlist edit removing {}", sets.len());
            if let Err(e) = crate::ytm::remove_videos(&api, "LM", &sets).await {
                println!("edit: {e:#}");
            }
        } else {
            println!("unliking one by one, {gap:?} apart");
            for id in &pick {
                if let Err(e) = crate::ytm::set_like(&api, api.epoch(), id, false).await {
                    println!("unlike {id}: {e:#}");
                }
                tokio::time::sleep(gap).await;
            }
        }
        println!("{:?}: all sent", t.elapsed());
        for _ in 0..12 {
            tokio::time::sleep(Duration::from_secs(5)).await;
            match listed(&api).await {
                Ok(now) => {
                    let left = pick.iter().filter(|id| now.contains(id)).count();
                    println!("{:?}: Liked Music lists {}, {left} of the {n} still in it", t.elapsed(), now.len());
                    if left == 0 {
                        break;
                    }
                }
                Err(e) => println!("{:?}: reading Liked Music: {e:#}", t.elapsed()),
            }
        }
        // Back as they were: oldest first, so the newest ends up on top again.
        for id in pick.iter().rev() {
            if let Err(e) = crate::ytm::set_like(&api, api.epoch(), id, true).await {
                println!("like {id}: {e:#}");
            }
            tokio::time::sleep(Duration::from_millis(600)).await;
        }
        for _ in 0..12 {
            tokio::time::sleep(Duration::from_secs(5)).await;
            if let Ok(now) = listed(&api).await {
                let top: Vec<String> = now.iter().take(n).cloned().collect();
                println!("restore: top {n} match before: {}, listed {}", top == pick, now.len());
                if top == pick {
                    break;
                }
            }
        }
    }

    /// The songs that came back doubtful with the old query: `cargo test --release -- --ignored matching_live --nocapture`
    #[tokio::test]
    #[ignore]
    async fn matching_live() {
        let dir = directories::ProjectDirs::from("", "", "ytm-rs").unwrap().data_dir().to_path_buf();
        let api = crate::ytmapi::Api::new(&dir);
        assert!(api.account().is_some(), "not signed in");
        let songs: &[(&str, &[&str])] = &[
            ("GO (feat. Juice WRLD)", &["The Kid LAROI", "Juice WRLD"]),
            ("Drunk And Nasty (feat. Sharc)", &["Pi'erre Bourne", "Sharc"]),
            ("Miss The Rage (feat. Playboi Carti)", &["Trippie Redd", "Playboi Carti"]),
            ("Nuketown (feat. Juice WRLD)", &["Ski Mask The Slump God", "Juice WRLD"]),
            ("One Dance", &["Drake", "Wizkid", "Kyla"]),
            ("Shinunoga E-Wa", &["Fujii Kaze"]),
        ];
        let mut sure = 0;
        let albums = super::Albums::default();
        for (name, artists) in songs {
            let t = super::Track { name: name.to_string(), artists: artists.iter().map(|a| a.to_string()).collect(), ..Default::default() };
            let r = super::search_song(&api, &albums, &t).await.unwrap();
            println!("{name} -> {:?}", r.as_ref().map(|(h, s)| (h.title.clone(), h.artist_line(), *s)));
            sure += r.is_some_and(|(_, s)| s) as usize;
        }
        assert_eq!(sure, songs.len());
    }

    /// `YTM_DATA_DIR=<profile> cargo test --release -- --ignored liked_music_live --nocapture`
    #[tokio::test]
    #[ignore]
    async fn liked_music_live() {
        let dir = std::path::PathBuf::from(std::env::var("YTM_DATA_DIR").unwrap());
        let api = crate::ytmapi::Api::new(&dir);
        assert!(api.account().is_some(), "no session in the vault");
        for limit in [100, 1000, 20_000] {
            let t = std::time::Instant::now();
            match crate::ytm::playlist(&api, "LM", true, Some(limit)).await {
                Ok(p) => println!("limit {limit}: {} tracks in {:?}", p.tracks.len(), t.elapsed()),
                Err(e) => println!("limit {limit}: {e:#}"),
            }
        }
    }
}
