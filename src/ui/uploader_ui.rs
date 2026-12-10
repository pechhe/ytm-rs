//! Standalone "Add to Library" uploader & watched inbox page:
//! stage local audio files, edit tags/artwork, convert unsupported formats,
//! deduplicate against YTM Uploads, and automatically like + place into playlists.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{RichText, Ui, vec2};

use super::App;
use super::pages::{setting_row, settings_card, toggle};
use super::widgets::pill;
use crate::backend::Req;
use crate::grab::{GrabCancel, GrabConfig, GrabEvent, GrabbedTrack};
use crate::model::Target;
use crate::theme::{self, icon};
use crate::tray::GrabMenu;
use crate::uploader::{
    TagMetadata, UploadOutcome, UploadRequest, read_file_tags, scan_audio_tree, scan_inbox_dir,
    spawn_pending_watcher, upload_with_cached_uploads, upload_with_post_actions,
};

#[derive(Clone)]
pub struct StagedUpload {
    pub path: PathBuf,
    /// The file's identity, resolved once when it's added: see [`identity`].
    pub id: PathBuf,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub cover_url: String,
}

#[derive(Default)]
pub struct GrabLive {
    pub running: bool,
    pub target: Option<String>,
    pub step: Option<String>,
    pub counter: Option<String>,
    pub last_saved: Vec<PathBuf>,
    pub last_error: Option<String>,
    /// Short-lived status mark beside the macOS menu bar icon (" ✓", " ⚠︎", " –").
    pub flash: Option<(String, Instant)>,
    pub pending_toast: Option<String>,
    pub pending_refresh_uploads: bool,
}

#[derive(Default)]
pub struct ImportLive {
    pub running: bool,
    pub done: usize,
    pub total: usize,
    pub uploaded: usize,
    pub linked: usize,
    pub failed: usize,
    pub current: String,
}

pub struct UploaderState {
    /// Files added by hand (picked, or dropped, signed out too): they go up only when
    /// Upload is clicked.
    pub staged: Vec<StagedUpload>,
    /// Files the watched inbox found, waiting for the uploads under way to finish: they go
    /// up on their own, apart from `staged`.
    pub inbox_queue: Vec<StagedUpload>,
    pub like_after: bool,
    pub dest_playlist_id: Option<String>,
    pub dest_playlist_name: String,
    pub inbox_dir: Option<PathBuf>,
    pub inbox_enabled: bool,
    /// The watched folder's paths scanned already.
    pub inbox_seen: HashSet<PathBuf>,
    /// The identities of the files the watched folder has queued, for this folder.
    inbox_ids: HashSet<PathBuf>,
    /// The identities of every file staged by hand: the inbox never sends one of them on
    /// its own, still staged or removed, in any folder.
    by_hand: HashSet<PathBuf>,
    pub last_inbox_scan: f64,
    pub status_log: Arc<Mutex<Vec<String>>>,
    pub uploading: Arc<AtomicBool>,

    // ---- Native Grab + bulk folder import state
    pub grab_url_input: String,
    pub grab_save_local: bool,
    pub grab_dir: PathBuf,
    pub grab_auto_upload: bool,
    pub grab_discogs_token: String,
    pub grab_live: Arc<Mutex<GrabLive>>,
    pub grab_cancel: Option<GrabCancel>,
    pub import_live: Arc<Mutex<ImportLive>>,
    pub import_cancel: Option<Arc<AtomicBool>>,
    /// One-shot launch flag (`--import-grab-folder`): starts the folder import once signed in.
    pub auto_import_on_signin: bool,
}

impl Default for UploaderState {
    fn default() -> Self {
        Self {
            staged: Vec::new(),
            inbox_queue: Vec::new(),
            like_after: true,
            dest_playlist_id: None,
            dest_playlist_name: String::new(),
            inbox_dir: None,
            inbox_enabled: false,
            inbox_seen: HashSet::new(),
            inbox_ids: HashSet::new(),
            by_hand: HashSet::new(),
            last_inbox_scan: 0.0,
            status_log: Arc::new(Mutex::new(Vec::new())),
            uploading: Arc::new(AtomicBool::new(false)),
            grab_url_input: String::new(),
            grab_save_local: true,
            grab_dir: crate::grab::default_grab_dir(),
            grab_auto_upload: true,
            grab_discogs_token: String::new(),
            grab_live: Arc::new(Mutex::new(GrabLive::default())),
            grab_cancel: None,
            import_live: Arc::new(Mutex::new(ImportLive::default())),
            import_cancel: None,
            auto_import_on_signin: std::env::args_os().any(|a| a == "--import-grab-folder"),
        }
    }
}

#[cfg(test)]
thread_local! {
    /// How many paths [`identity`] has resolved on this thread.
    static RESOLVED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A file's identity, the same however it's reached (a link, `/tmp` for `/private/tmp`):
/// its resolved path, or the path as it is where it can't be resolved. Resolved once per
/// file added, and kept with it.
fn identity(path: &std::path::Path) -> PathBuf {
    #[cfg(test)]
    RESOLVED.with(|n| n.set(n.get() + 1));
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned())
}

/// The file at `path`, `id` its identity, with its tags.
fn staged_upload(path: PathBuf, id: PathBuf) -> StagedUpload {
    let meta = read_file_tags(&path);
    StagedUpload { path, id, title: meta.title, artist: meta.artist, album: meta.album.unwrap_or_default(), cover_url: String::new() }
}

impl UploaderState {
    /// Stages files by hand: they wait for Upload. One the inbox has queued too comes out
    /// of its queue: staged by hand, it's to be looked over first.
    /// Marked as staged by hand from now on, so removing it doesn't hand it to the inbox,
    /// whether or not the inbox has scanned yet.
    pub fn add_paths(&mut self, paths: Vec<PathBuf>) {
        let mut staged: HashSet<PathBuf> = self.staged.iter().map(|s| s.id.clone()).collect();
        for path in paths {
            if !crate::uploader::is_supported_audio(&path) {
                continue;
            }
            let id = identity(&path);
            self.by_hand.insert(id.clone());
            if staged.insert(id.clone()) {
                self.staged.push(staged_upload(path, id));
            }
        }
        let by_hand = &self.by_hand;
        self.inbox_queue.retain(|q| !by_hand.contains(&q.id));
    }

