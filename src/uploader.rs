//! Seamless music uploader for both Upload-on-Miss (during Spotify/playlist sync)
//! and the standalone "Add to Library" + watched inbox workflow.
//!
//! Capabilities:
//! - Reads existing audio tags from local files (MP3, FLAC, M4A, OGG, WMA, WAV, AIFF).
//! - Stages a temporary copy, optionally transcodes unsupported formats (WAV/AIFF/OPUS)
//!   to FLAC via `ffmpeg` if available, and embeds title/artist/album/cover art with
//!   `mp4ameta` / `lofty` without mutating the user's original file.
//! - Checks existing YouTube Music `Uploads` to skip duplicate uploads and link directly.
//! - Tracks pending uploads in `LibraryDb` and runs a background watcher that waits for
//!   YouTube Music to finish processing (~20–60s), then automatically inserts the uploaded
//!   track into its destination playlist and/or likes it.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use lofty::config::WriteOptions;
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::prelude::*;
use lofty::probe::Probe;
use lofty::tag::Tag;
use serde::{Deserialize, Serialize};

use crate::webmusic::Session;
use crate::ytmapi::Api;
use crate::library_db::{LibraryDb, LibraryDbDesktopExt, PendingUpload, now_unix};
use crate::model::Track;
use crate::ytm;

/// Audio extensions YouTube Music accepts natively for upload.
pub const NATIVE_UPLOAD_EXTS: &[&str] = &["mp3", "flac", "m4a", "ogg", "wma"];
/// Additional extensions we can auto-convert to FLAC via ffmpeg before upload.
pub const CONVERTIBLE_EXTS: &[&str] = &["wav", "aif", "aiff", "opus", "alac"];

/// The status of a job kept from before pending uploads remembered whose they were: which
/// library it went to can't be known, so it's never placed, and no longer waited on.
const OWNER_UNKNOWN: &str = "owner_unknown";
/// How long a job waits for its sign-in and channel to be the one in use again.
const OWNER_WAIT_SECS: i64 = 60 * 60 * 24 * 7;
/// How long YouTube Music has to list an upload, checked as its owner.
const PROCESSING_SECS: i64 = 60 * 30;

/// One settling at a time: watchers from uploads, sign-ins, channel switches and "Check
/// now" would otherwise place the same job twice.
static SETTLING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Whose library an upload made as `session` went to: its sign-in and channel, as
/// [`Backend::playlist_account`](crate::backend::Backend::playlist_account) scopes them.
fn owner_of(session: &Session) -> (String, String) {
    (session.cache_id().to_owned(), session.channel().unwrap_or_default().to_owned())
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TagMetadata {
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub cover_url: Option<String>,
}

#[derive(Clone, Debug)]
pub struct UploadRequest {
    pub epoch: u64,
    pub path: PathBuf,
    pub meta: TagMetadata,
    pub dest_playlist_id: Option<String>,
    pub like_after: bool,
    pub liked_at: Option<i64>,
}

#[derive(Clone, Debug)]
pub enum UploadOutcome {
    /// Matched an existing track in YTM Uploads and applied post-actions immediately.
    LinkedExisting(Track),
    /// Uploaded to YTM; background watcher will apply post-actions once YTM finishes processing.
    QueuedPending(PendingUpload),
}

/// Staged file ready to upload; deletes the temp file when dropped.
pub struct PreparedFile {
    pub path: PathBuf,
    cleanup: bool,
}

impl Drop for PreparedFile {
    fn drop(&mut self) {
        if self.cleanup {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

pub fn is_supported_audio(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()).map(|s| s.to_ascii_lowercase()) else {
        return false;
    };
    NATIVE_UPLOAD_EXTS.contains(&ext.as_str()) || CONVERTIBLE_EXTS.contains(&ext.as_str())
}

/// Read existing title/artist/album tags from a local audio file, falling back to filename.
pub fn read_file_tags(path: &Path) -> TagMetadata {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Unknown Track").trim();
    let (fallback_artist, fallback_title) = match stem.split_once(" - ") {
        Some((a, t)) if !a.trim().is_empty() && !t.trim().is_empty() => (a.trim().to_owned(), t.trim().to_owned()),
        _ => (String::new(), stem.to_owned()),
    };

    let ext = path.extension().and_then(|e| e.to_str()).map(|s| s.to_ascii_lowercase()).unwrap_or_default();
    if ext == "m4a"
        && let Ok(tag) = mp4ameta::Tag::read_from_path(path)
    {
        let title = tag.title().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).unwrap_or(fallback_title);
        let artist = tag.artist().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).unwrap_or(fallback_artist);
        let album = tag.album().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        return TagMetadata { title, artist, album, cover_url: None };
    }

    if let Ok(probe) = Probe::open(path)
        && let Ok(tagged) = probe.read()
        && let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag())
    {
        let title = tag.title().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).unwrap_or(fallback_title);
        let artist = tag.artist().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).unwrap_or(fallback_artist);
        let album = tag.album().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        return TagMetadata { title, artist, album, cover_url: None };
    }

    TagMetadata { title: fallback_title, artist: fallback_artist, album: None, cover_url: None }
}

