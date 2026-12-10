//! Native Grab engine: download audio from Bandcamp, YouTube, and SoundCloud,
//! convert to 320 kbps MP3, enrich with Bandcamp or Discogs metadata & artwork,
//! optionally archive locally, and hand off to Peach Music's YouTube Music uploader.

pub mod bandcamp;
pub mod browser;
pub mod discogs;
pub mod input;
pub mod normalise;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use lofty::config::WriteOptions;
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::prelude::*;
use lofty::probe::Probe;
use lofty::tag::Tag;
use serde::Deserialize;
use url::Url;

use crate::uploader::TagMetadata;

use bandcamp::{BandcampReleaseType, FallbackRemoteMeta, plan_bandcamp_album, read_bandcamp_metadata};
use discogs::{
    FetchedArtwork, fetch_release_artwork, fetch_remote_artwork, format_release_choice, get_release,
    infer_track_number, rank_releases, release_artist_name, resolve_token, search_release_candidates,
    should_auto_accept,
};
use input::{SupportedSource, detect_supported_source, extract_supported_url};
use normalise::{derive_track_info, normalise_for_compare, safe_filename};

const YT_DLP_COMMON_ARGS: &[&str] = &["--no-warnings", "--socket-timeout", "60", "--extractor-retries", "3"];

#[derive(Clone, Debug)]
pub struct GrabConfig {
    pub save_local: bool,
    pub output_dir: PathBuf,
    pub discogs_token: Option<String>,
}

/// Metadata written into the MP3's ID3 tags and handed straight to Peach Music's uploader.
#[derive(Clone, Debug)]
pub struct GrabbedTrack {
    /// Final MP3 path on disk (either inside `output_dir` if `save_local`,
    /// or inside a temp folder that stays alive until `_temp_cleanup` is dropped).
    pub mp3_path: PathBuf,
    /// When `save_local` is false, dropping this cleans up the temporary MP3.
    pub _temp_cleanup: Option<TempDirGuard>,
    pub meta: TagMetadata,
}

#[derive(Clone, Debug)]
pub struct TempDirGuard(Arc<TempDirInner>);

#[derive(Debug)]
struct TempDirInner(PathBuf);

impl Drop for TempDirInner {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl TempDirGuard {
    fn new(prefix: &str) -> Result<Self> {
        let dir = std::env::temp_dir().join(format!("{prefix}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).context("creating grab temp workspace")?;
        Ok(Self(Arc::new(TempDirInner(dir))))
    }

    fn path(&self) -> &Path {
        &self.0.0
    }
}

/// Live events emitted while a grab runs.
#[derive(Clone, Debug)]
pub enum GrabEvent {
    Target(String),
    Step {
        text: String,
        counter: Option<String>,
    },
    TrackReady(GrabbedTrack),
}

#[derive(Clone, Debug)]
pub struct GrabSummary {
    pub saved_paths: Vec<PathBuf>,
    pub track_count: usize,
    pub problems: Option<String>,
}

/// Cancellation handle shared between UI / menu bar and the running grab task.
#[derive(Clone, Default)]
pub struct GrabCancel {
    cancelled: Arc<AtomicBool>,
    active_pid: Arc<Mutex<Option<u32>>>,
}

impl GrabCancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
        if let Some(pid) = *self.active_pid.lock().unwrap() {
            kill_process_tree(pid);
        }
    }

    fn set_pid(&self, pid: Option<u32>) {
        *self.active_pid.lock().unwrap() = pid;
        if let Some(p) = pid
            && self.is_cancelled()
        {
            kill_process_tree(p);
        }
    }
}

fn kill_process_tree(pid: u32) {
    #[cfg(unix)]
    unsafe {
        libc::killpg(pid as libc::pid_t, libc::SIGKILL);
        libc::kill(pid as libc::pid_t, libc::SIGKILL);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .creation_flags(0x0800_0000)
            .status();
    }
}

/// Default local Grab folder: iCloud Drive → Music → Grab on macOS (matching standalone Grab),
/// or the platform's Music/Grab folder elsewhere.
pub fn default_grab_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    if let Some(user_dirs) = directories::UserDirs::new() {
        return user_dirs
            .home_dir()
            .join("Library")
            .join("Mobile Documents")
            .join("com~apple~CloudDocs")
            .join("Music")
            .join("Grab");
    }
    if let Some(user_dirs) = directories::UserDirs::new() {
        if let Some(audio) = user_dirs.audio_dir() {
            return audio.join("Grab");
        }
        return user_dirs.home_dir().join("Music").join("Grab");
    }
    PathBuf::from("Grab")
}

