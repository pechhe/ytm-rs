//! "Listen Later" — a personal music backlog separate from the immediate playback queue.
//!
//! Holds both individual songs and grouped albums with per-track listened progress.
//! Played items are marked listened automatically once heard past the listen threshold
//! (half the track or 4 minutes, or finished) and stay in the list under the Listened
//! section rather than being discarded.

use serde::{Deserialize, Serialize};

/// What kind of entry a Listen Later row represents.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListenLaterKind {
    Song,
    Album,
}

impl ListenLaterKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Song => "song",
            Self::Album => "album",
        }
    }

    pub fn from_db(s: &str) -> Option<Self> {
        match s {
            "song" => Some(Self::Song),
            "album" => Some(Self::Album),
            _ => None,
        }
    }
}

/// Canonical primary key for a Listen Later entry.
pub fn song_entry_id(video_id: &str) -> String {
    format!("song:{video_id}")
}

/// Canonical primary key for a Listen Later album entry.
pub fn album_entry_id(album_id: &str) -> String {
    format!("album:{album_id}")
}

/// One track inside a saved Listen Later album, with its own listened timestamp.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListenLaterAlbumTrack {
    pub position: i32,
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub artist_id: Option<String>,
    pub duration_secs: Option<u32>,
    pub art_url: Option<String>,
    pub explicit: bool,
    pub listened_at: Option<i64>,
}

/// A saved song or album in Listen Later.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListenLaterItem {
    pub id: String,
    pub kind: ListenLaterKind,
    /// `video_id` for songs, browse id for albums.
    pub item_id: String,
    pub title: String,
    pub artist: String,
    pub artist_id: Option<String>,
    pub album_name: Option<String>,
    pub album_id: Option<String>,
    pub duration_secs: Option<u32>,
    pub art_url: Option<String>,
    pub explicit: bool,
    pub is_upload: bool,
    pub added_at: i64,
    /// `None` while still in "To Listen"; `Some(unix_secs)` once heard or marked listened.
    pub listened_at: Option<i64>,
    pub track_count: usize,
    /// Ordered tracks for `ListenLaterKind::Album`; empty for songs or before album metadata arrives.
    #[serde(default)]
    pub tracks: Vec<ListenLaterAlbumTrack>,
}

impl ListenLaterItem {
    pub fn is_listened(&self) -> bool {
        self.listened_at.is_some()
    }

    /// Number of tracks inside an album that have been listened to.
    pub fn listened_track_count(&self) -> usize {
        self.tracks.iter().filter(|t| t.listened_at.is_some()).count()
    }

    /// Total known tracks for an album (falls back to `track_count` if tracks aren't loaded).
    pub fn total_track_count(&self) -> usize {
        self.tracks.len().max(self.track_count)
    }

    /// Index of the first unlistened track in a saved album, or `0` if none are unlistened.
    pub fn first_unlistened_index(&self) -> usize {
        self.tracks.iter().position(|t| t.listened_at.is_none()).unwrap_or(0)
    }
}

/// Input payload for saving a song into Listen Later.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SaveSongInput {
    pub video_id: String,
    pub title: String,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub artist_id: Option<String>,
    #[serde(default)]
    pub album_name: Option<String>,
    #[serde(default)]
    pub album_id: Option<String>,
    #[serde(default)]
    pub duration_secs: Option<u32>,
    #[serde(default)]
    pub art_url: Option<String>,
    #[serde(default)]
    pub explicit: bool,
    #[serde(default)]
    pub is_upload: bool,
}

/// Input payload for saving an album into Listen Later.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SaveAlbumInput {
    pub album_id: String,
    pub title: String,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub artist_id: Option<String>,
    #[serde(default)]
    pub art_url: Option<String>,
    #[serde(default)]
    pub tracks: Vec<ListenLaterAlbumTrack>,
}

/// Result of saving an item to Listen Later.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveOutcome {
    /// Newly added to Listen Later.
    Added,
    /// Was previously listened; moved back into To Listen.
    MovedBack,
    /// Already present in To Listen.
    AlreadySaved,
}