/// Normalize strings for fuzzy matching between pending uploads and YTM Uploads rows.
pub fn normalize_key(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Check if a track with this title + artist already exists in the user's YTM Uploads.
pub fn find_existing_upload<'a>(uploads: &'a [Track], title: &str, artist: &str) -> Option<&'a Track> {
    let want_title = normalize_key(title);
    let want_artist = normalize_key(artist);
    if want_title.is_empty() {
        return None;
    }
    uploads.iter().find(|t| {
        let t_title = normalize_key(&t.title);
        if t_title != want_title {
            return false;
        }
        if want_artist.is_empty() {
            return true;
        }
        let t_artists = normalize_key(&t.artist_line());
        t_artists == want_artist || t_artists.contains(&want_artist) || want_artist.contains(&t_artists)
    })
}

/// Stage a temporary copy, convert unsupported formats if needed, and write tags + artwork.
pub fn prepare_and_tag(src_path: &Path, meta: &TagMetadata, cover_bytes: Option<Vec<u8>>) -> Result<PreparedFile> {
    if !src_path.is_file() {
        bail!("audio file not found: {}", src_path.display());
    }
    let ext = src_path.extension().and_then(|e| e.to_str()).map(|s| s.to_ascii_lowercase()).unwrap_or_default();
    let tmp_dir = std::env::temp_dir().join("ytm-rs-uploads");
    std::fs::create_dir_all(&tmp_dir).context("creating upload staging directory")?;
    let stem = format!("upload-{}", uuid::Uuid::new_v4());

    let staged_path = if NATIVE_UPLOAD_EXTS.contains(&ext.as_str()) {
        let dst = tmp_dir.join(format!("{stem}.{ext}"));
        std::fs::copy(src_path, &dst).with_context(|| format!("staging {}", src_path.display()))?;
        dst
    } else if CONVERTIBLE_EXTS.contains(&ext.as_str()) {
        let dst = tmp_dir.join(format!("{stem}.flac"));
        let ffmpeg = crate::grab::find_ffmpeg().unwrap_or_else(|| PathBuf::from("ffmpeg"));
        let status = Command::new(ffmpeg)
            .args(["-y", "-v", "error", "-i"])
            .arg(src_path)
            .args(["-vn", "-c:a", "flac"])
            .arg(&dst)
            .status()
            .context("ffmpeg is required to convert WAV/AIFF/OPUS files to FLAC before upload")?;
        if !status.success() {
            bail!("ffmpeg failed converting {}", src_path.display());
        }
        dst
    } else {
        bail!("unsupported audio format .{ext} (supported: mp3, flac, m4a, ogg, wma, wav, aiff)");
    };

    let prepared = PreparedFile { path: staged_path, cleanup: true };
    if (!meta.title.trim().is_empty() || !meta.artist.trim().is_empty() || meta.album.is_some() || cover_bytes.is_some())
        && let Err(e) = write_tags(&prepared.path, meta, cover_bytes)
    {
        log::warn!("tagging staged upload {}: {e:#}", prepared.path.display());
    }
    Ok(prepared)
}

