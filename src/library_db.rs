//! Desktop adapter over `ytm_core::library_db` (shared single source of truth with iOS).
//!
//! Adds conversions between `ytm_core::library_db::TrackRecord` / `TrackInput` and
//! desktop `crate::model::Track`.

use anyhow::Result;

use crate::model::{Link, Thumb, Track};

pub use ytm_core::library_db::*;

/// Convert a desktop `model::Track` into a platform-independent `TrackInput`.
pub fn track_input(track: &Track, is_upload: bool) -> TrackInput {
    TrackInput {
        video_id: track.id.clone(),
        title: track.title.clone(),
        artist: track.artist_line(),
        album: track.album.as_ref().map(|a| a.name.clone()),
        duration_secs: track.duration,
        art_url: crate::model::pick(&track.thumbs, 226).map(str::to_owned),
        is_upload,
        album_id: track.album.as_ref().and_then(|a| a.id.clone()),
    }
}

/// Extension trait adding `to_track()` on `ytm_core::library_db::TrackRecord`.
pub trait TrackRecordExt {
    fn to_track(&self) -> Track;
}

impl TrackRecordExt for TrackRecord {
    fn to_track(&self) -> Track {
        let artists = self
            .artist
            .split(", ")
            .filter(|s| !s.trim().is_empty())
            .map(|name| Link { name: name.trim().to_owned(), id: None })
            .collect();
        let thumbs = self
            .art_url
            .as_ref()
            .map(|u| vec![Thumb { url: u.clone(), width: 226, height: 226 }])
            .unwrap_or_default();
        Track {
            id: self.video_id.clone(),
            title: self.title.clone(),
            artists,
            album: self.album.as_ref().map(|name| Link { name: name.clone(), id: None }),
            duration: self.duration_secs,
            thumbs,
            ..Default::default()
        }
    }
}

/// Desktop convenience methods on `ytm_core::library_db::LibraryDb` accepting `model::Track`.
pub trait LibraryDbDesktopExt {
    fn upsert_ytm_track(&self, track: &Track, is_upload: bool, liked: Option<bool>) -> Result<()>;
    fn record_play(&self, track: &Track) -> Result<()>;
    fn record_skip(&self, track: &Track) -> Result<()>;
    fn record_like_state(&self, track: &Track, liked: bool) -> Result<()>;
}

impl LibraryDbDesktopExt for LibraryDb {
    fn upsert_ytm_track(&self, track: &Track, is_upload: bool, liked: Option<bool>) -> Result<()> {
        self.upsert_track(&track_input(track, is_upload), liked)
    }

    fn record_play(&self, track: &Track) -> Result<()> {
        self.record_play_input(&track_input(track, crate::ytm::uploaded(&track.id)))
    }

    fn record_skip(&self, track: &Track) -> Result<()> {
        self.record_skip_input(&track_input(track, crate::ytm::uploaded(&track.id)))
    }

    fn record_like_state(&self, track: &Track, liked: bool) -> Result<()> {
        self.record_like_input(&track_input(track, crate::ytm::uploaded(&track.id)), liked)
    }
}