/// What changed when a heard track was checked against Listen Later.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeardOutcome {
    /// Song `video_id`s that transitioned from unlistened to listened.
    pub marked_songs: Vec<String>,
    /// Album `album_id`s that transitioned from unlistened to listened (all tracks heard).
    pub marked_albums: Vec<String>,
    /// Album `album_id`s whose track progress incremented (even if not yet complete).
    pub updated_albums: Vec<String>,
}

impl HeardOutcome {
    pub fn any_changed(&self) -> bool {
        !self.marked_songs.is_empty() || !self.marked_albums.is_empty() || !self.updated_albums.is_empty()
    }
}

/// Whether playback of a track counts as having listened to it:
/// - finishing the track always counts
/// - for tracks >= 30s, reaching half its duration or 4 minutes (whichever comes first)
/// - for shorter tracks (< 30s), reaching at least half its duration (min 5s, capped at duration)
/// - when duration is unknown, reaching 4 minutes
pub fn meets_listen_threshold(position_secs: f64, duration_secs: Option<f64>, finished: bool) -> bool {
    if finished {
        return true;
    }
    if !position_secs.is_finite() || position_secs <= 0.0 {
        return false;
    }
    match duration_secs.filter(|d| d.is_finite() && *d > 0.0) {
        Some(dur) if dur >= 30.0 => position_secs >= (dur * 0.5).min(240.0),
        Some(dur) => position_secs >= (dur * 0.5).max(5.0).min(dur),
        None => position_secs >= 240.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library_db::LibraryDb;

    fn sample_song(id: &str, title: &str) -> SaveSongInput {
        SaveSongInput {
            video_id: id.into(),
            title: title.into(),
            artist: "Artist".into(),
            artist_id: Some("UC123".into()),
            album_name: Some("Album".into()),
            album_id: Some("MPRE1".into()),
            duration_secs: Some(210),
            art_url: Some("https://example.com/art.jpg".into()),
            explicit: false,
            is_upload: false,
        }
    }

    fn album_track(pos: i32, id: &str, title: &str) -> ListenLaterAlbumTrack {
        ListenLaterAlbumTrack {
            position: pos,
            video_id: id.into(),
            title: title.into(),
            artist: "Artist".into(),
            artist_id: Some("UC123".into()),
            duration_secs: Some(200),
            art_url: Some("https://example.com/art.jpg".into()),
            explicit: false,
            listened_at: None,
        }
    }

    #[test]
    fn threshold_matches_scrobble_rules_and_short_tracks() {
        assert!(!meets_listen_threshold(10.0, Some(200.0), false));
        assert!(meets_listen_threshold(100.0, Some(200.0), false));
        // Long track (> 8 min) caps at 4 minutes (240s).
        assert!(!meets_listen_threshold(239.0, Some(600.0), false));
        assert!(meets_listen_threshold(240.0, Some(600.0), false));
        // Short interlude (< 30s).
        assert!(!meets_listen_threshold(4.0, Some(20.0), false));
        assert!(meets_listen_threshold(10.0, Some(20.0), false));
        // Very short track (< 5s).
        assert!(meets_listen_threshold(3.0, Some(3.0), false));
        // Finishing always counts, even without duration.
        assert!(meets_listen_threshold(0.0, None, true));
        assert!(!meets_listen_threshold(120.0, None, false));
        assert!(meets_listen_threshold(240.0, None, false));
    }

    #[test]
    fn song_save_listen_and_resave_lifecycle() {
        let db = LibraryDb::open_in_memory().unwrap();
        assert_eq!(db.save_listen_later_song(&sample_song("v1", "First"), 100).unwrap(), SaveOutcome::Added);
        assert_eq!(db.save_listen_later_song(&sample_song("v1", "First"), 101).unwrap(), SaveOutcome::AlreadySaved);
        assert_eq!(db.save_listen_later_song(&sample_song("v2", "Second"), 200).unwrap(), SaveOutcome::Added);

        // Unlistened items ordered newest-added first.
        let items = db.list_listen_later().unwrap();
        assert_eq!(items.iter().map(|i| i.item_id.as_str()).collect::<Vec<_>>(), vec!["v2", "v1"]);
        assert!(!items[0].is_listened());

        // Listening to v2 marks it listened and moves it after unlistened items.
        let heard = db.mark_listen_later_heard(&["v2"], 300).unwrap();
        assert_eq!(heard.marked_songs, vec!["v2"]);
        let items = db.list_listen_later().unwrap();
        assert_eq!(items.iter().map(|i| (i.item_id.as_str(), i.is_listened())).collect::<Vec<_>>(), vec![("v1", false), ("v2", true)]);

        // Re-hearing an already-listened song is a no-op.
        assert!(!db.mark_listen_later_heard(&["v2"], 350).unwrap().any_changed());

        // Re-saving a listened song moves it back to To Listen.
        assert_eq!(db.save_listen_later_song(&sample_song("v2", "Second"), 400).unwrap(), SaveOutcome::MovedBack);
        let items = db.list_listen_later().unwrap();
        assert_eq!(items.iter().map(|i| (i.item_id.as_str(), i.is_listened())).collect::<Vec<_>>(), vec![("v2", false), ("v1", false)]);
    }

    #[test]
    fn album_tracks_progress_and_auto_completes_when_all_heard() {
        let db = LibraryDb::open_in_memory().unwrap();
        let album = SaveAlbumInput {
            album_id: "MPRE_ALB1".into(),
            title: "Great Album".into(),
            artist: "Band".into(),
            artist_id: Some("UC1".into()),
            art_url: Some("https://example.com/cov.jpg".into()),
            tracks: vec![album_track(0, "t1", "Track 1"), album_track(1, "t2", "Track 2")],
        };
        assert_eq!(db.save_listen_later_album(&album, 100).unwrap(), SaveOutcome::Added);

        // Hearing track 1 updates album progress without marking the album done.
        let h1 = db.mark_listen_later_heard(&["t1"], 200).unwrap();
        assert!(h1.marked_albums.is_empty());
        assert_eq!(h1.updated_albums, vec!["MPRE_ALB1"]);

        let items = db.list_listen_later().unwrap();
        assert_eq!(items.len(), 1);
        assert!(!items[0].is_listened());
        assert_eq!(items[0].listened_track_count(), 1);
        assert_eq!(items[0].total_track_count(), 2);
        assert_eq!(items[0].first_unlistened_index(), 1);

        // Hearing track 2 completes the album automatically.
        let h2 = db.mark_listen_later_heard(&["t2"], 300).unwrap();
        assert_eq!(h2.marked_albums, vec!["MPRE_ALB1"]);
        let items = db.list_listen_later().unwrap();
        assert!(items[0].is_listened());
        assert_eq!(items[0].listened_track_count(), 2);

        // Re-saving the listened album resets its listened state and tracks.
        assert_eq!(db.save_listen_later_album(&album, 400).unwrap(), SaveOutcome::MovedBack);
        let items = db.list_listen_later().unwrap();
        assert!(!items[0].is_listened());
        assert_eq!(items[0].listened_track_count(), 0);
    }

    #[test]
    fn album_saved_without_tracks_backfills_cleanly_and_clears_listened() {
        let db = LibraryDb::open_in_memory().unwrap();
        let album = SaveAlbumInput {
            album_id: "MPRE_LAZY".into(),
            title: "Lazy Album".into(),
            artist: "Band".into(),
            artist_id: None,
            art_url: None,
            tracks: Vec::new(),
        };
        assert_eq!(db.save_listen_later_album(&album, 100).unwrap(), SaveOutcome::Added);
        assert!(db.set_listen_later_album_tracks("MPRE_LAZY", &[album_track(0, "a1", "One"), album_track(1, "a2", "Two")]).unwrap());

        let items = db.list_listen_later().unwrap();
        assert_eq!(items[0].total_track_count(), 2);

        // Mark listened manually, add an unlistened song, then clear listened.
        assert!(db.set_listen_later_listened(&album_entry_id("MPRE_LAZY"), true, 250).unwrap());
        db.save_listen_later_song(&sample_song("keep", "Keep Me"), 260).unwrap();
        let cleared = db.clear_listened_listen_later().unwrap();
        assert_eq!(cleared, 1);

        let remaining = db.list_listen_later().unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].item_id, "keep");
    }
}