fn write_tags(path: &Path, meta: &TagMetadata, cover_bytes: Option<Vec<u8>>) -> Result<()> {
    let ext = path.extension().and_then(|e| e.to_str()).map(|s| s.to_ascii_lowercase()).unwrap_or_default();
    if ext == "m4a" {
        let mut tag = mp4ameta::Tag::read_from_path(path).unwrap_or_default();
        if !meta.title.trim().is_empty() {
            tag.set_title(meta.title.trim());
        }
        if !meta.artist.trim().is_empty() {
            tag.set_artist(meta.artist.trim());
            tag.set_album_artist(meta.artist.trim());
        }
        if let Some(album) = meta.album.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            tag.set_album(album);
        }
        if let Some(bytes) = cover_bytes {
            let img = match bytes.get(..4) {
                Some([0xff, 0xd8, ..]) => Some(mp4ameta::Img::jpeg(bytes)),
                Some([0x89, b'P', b'N', b'G']) => Some(mp4ameta::Img::png(bytes)),
                _ => None,
            };
            if let Some(img) = img {
                tag.set_artwork(img);
            }
        }
        tag.write_to_path(path)?;
        return Ok(());
    }

    let mut tagged = Probe::open(path)?.read()?;
    let tag_type = tagged.primary_tag_type();
    let tag = match tagged.primary_tag_mut() {
        Some(t) => t,
        None => {
            tagged.insert_tag(Tag::new(tag_type));
            tagged.primary_tag_mut().context("inserting audio tag")?
        }
    };
    if !meta.title.trim().is_empty() {
        tag.set_title(meta.title.trim().to_owned());
    }
    if !meta.artist.trim().is_empty() {
        tag.set_artist(meta.artist.trim().to_owned());
    }
    if let Some(album) = meta.album.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        tag.set_album(album.to_owned());
    }
    if let Some(bytes) = cover_bytes {
        let mime = match bytes.get(..4) {
            Some([0xff, 0xd8, ..]) => Some(MimeType::Jpeg),
            Some([0x89, b'P', b'N', b'G']) => Some(MimeType::Png),
            _ => None,
        };
        if let Some(mime) = mime {
            let pic = Picture::unchecked(bytes).pic_type(PictureType::CoverFront).mime_type(mime).build();
            tag.push_picture(pic);
        }
    }
    tag.save_to_path(path, WriteOptions::default())?;
    Ok(())
}

/// Execute one upload request: dedupe against existing YTM Uploads first, otherwise
/// stage + tag + upload and enqueue a PendingUpload in LibraryDb for background placement.
pub async fn upload_with_post_actions(
    api: &Arc<Api>,
    http: &reqwest::Client,
    db: &Arc<LibraryDb>,
    req: UploadRequest,
) -> Result<UploadOutcome> {
    upload_with_cached_uploads(api, http, db, req, None).await
}