/// Organize album tracks into `<Artist> - <Album>/`, keeping singles in the root folder.
pub fn release_output_dir(root: &Path, artist: &str, album: Option<&str>, title: Option<&str>) -> PathBuf {
    let Some(album) = album.map(str::trim).filter(|s| !s.is_empty()) else {
        return root.to_owned();
    };
    if let Some(t) = title.map(str::trim).filter(|s| !s.is_empty())
        && normalise_for_compare(album) == normalise_for_compare(t)
    {
        return root.to_owned();
    }
    root.join(safe_filename(&format!("{artist} - {album}")))
}

/// Short host/path label for menu bar and status rows.
pub fn short_label(url: &str) -> String {
    let label = match Url::parse(url) {
        Ok(parsed) => match parsed.host_str() {
            Some(host) => {
                let path = parsed.path().trim_matches('/');
                if path.is_empty() {
                    host.to_owned()
                } else {
                    format!("{host}/{path}")
                }
            }
            None => url.to_owned(),
        },
        Err(_) => url.to_owned(),
    };
    truncate_chars(&label, 64)
}

pub fn truncate_chars(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        text.to_owned()
    } else {
        let mut s: String = text.chars().take(max.saturating_sub(1)).collect();
        s.push('…');
        s
    }
}

/// Locate `ffmpeg` on PATH or standard Homebrew/macOS locations so packaged .app bundles
/// work even when LaunchServices provides a minimal PATH.
pub fn find_ffmpeg() -> Option<PathBuf> {
    let exe = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            let cand = dir.join(exe);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    #[cfg(target_os = "macos")]
    for dir in ["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"] {
        let cand = Path::new(dir).join(exe);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

/// Run an external command with cancellation support and clean process-group cleanup.
fn run_cancellable(
    program: &Path,
    args: &[String],
    cancel: &GrabCancel,
) -> Result<(String, String)> {
    if cancel.is_cancelled() {
        bail!("Canceled");
    }
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }

    let child = cmd
        .spawn()
        .with_context(|| format!("failed to start {}", program.display()))?;
    let pid = child.id();
    cancel.set_pid(Some(pid));
    let out = child.wait_with_output();
    cancel.set_pid(None);

    if cancel.is_cancelled() {
        bail!("Canceled");
    }
    let out = out?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    if !out.status.success() {
        let detail = stderr
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .or_else(|| stdout.lines().rev().find(|l| !l.trim().is_empty()))
            .unwrap_or("command failed")
            .trim();
        bail!("{} failed: {detail}", program.file_name().and_then(|n| n.to_str()).unwrap_or("command"));
    }
    Ok((stdout, stderr))
}

#[derive(Clone, Debug, Deserialize)]
struct RemoteMetadata {
    #[serde(default)]
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    uploader: Option<String>,
    #[serde(default)]
    channel: Option<String>,
    #[serde(default)]
    artist: Option<String>,
    #[serde(default)]
    track: Option<String>,
    #[serde(default)]
    album: Option<String>,
    #[serde(default)]
    track_number: Option<u32>,
    #[serde(default)]
    release_year: Option<u32>,
    #[serde(default)]
    release_date: Option<String>,
    #[serde(default)]
    thumbnail: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
struct PlaylistEntry {
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    webpage_url: Option<String>,
    #[serde(default)]
    title: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
struct PlaylistMetadata {
    #[serde(default)]
    id: String,
    #[serde(rename = "_type", default)]
    kind: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    webpage_url: Option<String>,
    #[serde(default)]
    entries: Option<Vec<Option<PlaylistEntry>>>,
}

#[derive(Clone, Debug)]
struct ResolvedRemoteSource {
    resolved_url: String,
    title: Option<String>,
    playlist_title: Option<String>,
}

fn build_ytdlp_args(runtime: Option<&str>, extra: &[&str]) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(rt) = runtime {
        args.push("--js-runtimes".to_owned());
        args.push(rt.to_owned());
    }
    for &a in YT_DLP_COMMON_ARGS {
        args.push(a.to_owned());
    }
    for &a in extra {
        args.push(a.to_owned());
    }
    args
}

async fn list_remote_sources(
    ytdlp: &Path,
    runtime: Option<&str>,
    url: &str,
    cancel: &GrabCancel,
) -> Result<Vec<ResolvedRemoteSource>> {
    let args = build_ytdlp_args(
        runtime,
        &["--dump-single-json", "--skip-download", "--flat-playlist", url],
    );
    let bin = ytdlp.to_owned();
    let cancel = cancel.clone();
    let (stdout, _) = tokio::task::spawn_blocking(move || run_cancellable(&bin, &args, &cancel)).await??;
    let collection: PlaylistMetadata = serde_json::from_str(&stdout).context("parsing yt-dlp collection JSON")?;

    let is_collection = collection.kind.as_deref() == Some("playlist") || collection.entries.is_some();
    if !is_collection {
        return Ok(vec![ResolvedRemoteSource {
            resolved_url: url.to_owned(),
            title: collection.title,
            playlist_title: None,
        }]);
    }

    let base = collection.webpage_url.as_deref().and_then(|u| Url::parse(u).ok());
    let pl_title = collection.title.clone().or_else(|| (!collection.id.is_empty()).then(|| collection.id.clone()));
    let mut out = Vec::new();
    for entry in collection.entries.unwrap_or_default().into_iter().flatten() {
        let resolved = [entry.webpage_url.as_deref(), entry.url.as_deref()]
            .into_iter()
            .flatten()
            .map(str::trim)
            .find(|s| !s.is_empty())
            .and_then(|cand| {
                if cand.starts_with("http://") || cand.starts_with("https://") {
                    Some(cand.to_owned())
                } else if cand.starts_with('/') {
                    base.as_ref()?.join(cand).ok().map(|u| u.to_string())
                } else {
                    Some(cand.to_owned())
                }
            });
        if let Some(resolved_url) = resolved {
            out.push(ResolvedRemoteSource {
                resolved_url,
                title: entry.title,
                playlist_title: pl_title.clone(),
            });
        }
    }
    if out.is_empty() {
        bail!("Collection did not contain any playable tracks");
    }
    Ok(out)
}

async fn read_remote_metadata(
    ytdlp: &Path,
    runtime: Option<&str>,
    url: &str,
    cancel: &GrabCancel,
) -> Result<RemoteMetadata> {
    let args = build_ytdlp_args(runtime, &["--dump-single-json", "--skip-download", "--no-playlist", url]);
    let bin = ytdlp.to_owned();
    let cancel = cancel.clone();
    let (stdout, _) = tokio::task::spawn_blocking(move || run_cancellable(&bin, &args, &cancel)).await??;
    serde_json::from_str(&stdout).context("parsing yt-dlp metadata JSON")
}

async fn download_best_audio(
    ytdlp: &Path,
    runtime: Option<&str>,
    url: &str,
    temp_dir: &Path,
    cancel: &GrabCancel,
) -> Result<PathBuf> {
    let template = temp_dir.join("source.%(ext)s").display().to_string();
    let args = build_ytdlp_args(runtime, &["--no-playlist", "-f", "bestaudio/best", "-o", &template, url]);
    let bin = ytdlp.to_owned();
    let cancel = cancel.clone();
    let _ = tokio::task::spawn_blocking(move || run_cancellable(&bin, &args, &cancel)).await??;

    for entry in std::fs::read_dir(temp_dir)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().starts_with("source.") && entry.path().is_file() {
            return Ok(entry.path());
        }
    }
    bail!("yt-dlp completed but no audio file was produced");
}

async fn download_direct_stream(http: &reqwest::Client, url: &str, temp_dir: &Path) -> Result<PathBuf> {
    let bytes = http
        .get(url)
        .timeout(std::time::Duration::from_secs(120))
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;
    let out = temp_dir.join("source.mp3");
    std::fs::write(&out, &bytes)?;
    Ok(out)
}

async fn convert_to_mp3(ffmpeg: &Path, input_path: &Path, output_path: &Path, cancel: &GrabCancel) -> Result<()> {
    let args = vec![
        "-y".to_owned(),
        "-hide_banner".to_owned(),
        "-loglevel".to_owned(),
        "error".to_owned(),
        "-i".to_owned(),
        input_path.display().to_string(),
        "-vn".to_owned(),
        "-map_metadata".to_owned(),
        "-1".to_owned(),
        "-codec:a".to_owned(),
        "libmp3lame".to_owned(),
        "-b:a".to_owned(),
        "320k".to_owned(),
        output_path.display().to_string(),
    ];
    let bin = ffmpeg.to_owned();
    let cancel = cancel.clone();
    let _ = tokio::task::spawn_blocking(move || run_cancellable(&bin, &args, &cancel)).await??;
    Ok(())
}

struct FullTagInput<'a> {
    artist: &'a str,
    title: &'a str,
    album: Option<&'a str>,
    year: Option<u32>,
    genres: &'a [String],
    track_number: Option<u32>,
    comment: Option<&'a str>,
    artwork: Option<&'a FetchedArtwork>,
}

