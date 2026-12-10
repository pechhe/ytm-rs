//! In-memory display-metadata cache backed by `LibraryDb::track_display_overrides`
//! plus automatic rule-based normalization from `ytm_core::normalize`.
//!
//! Keeps raw YouTube Music IDs and playback untouched while presenting clean
//! artist, title, and album strings across rows, Now Playing, Listen Later, and
//! the player bar.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{OnceLock, RwLock};

use ytm_core::library_db::{LibraryDb, TrackDisplayOverride};
use ytm_core::normalize::normalize_track_display;

use crate::model::{Link, Track};

static OVERRIDES: OnceLock<RwLock<HashMap<String, TrackDisplayOverride>>> = OnceLock::new();
static AUTO_NORMALIZE: AtomicBool = AtomicBool::new(true);

fn store() -> &'static RwLock<HashMap<String, TrackDisplayOverride>> {
    OVERRIDES.get_or_init(|| RwLock::new(HashMap::new()))
}

/// Reload the in-memory override map from SQLite (called at startup, after edits,
/// after Spotify transfers, and after sync snapshot merges).
pub fn sync_from_db(db: &LibraryDb) {
    if let Ok(map) = db.display_overrides_map()
        && let Ok(mut guard) = store().write()
    {
        *guard = map;
    }
}

pub fn auto_normalize() -> bool {
    AUTO_NORMALIZE.load(Ordering::Relaxed)
}

pub fn get_override(video_id: &str) -> Option<TrackDisplayOverride> {
    store().read().ok()?.get(video_id).cloned()
}

#[derive(Clone, Debug)]
pub struct ResolvedDisplay {
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub has_override: bool,
    pub was_normalized: bool,
}

/// Resolve display metadata for a track: explicit/Spotify override first, then
/// automatic rule-based normalization for messy YouTube/label uploads.
pub fn resolve(video_id: &str, raw_title: &str, raw_artist: &str, raw_album: Option<&str>) -> ResolvedDisplay {
    if let Some(ov) = get_override(video_id) {
        let title = ov.title.filter(|s| !s.is_empty()).unwrap_or_else(|| raw_title.to_owned());
        let artist = ov.artist.filter(|s| !s.is_empty()).unwrap_or_else(|| raw_artist.to_owned());
        let album = ov.album.filter(|s| !s.is_empty()).or_else(|| raw_album.map(str::to_owned));
        return ResolvedDisplay {
            title,
            artist,
            album,
            has_override: true,
            was_normalized: false,
        };
    }

    if auto_normalize() {
        let norm = normalize_track_display(raw_title, raw_artist, raw_album.is_some());
        if norm.changed || norm.catalog_number.is_some() {
            return ResolvedDisplay {
                title: norm.title,
                artist: norm.artist,
                album: raw_album.map(str::to_owned),
                has_override: false,
                was_normalized: norm.changed,
            };
        }
    }

    ResolvedDisplay {
        title: raw_title.to_owned(),
        artist: raw_artist.to_owned(),
        album: raw_album.map(str::to_owned),
        has_override: false,
        was_normalized: false,
    }
}

pub fn resolve_track(t: &Track) -> ResolvedDisplay {
    let raw_artist = t.artist_line();
    let raw_album = t.album.as_ref().map(|a| a.name.as_str());
    resolve(&t.id, &t.title, &raw_artist, raw_album)
}

/// Return a display copy of `t` with clean title/artist/album applied while preserving
/// original IDs, thumbnails, durations, and artist/album browse links when names still match.
pub fn display_track(t: &Track) -> Track {
    let res = resolve_track(t);
    if !res.has_override && !res.was_normalized {
        return t.clone();
    }
    let mut out = t.clone();
    out.title = res.title;
    if res.artist != t.artist_line() {
        out.artists = vec![Link { name: res.artist, id: None }];
    }
    if let Some(alb) = res.album {
        let same_album = out.album.as_ref().is_some_and(|a| a.name == alb);
        if !same_album {
            let id = out.album.as_ref().and_then(|a| a.id.clone());
            out.album = Some(Link { name: alb, id });
        }
    }
    out
}

/// Whether a Spotify-matched YouTube track looks messy enough that saving Spotify's
/// clean metadata as a display override makes the library tidier.
pub fn should_save_spotify_override(
    sp_title: &str,
    sp_artist: &str,
    yt_title: &str,
    yt_artist: &str,
    yt_has_album: bool,
) -> bool {
    if sp_title.trim().is_empty() || sp_artist.trim().is_empty() {
        return false;
    }
    let norm = normalize_track_display(yt_title, yt_artist, yt_has_album);
    if norm.changed || norm.catalog_number.is_some() {
        return true;
    }
    // Non-album YouTube upload whose channel name differs from the Spotify artist
    // (e.g. label/collector channel "Electronic Love Collective" instead of "Wallace").
    if !yt_has_album && !ytm_core::normalize::names_look_similar(Some(sp_artist), Some(yt_artist)) {
        return true;
    }
    false
}
