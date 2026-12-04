//! Desktop adapter over `ytm_core::library_db` (shared single source of truth with iOS).
//!
//! Adds conversions between `ytm_core::library_db::TrackRecord` / `TrackInput` and
//! desktop `crate::model::Track`.

use anyhow::Result;

use crate::model::{Link, Thumb, Track};

pub use ytm_core::library_db::*;

/// Convert a desktop track, using its artist and album browse IDs to recognize uploads.
pub fn track_input(track: &Track) -> TrackInput {
    let is_upload = track.artists.iter().chain(&track.album)
        .filter_map(|link| link.id.as_deref())
        .any(crate::ytm::uploaded);
    track_input_with_upload(track, is_upload)
}

fn track_input_with_upload(track: &Track, is_upload: bool) -> TrackInput {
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
        self.upsert_track(&track_input_with_upload(track, is_upload), liked)
    }

    fn record_play(&self, track: &Track) -> Result<()> {
        self.record_play_input(&track_input(track))
    }

    fn record_skip(&self, track: &Track) -> Result<()> {
        self.record_skip_input(&track_input(track))
    }

    fn record_like_state(&self, track: &Track, liked: bool) -> Result<()> {
        self.record_like_input(&track_input(track), liked)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn liking_a_song_with_a_private_album_link_preserves_its_upload_source() {
        let dir = std::env::temp_dir().join(format!("ytm-upload-rating-{}-scratch", uuid::Uuid::new_v4()));
        let db = LibraryDb::open(&dir).unwrap();
        let track = Track {
            id: "testVideo02".into(),
            title: "Private song".into(),
            album: Some(Link { name: "Private album".into(), id: Some("FEmusic_library_privately_owned_release_detailfixture".into()) }),
            ..Default::default()
        };

        db.record_like_state(&track, true).unwrap();

        let saved = db.all_tracks().unwrap().pop().unwrap();
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();

        assert_eq!(saved.video_id, track.id);
        assert_eq!(saved.source, "upload");
        assert!(saved.is_upload);
    }
}