fn write_full_tags(path: &Path, input: &FullTagInput<'_>) -> Result<()> {
    let mut tagged = Probe::open(path)?.read()?;
    let tag_type = tagged.primary_tag_type();
    let tag = match tagged.primary_tag_mut() {
        Some(t) => t,
        None => {
            tagged.insert_tag(Tag::new(tag_type));
            tagged.primary_tag_mut().context("inserting audio tag")?
        }
    };
    if !input.title.trim().is_empty() {
        tag.set_title(input.title.trim().to_owned());
    }
    if !input.artist.trim().is_empty() {
        tag.set_artist(input.artist.trim().to_owned());
    }
    if let Some(album) = input.album.map(str::trim).filter(|s| !s.is_empty()) {
        tag.set_album(album.to_owned());
    }
    if let Some(year) = input.year {
        tag.insert_text(lofty::tag::ItemKey::RecordingDate, year.to_string());
    }
    if let Some(num) = input.track_number {
        tag.set_track(num);
    }
    let genre = input
        .genres
        .iter()
        .map(|g| g.trim())
        .filter(|g| !g.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
    if !genre.is_empty() {
        tag.set_genre(genre);
    }
    if let Some(comment) = input.comment.map(str::trim).filter(|s| !s.is_empty()) {
        tag.set_comment(comment.to_owned());
    }
    if let Some(art) = input.artwork {
        let mime = if art.mime.contains("png") || matches!(art.bytes.get(..4), Some([0x89, b'P', b'N', b'G'])) {
            MimeType::Png
        } else {
            MimeType::Jpeg
        };
        let pic = Picture::unchecked(art.bytes.clone())
            .pic_type(PictureType::CoverFront)
            .mime_type(mime)
            .build();
        tag.push_picture(pic);
    }
    tag.save_to_path(path, WriteOptions::default())?;
    Ok(())
}

fn next_available_file_path(path: &Path) -> Result<PathBuf> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("track");
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("mp3");
    for idx in 0..200_u32 {
        let candidate = if idx == 0 {
            path.to_owned()
        } else {
            parent.join(format!("{stem} ({idx}).{ext}"))
        };
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    bail!("Could not find an available filename for {}", path.display())
}

fn move_file(src: &Path, dst: &Path) -> Result<()> {
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(_) => {
            std::fs::copy(src, dst)?;
            let _ = std::fs::remove_file(src);
            Ok(())
        }
    }
}