    /// Watches `dir` from now on, or none. What the folder watched until now has queued and
    /// not started goes: an upload under way finishes.
    pub fn set_inbox_dir(&mut self, dir: Option<PathBuf>) {
        self.inbox_dir = dir;
        self.inbox_seen.clear();
        self.inbox_ids.clear();
        self.inbox_queue.clear();
        self.last_inbox_scan = 0.0;
    }

    /// Switches watching the folder on or off. Off, what it has queued and not started goes.
    pub fn set_inbox_enabled(&mut self, on: bool) {
        self.inbox_enabled = on;
        if !on {
            self.inbox_queue.clear();
        }
    }

    fn busy(&self) -> bool {
        self.uploading.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The inbox's turn at `now`: signed in with it on, a scan every 15 s queues what's new
    /// in it, and what it has queued is the batch to upload once nothing else is. Only
    /// what it found itself: the files staged by hand (the same file in the folder too)
    /// wait for Upload.
    fn inbox_batch(&mut self, signed_in: bool, now: f64) -> Option<Vec<StagedUpload>> {
        if !signed_in || !self.inbox_enabled {
            return None;
        }
        if let Some(dir) = self.inbox_dir.clone()
            && now - self.last_inbox_scan >= 15.0
        {
            self.last_inbox_scan = now;
            // Only the paths not scanned before are resolved.
            for path in scan_inbox_dir(&dir, &mut self.inbox_seen) {
                let id = identity(&path);
                if !self.by_hand.contains(&id) && self.inbox_ids.insert(id.clone()) {
                    self.inbox_queue.push(staged_upload(path, id));
                }
            }
        }
        (!self.inbox_queue.is_empty() && !self.busy()).then(|| std::mem::take(&mut self.inbox_queue))
    }

    /// The files staged by hand, as the batch to upload, when Upload is clicked.
    fn staged_batch(&mut self) -> Option<Vec<StagedUpload>> {
        (!self.staged.is_empty() && !self.busy()).then(|| std::mem::take(&mut self.staged))
    }
}

/// Periodic background inbox scan called from App::update.
pub fn poll_inbox(app: &mut App, now: f64) {
    if let Some(batch) = app.uploader_ui.inbox_batch(app.logged_in, now) {
        start_uploads(app, batch);
    }
}

/// Poll live Grab / Import state each frame: clear expired menu bar flashes, deliver toasts,
/// and refresh Library → Uploads once background uploads settle.
pub fn poll_grab(app: &mut App, ctx: &egui::Context) {
    let mut toast: Option<String> = None;
    let mut refresh = false;
    let mut next_clear: Option<Duration> = None;
    {
        let mut live = app.uploader_ui.grab_live.lock().unwrap();
        if let Some((_, at)) = &live.flash {
            let elapsed = at.elapsed();
            if elapsed >= Duration::from_secs(6) {
                live.flash = None;
            } else {
                next_clear = Some(Duration::from_secs(6) - elapsed);
            }
        }
        if let Some(msg) = live.pending_toast.take() {
            toast = Some(msg);
        }
        if live.pending_refresh_uploads {
            live.pending_refresh_uploads = false;
            refresh = true;
        }
    }
    if let Some(wait) = next_clear {
        ctx.request_repaint_after(wait);
    }
    if let Some(msg) = toast {
        app.toast(msg);
    }
    if refresh && app.logged_in {
        app.backend.request(Req::Uploads);
    }
    if app.uploader_ui.auto_import_on_signin && app.logged_in {
        app.uploader_ui.auto_import_on_signin = false;
        app.go(super::Page::Uploader);
        start_import_grab_folder(app);
    }
}

/// Build the tray / macOS menu bar representation of current Grab or Import progress.
pub fn grab_menu_state(state: &UploaderState) -> GrabMenu {
    let live = state.grab_live.lock().unwrap();
    let imp = state.import_live.lock().unwrap();

    let reveal_label = if live.last_saved.is_empty() {
        None
    } else if live.last_saved.len() == 1 {
        let name = live.last_saved[0]
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file");
        Some(crate::tr!("grab-tray-show-file", name = name))
    } else {
        Some(crate::tr!("grab-tray-show-tracks", count = live.last_saved.len()))
    };

    if live.running {
        let badge = match &live.counter {
            Some(c) => Some(format!(" {c}")),
            None => Some(" …".to_owned()),
        };
        return GrabMenu {
            running: true,
            target: live.target.clone(),
            step: live.step.clone(),
            badge,
            reveal_label,
            has_error: false,
        };
    }

    if imp.running {
        let counter = format!("{}/{}", imp.done, imp.total);
        return GrabMenu {
            running: true,
            target: Some("Grab folder".to_owned()),
            step: Some(format!("{counter} · {}", imp.current)),
            badge: Some(format!(" {counter}")),
            reveal_label,
            has_error: false,
        };
    }

    let badge = live.flash.as_ref().map(|(mark, _)| format!(" {mark}"));
    GrabMenu {
        running: false,
        target: None,
        step: None,
        badge,
        reveal_label,
        has_error: live.last_error.is_some(),
    }
}

/// Grab the active browser page (called from the menu bar, Uploader page, or Command Palette).
pub fn grab_page(app: &mut App) {
    let browser = crate::grab::browser::snapshot_browser();
    start_grab(app, None, browser);
}

/// Grab an explicit URL pasted into Peach Music.
pub fn grab_url(app: &mut App, url: String) {
    let trimmed = url.trim().to_owned();
    if trimmed.is_empty() {
        return;
    }
    start_grab(app, Some(trimmed), None);
}

/// Cancel an in-flight Grab or Grab-folder import.
pub fn cancel_grab(app: &mut App) {
    if let Some(cancel) = &app.uploader_ui.grab_cancel {
        cancel.cancel();
    }
    if let Some(cancel) = &app.uploader_ui.import_cancel {
        cancel.store(true, Ordering::Relaxed);
    }
}

/// Reveal the last locally saved Grab file(s) in Finder / the system file manager.
pub fn reveal_last_grab(app: &App) {
    let paths = app.uploader_ui.grab_live.lock().unwrap().last_saved.clone();
    let Some(first) = paths.first() else {
        return;
    };
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg("-R").arg(first).spawn();
    }
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("explorer")
            .arg(format!("/select,{}", first.display()))
            .spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(parent) = first.parent() {
            let _ = std::process::Command::new("xdg-open").arg(parent).spawn();
        }
    }
}