/// Like [`upload_with_post_actions`], but reuses a pre-fetched slice of existing YTM Uploads
/// so bulk imports avoid re-fetching the entire Uploads list for every single file.
pub async fn upload_with_cached_uploads(
    api: &Arc<Api>,
    http: &reqwest::Client,
    db: &Arc<LibraryDb>,
    req: UploadRequest,
    cached_uploads: Option<&[Track]>,
) -> Result<UploadOutcome> {
    let session = api.account().ok_or_else(|| anyhow::anyhow!("sign in to upload music"))?;
    // Still the epoch after reading the session: it's the one `req.epoch` was for.
    check_upload_epoch(api, req.epoch, &req.meta.title)?;

    // 1. Check existing Uploads to skip duplicates and link directly.
    let fetched;
    let uploads_slice = match cached_uploads {
        Some(list) => Some(list),
        None => {
            fetched = ytm::uploads_at(api, req.epoch).await.ok();
            check_upload_epoch(api, req.epoch, &req.meta.title)?;
            fetched.as_deref()
        }
    };
    if let Some(uploads) = uploads_slice
        && let Some(existing) = find_existing_upload(uploads, &req.meta.title, &req.meta.artist)
    {
        apply_post_actions(api, req.epoch, db, existing, req.dest_playlist_id.as_deref(), req.like_after, req.liked_at).await?;
        return Ok(UploadOutcome::LinkedExisting(existing.clone()));
    }

    // 2. Fetch cover art if provided.
    let cover_bytes = match req.meta.cover_url.as_deref() {
        Some(url) if !url.is_empty() => http.get(url).timeout(Duration::from_secs(15)).send().await.ok().filter(|r| r.status().is_success()).map(|r| r.bytes()),
        _ => None,
    };
    let cover_bytes = match cover_bytes {
        Some(fut) => fut.await.ok().map(|b| b.to_vec()),
        None => None,
    };

    // 3. Stage, convert if needed, and embed tags on a blocking thread.
    let path = req.path.clone();
    let meta = req.meta.clone();
    let prepared = tokio::task::spawn_blocking(move || prepare_and_tag(&path, &meta, cover_bytes)).await??;

    // 4. Upload to YouTube Music (if YTM says already uploaded, still watch/place it).
    check_upload_epoch(api, req.epoch, &req.meta.title)?;
    if let Err(e) = session.upload(http, &prepared.path).await {
        if !crate::webmusic::already_uploaded(&e) {
            return Err(e);
        }
        log::info!("uploader: {} was already uploaded to YTM, queuing placement", req.meta.title);
    }

    let pending = PendingUpload {
        id: uuid::Uuid::new_v4().to_string(),
        title: req.meta.title,
        artist: req.meta.artist,
        album: req.meta.album,
        dest_playlist_id: req.dest_playlist_id,
        like_after: req.like_after,
        liked_at: req.liked_at,
        created_at: now_unix(),
        status: "processing".to_owned(),
        // The session that uploaded it, whatever's in use by now.
        owner: Some(owner_of(&session)),
    };
    db.add_pending_upload(&pending)?;
    Ok(UploadOutcome::QueuedPending(pending))
}

/// Poll YTM Uploads once and settle any pending uploads whose tracks are now ready.
/// Only the jobs of the sign-in and channel in use are placed: another's wait until it's in
/// use again (up to [`OWNER_WAIT_SECS`]), and one whose owner isn't known never is.
/// Returns the number of newly placed tracks.
pub async fn settle_pending_uploads(api: &Arc<Api>, db: &Arc<LibraryDb>) -> Result<usize> {
    let _one = SETTLING.lock().await;
    // The owner and epoch from the same read: everything below goes as that epoch, so as
    // that owner, or not at all.
    let (epoch, session) = api.account_snapshot();
    let active = session.as_deref().map(owner_of);
    let now = now_unix();
    let mut pending = Vec::new();
    for job in db.list_pending_uploads()? {
        match &job.owner {
            None => {
                log::warn!("not placing upload {}: it was queued before uploads kept their account and channel", job.title);
                set_pending_status(db, &job.id, OWNER_UNKNOWN);
            }
            Some(owner) if active.as_ref() == Some(owner) => pending.push(job),
            Some(_) if now - job.created_at > OWNER_WAIT_SECS => set_pending_status(db, &job.id, "timed_out"),
            Some(_) => {}
        }
    }
    if pending.is_empty() {
        return Ok(0);
    }
    let uploads = ytm::uploads_at(api, epoch).await;
    if api.epoch() != epoch {
        // Switched while asking: the jobs wait for their owner again.
        return Ok(0);
    }
    let uploads = uploads?;
    let mut settled = 0;
    for job in pending {
        if let Some(track) = find_existing_upload(&uploads, &job.title, &job.artist) {
            match apply_post_actions(api, epoch, db, track, job.dest_playlist_id.as_deref(), job.like_after, job.liked_at).await {
                Ok(()) => {
                    if let Err(e) = db.remove_pending_upload(&job.id) {
                        log::warn!("finishing pending upload {}: {e:#}", job.title);
                    }
                    settled += 1;
                }
                // Switched part way: it waits for its owner, and doing it again then is
                // harmless (an add skips duplicates, a like is a like).
                Err(_) if api.epoch() != epoch => {}
                Err(e) => {
                    log::warn!("post-upload action for {} failed: {e:#}", job.title);
                    set_pending_status(db, &job.id, &format!("retrying: {e}"));
                }
            }
        } else if now - job.created_at > PROCESSING_SECS {
            // Stop retrying if YTM never surfaced the file.
            set_pending_status(db, &job.id, "timed_out");
        }
    }
    Ok(settled)
}