fn coerce_remote_year(remote: &RemoteMetadata) -> Option<u32> {
    if let Some(y) = remote.release_year {
        return Some(y);
    }
    let raw = remote.release_date.as_deref()?.trim();
    raw.get(..4)?.parse::<u32>().ok().filter(|y| (1900..=2199).contains(y))
}

#[allow(clippy::too_many_arguments)]
async fn finalize_track(
    ffmpeg: &Path,
    source_audio: &Path,
    temp_guard: TempDirGuard,
    config: &GrabConfig,
    artist: &str,
    title: &str,
    album: Option<&str>,
    year: Option<u32>,
    genres: &[String],
    track_number: Option<u32>,
    comment: Option<&str>,
    artwork: Option<&FetchedArtwork>,
    cancel: &GrabCancel,
) -> Result<GrabbedTrack> {
    let base_name = safe_filename(&format!("{artist} - {title}"));
    let staged_mp3 = temp_guard.path().join(format!("{base_name}.mp3"));

    convert_to_mp3(ffmpeg, source_audio, &staged_mp3, cancel).await?;

    let tag_path = staged_mp3.clone();
    let t_artist = artist.to_owned();
    let t_title = title.to_owned();
    let t_album = album.map(str::to_owned);
    let t_genres = genres.to_vec();
    let t_comment = comment.map(str::to_owned);
    let t_art = artwork.cloned();
    tokio::task::spawn_blocking(move || {
        write_full_tags(
            &tag_path,
            &FullTagInput {
                artist: &t_artist,
                title: &t_title,
                album: t_album.as_deref(),
                year,
                genres: &t_genres,
                track_number,
                comment: t_comment.as_deref(),
                artwork: t_art.as_ref(),
            },
        )
    })
    .await??;

    let meta = TagMetadata {
        title: title.to_owned(),
        artist: artist.to_owned(),
        album: album.map(str::to_owned),
        cover_url: None,
    };

    if config.save_local {
        let dir = release_output_dir(&config.output_dir, artist, album, Some(title));
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let final_path = next_available_file_path(&dir.join(format!("{base_name}.mp3")))?;
        move_file(&staged_mp3, &final_path)?;
        Ok(GrabbedTrack {
            mp3_path: final_path,
            _temp_cleanup: None,
            meta,
        })
    } else {
        Ok(GrabbedTrack {
            mp3_path: staged_mp3,
            _temp_cleanup: Some(temp_guard),
            meta,
        })
    }
}