/// Open the local Grab folder in Finder / the system file manager.
pub fn open_grab_folder(app: &App) {
    let dir = app.uploader_ui.grab_dir.clone();
    let _ = std::fs::create_dir_all(&dir);
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(&dir).spawn();
    }
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("explorer").arg(&dir).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(&dir).spawn();
    }
}

fn push_log(log_buf: &Arc<Mutex<Vec<String>>>, msg: String) {
    let mut guard = log_buf.lock().unwrap();
    guard.push(msg);
    if guard.len() > 200 {
        let drop_n = guard.len() - 200;
        guard.drain(..drop_n);
    }
}

fn start_grab(app: &mut App, url_override: Option<String>, browser: Option<crate::grab::browser::ForeignApp>) {
    {
        let mut live = app.uploader_ui.grab_live.lock().unwrap();
        if live.running {
            return;
        }
        live.running = true;
        live.target = url_override.as_deref().map(crate::grab::short_label);
        live.step = Some(if url_override.is_none() {
            "Finding the page…".to_owned()
        } else {
            "Starting…".to_owned()
        });
        live.counter = None;
        live.last_error = None;
        live.flash = None;
    }

    let cancel = GrabCancel::new();
    app.uploader_ui.grab_cancel = Some(cancel.clone());

    let config = GrabConfig {
        save_local: app.uploader_ui.grab_save_local,
        output_dir: app.uploader_ui.grab_dir.clone(),
        discogs_token: (!app.uploader_ui.grab_discogs_token.trim().is_empty())
            .then(|| app.uploader_ui.grab_discogs_token.trim().to_owned()),
    };
    let auto_upload = app.uploader_ui.grab_auto_upload;
    let like_after = app.uploader_ui.like_after;
    let dest_playlist_id = app.uploader_ui.dest_playlist_id.clone();

    let api = app.backend.api();
    let epoch = app.account_epoch;
    let http = app.backend.http();
    let data_dir = app.backend.data_dir().to_owned();
    let db = app.library_db.clone();
    let live = app.uploader_ui.grab_live.clone();
    let log_buf = app.uploader_ui.status_log.clone();
    let wake = app.backend.clone();

    app.backend.spawn(async move {
        let resolved_url = match url_override {
            Some(u) => Ok(u),
            None => tokio::task::spawn_blocking(move || crate::grab::browser::read_current_page(browser))
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("{e}"))),
        };

        let target_url = match resolved_url {
            Ok(u) => u,
            Err(e) => {
                let msg = format!("{e:#}");
                push_log(&log_buf, format!("Grab failed: {msg}"));
                let mut g = live.lock().unwrap();
                g.running = false;
                g.target = None;
                g.step = None;
                g.counter = None;
                g.last_error = Some(msg.clone());
                g.flash = Some(("⚠︎".to_owned(), Instant::now()));
                g.pending_toast = Some(format!("Grab failed: {msg}"));
                wake.wake();
                return;
            }
        };

        if cancel.is_cancelled() {
            let mut g = live.lock().unwrap();
            g.running = false;
            g.target = None;
            g.step = None;
            g.counter = None;
            g.flash = Some(("–".to_owned(), Instant::now()));
            wake.wake();
            return;
        }

        // Stream each finished track straight into the YouTube Music uploader while the next
        // track downloads so albums appear in Peach Music as fast as possible.
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<GrabbedTrack>();
        let upload_task = {
            let api = api.clone();
            let http = http.clone();
            let db = db.clone();
            let log_buf = log_buf.clone();
            let live = live.clone();
            let wake = wake.clone();
            let dest_playlist_id = dest_playlist_id.clone();
            tokio::spawn(async move {
                let mut uploaded = 0usize;
                let mut linked = 0usize;
                let mut upload_errors = Vec::new();
                let mut any_pending = false;
                let mut cached_uploads: Option<Vec<crate::model::Track>> = None;

                while let Some(track) = rx.recv().await {
                    if !auto_upload {
                        continue;
                    }
                    if api.account().is_none() {
                        push_log(
                            &log_buf,
                            format!("Saved {} (sign in to upload to Peach Music)", track.meta.title),
                        );
                        wake.wake();
                        continue;
                    }
                    if cached_uploads.is_none() {
                        cached_uploads = crate::ytm::uploads_at(&api, epoch).await.ok();
                    }
                    let req = UploadRequest {
                        epoch,
                        path: track.mp3_path.clone(),
                        meta: track.meta.clone(),
                        dest_playlist_id: dest_playlist_id.clone(),
                        like_after,
                        liked_at: None,
                    };
                    match upload_with_cached_uploads(&api, &http, &db, req, cached_uploads.as_deref()).await {
                        Ok(UploadOutcome::LinkedExisting(t)) => {
                            linked += 1;
                            push_log(&log_buf, format!("Already in Peach Music: {}", t.title));
                        }
                        Ok(UploadOutcome::QueuedPending(p)) => {
                            uploaded += 1;
                            any_pending = true;
                            push_log(&log_buf, format!("Uploaded to Peach Music: {} — {}", p.artist, p.title));
                        }
                        Err(e) => {
                            let err = format!("Upload failed ({}): {e:#}", track.meta.title);
                            push_log(&log_buf, err.clone());
                            upload_errors.push(err);
                        }
                    }
                    drop(track);
                    wake.wake();
                }

                if any_pending {
                    let w = wake.clone();
                    let l = live.clone();
                    spawn_pending_watcher(api, db, move |_| {
                        l.lock().unwrap().pending_refresh_uploads = true;
                        w.wake();
                    });
                }
                (uploaded, linked, upload_errors)
            })
        };

        let grab_res = crate::grab::run_grab(&http, &data_dir, &target_url, &config, &cancel, |event| match event {
            GrabEvent::Target(u) => {
                let mut g = live.lock().unwrap();
                g.target = Some(crate::grab::short_label(&u));
                wake.wake();
            }
            GrabEvent::Step { text, counter } => {
                let mut g = live.lock().unwrap();
                g.step = Some(text);
                if counter.is_some() {
                    g.counter = counter;
                }
                wake.wake();
            }
            GrabEvent::TrackReady(track) => {
                push_log(&log_buf, format!("Grabbed: {} — {}", track.meta.artist, track.meta.title));
                let _ = tx.send(track);
                wake.wake();
            }
        })
        .await;

        drop(tx);
        let (uploaded, linked, upload_errors) = upload_task.await.unwrap_or_default();

        let mut g = live.lock().unwrap();
        g.running = false;
        g.target = None;
        g.step = None;
        g.counter = None;

        match grab_res {
            Ok(summary) => {
                if !summary.saved_paths.is_empty() {
                    g.last_saved = summary.saved_paths;
                }
                let mut issues = Vec::new();
                if let Some(p) = summary.problems {
                    issues.push(p);
                }
                issues.extend(upload_errors);
                if issues.is_empty() {
                    g.last_error = None;
                    g.flash = Some(("✓".to_owned(), Instant::now()));
                    let toast = if auto_upload && (uploaded > 0 || linked > 0) {
                        format!(
                            "Grabbed {} track{} ({} uploaded, {} already in library)",
                            summary.track_count,
                            if summary.track_count == 1 { "" } else { "s" },
                            uploaded,
                            linked
                        )
                    } else {
                        format!(
                            "Grabbed {} track{}",
                            summary.track_count,
                            if summary.track_count == 1 { "" } else { "s" }
                        )
                    };
                    g.pending_toast = Some(toast);
                } else {
                    let msg = issues.join("
");
                    g.last_error = Some(msg);
                    g.flash = Some(("⚠︎".to_owned(), Instant::now()));
                    g.pending_toast = Some(format!(
                        "Grabbed {} track{} with some issues (see Uploader log)",
                        summary.track_count,
                        if summary.track_count == 1 { "" } else { "s" }
                    ));
                }
            }
            Err(e) if cancel.is_cancelled() || e.to_string().contains("Canceled") => {
                push_log(&log_buf, "Grab canceled.".to_owned());
                g.flash = Some(("–".to_owned(), Instant::now()));
                g.pending_toast = Some("Grab canceled".to_owned());
            }
            Err(e) => {
                let msg = format!("{e:#}");
                push_log(&log_buf, format!("Grab failed: {msg}"));
                g.last_error = Some(msg.clone());
                g.flash = Some(("⚠︎".to_owned(), Instant::now()));
                g.pending_toast = Some(format!("Grab failed: {msg}"));
            }
        }
        wake.wake();
    });
}