fn set_pending_status(db: &LibraryDb, id: &str, status: &str) {
    if let Err(e) = db.update_pending_upload_status(id, status) {
        log::warn!("marking pending upload {id} {status}: {e:#}");
    }
}

/// Whether a pending upload is for the sign-in and channel in use, or is yet to be given
/// up on for having no known owner.
fn has_due_uploads(api: &Api, db: &LibraryDb) -> bool {
    let active = api.account().as_deref().map(owner_of);
    db.list_pending_uploads().is_ok_and(|jobs| jobs.iter().any(|j| j.owner.is_none() || j.owner == active))
}

/// Check YTM Uploads at progressive intervals until the pending uploads of the sign-in and
/// channel in use finish processing and get placed in their playlists / liked. Returns at
/// once when there are none: run it after each sign-in and channel switch too.
pub async fn watch_pending_uploads(api: Arc<Api>, db: Arc<LibraryDb>, on_settled: impl Fn(usize) + Send + Sync + 'static) {
    if !has_due_uploads(&api, &db) {
        return;
    }
    for wait_secs in [20_u64, 25, 35, 45, 60, 90] {
        tokio::time::sleep(Duration::from_secs(wait_secs)).await;
        match settle_pending_uploads(&api, &db).await {
            Ok(n) if n > 0 => on_settled(n),
            Ok(_) => {}
            Err(e) => log::warn!("pending upload watcher: {e:#}"),
        }
        if !has_due_uploads(&api, &db) {
            break;
        }
    }
}

/// [`watch_pending_uploads`] in the background, from within the runtime.
pub fn spawn_pending_watcher(api: Arc<Api>, db: Arc<LibraryDb>, on_settled: impl Fn(usize) + Send + Sync + 'static) {
    tokio::spawn(watch_pending_uploads(api, db, on_settled));
}

fn check_upload_epoch(api: &Api, epoch: u64, title: &str) -> Result<()> {
    if api.epoch() != epoch {
        log::warn!("skipping post-upload actions for {title}: account or channel changed");
        bail!("account or channel changed");
    }
    Ok(())
}

async fn apply_post_actions(
    api: &Api,
    epoch: u64,
    db: &LibraryDb,
    track: &Track,
    dest_playlist_id: Option<&str>,
    like_after: bool,
    liked_at: Option<i64>,
) -> Result<()> {
    check_upload_epoch(api, epoch, &track.title)?;
    if let Some(pid) = dest_playlist_id.filter(|s| !s.is_empty()) {
        if crate::smart_mirror::can_add_manually(db, pid) {
            let result = ytm::add_videos_confirmed_at(api, epoch, pid, std::slice::from_ref(&track.id), ytm::Duplicates::Skip).await;
            check_upload_epoch(api, epoch, &track.title)?;
            result?;
        } else {
            log::warn!("skipping post-upload add to protected playlist {pid}");
        }
    }
    if like_after {
        let result = ytm::set_like(api, epoch, &track.id, true).await;
        check_upload_epoch(api, epoch, &track.title)?;
        result?;
    }
    let effective_liked = if like_after { Some(true) } else { None };
    let _ = db.upsert_ytm_track(track, true, effective_liked);
    if let Some(ts) = liked_at {
        let _ = db.set_liked_at(&track.id, ts);
    }
    Ok(())
}