/// Run a full Grab session for `raw_url` (Bandcamp, YouTube, or SoundCloud).
/// Emits `GrabEvent` updates as tracks download, convert, and tag.
pub async fn run_grab(
    http: &reqwest::Client,
    data_dir: &Path,
    raw_url: &str,
    config: &GrabConfig,
    cancel: &GrabCancel,
    mut on_event: impl FnMut(GrabEvent),
) -> Result<GrabSummary> {
    let url = extract_supported_url(raw_url)
        .ok_or_else(|| anyhow::anyhow!("Only YouTube, SoundCloud, and Bandcamp URLs are supported"))?;
    let source = detect_supported_source(&url)
        .ok_or_else(|| anyhow::anyhow!("Only YouTube, SoundCloud, and Bandcamp URLs are supported"))?;

    on_event(GrabEvent::Target(url.clone()));

    let ffmpeg = find_ffmpeg().ok_or_else(|| {
        anyhow::anyhow!("Missing ffmpeg. Install it with Homebrew (brew install ffmpeg) and try again.")
    })?;
    on_event(GrabEvent::Step {
        text: "Preparing yt-dlp…".to_owned(),
        counter: None,
    });
    let (ytdlp, runtime) = crate::ytdlp::ensure_for_grab(http, data_dir).await?;
    let token = resolve_token(config.discogs_token.as_deref());

    if source == SupportedSource::Bandcamp {
        return run_bandcamp(
            http,
            &ytdlp,
            runtime.as_deref(),
            &ffmpeg,
            &url,
            config,
            cancel,
            &mut on_event,
        )
        .await;
    }

    run_yt_or_sc(
        http,
        &ytdlp,
        runtime.as_deref(),
        &ffmpeg,
        source,
        &url,
        token.as_deref(),
        config,
        cancel,
        &mut on_event,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_bandcamp(
    http: &reqwest::Client,
    ytdlp: &Path,
    runtime: Option<&str>,
    ffmpeg: &Path,
    url: &str,
    config: &GrabConfig,
    cancel: &GrabCancel,
    on_event: &mut impl FnMut(GrabEvent),
) -> Result<GrabSummary> {
    on_event(GrabEvent::Step {
        text: "Reading Bandcamp metadata…".to_owned(),
        counter: None,
    });
    let mut bc = read_bandcamp_metadata(http, url, None).await?;
    if bc.release_type == BandcampReleaseType::Track
        && let Ok(remote) = read_remote_metadata(ytdlp, runtime, url, cancel).await
    {
        let fb = FallbackRemoteMeta {
            artist: remote.artist,
            uploader: remote.uploader,
            album: remote.album,
            track_number: remote.track_number,
            release_year: remote.release_year,
            thumbnail: remote.thumbnail,
            tags: remote.tags,
        };
        if let Ok(enriched) = read_bandcamp_metadata(http, url, Some(&fb)).await {
            bc = enriched;
        }
    }

    let artwork = fetch_remote_artwork(http, bc.artwork_url.as_deref(), None).await;
    let year = bc.year.as_deref().and_then(|y| y.parse::<u32>().ok());
    let album_name = bc.album.as_deref().unwrap_or(&bc.title);

    if bc.release_type == BandcampReleaseType::Album {
        let (download, skipped) = plan_bandcamp_album(&bc.tracks);
        if download.is_empty() {
            bail!(
                "No tracks on {} are available to download yet (Bandcamp lists {}).",
                bc.canonical_url,
                bc.tracks.len()
            );
        }
        let total = download.len();
        let mut saved_paths = Vec::new();
        let mut failures = Vec::new();

        if !skipped.is_empty() {
            let names: Vec<String> = skipped
                .iter()
                .map(|t| match t.track_number {
                    Some(n) => format!("{n}. {}", t.title),
                    None => t.title.clone(),
                })
                .collect();
            on_event(GrabEvent::Step {
                text: format!(
                    "Bandcamp offers {total} of {} tracks; skipping {}",
                    bc.tracks.len(),
                    names.join(", ")
                ),
                counter: None,
            });
        }

        for (idx, track) in download.iter().enumerate() {
            if cancel.is_cancelled() {
                bail!("Canceled");
            }
            let counter = format!("{}/{total}", idx + 1);
            on_event(GrabEvent::Step {
                text: format!("{counter} · {}", track.title),
                counter: Some(counter.clone()),
            });

            let res: Result<GrabbedTrack> = async {
                let temp = TempDirGuard::new("peach-grab")?;
                let src = if let Some(track_url) = track.canonical_url.as_deref() {
                    match download_best_audio(ytdlp, runtime, track_url, temp.path(), cancel).await {
                        Ok(p) => p,
                        Err(e) => {
                            if let Some(stream) = track.stream_url.as_deref() {
                                download_direct_stream(http, stream, temp.path()).await?
                            } else {
                                return Err(e);
                            }
                        }
                    }
                } else if let Some(stream) = track.stream_url.as_deref() {
                    download_direct_stream(http, stream, temp.path()).await?
                } else {
                    bail!("No downloadable audio stream for {}", track.title);
                };

                finalize_track(
                    ffmpeg,
                    &src,
                    temp,
                    config,
                    &bc.artist,
                    &track.title,
                    Some(album_name),
                    year,
                    &bc.tags,
                    track.track_number,
                    Some(&format!("Grabbed from {}", track.canonical_url.as_deref().unwrap_or(&bc.canonical_url))),
                    artwork.as_ref(),
                    cancel,
                )
                .await
            }
            .await;

            match res {
                Ok(grabbed) => {
                    if config.save_local {
                        saved_paths.push(grabbed.mp3_path.clone());
                    }
                    on_event(GrabEvent::TrackReady(grabbed));
                }
                Err(e) => {
                    if cancel.is_cancelled() {
                        bail!("Canceled");
                    }
                    failures.push(format!("{}: {e:#}", track.title));
                }
            }
        }

        let track_count = total.saturating_sub(failures.len());
        if track_count == 0 {
            bail!("No tracks were downloaded: {}", failures.join("; "));
        }
        let problems = (!failures.is_empty()).then(|| failures.join("\n"));
        return Ok(GrabSummary {
            saved_paths,
            track_count,
            problems,
        });
    }

    on_event(GrabEvent::Step {
        text: format!("Downloading {} — {}…", bc.artist, bc.title),
        counter: None,
    });
    let temp = TempDirGuard::new("peach-grab")?;
    let src = download_best_audio(ytdlp, runtime, &bc.canonical_url, temp.path(), cancel).await?;
    on_event(GrabEvent::Step {
        text: format!("Converting {}…", bc.title),
        counter: None,
    });
    let grabbed = finalize_track(
        ffmpeg,
        &src,
        temp,
        config,
        &bc.artist,
        &bc.title,
        bc.album.as_deref(),
        year,
        &bc.tags,
        bc.track_number,
        Some(&format!("Grabbed from {}", bc.canonical_url)),
        artwork.as_ref(),
        cancel,
    )
    .await?;
    let saved_paths = if config.save_local {
        vec![grabbed.mp3_path.clone()]
    } else {
        Vec::new()
    };
    on_event(GrabEvent::TrackReady(grabbed));
    Ok(GrabSummary {
        saved_paths,
        track_count: 1,
        problems: None,
    })
}

#[allow(clippy::too_many_arguments)]
async fn run_yt_or_sc(
    http: &reqwest::Client,
    ytdlp: &Path,
    runtime: Option<&str>,
    ffmpeg: &Path,
    source: SupportedSource,
    url: &str,
    discogs_token: Option<&str>,
    config: &GrabConfig,
    cancel: &GrabCancel,
    on_event: &mut impl FnMut(GrabEvent),
) -> Result<GrabSummary> {
    on_event(GrabEvent::Step {
        text: format!("Reading {} metadata…", source.label()),
        counter: None,
    });
    let entries = list_remote_sources(ytdlp, runtime, url, cancel).await?;
    let total = entries.len();
    let is_collection = total > 1 || entries.first().and_then(|e| e.playlist_title.as_ref()).is_some();

    let mut saved_paths = Vec::new();
    let mut succeeded = 0usize;
    let mut failures = Vec::new();

    for (idx, entry) in entries.iter().enumerate() {
        if cancel.is_cancelled() {
            bail!("Canceled");
        }
        let counter = is_collection.then(|| format!("{}/{total}", idx + 1));
        let label = entry.title.as_deref().unwrap_or(&entry.resolved_url);
        on_event(GrabEvent::Step {
            text: match &counter {
                Some(c) => format!("{c} · {label}"),
                None => format!("Reading {} metadata…", source.label()),
            },
            counter: counter.clone(),
        });

        let res: Result<GrabbedTrack> = async {
            let remote = read_remote_metadata(ytdlp, runtime, &entry.resolved_url, cancel).await?;
            let derived = derive_track_info(
                &remote.title,
                remote.uploader.as_deref().or(remote.channel.as_deref()),
            );

            on_event(GrabEvent::Step {
                text: match &counter {
                    Some(c) => format!("{c} · Searching Discogs for {}", derived.cleaned_title),
                    None => format!("Searching Discogs for \"{}\"…", derived.cleaned_title),
                },
                counter: counter.clone(),
            });

            let mut matched = None;
            if let Ok(candidates) = search_release_candidates(http, &derived, discogs_token).await
                && !candidates.is_empty()
            {
                let futs = candidates
                    .iter()
                    .take(8)
                    .map(|c| get_release(http, c.id, discogs_token));
                let releases: Vec<_> = futures_util::future::join_all(futs)
                    .await
                    .into_iter()
                    .flatten()
                    .collect();
                let ranked = rank_releases(releases, &derived, &remote.id);
                if let Some(best) = ranked.first()
                    && should_auto_accept(best, ranked.get(1))
                {
                    log::info!("grab: Discogs matched {}", format_release_choice(best));
                    matched = Some(best.clone());
                }
            }

            let (artist, title, album, year, genres, track_number, artwork) = if let Some(chosen) = matched {
                let artist = release_artist_name(&chosen.release)
                    .or_else(|| derived.artist.clone())
                    .or_else(|| remote.artist.clone())
                    .or_else(|| derived.uploader_hint.clone())
                    .unwrap_or_else(|| "Unknown Artist".to_owned());
                let title = chosen
                    .matched_track
                    .as_ref()
                    .map(|t| t.title.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| derived.track.clone());
                let album = (!chosen.release.title.trim().is_empty()).then(|| chosen.release.title.clone());
                let year = chosen.release.year.or_else(|| coerce_remote_year(&remote));
                let mut genres = chosen.release.genres.clone();
                genres.extend(chosen.release.styles.clone());
                let track_number = infer_track_number(chosen.matched_track.as_ref()).or(remote.track_number);
                let art = match fetch_release_artwork(http, &chosen.release, discogs_token).await {
                    Some(a) => Some(a),
                    None => fetch_remote_artwork(http, remote.thumbnail.as_deref(), None).await,
                };
                (artist, title, album, year, genres, track_number, art)
            } else {
                let artist = derived
                    .artist
                    .clone()
                    .or_else(|| remote.artist.clone())
                    .or_else(|| derived.uploader_hint.clone())
                    .unwrap_or_else(|| "Unknown Artist".to_owned());
                let title = remote
                    .track
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| derived.track.clone());
                let album = remote
                    .album
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let year = coerce_remote_year(&remote);
                let art = fetch_remote_artwork(http, remote.thumbnail.as_deref(), None).await;
                (artist, title, album, year, remote.tags.clone(), remote.track_number, art)
            };

            on_event(GrabEvent::Step {
                text: match &counter {
                    Some(c) => format!("{c} · Downloading {artist} — {title}…"),
                    None => format!("Downloading {artist} — {title}…"),
                },
                counter: counter.clone(),
            });
            let temp = TempDirGuard::new("peach-grab")?;
            let src = download_best_audio(ytdlp, runtime, &entry.resolved_url, temp.path(), cancel).await?;

            on_event(GrabEvent::Step {
                text: match &counter {
                    Some(c) => format!("{c} · Converting {title}…"),
                    None => format!("Converting {title}…"),
                },
                counter: counter.clone(),
            });
            finalize_track(
                ffmpeg,
                &src,
                temp,
                config,
                &artist,
                &title,
                album.as_deref(),
                year,
                &genres,
                track_number,
                Some(&format!("Grabbed from {}", entry.resolved_url)),
                artwork.as_ref(),
                cancel,
            )
            .await
        }
        .await;

        match res {
            Ok(grabbed) => {
                succeeded += 1;
                if config.save_local {
                    saved_paths.push(grabbed.mp3_path.clone());
                }
                on_event(GrabEvent::TrackReady(grabbed));
            }
            Err(e) => {
                if cancel.is_cancelled() {
                    bail!("Canceled");
                }
                failures.push(format!("{label}: {e:#}"));
            }
        }
    }

    if succeeded == 0 {
        bail!("No tracks were downloaded: {}", failures.join("; "));
    }
    let problems = (!failures.is_empty()).then(|| failures.join("\n"));
    Ok(GrabSummary {
        saved_paths,
        track_count: succeeded,
        problems,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn puts_singles_in_root_and_albums_in_subfolder() {
        let root = Path::new("/music/Grab");
        assert_eq!(release_output_dir(root, "Artist", Some("Song"), Some("Song")), root);
        assert_eq!(
            release_output_dir(root, "Artist", Some("Album Name"), Some("Track 1")),
            Path::new("/music/Grab/Artist - Album Name")
        );
        assert_eq!(release_output_dir(root, "Artist", None, Some("Track 1")), root);
    }

    #[test]
    fn formats_short_label_for_menu() {
        assert_eq!(
            short_label("https://gutlevel.bandcamp.com/album/blissful-dancefloor/"),
            "gutlevel.bandcamp.com/album/blissful-dancefloor"
        );
    }
}