/// Recursively import and upload every audio file from the Grab folder into Peach Music,
/// skipping tracks already present in YouTube Music Uploads.
pub fn start_import_grab_folder(app: &mut App) {
    if !app.logged_in {
        app.toast("Sign in to YouTube Music to import your Grab folder.");
        return;
    }
    {
        let imp = app.uploader_ui.import_live.lock().unwrap();
        if imp.running {
            return;
        }
    }

    let dir = app.uploader_ui.grab_dir.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    app.uploader_ui.import_cancel = Some(cancel.clone());

    let like_after = app.uploader_ui.like_after;
    let dest_playlist_id = app.uploader_ui.dest_playlist_id.clone();
    let api = app.backend.api();
    let epoch = app.account_epoch;
    let http = app.backend.http();
    let db = app.library_db.clone();
    let imp_live = app.uploader_ui.import_live.clone();
    let grab_live = app.uploader_ui.grab_live.clone();
    let log_buf = app.uploader_ui.status_log.clone();
    let wake = app.backend.clone();

    {
        let mut imp = imp_live.lock().unwrap();
        *imp = ImportLive {
            running: true,
            current: "Scanning Grab folder…".to_owned(),
            ..Default::default()
        };
    }

    app.backend.spawn(async move {
        let files = tokio::task::spawn_blocking(move || scan_audio_tree(&dir))
            .await
            .unwrap_or_default();

        if files.is_empty() {
            let mut imp = imp_live.lock().unwrap();
            imp.running = false;
            grab_live.lock().unwrap().pending_toast = Some("No audio files found in the Grab folder.".to_owned());
            wake.wake();
            return;
        }

        {
            let mut imp = imp_live.lock().unwrap();
            imp.total = files.len();
            imp.current = "Checking existing uploads…".to_owned();
        }
        wake.wake();

        let cached_uploads = crate::ytm::uploads_at(&api, epoch).await.ok();
        let mut any_pending = false;

        for (idx, path) in files.into_iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                push_log(&log_buf, "Grab folder import canceled.".to_owned());
                break;
            }
            let meta = read_file_tags(&path);
            let label = if meta.artist.is_empty() {
                meta.title.clone()
            } else {
                format!("{} — {}", meta.artist, meta.title)
            };
            {
                let mut imp = imp_live.lock().unwrap();
                imp.done = idx;
                imp.current = label.clone();
            }
            wake.wake();

            let req = UploadRequest {
                epoch,
                path,
                meta,
                dest_playlist_id: dest_playlist_id.clone(),
                like_after,
                liked_at: None,
            };
            match upload_with_cached_uploads(&api, &http, &db, req, cached_uploads.as_deref()).await {
                Ok(UploadOutcome::LinkedExisting(t)) => {
                    imp_live.lock().unwrap().linked += 1;
                    push_log(&log_buf, format!("Skipped (already uploaded): {}", t.title));
                }
                Ok(UploadOutcome::QueuedPending(p)) => {
                    any_pending = true;
                    let uploaded_now = {
                        let mut imp = imp_live.lock().unwrap();
                        imp.uploaded += 1;
                        imp.uploaded
                    };
                    push_log(&log_buf, format!("Uploaded: {} — {}", p.artist, p.title));
                    // Start settling in the background every 20 tracks so large imports appear
                    // in Peach Music continuously rather than waiting for all files to upload.
                    if uploaded_now.is_multiple_of(20) {
                        let w = wake.clone();
                        let l = grab_live.clone();
                        spawn_pending_watcher(api.clone(), db.clone(), move |_| {
                            l.lock().unwrap().pending_refresh_uploads = true;
                            w.wake();
                        });
                    }
                }
                Err(e) => {
                    imp_live.lock().unwrap().failed += 1;
                    push_log(&log_buf, format!("Import failed ({label}): {e:#}"));
                }
            }
            imp_live.lock().unwrap().done = idx + 1;
            wake.wake();
        }

        if any_pending {
            let w = wake.clone();
            let l = grab_live.clone();
            spawn_pending_watcher(api, db, move |_| {
                l.lock().unwrap().pending_refresh_uploads = true;
                w.wake();
            });
        }

        let (uploaded, linked, failed, cancelled) = {
            let mut imp = imp_live.lock().unwrap();
            imp.running = false;
            (imp.uploaded, imp.linked, imp.failed, cancel.load(Ordering::Relaxed))
        };
        {
            let mut g = grab_live.lock().unwrap();
            g.flash = Some((
                if cancelled {
                    "–"
                } else if failed > 0 {
                    "⚠︎"
                } else {
                    "✓"
                }
                .to_owned(),
                Instant::now(),
            ));
            g.pending_toast = Some(if cancelled {
                format!("Import canceled ({uploaded} uploaded, {linked} already in library)")
            } else {
                format!("Grab folder import complete: {uploaded} uploaded, {linked} already in library, {failed} failed")
            });
        }
        wake.wake();
    });
}

