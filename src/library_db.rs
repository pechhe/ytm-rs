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
        artist_id: track.artists.first().and_then(|a| a.id.clone()),
        first_artist: track.first_artist_name().map(str::to_owned).filter(|n| !n.is_empty()),
    }
}

/// Extension trait adding `to_track()` on `ytm_core::library_db::TrackRecord`.
pub trait TrackRecordExt {
    fn to_track(&self) -> Track;
}

impl TrackRecordExt for TrackRecord {
    fn to_track(&self) -> Track {
        // With its artist's id, the credit opens their page as it is ("Tyler, The Creator" is
        // one artist); without, each name of it stands alone, found by name, the first by
        // the first artist's kept beside it ("Diplo & DJ Fresh": Diplo) while it counts.
        let artists = match self.artist_id.as_ref().filter(|_| !self.artist.trim().is_empty()) {
            Some(id) => vec![Link { name: self.artist.trim().to_owned(), id: Some(id.clone()) }],
            None => self
                .artist
                .split(", ")
                .filter(|s| !s.trim().is_empty())
                .map(|name| Link { name: name.trim().to_owned(), id: None })
                .collect(),
        };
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
            first_artist: self.trusted_first_artist().map(str::to_owned),
            upload: self.is_upload,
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A kept song opens its artist by the id it was kept with, its credit whole; one kept
    /// without names each of its artists.
    #[test]
    fn a_kept_songs_artist_keeps_its_id() {
        let dir = std::env::temp_dir().join(format!("ytm-artist-id-{}", uuid::Uuid::new_v4()));
        let db = LibraryDb::open(&dir).unwrap();
        let tyler = Track {
            id: "v1".into(),
            title: "EARFQUAKE".into(),
            artists: vec![Link { name: "Tyler, The Creator".into(), id: Some("UCo1DYcm1IZ9v3UPkpiAcgtg".into()) }],
            ..Default::default()
        };
        db.upsert_ytm_track(&tyler, false, None).unwrap();
        db.upsert_track(&TrackInput { video_id: "v2".into(), artist: "Doja Cat, The Weeknd".into(), ..Default::default() }, None).unwrap();
        // From an iPhone search row: its first artist kept beside the credit as shown.
        db.upsert_track(&TrackInput { video_id: "v3".into(), artist: "Diplo & DJ Fresh".into(), first_artist: Some("Diplo".into()), ..Default::default() }, None).unwrap();
        let mut kept = db.all_tracks().unwrap();
        kept.sort_by(|a, b| a.video_id.cmp(&b.video_id));
        let artists = |i: usize| kept[i].to_track().artists.into_iter().map(|l| (l.name, l.id)).collect::<Vec<_>>();
        assert_eq!(artists(0), [("Tyler, The Creator".to_owned(), Some("UCo1DYcm1IZ9v3UPkpiAcgtg".to_owned()))]);
        assert_eq!(artists(1), [("Doja Cat".to_owned(), None), ("The Weeknd".to_owned(), None)]);
        // The credit as it was, and its first artist beside it for Go to Artist.
        let partly = kept[2].to_track();
        assert_eq!((partly.artist_line(), partly.first_artist_name()), ("Diplo & DJ Fresh".to_owned(), Some("Diplo")));
        assert_eq!(kept[1].to_track().first_artist_name(), None, "split at its commas, it doesn't say");
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }
}