/// Recursively collect all supported audio files under `dir`, skipping hidden files and
/// iCloud placeholder stubs, sorted deterministically by path.
pub fn scan_audio_tree(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_owned()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str.starts_with('.') || name_str.ends_with(".icloud") {
                continue;
            }
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.is_file() && is_supported_audio(&path) {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

/// Scan a watched inbox directory (including album subfolders) for new audio files not yet processed.
pub fn scan_inbox_dir(dir: &Path, seen: &mut HashSet<PathBuf>) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for path in scan_audio_tree(dir) {
        if seen.insert(path.clone()) {
            found.push(path);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Link;

    #[test]
    fn matches_existing_upload_case_and_punctuation_insensitively() {
        let uploads = vec![Track {
            id: "upl123".to_owned(),
            title: "Midnight City (Live)".to_owned(),
            artists: vec![Link { name: "M83".to_owned(), id: None }],
            ..Default::default()
        }];
        assert!(find_existing_upload(&uploads, "midnight city live", "m83").is_some());
        assert!(find_existing_upload(&uploads, "Other Song", "M83").is_none());
    }

    #[tokio::test]
    async fn queued_upload_skips_protected_destination_without_failing() {
        let dir = std::env::temp_dir().join(format!("ytm-upload-{}-scratch", uuid::Uuid::new_v4()));
        let db = LibraryDb::open(&dir).unwrap();
        let scope = ("account".into(), "channel".into());
        let smart = db.list_smart_playlists().unwrap().remove(0).id;
        let api = Arc::new(Api::new(&dir));
        let track = Track { id: "upl123".into(), title: "Uploaded".into(), ..Default::default() };
        let marker = "ytm-rs smart mirror: a262774c-c7a4-43ab-a44b-2859d02835b2";
        db.record_mirror_create(&scope, &smart, "PLmirror").unwrap();
        db.record_mirror_nonce(&scope, &smart, marker).unwrap();
        db.record_mirror_copy(&scope, "PLextra", marker, true).unwrap();

        // A signed-out add fails locally, so successful placement here means
        // it skipped the add and still indexed the upload.
        assert!(apply_post_actions(&api, api.epoch(), &db, &track, Some("PLordinary"), false, None).await.is_err());
        for id in ["PLmirror", "PLextra"] {
            apply_post_actions(&api, api.epoch(), &db, &track, Some(id), false, None).await.unwrap();
        }
        assert!(db.all_tracks().unwrap().iter().any(|t| t.video_id == track.id));
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }

    type Writes = Arc<std::sync::Mutex<Vec<(String, (String, String))>>>;

    /// An API whose Uploads lists "Song" by "Artist", keeping each like and add it's asked
    /// for with the sign-in and channel it went as. `on_browse` runs as Uploads is read.
    fn uploads_api(on_browse: impl Fn(&Api) + Send + Sync + 'static) -> (Arc<Api>, Writes) {
        use serde_json::json;
        let writes = Writes::default();
        let api = Arc::new_cyclic(|api: &std::sync::Weak<Api>| {
            let (api, writes) = (api.clone(), writes.clone());
            Api::mocked(move |endpoint, _, session| match endpoint {
                "browse" => {
                    on_browse(&api.upgrade().unwrap());
                    Ok(json!({"contents": {"twoColumnBrowseResultsRenderer": {
                        "secondaryContents": {"sectionListRenderer": {"contents": [{"musicShelfRenderer": {"contents": [
                            {"musicResponsiveListItemRenderer": {
                                "playlistItemData": {"videoId": "uploaded"},
                                "flexColumns": [
                                    {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Song"}]}}},
                                    {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Artist"}]}}}
                                ]
                            }}
                        ]}}]}}
                    }}}))
                }
                "browse/edit_playlist" | "like/like" => {
                    writes.lock().unwrap().push((endpoint.to_owned(), owner_of(session.unwrap())));
                    Ok(json!({"status": "STATUS_SUCCEEDED"}))
                }
                _ => panic!("unexpected request: {endpoint}"),
            })
        });
        (api, writes)
    }

    fn song_job(owner: Option<&Session>, created_at: i64) -> PendingUpload {
        PendingUpload {
            id: uuid::Uuid::new_v4().to_string(), title: "Song".into(), artist: "Artist".into(), album: None,
            dest_playlist_id: Some("PLmine".into()), like_after: true, liked_at: Some(1),
            created_at, status: "processing".into(), owner: owner.map(owner_of),
        }
    }

    /// Switched to another account, before Uploads is read or while it is: the job waits,
    /// untouched, and is placed once its own account is back.
    #[tokio::test]
    async fn pending_post_actions_do_not_follow_a_channel_switch() {
        for switch_in_flight in [false, true] {
            let dir = std::env::temp_dir().join(format!("ytm-upload-{}-scratch", uuid::Uuid::new_v4()));
            let db = LibraryDb::open(&dir).unwrap();
            let (old, new) = (Session::new("old".into(), 0, None), Session::new("new".into(), 0, None));
            let switch = std::sync::atomic::AtomicBool::new(switch_in_flight);
            let in_flight = new.clone();
            let (api, writes) = uploads_api(move |api| {
                if switch.swap(false, std::sync::atomic::Ordering::Relaxed) {
                    api.use_mock_session(in_flight.clone());
                }
            });
            api.use_mock_session(old.clone());
            let job = song_job(Some(&old), now_unix());
            db.add_pending_upload(&job).unwrap();
            if !switch_in_flight {
                api.use_mock_session(new.clone());
            }
            assert_eq!(settle_pending_uploads(&api, &db).await.unwrap(), 0);
            assert_eq!(db.list_pending_uploads().unwrap(), std::slice::from_ref(&job), "the job waits for its account");
            assert!(writes.lock().unwrap().is_empty(), "nothing is liked or added as the new account");
            assert!(db.all_tracks().unwrap().is_empty());

            api.use_mock_session(old.clone());
            assert_eq!(settle_pending_uploads(&api, &db).await.unwrap(), 1);
            assert!(db.list_pending_uploads().unwrap().is_empty());
            assert!(writes.lock().unwrap().iter().all(|(_, owner)| *owner == owner_of(&old)));
            assert_eq!(writes.lock().unwrap().len(), 2);
            drop(db);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    /// After a restart, a job kept with its owner is placed only as that sign-in and
    /// channel: another channel of the same account or another account leaves it waiting.
    /// One kept without an owner is never placed, as anyone.
    #[tokio::test]
    async fn pending_uploads_wait_for_their_owner_across_a_restart() {
        let dir = std::env::temp_dir().join(format!("ytm-upload-{}-scratch", uuid::Uuid::new_v4()));
        let mine = Session::new("mine".into(), 0, None);
        let job = song_job(Some(&mine), now_unix());
        {
            // The last run: an upload queued as `mine`, one kept from before owners were,
            // and one that has waited too long for its owner.
            let db = LibraryDb::open(&dir).unwrap();
            db.add_pending_upload(&job).unwrap();
            db.add_pending_upload(&song_job(None, now_unix())).unwrap();
            db.add_pending_upload(&song_job(Some(&mine), now_unix() - OWNER_WAIT_SECS - 1)).unwrap();
        }
        let db = LibraryDb::open(&dir).unwrap();
        // The saved session comes back as another run's copy of the same sign-in.
        let restored: Session = serde_json::from_str(&serde_json::to_string(&mine).unwrap()).unwrap();
        let (api, writes) = uploads_api(|_| {});

        for (case, session) in [("another channel", restored.on_channel(Some("UCbrand".into()))), ("another account", Session::new("other".into(), 0, None))] {
            api.use_mock_session(session);
            assert_eq!(settle_pending_uploads(&api, &db).await.unwrap(), 0, "{case}");
            assert_eq!(db.list_pending_uploads().unwrap(), std::slice::from_ref(&job), "{case}: only the owned job still waits");
            assert!(writes.lock().unwrap().is_empty(), "{case}: nothing is liked or added");
            assert!(!has_due_uploads(&api, &db), "{case}: the watcher stops rather than polling for it");
        }
        assert!(db.all_tracks().unwrap().is_empty());

        api.use_mock_session(restored.on_channel(None));
        assert!(has_due_uploads(&api, &db));
        assert_eq!(settle_pending_uploads(&api, &db).await.unwrap(), 1);
        assert!(db.list_pending_uploads().unwrap().is_empty());
        let owner = owner_of(&mine);
        assert_eq!(*writes.lock().unwrap(), [("browse/edit_playlist".into(), owner.clone()), ("like/like".into(), owner)], "placed once, as its owner");
        assert!(db.all_tracks().unwrap().iter().any(|t| t.video_id == "uploaded" && t.liked_at == Some(1)));
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn filename_fallback_splits_artist_and_title() {
        let meta = read_file_tags(Path::new("/nonexistent/Daft Punk - Harder Better Faster.flac"));
        assert_eq!(meta.artist, "Daft Punk");
        assert_eq!(meta.title, "Harder Better Faster");
    }
}