fn start_uploads(app: &mut App, batch: Vec<StagedUpload>) {
    let dest_playlist_id = app.uploader_ui.dest_playlist_id.clone();
    let like_after = app.uploader_ui.like_after;
    let api = app.backend.api();
    let epoch = app.account_epoch;
    let http = app.backend.http();
    let db = app.library_db.clone();
    let log_buf = app.uploader_ui.status_log.clone();
    let busy = app.uploader_ui.uploading.clone();
    let backend_wake = app.backend.clone();
    busy.store(true, std::sync::atomic::Ordering::Relaxed);

    app.backend.spawn(async move {
        let mut any_pending = false;
        for item in batch {
            let req = UploadRequest {
                epoch,
                path: item.path.clone(),
                meta: TagMetadata {
                    title: item.title.clone(),
                    artist: item.artist.clone(),
                    album: (!item.album.trim().is_empty()).then(|| item.album.clone()),
                    cover_url: (!item.cover_url.trim().is_empty()).then(|| item.cover_url.clone()),
                },
                dest_playlist_id: dest_playlist_id.clone(),
                like_after,
                liked_at: None,
            };
            let msg = match upload_with_post_actions(&api, &http, &db, req).await {
                Ok(UploadOutcome::LinkedExisting(t)) => format!("Linked existing upload: {}", t.title),
                Ok(UploadOutcome::QueuedPending(p)) => {
                    any_pending = true;
                    format!("Uploaded & waiting for YTM processing: {}", p.title)
                }
                Err(e) => format!("Failed ({}): {e:#}", item.title),
            };
            log_buf.lock().unwrap().push(msg);
            backend_wake.wake();
        }
        if any_pending {
            let w = backend_wake.clone();
            spawn_pending_watcher(api, db, move |_| w.wake());
        }
        busy.store(false, std::sync::atomic::Ordering::Relaxed);
        backend_wake.wake();
    });
}

pub fn page(app: &mut App, ui: &mut Ui) {
    let accent = app.accent_color();
    let avail = ui.available_width();
    let w = avail.min(1080.0);

    ui.horizontal(|ui| {
        ui.add_space(((avail - w) / 2.0).max(0.0));
        ui.vertical(|ui| {
            ui.set_width(w);
            ui.add_space(6.0);
            ui.label(RichText::new(crate::tr!("uploader-title")).font(theme::bold(30.0)).color(theme::text()));
            ui.label(RichText::new(crate::tr!("uploader-subtitle")).font(theme::regular(13.5)).color(theme::text_dim()));
            ui.add_space(16.0);

            // ---- Grab from Web Card
            settings_card(ui, |ui| {
                ui.add_space(10.0);
                ui.label(RichText::new(crate::tr!("grab-title")).font(theme::bold(16.0)).color(theme::text()));
                ui.label(RichText::new(crate::tr!("grab-subtitle")).font(theme::regular(13.0)).color(theme::text_dim()));
                ui.add_space(10.0);

                let (grab_running, grab_target, grab_step, grab_err) = {
                    let g = app.uploader_ui.grab_live.lock().unwrap();
                    (g.running, g.target.clone(), g.step.clone(), g.last_error.clone())
                };
                let (imp_running, imp_done, imp_total, imp_uploaded, imp_linked, imp_failed, imp_current) = {
                    let i = app.uploader_ui.import_live.lock().unwrap();
                    (i.running, i.done, i.total, i.uploaded, i.linked, i.failed, i.current.clone())
                };

                let mut submit_url = false;
                let mut trigger_page = false;
                let mut trigger_cancel = false;
                ui.horizontal_wrapped(|ui| {
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut app.uploader_ui.grab_url_input)
                            .desired_width((w - 310.0).max(240.0))
                            .hint_text(crate::tr!("grab-url-hint")),
                    );
                    if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !grab_running {
                        submit_url = true;
                    }
                    ui.add_space(6.0);
                    if grab_running {
                        if pill(ui, crate::tr!("grab-cancel"), Some(icon::X), false).clicked() {
                            trigger_cancel = true;
                        }
                    } else {
                        if !app.uploader_ui.grab_url_input.trim().is_empty()
                            && pill(ui, crate::tr!("grab-url-action"), Some(icon::DOWNLOAD), true).clicked()
                        {
                            submit_url = true;
                        }
                        if pill(ui, crate::tr!("grab-this-page"), Some(icon::LINK), app.uploader_ui.grab_url_input.trim().is_empty()).clicked() {
                            trigger_page = true;
                        }
                    }
                });
                if submit_url {
                    let url = std::mem::take(&mut app.uploader_ui.grab_url_input);
                    grab_url(app, url);
                } else if trigger_page {
                    grab_page(app);
                } else if trigger_cancel {
                    cancel_grab(app);
                }

                if grab_running {
                    ui.add_space(8.0);
                    let target_line = grab_target
                        .as_deref()
                        .map(|t| format!("Grabbing {t}"))
                        .unwrap_or_else(|| "Grabbing…".to_owned());
                    ui.label(RichText::new(target_line).font(theme::bold(13.0)).color(accent));
                    if let Some(step) = grab_step {
                        ui.label(RichText::new(step).font(theme::regular(12.5)).color(theme::text_dim()));
                    }
                } else if let Some(err) = grab_err {
                    ui.add_space(6.0);
                    ui.label(RichText::new(err).font(theme::regular(12.5)).color(theme::RED));
                }

                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    toggle(ui, &mut app.uploader_ui.grab_auto_upload, crate::tr!("grab-auto-upload"));
                    ui.label(RichText::new(crate::tr!("grab-auto-upload")).font(theme::regular(13.5)).color(theme::text()));
                    ui.add_space(16.0);
                    toggle(ui, &mut app.uploader_ui.grab_save_local, crate::tr!("grab-save-local"));
                    ui.label(RichText::new(crate::tr!("grab-save-local")).font(theme::regular(13.5)).color(theme::text()));
                });

                ui.add_space(8.0);
                let grab_dir_str = app.uploader_ui.grab_dir.display().to_string();
                let mut trigger_import = false;
                let mut trigger_open = false;
                setting_row(ui, crate::tr!("grab-folder-title"), Some(&grab_dir_str), |ui| {
                    if pill(ui, crate::tr!("grab-folder-open"), Some(icon::FOLDER_OPEN), false).clicked() {
                        trigger_open = true;
                    }
                    ui.add_space(6.0);
                    if pill(ui, crate::tr!("grab-folder-choose"), None, false).clicked()
                        && let Some(dir) = rfd::FileDialog::new().pick_folder()
                    {
                        app.uploader_ui.grab_dir = dir;
                    }
                    ui.add_space(6.0);
                    if imp_running {
                        if pill(ui, crate::tr!("grab-import-cancel"), Some(icon::X), false).clicked() {
                            cancel_grab(app);
                        }
                    } else if app.logged_in && pill(ui, crate::tr!("grab-import-all"), Some(icon::UPLOAD), true).clicked() {
                        trigger_import = true;
                    }
                });
                if trigger_open {
                    open_grab_folder(app);
                }
                if trigger_import {
                    start_import_grab_folder(app);
                }

                if imp_running {
                    ui.add_space(6.0);
                    let progress = format!(
                        "Importing {imp_done}/{imp_total} ({imp_uploaded} uploaded, {imp_linked} already in library, {imp_failed} failed) — {imp_current}"
                    );
                    ui.label(RichText::new(progress).font(theme::regular(12.5)).color(accent));
                }

                ui.add_space(6.0);
                setting_row(ui, crate::tr!("grab-discogs-token"), None, |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut app.uploader_ui.grab_discogs_token)
                            .password(true)
                            .desired_width(240.0)
                            .hint_text(crate::tr!("grab-discogs-token-hint")),
                    );
                });
                ui.add_space(8.0);
            });

            ui.add_space(16.0);
            // ---- Staging & Post-upload Actions Card
            settings_card(ui, |ui| {
                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    if pill(ui, crate::tr!("uploader-pick-files"), Some(icon::UPLOAD), true).clicked()
                        && let Some(files) = rfd::FileDialog::new()
                            .add_filter("Audio", &["mp3", "flac", "m4a", "ogg", "wma", "wav", "aif", "aiff", "opus"])
                            .pick_files()
                    {
                        app.uploader_ui.add_paths(files);
                    }
                    ui.add_space(8.0);
                    ui.checkbox(&mut app.uploader_ui.like_after, RichText::new(crate::tr!("uploader-like-after")).font(theme::regular(13.5)).color(theme::text()));
                    ui.add_space(8.0);
                    let current_pl = if app.uploader_ui.dest_playlist_id.is_none() {
                        crate::tr!("uploader-no-playlist").to_owned()
                    } else {
                        app.uploader_ui.dest_playlist_name.clone()
                    };
                    let user_playlists: Vec<(String, String)> = app
                        .library
                        .as_ref()
                        .map(|l| {
                            l.playlists
                                .iter()
                                .filter_map(|c| match &c.target {
                                    Target::Playlist(id) if id.starts_with("PL") && !app.smart_ui.is_mirror(&c.target) => Some((id.clone(), c.title.clone())),
                                    _ => None,
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    egui::ComboBox::from_id_salt("uploader-dest-pl")
                        .selected_text(current_pl)
                        .show_ui(ui, |ui| {
                            if ui.selectable_label(app.uploader_ui.dest_playlist_id.is_none(), crate::tr!("uploader-no-playlist")).clicked() {
                                app.uploader_ui.dest_playlist_id = None;
                                app.uploader_ui.dest_playlist_name.clear();
                            }
                            for (id, name) in &user_playlists {
                                if ui.selectable_label(app.uploader_ui.dest_playlist_id.as_deref() == Some(id.as_str()), name).clicked() {
                                    app.uploader_ui.dest_playlist_id = Some(id.clone());
                                    app.uploader_ui.dest_playlist_name = name.clone();
                                }
                            }
                        });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let busy = app.uploader_ui.uploading.load(std::sync::atomic::Ordering::Relaxed);
                        if !app.uploader_ui.staged.is_empty() && !busy && app.logged_in {
                            let lbl = crate::tr!("uploader-start", count = app.uploader_ui.staged.len());
                            if pill(ui, &lbl, Some(icon::UPLOAD), true).clicked()
                                && let Some(batch) = app.uploader_ui.staged_batch()
                            {
                                start_uploads(app, batch);
                            }
                        }
                    });
                });
                ui.add_space(10.0);

                if app.uploader_ui.staged.is_empty() {
                    ui.label(RichText::new(crate::tr!("uploader-empty")).font(theme::regular(13.0)).color(theme::text_dim()));
                } else {
                    let mut remove_idx: Option<usize> = None;
                    for (i, item) in app.uploader_ui.staged.iter_mut().enumerate() {
                        ui.horizontal_wrapped(|ui| {
                            ui.add(egui::TextEdit::singleline(&mut item.title).desired_width(180.0).hint_text("Title"));
                            ui.add(egui::TextEdit::singleline(&mut item.artist).desired_width(160.0).hint_text("Artist"));
                            ui.add(egui::TextEdit::singleline(&mut item.album).desired_width(150.0).hint_text("Album"));
                            ui.add(egui::TextEdit::singleline(&mut item.cover_url).desired_width(180.0).hint_text("Cover image URL (optional)"));
                            if pill(ui, "×", None, false).clicked() {
                                remove_idx = Some(i);
                            }
                        });
                        ui.add_space(4.0);
                    }
                    if let Some(i) = remove_idx {
                        app.uploader_ui.staged.remove(i);
                    }
                }
                ui.add_space(10.0);
            });

            ui.add_space(16.0);
            // ---- Watched Inbox Folder Card
            settings_card(ui, |ui| {
                ui.add_space(10.0);
                let folder_desc = app
                    .uploader_ui
                    .inbox_dir
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| crate::tr!("uploader-inbox-none").to_owned());
                setting_row(ui, crate::tr!("uploader-inbox-title"), Some(&folder_desc), |ui| {
                    let mut on = app.uploader_ui.inbox_enabled;
                    if ui.checkbox(&mut on, RichText::new(crate::tr!("uploader-inbox-watch")).color(theme::text())).changed() {
                        app.uploader_ui.set_inbox_enabled(on);
                    }
                    ui.add_space(8.0);
                    if pill(ui, crate::tr!("uploader-inbox-choose"), Some(icon::FOLDER_OPEN), false).clicked()
                        && let Some(dir) = rfd::FileDialog::new().pick_folder()
                    {
                        app.uploader_ui.set_inbox_dir(Some(dir));
                        app.uploader_ui.set_inbox_enabled(true);
                    }
                });
                ui.add_space(8.0);
            });

            ui.add_space(16.0);
            // ---- Background Processing Queue
            let pending = app.library_db.list_pending_uploads().unwrap_or_default();
            let logs: Vec<String> = app.uploader_ui.status_log.lock().unwrap().clone();
            if !pending.is_empty() || !logs.is_empty() {
                settings_card(ui, |ui| {
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(crate::tr!("uploader-pending-title", count = pending.len())).font(theme::bold(15.0)).color(accent));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if !pending.is_empty() && pill(ui, crate::tr!("uploader-check-now"), None, false).clicked() {
                                let api = app.backend.api();
                                let db = app.library_db.clone();
                                let b = app.backend.clone();
                                app.backend.spawn(async move {
                                    let _ = crate::uploader::settle_pending_uploads(&api, &db).await;
                                    b.wake();
                                });
                            }
                        });
                    });
                    for job in &pending {
                        ui.label(RichText::new(format!("• {} — {} ({})", job.title, job.artist, job.status)).font(theme::regular(13.0)).color(theme::text_dim()));
                    }
                    for line in logs.iter().rev().take(12) {
                        ui.label(RichText::new(line).font(theme::regular(12.5)).color(theme::text_dim()));
                    }
                    ui.add_space(10.0);
                });
            }
            let _ = vec2(0.0, 0.0);
        });
    });
}

#[cfg(test)]
mod tests {
    use super::UploaderState;

    /// Signing in with a file staged by hand and a new one in the watched inbox uploads the
    /// inbox's alone: the one staged by hand waits for Upload, untouched.
    #[test]
    fn the_inbox_uploads_only_what_it_found() {
        let dir = std::env::temp_dir().join(format!("ytm-uploader-queues-{}", std::process::id()));
        let inbox = dir.join("inbox");
        std::fs::create_dir_all(&inbox).unwrap();
        let by_hand = dir.join("Staged - By Hand.mp3");
        let found = inbox.join("Found - In Inbox.mp3");
        std::fs::write(&by_hand, b"").unwrap();
        std::fs::write(&found, b"").unwrap();

        let mut state = UploaderState { inbox_dir: Some(inbox.clone()), inbox_enabled: true, ..Default::default() };
        // Signed out: dropped files are staged; the inbox isn't scanned.
        state.add_paths(vec![by_hand.clone()]);
        assert!(state.inbox_batch(false, 100.0).is_none());
        // Signed in: the inbox's file goes up on its own.
        let batch = state.inbox_batch(true, 100.0).expect("the inbox's file is queued for upload");
        assert_eq!(batch.iter().map(|s| &s.path).collect::<Vec<_>>(), vec![&found]);
        assert_eq!(state.staged.len(), 1, "the file staged by hand stays staged");
        assert_eq!(state.staged[0].path, by_hand);
        assert_eq!((state.staged[0].title.as_str(), state.staged[0].artist.as_str()), ("By Hand", "Staged"));
        // Later scans find nothing new, and never take the staged file.
        assert!(state.inbox_batch(true, 200.0).is_none());
        assert_eq!(state.staged.len(), 1);
        // Upload takes it.
        assert_eq!(state.staged_batch().map(|b| b.len()), Some(1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Signed out, a file from the watched folder is staged by hand and removed before the
    /// inbox has ever scanned: on sign-in the inbox doesn't send it.
    #[test]
    fn a_file_staged_and_removed_before_the_first_scan_isnt_sent() {
        let dir = std::env::temp_dir().join(format!("ytm-uploader-removed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let x = dir.join("Cancelled.wav");
        std::fs::write(&x, b"").unwrap();
        let mut state = UploaderState { inbox_dir: Some(dir.clone()), inbox_enabled: true, ..Default::default() };
        state.add_paths(vec![x.clone()]);
        assert!(state.inbox_batch(false, 100.0).is_none());
        // Remove, as the page does.
        state.staged.remove(0);
        let sent = state.inbox_batch(true, 100.0).unwrap_or_default();
        assert!(sent.iter().all(|s| s.path != x), "removed before the first scan, then sent on sign-in");
        // Through a link to it too, in another folder.
        #[cfg(unix)]
        {
            let link_dir = dir.join("links");
            std::fs::create_dir_all(&link_dir).unwrap();
            std::os::unix::fs::symlink(&x, link_dir.join("Link.wav")).unwrap();
            state.set_inbox_dir(Some(link_dir));
            assert!(state.inbox_batch(true, 200.0).is_none(), "the same file through a link isn't sent either");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Staging N files resolves each once: no comparing every pair of paths on the UI
    /// thread. The same file twice (a link to it) is staged once.
    #[test]
    fn staging_resolves_each_file_once() {
        let dir = std::env::temp_dir().join(format!("ytm-uploader-bulk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let paths: Vec<_> = (0..200).map(|i| {
            let p = dir.join(format!("{i:03}.wav"));
            std::fs::write(&p, b"").unwrap();
            p
        }).collect();
        let mut state = UploaderState::default();
        let before = super::RESOLVED.with(std::cell::Cell::get);
        state.add_paths(paths.clone());
        assert_eq!(super::RESOLVED.with(std::cell::Cell::get) - before, 200);
        assert_eq!(state.staged.len(), 200);
        // Again, and through a link: nothing new.
        state.add_paths(vec![paths[1].clone()]);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&paths[0], dir.join("link.wav")).unwrap();
            state.add_paths(vec![dir.join("link.wav")]);
        }
        assert_eq!(state.staged.len(), 200);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A file staged by hand while signed out that's in the watched folder too waits for
    /// Upload on sign-in, staged once; staging by hand takes one the inbox has queued out
    /// of its queue.
    #[test]
    fn a_file_staged_by_hand_is_never_uploaded_by_the_inbox() {
        let dir = std::env::temp_dir().join(format!("ytm-uploader-both-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let x = dir.join("X.mp3");
        std::fs::write(&x, b"").unwrap();
        let mut state = UploaderState { inbox_dir: Some(dir.clone()), inbox_enabled: true, ..Default::default() };
        state.add_paths(vec![x.clone()]);
        assert!(state.inbox_batch(false, 100.0).is_none());
        assert!(state.inbox_batch(true, 100.0).is_none(), "X isn't dispatched on sign-in");
        assert!(state.inbox_queue.is_empty());
        assert_eq!(state.staged.iter().filter(|s| s.path == x).count(), 1, "X stays staged, once");

        // Queued by the inbox first (an upload under way), then staged by hand: the hand wins.
        let y = dir.join("Y.mp3");
        std::fs::write(&y, b"").unwrap();
        state.uploading.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(state.inbox_batch(true, 200.0).is_none());
        assert_eq!(state.inbox_queue.len(), 1);
        state.add_paths(vec![y.clone()]);
        assert!(state.inbox_queue.is_empty());
        state.uploading.store(false, std::sync::atomic::Ordering::Relaxed);
        assert!(state.inbox_batch(true, 201.0).is_none());
        assert_eq!(state.staged.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// While an upload is under way the inbox queues a file from folder A; switching to
    /// folder B drops it, so it isn't sent when the upload finishes. Switching watching off
    /// does too.
    #[test]
    fn changing_the_watched_folder_drops_what_the_old_one_queued() {
        let dir = std::env::temp_dir().join(format!("ytm-uploader-switch-{}", std::process::id()));
        let (a, b) = (dir.join("a"), dir.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("From A.mp3"), b"").unwrap();
        let mut state = UploaderState { inbox_dir: Some(a.clone()), inbox_enabled: true, ..Default::default() };
        state.uploading.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(state.inbox_batch(true, 100.0).is_none());
        assert_eq!(state.inbox_queue.len(), 1);
        state.set_inbox_dir(Some(b.clone()));
        state.uploading.store(false, std::sync::atomic::Ordering::Relaxed);
        assert!(state.inbox_batch(true, 101.0).is_none(), "A's file isn't sent after switching to B");

        // Back to A, queued again while busy, then watching switched off and on.
        state.set_inbox_dir(Some(a.clone()));
        state.uploading.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(state.inbox_batch(true, 200.0).is_none());
        assert_eq!(state.inbox_queue.len(), 1);
        state.set_inbox_enabled(false);
        state.set_inbox_enabled(true);
        state.uploading.store(false, std::sync::atomic::Ordering::Relaxed);
        assert!(state.inbox_batch(true, 201.0).is_none(), "nothing queued survives watching off");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// While an upload is under way, what the inbox finds waits in its own queue, not
    /// among the files staged by hand, and goes up when the upload's done.
    #[test]
    fn inbox_files_wait_their_turn_in_their_own_queue() {
        let dir = std::env::temp_dir().join(format!("ytm-uploader-busy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let found = dir.join("New.flac");
        std::fs::write(&found, b"").unwrap();
        let state = &mut UploaderState { inbox_dir: Some(dir.clone()), inbox_enabled: true, ..Default::default() };
        state.uploading.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(state.inbox_batch(true, 100.0).is_none());
        assert!(state.staged.is_empty());
        assert_eq!(state.inbox_queue.len(), 1);
        state.uploading.store(false, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(state.inbox_batch(true, 101.0).map(|b| b.len()), Some(1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn grab_menu_state_reflects_progress_and_reveal() {
        let state = UploaderState::default();
        {
            let mut live = state.grab_live.lock().unwrap();
            live.running = true;
            live.target = Some("gutlevel.bandcamp.com/album/test".to_owned());
            live.step = Some("3/8 · Track Three".to_owned());
            live.counter = Some("3/8".to_owned());
            live.last_saved = vec![std::path::PathBuf::from("/tmp/Artist - Song.mp3")];
        }
        let menu = super::grab_menu_state(&state);
        assert!(menu.running);
        assert_eq!(menu.badge.as_deref(), Some(" 3/8"));
        assert_eq!(menu.reveal_label.as_deref(), Some("Show Artist - Song.mp3"));
    }

    #[test]
    fn recursive_audio_tree_finds_nested_album_tracks_and_skips_icloud_stubs() {
        let dir = std::env::temp_dir().join(format!("ytm-grab-tree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let album = dir.join("Artist - Album");
        std::fs::create_dir_all(&album).unwrap();
        let root_single = dir.join("Single.mp3");
        let nested_track = album.join("01 Track.mp3");
        let stub = album.join(".02 Track.mp3.icloud");
        let cover = album.join("cover.jpg");
        std::fs::write(&root_single, b"").unwrap();
        std::fs::write(&nested_track, b"").unwrap();
        std::fs::write(&stub, b"").unwrap();
        std::fs::write(&cover, b"").unwrap();

        let found = crate::uploader::scan_audio_tree(&dir);
        assert_eq!(found, vec![nested_track, root_single]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
