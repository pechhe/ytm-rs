//! Local SQLite library index (library.db) storing rich track metadata,
//! playlist folders, Apple Music-style Smart Playlists, DJ analysis cache,
//! and pending upload jobs.
//!
//! Designed with zero UI dependencies so it can be shared identically between
//! desktop ytm-rs and the native iOS app via ytm-core.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use chrono::DateTime;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::album_list::{AlbumInput, AlbumLibrary, AlbumList, AlbumListDeletion, AlbumListItem, AlbumListKind, SavedAlbum};
use crate::listen_later::{
    HeardOutcome, ListenLaterAlbumTrack, ListenLaterItem, ListenLaterKind, SaveAlbumInput, SaveOutcome, SaveSongInput, album_entry_id,
    song_entry_id,
};
use crate::series::{self, SmartSeries};
use crate::smart_playlist::{self, Frozen, Library, Origin, Refresh, SeenPlaylist, SmartPlaylist, Source};

/// Rich locally-indexed track metadata persisted in SQLite.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TrackRecord {
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub duration_secs: Option<u32>,
    pub art_url: Option<String>,
    pub is_upload: bool,
    /// Unix timestamp (UTC seconds) when the song was liked (from Spotify import,
    /// Google Takeout, or live likes in the app).
    pub liked_at: Option<i64>,
    /// When the song was loved (liked, and marked loved here); cleared with its like.
    #[serde(default)]
    pub loved_at: Option<i64>,
    pub first_seen_at: i64,
    pub play_count: u32,
    pub skip_count: u32,
    pub last_played_at: Option<i64>,
    pub release_year: Option<i32>,
    pub bpm: Option<f32>,
    /// Camelot key code like "8A", "11B".
    pub musical_key: Option<String>,
    pub beat_offset_ms: Option<f32>,
    pub outro_cue_ms: Option<f32>,
    pub intro_cue_ms: Option<f32>,
    pub source: String,
    pub spotify_uri: Option<String>,
    /// When the song was first played here (recorded from this version on; songs played
    /// once before it have it from their only play).
    #[serde(default)]
    pub first_played_at: Option<i64>,
    /// The album's browse id, to find its rating by (recorded from this version on).
    #[serde(default)]
    pub album_id: Option<String>,
    /// The first credited artist's browse id (`UC…`), to open their page by: names can be
    /// shared, and can hold commas (recorded from this version on).
    #[serde(default)]
    pub artist_id: Option<String>,
    /// The first credited artist's name, to find their page by where `artist_id` isn't
    /// known: the credit ("Diplo & DJ Fresh") can name several, and only the first
    /// linked (recorded from this version on).
    #[serde(default)]
    pub first_artist: Option<String>,
    /// How energetic the song sounds, 0..1, from its mixing analysis
    /// (`dj::TrackAnalysis::energy_level`); none until it's analysed.
    #[serde(default)]
    pub energy: Option<f32>,
    /// How bass-heavy it sounds, 0..1 (`dj::TrackAnalysis::bass_level`).
    #[serde(default)]
    pub bass: Option<f32>,
}

/// Platform-independent track input for upserting/recording plays, skips, and likes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TrackInput {
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub duration_secs: Option<u32>,
    pub art_url: Option<String>,
    pub is_upload: bool,
    #[serde(default)]
    pub album_id: Option<String>,
    #[serde(default)]
    pub artist_id: Option<String>,
    #[serde(default)]
    pub first_artist: Option<String>,
}

/// Whether `credit` names `first` first: all of it, or it then a break ("Diplo, …", "Diplo &
/// …", "Diplo feat. …"), not a longer name ("Diplomat", "İ" for "I", which goes on with a
/// mark), case and Unicode form aside (`folded`). A song's kept first artist counts only
/// while its credit does this: an older build that changes the credit leaves the name
/// beside it as it was. The iPhone's `ArtistName.starts` is the same rule, and both run
/// `testdata/artist_names.json`.
pub fn credit_starts_with(credit: &str, first: &str) -> bool {
    let (credit, first) = (folded(credit), folded(first));
    let goes_on = |c: char| c.is_alphanumeric() || unicode_normalization::char::is_combining_mark(c);
    !first.is_empty() && credit.starts_with(&first) && !credit[first.len()..].chars().next().is_some_and(goes_on)
}

/// Whether two artists' names are the same one, case and Unicode form aside (`folded`).
pub fn same_name(a: &str, b: &str) -> bool {
    folded(a) == folded(b)
}

/// A name with case and Unicode form set aside: trimmed, decomposed, each character lower-,
/// upper- then lower-cased by its own full mapping, without context ("ß", "ẞ" and "SS" are
/// all "ss", final "ς" is "σ"), then composed. Every step is a Unicode table both Rust and Swift
/// carry, so the iPhone folds a name to the same characters.
fn folded(s: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    s.trim().nfd().flat_map(char::to_lowercase).flat_map(char::to_uppercase).flat_map(char::to_lowercase).nfc().collect()
}

impl TrackRecord {
    /// The first credited artist's name, while the credit still starts with it.
    pub fn trusted_first_artist(&self) -> Option<&str> {
        self.first_artist.as_deref().filter(|f| credit_starts_with(&self.artist, f))
    }
}

/// A single timestamped play event synced across devices (Mac <-> iOS + iCloud backup).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PlayEventSync {
    pub video_id: String,
    pub title: String,
    pub artist: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub art_url: Option<String>,
    #[serde(default)]
    pub is_upload: bool,
    pub at: i64,
}

/// Cross-device sync snapshot (Mac <-> iOS via iCloud Drive or JSON file).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SyncSnapshot {
    pub version: u32,
    pub exported_at: i64,
    pub tracks: Vec<TrackRecord>,
    pub smart_playlists: Vec<SmartPlaylist>,
    pub folders: Vec<PlaylistFolder>,
    #[serde(default)]
    pub smart_series: Vec<SmartSeries>,
    #[serde(default)]
    pub album_ratings: Vec<AlbumRating>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub radio_captures: Vec<RadioCapture>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub radio_stations: Vec<RadioStation>,
    /// Shows followed, and unfollowed (so the unfollow carries over too).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub radio_follows: Vec<crate::radio::follow::Follow>,
    /// Albums known (saved ones with when), with their genres.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub saved_albums: Vec<SavedAlbum>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub album_lists: Vec<AlbumList>,
    /// Album lists deleted, and when: an older copy from another device doesn't bring one back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub album_list_deletions: Vec<AlbumListDeletion>,
    /// Listen Later songs and grouped albums, with per-item and per-track listened state.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub listen_later: Vec<ListenLaterItem>,
    /// User/auto display metadata overrides (clean title/artist/album keyed by video_id).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub display_overrides: Vec<TrackDisplayOverride>,
    /// Followed/saved record labels (MusicBrainz MBID + metadata).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub saved_labels: Vec<SavedLabel>,
    /// Synced playlist pins, custom ordering, and first-class labeled group dividers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_layout: Option<LibraryLayout>,
    /// Global timestamped play history events across Mac and iPhone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub play_events: Vec<PlayEventSync>,
}

/// A missing-track placeholder saved for a playlist (e.g. from Spotify transfer)
/// prompting the user to upload a local audio file at that spot.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistPlaceholder {
    pub id: String,
    pub playlist_id: String,
    pub playlist_name: String,
    pub position: usize,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub art_url: Option<String>,
    pub created_at: i64,
}

/// A first-class visual divider / labeled group in the Playlists list (not a folder).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistDivider {
    pub id: String,
    /// Optional group label (empty = subtle hairline divider; non-empty = labeled group header).
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub updated_at: i64,
}

/// Synced playlist pins, custom sidebar/library ordering, and labeled group dividers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryLayout {
    /// Pinned playlist / smart-playlist IDs (synced Mac <-> iOS).
    #[serde(default)]
    pub pinned_ids: Vec<String>,
    /// Ordered top-level keys: playlist ID, smart-playlist ID, "folder:<id>", or "divider:<id>".
    #[serde(default)]
    pub order: Vec<String>,
    /// First-class dividers (unlabeled hairlines or labeled group headers).
    #[serde(default)]
    pub dividers: Vec<PlaylistDivider>,
    /// Playlist IDs with DJ Mix mode enabled (synced Mac <-> iOS).
    #[serde(default)]
    pub dj_playlists: Vec<String>,
    #[serde(default)]
    pub updated_at: i64,
}

/// A followed/saved record label synced across Mac and iOS.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedLabel {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub founded: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disambiguation: Option<String>,
    pub saved_at: i64,
}

/// Optional display-only metadata override for any YouTube Music video_id.
/// Keeps raw YTM IDs and playback intact while showing clean artist/title/album everywhere.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackDisplayOverride {
    pub video_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    pub updated_at: i64,
}

/// An album's star rating (1-5), by its browse id, with its title and artist for showing
/// it without loading the album.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AlbumRating {
    pub browse_id: String,
    pub title: String,
    pub artist: String,
    pub stars: u8,
    pub rated_at: i64,
}

/// Cached DJ analysis metrics for a track.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DjAnalysis {
    pub bpm: f32,
    pub musical_key: String,
    pub beat_offset_ms: f32,
    pub intro_cue_ms: f32,
    pub outro_cue_ms: f32,
}

/// A sidebar playlist folder (imported from Spotify or created by the user).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlaylistFolder {
    pub id: String,
    pub name: String,
    pub parent_id: Option<String>,
    pub position: i32,
    pub source_uri: Option<String>,
    pub collapsed: bool,
    pub playlist_ids: Vec<String>,
}

/// A background upload waiting for YouTube Music to finish processing (~20-60s)
/// so it can be inserted into a destination playlist and/or liked automatically.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PendingUpload {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub dest_playlist_id: Option<String>,
    pub like_after: bool,
    pub liked_at: Option<i64>,
    pub created_at: i64,
    pub status: String,
    /// The sign-in and channel it was uploaded as (the `(sign_in, channel)` of
    /// `smart_library_accounts`: the session's cache id, and its brand channel or ""),
    /// whose library alone it may be placed in. `None` for jobs kept before this was.
    #[serde(default)]
    pub owner: Option<(String, String)>,
}

/// A song heard on the radio by song capture: where, when (ms since the epoch, the
/// moment its audio was heard) and what it was, with its YouTube Music match as JSON.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RadioCapture {
    pub id: String,
    pub station: String,
    pub heard_at_ms: i64,
    pub title: String,
    pub artist: String,
    /// The app's own track record of the YouTube Music match, if one was found.
    pub track_json: Option<String>,
    /// The match is sure (else it's only the top search hit).
    pub sure: bool,
}

/// A station added by the user (from search, or a stream address).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RadioStation {
    pub url: String,
    pub name: String,
    pub added_at: i64,
    /// Its logo's address once looked for (`radio::logo`): empty when none was found,
    /// none while it's yet to be looked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
}

/// A station whose logo is yet to be looked for, and which time it was added: what's found
/// is kept only while that's still the station (see `set_radio_station_logo`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RadioLogoWanted {
    pub url: String,
    pub name: String,
    pub generation: i64,
}

/// Summary of a Google Takeout import run.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TakeoutImportStats {
    pub likes_imported: usize,
    pub plays_imported: usize,
    pub skipped: usize,
}

pub struct SmartMirror {
    pub smart_id: String,
    pub playlist_id: String,
}

pub struct LibraryDb {
    pub(crate) conn: Mutex<Connection>,
}

impl LibraryDb {
    pub fn open(data_dir: &Path) -> Result<Arc<Self>> {
        std::fs::create_dir_all(data_dir).ok();
        let path = data_dir.join("library.db");
        let conn = Connection::open(&path).with_context(|| format!("opening {}", path.display()))?;
        Self::init(conn)
    }

    #[cfg(test)]
    pub fn open_in_memory() -> Result<Arc<Self>> {
        let conn = Connection::open_in_memory()?;
        Self::init(conn)
    }

    fn init(mut conn: Connection) -> Result<Arc<Self>> {
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;")?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS library_migrations (name TEXT PRIMARY KEY);
            CREATE TABLE IF NOT EXISTS tracks (
                video_id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                artist TEXT NOT NULL,
                album TEXT,
                duration_secs INTEGER,
                art_url TEXT,
                is_upload INTEGER NOT NULL DEFAULT 0,
                liked_at INTEGER,
                first_seen_at INTEGER NOT NULL,
                play_count INTEGER NOT NULL DEFAULT 0,
                skip_count INTEGER NOT NULL DEFAULT 0,
                last_played_at INTEGER,
                release_year INTEGER,
                bpm REAL,
                musical_key TEXT,
                beat_offset_ms REAL,
                outro_cue_ms REAL,
                intro_cue_ms REAL,
                source TEXT NOT NULL DEFAULT 'ytm',
                spotify_uri TEXT
            );

            CREATE INDEX IF NOT EXISTS idx_tracks_liked_at ON tracks(liked_at);
            CREATE INDEX IF NOT EXISTS idx_tracks_play_count ON tracks(play_count);

            CREATE TABLE IF NOT EXISTS playlist_folders (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                parent_id TEXT,
                position INTEGER NOT NULL DEFAULT 0,
                source_uri TEXT,
                collapsed INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS playlist_folder_items (
                folder_id TEXT NOT NULL,
                playlist_id TEXT NOT NULL,
                position INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (folder_id, playlist_id),
                FOREIGN KEY (folder_id) REFERENCES playlist_folders(id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS smart_playlists (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                match_all INTEGER NOT NULL DEFAULT 1,
                rules_json TEXT NOT NULL,
                sort_by TEXT NOT NULL,
                sort_desc INTEGER NOT NULL DEFAULT 1,
                limit_count INTEGER,
                ytm_mirror_playlist_id TEXT,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS pending_uploads (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                artist TEXT NOT NULL,
                album TEXT,
                dest_playlist_id TEXT,
                like_after INTEGER NOT NULL DEFAULT 0,
                liked_at INTEGER,
                created_at INTEGER NOT NULL,
                status TEXT NOT NULL DEFAULT 'processing'
            );

            CREATE TABLE IF NOT EXISTS radio_captures (
                id TEXT PRIMARY KEY,
                station TEXT NOT NULL,
                heard_at_ms INTEGER NOT NULL,
                title TEXT NOT NULL,
                artist TEXT NOT NULL,
                track_json TEXT,
                sure INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS radio_captures_heard ON radio_captures(heard_at_ms);

            CREATE TABLE IF NOT EXISTS radio_stations (
                url TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                added_at INTEGER NOT NULL
            );

            -- Shows followed for alerts (radio::follow::Follow as JSON), and those unfollowed.
            CREATE TABLE IF NOT EXISTS radio_follows (
                id TEXT PRIMARY KEY,
                follow_json TEXT NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS smart_series (
                id TEXT PRIMARY KEY,
                def_json TEXT NOT NULL,
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS album_ratings (
                browse_id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                artist TEXT NOT NULL,
                stars INTEGER NOT NULL,
                rated_at INTEGER NOT NULL
            );

            -- Per playlist (a YouTube Music playlist id, or a smart playlist's): settings
            -- kept here only. No row: the defaults.
            CREATE TABLE IF NOT EXISTS playlist_settings (
                playlist_id TEXT PRIMARY KEY,
                like_on_add INTEGER NOT NULL DEFAULT 1
            );

            CREATE TABLE IF NOT EXISTS rotating_smart_mirror_opt_ins (
                account TEXT NOT NULL,
                channel TEXT NOT NULL,
                smart_id TEXT NOT NULL REFERENCES smart_playlists(id) ON DELETE CASCADE,
                PRIMARY KEY (account, channel, smart_id)
            );

            -- Bindings to copies created on YouTube Music. The obsolete marker column
            -- is retained so databases from before the nonce ledger can be migrated.
            CREATE TABLE IF NOT EXISTS local_smart_mirrors (
                account TEXT NOT NULL,
                channel TEXT NOT NULL,
                smart_id TEXT NOT NULL,
                marker TEXT NOT NULL,
                playlist_id TEXT,
                PRIMARY KEY(account, channel, smart_id)
            );
            CREATE TABLE IF NOT EXISTS local_smart_mirror_ids (
                account TEXT NOT NULL,
                channel TEXT NOT NULL,
                playlist_id TEXT NOT NULL,
                created INTEGER NOT NULL DEFAULT 0,
                duplicate_of TEXT,
                marker TEXT,
                PRIMARY KEY(account, channel, playlist_id)
            );
            CREATE TABLE IF NOT EXISTS local_smart_mirror_nonces (
                account TEXT NOT NULL,
                channel TEXT NOT NULL,
                marker TEXT NOT NULL,
                smart_id TEXT NOT NULL,
                PRIMARY KEY(account, channel, marker)
            );
            INSERT OR IGNORE INTO local_smart_mirror_nonces (account, channel, marker, smart_id)
                SELECT account, channel, marker, smart_id FROM local_smart_mirrors WHERE marker LIKE 'ytm-rs smart mirror: %';
            INSERT OR IGNORE INTO local_smart_mirror_nonces (account, channel, marker, smart_id)
                SELECT account, channel, marker, duplicate_of FROM local_smart_mirror_ids
                WHERE duplicate_of IS NOT NULL AND marker LIKE 'ytm-rs smart mirror: %';
            INSERT OR IGNORE INTO local_smart_mirror_ids (account, channel, playlist_id)
                SELECT account, channel, playlist_id FROM local_smart_mirrors WHERE playlist_id IS NOT NULL;

            -- Each known play, including older history imported from Takeout.
            CREATE TABLE IF NOT EXISTS play_events (
                id INTEGER PRIMARY KEY,
                video_id TEXT NOT NULL,
                at INTEGER NOT NULL,
                import_key TEXT UNIQUE
            );
            CREATE INDEX IF NOT EXISTS idx_play_events_video_at ON play_events(video_id, at);

            -- Where songs came from besides their own record: the Spotify playlist an
            -- import was of, the station a capture was on.
            CREATE TABLE IF NOT EXISTS track_origins (
                video_id TEXT NOT NULL,
                source TEXT NOT NULL,
                name TEXT NOT NULL DEFAULT '',
                at INTEGER NOT NULL,
                PRIMARY KEY (video_id, source, name)
            );

            -- The previous cache has no trustworthy owner; never reuse it for any account.
            DROP TABLE IF EXISTS seen_playlist_items;
            DROP TABLE IF EXISTS seen_playlists;
            DROP TABLE IF EXISTS smart_frozen;
            CREATE TABLE IF NOT EXISTS smart_library_accounts (
                sign_in TEXT NOT NULL,
                channel TEXT NOT NULL,
                account TEXT NOT NULL,
                PRIMARY KEY (sign_in, channel)
            );
            CREATE TABLE IF NOT EXISTS scoped_seen_playlists (
                account TEXT NOT NULL,
                channel TEXT NOT NULL,
                playlist_id TEXT NOT NULL,
                title TEXT NOT NULL,
                seen_at INTEGER NOT NULL,
                PRIMARY KEY (account, channel, playlist_id)
            );
            CREATE TABLE IF NOT EXISTS scoped_seen_playlist_items (
                account TEXT NOT NULL,
                channel TEXT NOT NULL,
                playlist_id TEXT NOT NULL,
                position INTEGER NOT NULL,
                video_id TEXT NOT NULL,
                PRIMARY KEY (account, channel, playlist_id, position)
            );

            -- Keep dates separately so crossing a date boundary in both directions
            -- (e.g. travel) doesn't replace a list already made for that date.
            CREATE TABLE IF NOT EXISTS scoped_smart_frozen (
                account TEXT NOT NULL,
                channel TEXT NOT NULL,
                day TEXT NOT NULL,
                playlist_id TEXT NOT NULL,
                revision TEXT NOT NULL,
                ids_json TEXT NOT NULL,
                PRIMARY KEY (account, channel, day, playlist_id)
            );

            CREATE TABLE IF NOT EXISTS listen_later_items (
                id TEXT PRIMARY KEY,
                kind TEXT NOT NULL,
                item_id TEXT NOT NULL,
                title TEXT NOT NULL,
                artist TEXT NOT NULL,
                artist_id TEXT,
                album_name TEXT,
                album_id TEXT,
                duration_secs INTEGER,
                art_url TEXT,
                explicit INTEGER NOT NULL DEFAULT 0,
                is_upload INTEGER NOT NULL DEFAULT 0,
                added_at INTEGER NOT NULL,
                listened_at INTEGER,
                track_count INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS idx_listen_later_state ON listen_later_items(listened_at, added_at);

            CREATE TABLE IF NOT EXISTS listen_later_album_tracks (
                album_id TEXT NOT NULL,
                position INTEGER NOT NULL,
                video_id TEXT NOT NULL,
                title TEXT NOT NULL,
                artist TEXT NOT NULL,
                artist_id TEXT,
                duration_secs INTEGER,
                art_url TEXT,
                explicit INTEGER NOT NULL DEFAULT 0,
                listened_at INTEGER,
                PRIMARY KEY (album_id, video_id)
            );
            CREATE INDEX IF NOT EXISTS idx_listen_later_album_tracks_video ON listen_later_album_tracks(video_id);

            CREATE TABLE IF NOT EXISTS track_display_overrides (
                video_id TEXT PRIMARY KEY,
                title TEXT,
                artist TEXT,
                album TEXT,
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS saved_labels (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                label_type TEXT,
                country TEXT,
                founded TEXT,
                disambiguation TEXT,
                saved_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS library_layout (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                layout_json TEXT NOT NULL,
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS playlist_placeholders (
                id TEXT PRIMARY KEY,
                playlist_id TEXT NOT NULL,
                playlist_name TEXT NOT NULL,
                position INTEGER NOT NULL DEFAULT 0,
                title TEXT NOT NULL,
                artist TEXT NOT NULL,
                album TEXT,
                art_url TEXT,
                created_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_playlist_placeholders_pid ON playlist_placeholders(playlist_id);
            CREATE INDEX IF NOT EXISTS idx_playlist_placeholders_pname ON playlist_placeholders(playlist_name);
            ",
        )?;
        let has_column = |table: &str, column: &str| -> rusqlite::Result<bool> { tx.prepare("SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2")?.exists([table, column]) };
        if !has_column("tracks", "loved_at")? {
            tx.execute_batch("ALTER TABLE tracks ADD COLUMN loved_at INTEGER;")?;
        }
        tx.execute_batch("CREATE INDEX IF NOT EXISTS idx_tracks_loved_at ON tracks(loved_at);")?;
        if !has_column("tracks", "first_played_at")? {
            tx.execute_batch("ALTER TABLE tracks ADD COLUMN first_played_at INTEGER;")?;
        }
        if !has_column("tracks", "album_id")? {
            tx.execute_batch("ALTER TABLE tracks ADD COLUMN album_id TEXT;")?;
        }
        if !has_column("tracks", "artist_id")? {
            tx.execute_batch("ALTER TABLE tracks ADD COLUMN artist_id TEXT;")?;
        }
        if !has_column("tracks", "first_artist")? {
            tx.execute_batch("ALTER TABLE tracks ADD COLUMN first_artist TEXT;")?;
        }
        for column in ["energy", "bass"] {
            if !has_column("tracks", column)? {
                tx.execute_batch(&format!("ALTER TABLE tracks ADD COLUMN {column} REAL;"))?;
            }
        }
        if !has_column("smart_playlists", "output_json")? {
            tx.execute_batch("ALTER TABLE smart_playlists ADD COLUMN output_json TEXT;")?;
        }
        // Who a pending upload belongs to; rows from before stay unowned, and are never placed.
        if !has_column("pending_uploads", "sign_in")? {
            tx.execute_batch("ALTER TABLE pending_uploads ADD COLUMN sign_in TEXT; ALTER TABLE pending_uploads ADD COLUMN channel TEXT;")?;
        }
        if !has_column("radio_stations", "logo")? {
            tx.execute_batch("ALTER TABLE radio_stations ADD COLUMN logo TEXT;")?;
        }
        // Which time a station was added: removed and added again, it's another one, whose
        // logo a look begun for the old one mustn't set. Random, as SQLite reuses row ids.
        if !has_column("radio_stations", "generation")? {
            tx.execute_batch("ALTER TABLE radio_stations ADD COLUMN generation INTEGER NOT NULL DEFAULT 0;")?;
        }
        let now = now_unix();
        if tx.execute("INSERT OR IGNORE INTO library_migrations VALUES ('play_events_v1')", [])? != 0 {
            // Recover partial upgrades too: these columns/tables may exist without their data.
            tx.execute_batch("UPDATE tracks SET first_played_at = last_played_at WHERE play_count = 1 AND first_played_at IS NULL;")?;
            tx.execute("INSERT INTO play_events (video_id, at) SELECT video_id, last_played_at FROM tracks WHERE last_played_at IS NOT NULL", [])?;
            if tx.prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'plays'")?.exists([])? {
                tx.execute("INSERT INTO play_events (video_id, at) SELECT p.video_id, p.at FROM plays p
                    LEFT JOIN tracks t USING(video_id) WHERE p.at IS NOT t.last_played_at", [])?;
                tx.execute_batch("DROP TABLE plays;")?;
            }
        }
        if tx.execute("INSERT OR IGNORE INTO library_migrations VALUES ('takeout_instants_v1')", [])? != 0 {
            Self::normalize_takeout_keys(&tx)?;
        }
        if tx.execute("INSERT OR IGNORE INTO library_migrations VALUES ('capture_origins_v1')", [])? != 0 {
            for c in Self::read_radio_captures(&tx, i64::MAX)? {
                Self::index_capture(&tx, &c, true)?;
            }
        }
        // Songs kept before artists' ids were, whose captures have one: theirs, while the
        // credit is still the one it was for. Once; it's idempotent besides.
        if tx.execute("INSERT OR IGNORE INTO library_migrations VALUES ('capture_artist_ids_v1')", [])? != 0 {
            for input in Self::read_radio_captures(&tx, i64::MAX)?.iter().filter_map(|c| c.track_json.as_deref().and_then(capture_input)) {
                Self::fill_artist_id(&tx, &input)?;
            }
        }
        if tx.execute("INSERT OR IGNORE INTO library_migrations VALUES ('spotify_match_flags_v1')", [])? != 0 {
            Self::repair_spotify_matches(&tx)?;
        }
        if tx.execute("INSERT OR IGNORE INTO library_migrations VALUES ('radio_follow_series_v4')", [])? != 0 {
            // Follows kept by their host's NTS ID, their Radiocult slot's, a title with
            // what's in brackets after it, or one show's titles apart before: one per show,
            // by its ID as made now, knowing every way it was followed.
            Self::keep_radio_follows(&tx, &[], None)?;
        }
        let count: i64 = tx.query_row("SELECT COUNT(*) FROM smart_playlists", [], |r| r.get(0))?;
        if count == 0 {
            for sp in smart_playlist::starter_presets(now) {
                Self::write_smart_playlist(&tx, &sp)?;
            }
            Self::validate_smart_graph(&tx)?;
        }
        Self::init_dj(&tx)?;
        Self::init_album_lists(&tx)?;
        // Songs analysed before their sound levels were kept on their rows.
        if tx.execute("INSERT OR IGNORE INTO library_migrations VALUES ('sound_levels_v1')", [])? != 0 {
            Self::backfill_sound_levels(&tx)?;
        }
        tx.commit()?;
        crate::suggest::migrate(&conn)?;
        Ok(Arc::new(Self { conn: Mutex::new(conn) }))
    }

    fn normalize_takeout_keys(conn: &Connection) -> Result<()> {
        let mut stmt = conn.prepare("SELECT id, import_key FROM play_events WHERE import_key IS NOT NULL ORDER BY id")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut occurrences = std::collections::HashMap::new();
        let mut update = conn.prepare("UPDATE play_events SET import_key = ?2 WHERE id = ?1")?;
        for (id, key) in rows {
            let Ok((vid, time, _)) = serde_json::from_str::<(String, &str, u32)>(&key) else { continue };
            let TakeoutTime::Instant(instant) = takeout_time(time) else { continue };
            // Keep every old play, even if previous imports used multiple spellings.
            let occurrence = occurrences.entry((vid.clone(), instant)).or_insert(0u32);
            let key = serde_json::to_string(&(&vid, instant, *occurrence))?;
            *occurrence += 1;
            update.execute(params![id, key])?;
        }
        Ok(())
    }

    fn repair_spotify_matches(conn: &Connection) -> Result<()> {
        // Only verified YouTube Music catalog matches record a Spotify origin. Old
        // import metadata and a Spotify URI alone can belong to genuine uploads.
        conn.execute("UPDATE tracks SET is_upload = 0 WHERE is_upload AND source != 'upload'
            AND EXISTS (SELECT 1 FROM track_origins AS o WHERE o.video_id = tracks.video_id AND o.source = ?1)", [Source::Spotify.key()])?;
        Ok(())
    }

    /// Upsert a track seen in YouTube Music (Liked Music, Uploads, playback, etc.).
    /// Never overwrites an existing richer liked_at, play_count, bpm, or spotify_uri.
    pub fn upsert_track(&self, track: &TrackInput, liked: Option<bool>) -> Result<()> {
        Self::write_track(&self.conn.lock().unwrap(), track, liked)
    }

    /// The first artist a song keeps once `artist` (empty: the credit it has) and
    /// `incoming` are written: either, only while the credit starts with it, and the one
    /// kept over a broader one ("Diplo" over "Diplo & DJ Fresh", a capture's whole credit).
    fn first_artist_after(conn: &Connection, video_id: &str, artist: &str, incoming: Option<&str>) -> Result<Option<String>> {
        let kept: Option<(String, Option<String>)> =
            conn.query_row("SELECT artist, first_artist FROM tracks WHERE video_id = ?1", [video_id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        let credit = if artist.is_empty() { kept.as_ref().map_or("", |(a, _)| a.as_str()) } else { artist };
        let trusted = |f: &&str| credit_starts_with(credit, f);
        let incoming = incoming.filter(trusted);
        let kept = kept.as_ref().and_then(|(_, f)| f.as_deref()).filter(trusted);
        Ok(match (incoming, kept) {
            (Some(new), Some(old)) if !same_name(new, old) && credit_starts_with(new, old) => Some(old),
            (new, old) => new.or(old),
        }
        .map(str::to_owned))
    }

    fn write_track(conn: &Connection, track: &TrackInput, liked: Option<bool>) -> Result<()> {
        let now = now_unix();
        let liked_at = match liked {
            Some(true) => Some(now),
            _ => None,
        };
        conn.execute(
            "INSERT INTO tracks (
                video_id, title, artist, album, duration_secs, art_url,
                is_upload, liked_at, first_seen_at, source, album_id, artist_id, first_artist
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?12, ?13, ?14)
            ON CONFLICT(video_id) DO UPDATE SET
                title = CASE WHEN excluded.title != '' THEN excluded.title ELSE tracks.title END,
                artist = CASE WHEN excluded.artist != '' THEN excluded.artist ELSE tracks.artist END,
                album = COALESCE(excluded.album, tracks.album),
                album_id = COALESCE(excluded.album_id, tracks.album_id),
                -- A new credit without an id leaves none: the old id was for the old name.
                artist_id = CASE
                    WHEN excluded.artist_id IS NOT NULL THEN excluded.artist_id
                    WHEN excluded.artist != '' AND excluded.artist != tracks.artist THEN NULL
                    ELSE tracks.artist_id
                END,
                first_artist = ?14,
                duration_secs = COALESCE(excluded.duration_secs, tracks.duration_secs),
                art_url = COALESCE(excluded.art_url, tracks.art_url),
                is_upload = MAX(tracks.is_upload, excluded.is_upload),
                source = CASE WHEN excluded.is_upload THEN 'upload' ELSE tracks.source END,
                liked_at = CASE
                    WHEN ?11 = 1 THEN COALESCE(tracks.liked_at, excluded.liked_at)
                    WHEN ?11 = 0 THEN NULL
                    ELSE tracks.liked_at
                END,
                loved_at = CASE WHEN ?11 = 0 THEN NULL ELSE tracks.loved_at END",
            params![
                track.video_id,
                track.title,
                track.artist,
                track.album,
                track.duration_secs.map(|d| d as i64),
                track.art_url,
                track.is_upload as i32,
                liked_at,
                now,
                if track.is_upload { "upload" } else { "ytm" },
                match liked {
                    Some(true) => 1i32,
                    Some(false) => 0i32,
                    None => -1i32,
                },
                track.album_id,
                track.artist_id,
                Self::first_artist_after(conn, &track.video_id, &track.artist, track.first_artist.as_deref())?,
            ],
        )?;
        Ok(())
    }

    /// Record rich metadata from a Spotify import (preserving Spotify's added_at as liked_at).
    /// `liked_at` runs after SQLite grants the write transaction, so a concurrent
    /// local rating write cannot commit between this check and the import. The
    /// callback must not access this database.
    #[allow(clippy::too_many_arguments)]
    pub fn record_spotify_import(
        &self,
        video_id: &str,
        title: &str,
        artist: &str,
        album: Option<&str>,
        duration_secs: Option<u32>,
        art_url: Option<&str>,
        liked_at: impl FnOnce() -> Option<i64>,
        release_year: Option<i32>,
        spotify_uri: Option<&str>,
        is_upload: bool,
    ) -> Result<()> {
        let now = now_unix();
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let liked_at = liked_at();
        tx.execute(
            "INSERT INTO tracks (
                video_id, title, artist, album, duration_secs, art_url,
                is_upload, liked_at, first_seen_at, release_year, source, spotify_uri
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, CASE WHEN ?7 THEN 'upload' ELSE 'spotify_import' END, ?11)
            ON CONFLICT(video_id) DO UPDATE SET
                title = CASE WHEN excluded.title != '' THEN excluded.title ELSE tracks.title END,
                artist = CASE WHEN excluded.artist != '' THEN excluded.artist ELSE tracks.artist END,
                album = COALESCE(excluded.album, tracks.album),
                duration_secs = COALESCE(excluded.duration_secs, tracks.duration_secs),
                art_url = COALESCE(excluded.art_url, tracks.art_url),
                is_upload = CASE WHEN tracks.source = 'upload' THEN 1 ELSE excluded.is_upload END,
                source = CASE WHEN excluded.is_upload THEN 'upload' ELSE tracks.source END,
                liked_at = CASE
                    WHEN excluded.liked_at IS NOT NULL AND tracks.liked_at IS NOT NULL
                        THEN MIN(tracks.liked_at, excluded.liked_at)
                    ELSE COALESCE(excluded.liked_at, tracks.liked_at)
                END,
                release_year = COALESCE(excluded.release_year, tracks.release_year),
                spotify_uri = COALESCE(excluded.spotify_uri, tracks.spotify_uri)",
            params![
                video_id,
                title,
                artist,
                album,
                duration_secs.map(|d| d as i64),
                art_url,
                is_upload as i32,
                liked_at,
                now,
                release_year,
                spotify_uri,
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn record_play_input(&self, track: &TrackInput) -> Result<()> {
        self.upsert_track(track, None)?;
        self.record_play_at(&track.video_id, now_unix())
    }

    fn record_play_at(&self, video_id: &str, at: i64) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE tracks SET play_count = play_count + 1, last_played_at = ?2, first_played_at = COALESCE(first_played_at, ?2) WHERE video_id = ?1",
            params![video_id, at],
        )?;
        tx.execute("INSERT INTO play_events (video_id, at) VALUES (?1, ?2)", params![video_id, at])?;
        tx.commit()?;
        Ok(())
    }

    pub fn record_skip_input(&self, track: &TrackInput) -> Result<()> {
        self.upsert_track(track, None)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE tracks SET skip_count = skip_count + 1 WHERE video_id = ?1",
            params![track.video_id],
        )?;
        Ok(())
    }

    pub fn record_like_input(&self, track: &TrackInput, liked: bool) -> Result<()> {
        self.upsert_track(track, Some(liked))
    }

    /// Clear both rating dates for confirmed unlikes, without adding unknown tracks.
    pub fn clear_likes(&self, video_ids: &[String]) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        Self::clear_likes_in(conn.transaction()?, video_ids, None)
    }

    /// Try to persist a confirmed unlike without letting a writer extend the closing window.
    pub fn clear_likes_before(&self, video_ids: &[String], deadline: Instant) -> Result<()> {
        // SQLite's busy timeout can't bound waiting for our in-process mutex.
        let mut conn = self.conn.try_lock().map_err(|e| anyhow::anyhow!("library connection unavailable: {e}"))?;
        let previous_ms: u64 = conn.pragma_query_value(None, "busy_timeout", |row| row.get(0))?;
        let previous = Duration::from_millis(previous_ms);
        let remaining = deadline.checked_duration_since(Instant::now()).context("rating save deadline reached")?;
        conn.busy_timeout(previous.min(remaining))?;
        // Take WAL's write lock up front so SQLite doesn't wait for it partway through the batch.
        let saved = (|| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            Self::clear_likes_in(tx, video_ids, Some(deadline))
        })();
        let restored = conn.busy_timeout(previous);
        saved?;
        restored?;
        Ok(())
    }

    fn clear_likes_in(tx: rusqlite::Transaction<'_>, video_ids: &[String], deadline: Option<Instant>) -> Result<()> {
        let check_deadline = || {
            anyhow::ensure!(!deadline.is_some_and(|deadline| Instant::now() >= deadline), "rating save deadline reached");
            Ok(())
        };
        {
            let mut clear = tx.prepare("UPDATE tracks SET liked_at = NULL, loved_at = NULL WHERE video_id = ?1")?;
            for id in video_ids {
                check_deadline()?;
                clear.execute(params![id])?;
            }
        }
        check_deadline()?;
        tx.commit()?;
        Ok(())
    }

    /// Love a song (which likes it here too), or stop loving it (it stays liked).
    pub fn set_loved(&self, track: &TrackInput, loved: bool) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        if loved {
            Self::write_track(&tx, track, Some(true))?;
        }
        tx.execute(
            "UPDATE tracks SET loved_at = CASE WHEN ?2 = 1 THEN COALESCE(loved_at, ?3) ELSE NULL END WHERE video_id = ?1",
            params![track.video_id, loved as i32, now_unix()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Stop loving songs by id (their like went, wherever from).
    pub fn clear_loved(&self, video_ids: &[&str]) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        for id in video_ids {
            tx.execute("UPDATE tracks SET loved_at = NULL WHERE video_id = ?1", params![id])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Preserve both dates when taking away a love that can still be undone.
    pub fn love_dates(&self, id: &str) -> Result<Option<(Option<i64>, i64)>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.query_row("SELECT liked_at, loved_at FROM tracks WHERE video_id = ?1 AND loved_at IS NOT NULL", params![id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?)
    }

    pub fn restore_love_dates(&self, loves: &[(String, (Option<i64>, i64))]) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        for (id, (liked, loved)) in loves {
            let found = tx.execute("UPDATE tracks SET liked_at = ?2, loved_at = ?3 WHERE video_id = ?1", params![id, liked, loved])?;
            anyhow::ensure!(found == 1, "cannot restore a love for missing track {id}");
        }
        tx.commit()?;
        Ok(())
    }

    pub fn loved_ids(&self) -> Result<std::collections::HashSet<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT video_id FROM tracks WHERE loved_at IS NOT NULL")?;
        let ids = stmt.query_map([], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
        Ok(ids)
    }

    pub fn save_dj_analysis(&self, video_id: &str, analysis: &DjAnalysis) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE tracks
             SET bpm = ?2, musical_key = ?3, beat_offset_ms = ?4, intro_cue_ms = ?5, outro_cue_ms = ?6
             WHERE video_id = ?1",
            params![
                video_id,
                analysis.bpm as f64,
                analysis.musical_key,
                analysis.beat_offset_ms as f64,
                analysis.intro_cue_ms as f64,
                analysis.outro_cue_ms as f64,
            ],
        )?;
        Ok(())
    }

    pub fn get_dj_analysis(&self, video_id: &str) -> Result<Option<DjAnalysis>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT bpm, musical_key, beat_offset_ms, intro_cue_ms, outro_cue_ms
             FROM tracks WHERE video_id = ?1 AND bpm IS NOT NULL AND musical_key IS NOT NULL",
            params![video_id],
            |r| {
                Ok(DjAnalysis {
                    bpm: r.get::<_, f64>(0)? as f32,
                    musical_key: r.get(1)?,
                    beat_offset_ms: r.get::<_, Option<f64>>(2)?.unwrap_or(0.0) as f32,
                    intro_cue_ms: r.get::<_, Option<f64>>(3)?.unwrap_or(0.0) as f32,
                    outro_cue_ms: r.get::<_, Option<f64>>(4)?.unwrap_or(0.0) as f32,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn all_tracks(&self) -> Result<Vec<TrackRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT video_id, title, artist, album, duration_secs, art_url, is_upload,
                    liked_at, first_seen_at, play_count, skip_count, last_played_at,
                    release_year, bpm, musical_key, beat_offset_ms, outro_cue_ms,
                    intro_cue_ms, source, spotify_uri, loved_at, first_played_at, album_id, artist_id, first_artist,
                    energy, bass
             FROM tracks",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(TrackRecord {
                video_id: r.get(0)?,
                title: r.get(1)?,
                artist: r.get(2)?,
                album: r.get(3)?,
                duration_secs: r.get::<_, Option<i64>>(4)?.map(|v| v.max(0) as u32),
                art_url: r.get(5)?,
                is_upload: r.get::<_, i32>(6)? != 0,
                liked_at: r.get(7)?,
                first_seen_at: r.get(8)?,
                play_count: r.get::<_, i64>(9)?.max(0) as u32,
                skip_count: r.get::<_, i64>(10)?.max(0) as u32,
                last_played_at: r.get(11)?,
                release_year: r.get(12)?,
                bpm: r.get::<_, Option<f64>>(13)?.map(|v| v as f32),
                musical_key: r.get(14)?,
                beat_offset_ms: r.get::<_, Option<f64>>(15)?.map(|v| v as f32),
                outro_cue_ms: r.get::<_, Option<f64>>(16)?.map(|v| v as f32),
                intro_cue_ms: r.get::<_, Option<f64>>(17)?.map(|v| v as f32),
                source: r.get(18)?,
                spotify_uri: r.get(19)?,
                loved_at: r.get(20)?,
                first_played_at: r.get(21)?,
                album_id: r.get(22)?,
                artist_id: r.get(23)?,
                first_artist: r.get(24)?,
                energy: r.get::<_, Option<f64>>(25)?.map(|v| v as f32),
                bass: r.get::<_, Option<f64>>(26)?.map(|v| v as f32),
            })
            .map(|mut t| {
                // An older build may have changed the credit since.
                if t.trusted_first_artist().is_none() {
                    t.first_artist = None;
                }
                t
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    #[allow(dead_code)]
    pub fn track_count(&self) -> usize {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT COUNT(*) FROM tracks", [], |r| r.get::<_, i64>(0))
            .unwrap_or(0)
            .max(0) as usize
    }

    // ---- Smart Playlists ----

    pub fn list_smart_playlists(&self) -> Result<Vec<SmartPlaylist>> {
        Self::read_smart_playlists(&self.conn.lock().unwrap())
    }

    fn read_smart_playlists(conn: &Connection) -> Result<Vec<SmartPlaylist>> {
        let mut stmt = conn.prepare(
            "SELECT id, name, match_all, rules_json, sort_by, sort_desc, limit_count,
                    NULL, created_at, updated_at, output_json
             FROM smart_playlists ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let rules_json: String = r.get(3)?;
            let sort_json: String = r.get(4)?;
            let parse_error = |i, error| rusqlite::Error::FromSqlConversionFailure(i, rusqlite::types::Type::Text, Box::new(error));
            let rules = serde_json::from_str(&rules_json).map_err(|e| parse_error(3, e))?;
            let sort_by = serde_json::from_str(&sort_json).map_err(|e| parse_error(4, e))?;
            let output = match r.get::<_, Option<String>>(10)? {
                Some(json) => serde_json::from_str(&json).map_err(|e| parse_error(10, e))?,
                None => Default::default(),
            };
            let mut sp = SmartPlaylist {
                id: r.get(0)?,
                name: r.get(1)?,
                match_all: r.get::<_, i32>(2)? != 0,
                rules,
                sort_by,
                sort_desc: r.get::<_, i32>(5)? != 0,
                limit: r.get::<_, Option<i64>>(6)?.map(|n| n.max(0) as usize),
                output,
                ytm_mirror_playlist_id: r.get(7)?,
                created_at: r.get(8)?,
                updated_at: r.get(9)?,
            };
            smart_playlist::migrate_series_member(&mut sp);
            Ok(sp)
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn upsert_smart_playlist(&self, sp: &SmartPlaylist) -> Result<()> {
        self.save_smart_playlist(sp, None)
    }

    /// If an edit turns a series into one playlist, only remove its windows on success.
    pub fn save_smart_playlist(&self, sp: &SmartPlaylist, replaces_series: Option<&str>) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        if let Some(id) = replaces_series { Self::remove_smart_series(&tx, id)?; }
        Self::write_smart_playlist(&tx, sp)?;
        Self::validate_smart_graph(&tx)?;
        tx.commit()?;
        Ok(())
    }

    fn write_smart_playlist(conn: &Connection, sp: &SmartPlaylist) -> Result<()> {
        let rules_json = serde_json::to_string(&sp.rules)?;
        let sort_json = serde_json::to_string(&sp.sort_by)?;
        let output_json = serde_json::to_string(&sp.output)?;
        conn.execute(
            "INSERT INTO smart_playlists (
                id, name, match_all, rules_json, sort_by, sort_desc,
                limit_count, created_at, updated_at, output_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                match_all = excluded.match_all,
                rules_json = excluded.rules_json,
                sort_by = excluded.sort_by,
                sort_desc = excluded.sort_desc,
                limit_count = excluded.limit_count,
                updated_at = excluded.updated_at,
                output_json = excluded.output_json",
            params![
                sp.id,
                sp.name,
                sp.match_all as i32,
                rules_json,
                sort_json,
                sp.sort_desc as i32,
                sp.limit.map(|l| l as i64),
                sp.created_at,
                sp.updated_at,
                output_json,
            ],
        )?;
        Ok(())
    }

    pub fn delete_smart_playlist(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM smart_playlists WHERE id = ?1", params![id])?;
        conn.execute("DELETE FROM scoped_smart_frozen WHERE playlist_id = ?1", params![id])?;
        Ok(())
    }

    // ---- What rules match against besides each song's record ----

    /// Everything rules are matched against. Once-a-day smart playlists not made yet
    /// today are made now, and kept as they are until tomorrow.
    pub fn library(&self, now: i64) -> Result<Library> {
        self.library_scoped(now, None)
    }

    pub fn library_scoped(&self, now: i64, scope: Option<&(String, String)>) -> Result<Library> {
        let date = series::local_date(now).context("no local date")?;
        let day = date.format("%Y-%m-%d").to_string();
        let mut lib = Library { tracks: self.all_tracks()?, album_ratings: self.album_ratings()?, ..Default::default() };
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let (account, channel) = Self::library_scope(&tx, scope)?;
        lib.smart = Self::read_smart_playlists(&tx)?;
        {
            let mut stmt = tx.prepare("SELECT video_id, at FROM play_events ORDER BY id")?;
            for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
                let (id, at) = row?;
                lib.plays.entry(id).or_default().push(at);
            }
            let mut stmt = tx.prepare("SELECT video_id, source, name FROM track_origins ORDER BY at")?;
            for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))? {
                let (id, source, name) = row?;
                if let Some(source) = Source::from_key(&source) {
                    lib.origins.entry(id).or_default().push(Origin { source, name });
                }
            }
            // Copies of smart playlists aren't "my playlists".
            let mut stmt = tx.prepare(
                "SELECT p.playlist_id, p.title, i.video_id FROM scoped_seen_playlists AS p
                 LEFT JOIN scoped_seen_playlist_items AS i USING(account, channel, playlist_id)
                 WHERE p.account = ?1 AND p.channel = ?2
                   AND p.playlist_id NOT IN (SELECT playlist_id FROM local_smart_mirror_ids
                     UNION SELECT playlist_id FROM local_smart_mirrors WHERE playlist_id IS NOT NULL)
                 ORDER BY p.seen_at, p.playlist_id",
            )?;
            for row in stmt.query_map(params![account, channel], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?)))? {
                let (id, title, song) = row?;
                if lib.playlists.last().is_none_or(|p| p.id != id) {
                    lib.playlists.push(SeenPlaylist { id, title, songs: HashSet::new() });
                }
                if let (Some(p), Some(song)) = (lib.playlists.last_mut(), song) {
                    p.songs.insert(song);
                }
            }
            let mut stmt = tx.prepare("SELECT playlist_id, revision, ids_json FROM scoped_smart_frozen WHERE account = ?1 AND channel = ?2 AND day = ?3")?;
            for row in stmt.query_map(params![account, channel, day], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))? {
                let (id, revision, ids) = row?;
                lib.frozen.insert(id, Frozen { day: day.clone(), revision, ids: serde_json::from_str(&ids)? });
            }
        }
        let mut evaluator = smart_playlist::Evaluator::new(&lib, now);
        let mut made = Vec::new();
        for p in lib.smart.iter().filter(|p| p.output.refresh == Refresh::Daily) {
            if lib.frozen.get(&p.id).is_some_and(|f| smart_playlist::frozen_today(p, f, now)) { continue; }
            // Corrupt graphs are reported by consumers; never persist their results.
            let Ok(tracks) = evaluator.playlist(p) else { continue };
            let ids = tracks.into_iter().map(|t| t.video_id).collect::<Vec<_>>();
            let revision = smart_playlist::definition_revision(p);
            tx.execute(
                "INSERT OR REPLACE INTO scoped_smart_frozen (account, channel, day, playlist_id, revision, ids_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![account, channel, day, p.id, revision, serde_json::to_string(&ids)?],
            )?;
            made.push((p.id.clone(), Frozen { day: day.clone(), revision, ids }));
        }
        if !made.is_empty() && let Some(cutoff) = date.checked_sub_days(chrono::Days::new(7)) {
            tx.execute("DELETE FROM scoped_smart_frozen WHERE account = ?1 AND channel = ?2 AND day < ?3", params![account, channel, cutoff.format("%Y-%m-%d").to_string()])?;
        }
        tx.commit()?;
        lib.frozen.extend(made);
        Ok(lib)
    }

    /// Note where a song came from: the Spotify playlist imported, or the station captured from.
    pub fn record_origin(&self, video_id: &str, source: Source, name: &str) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "INSERT OR IGNORE INTO track_origins (video_id, source, name, at) VALUES (?1, ?2, ?3, ?4)",
            params![video_id, source.key(), name.trim(), now_unix()],
        )?;
        Ok(())
    }

    /// Pin a sign-in's private cache to the verified identity, across later sign-ins and
    /// cookie refreshes. Before verification only the unique sign-in namespace is visible.
    pub fn verify_smart_library_account(&self, sign_in: &(String, String), verified: &(String, String)) -> Result<()> {
        anyhow::ensure!(sign_in.1 == verified.1, "channel changed");
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let (old, channel) = Self::library_scope(&tx, Some(sign_in))?;
        let account = format!("account:{}", verified.0);
        if old == account { return Ok(()); }
        tx.execute("INSERT OR REPLACE INTO smart_library_accounts VALUES (?1, ?2, ?3)", params![sign_in.0, channel, account])?;
        // Before the first verification, already-opened playlists can be kept for the
        // verified account. Never transfer data from a different verified account.
        if old == sign_in.0 {
            tx.execute_batch("CREATE TEMP TABLE IF NOT EXISTS promote_playlists (playlist_id TEXT PRIMARY KEY); DELETE FROM promote_playlists;")?;
            tx.execute("INSERT INTO promote_playlists SELECT src.playlist_id FROM scoped_seen_playlists src
                LEFT JOIN scoped_seen_playlists dst ON dst.account = ?3 AND dst.channel = ?2 AND dst.playlist_id = src.playlist_id
                WHERE src.account = ?1 AND src.channel = ?2 AND (dst.seen_at IS NULL OR src.seen_at >= dst.seen_at)", params![old, channel, account])?;
            tx.execute("DELETE FROM scoped_seen_playlist_items WHERE account = ?1 AND channel = ?2 AND playlist_id IN (SELECT playlist_id FROM promote_playlists)", params![account, channel])?;
            tx.execute("UPDATE OR REPLACE scoped_seen_playlists SET account = ?3 WHERE account = ?1 AND channel = ?2 AND playlist_id IN (SELECT playlist_id FROM promote_playlists)", params![old, channel, account])?;
            tx.execute("UPDATE scoped_seen_playlist_items SET account = ?3 WHERE account = ?1 AND channel = ?2 AND playlist_id IN (SELECT playlist_id FROM promote_playlists)", params![old, channel, account])?;
            // Provisional daily results may have missed previously saved account membership.
            tx.execute("DELETE FROM scoped_smart_frozen WHERE account = ?1 AND channel = ?2", params![old, channel])?;
            tx.execute("DELETE FROM scoped_seen_playlist_items WHERE account = ?1 AND channel = ?2", params![old, channel])?;
            tx.execute("DELETE FROM scoped_seen_playlists WHERE account = ?1 AND channel = ?2", params![old, channel])?;
        }
        tx.commit()?;
        Ok(())
    }

    fn library_scope(conn: &Connection, scope: Option<&(String, String)>) -> Result<(String, String)> {
        let Some(scope) = scope else { return Ok((String::new(), String::new())); };
        let account = conn.query_row("SELECT account FROM smart_library_accounts WHERE sign_in = ?1 AND channel = ?2", params![scope.0, scope.1], |r| r.get(0)).optional()?;
        Ok((account.unwrap_or_else(|| scope.0.clone()), scope.1.clone()))
    }

    /// A YouTube Music playlist seen whole: its title and songs, replacing what was kept.
    pub fn set_seen_playlist(&self, scope: &(String, String), playlist_id: &str, title: &str, video_ids: &[String]) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let (account, channel) = Self::library_scope(&tx, Some(scope))?;
        tx.execute(
            "INSERT OR REPLACE INTO scoped_seen_playlists (account, channel, playlist_id, title, seen_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![account, channel, playlist_id, title, now_unix()],
        )?;
        tx.execute("DELETE FROM scoped_seen_playlist_items WHERE account = ?1 AND channel = ?2 AND playlist_id = ?3", params![account, channel, playlist_id])?;
        for (i, id) in video_ids.iter().enumerate() {
            tx.execute("INSERT INTO scoped_seen_playlist_items (account, channel, playlist_id, position, video_id) VALUES (?1, ?2, ?3, ?4, ?5)", params![account, channel, playlist_id, i as i64, id])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Gives a song kept without its artist's id the one `input` has, while the song's credit
    /// is the one that id was for; any other song, or one with an id, stays as it is.
    fn fill_artist_id(conn: &Connection, input: &TrackInput) -> Result<()> {
        if let Some(id) = input.artist_id.as_deref().filter(|_| !input.artist.trim().is_empty()) {
            conn.execute("UPDATE tracks SET artist_id = ?2 WHERE video_id = ?1 AND artist_id IS NULL AND artist = ?3", params![input.video_id, id, input.artist])?;
        }
        Ok(())
    }

    /// A sure capture's song, indexed as from its station.
    fn index_capture(conn: &Connection, c: &RadioCapture, backfill: bool) -> Result<()> {
        let Some(input) = c.track_json.as_deref().filter(|_| c.sure).and_then(capture_input) else { return Ok(()) };
        // A replayed capture is older than the current library metadata, even
        // when the origin index does not know about its station yet.
        if !backfill || !conn.prepare("SELECT 1 FROM tracks WHERE video_id = ?1")?.exists([&input.video_id])? {
            Self::write_track(conn, &input, None)?;
        } else {
            Self::fill_artist_id(conn, &input)?;
        }
        conn.execute("INSERT OR IGNORE INTO track_origins (video_id, source, name, at) VALUES (?1, 'radio', ?2, ?3)", params![input.video_id, c.station.trim(), c.heard_at_ms / 1000])?;
        Ok(())
    }

    pub fn rotating_mirrors_enabled(&self, scope: &(String, String)) -> Result<HashSet<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT smart_id FROM rotating_smart_mirror_opt_ins WHERE account = ?1 AND channel = ?2")?;
        Ok(stmt.query_map(params![scope.0, scope.1], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn rotating_mirror_enabled(&self, scope: &(String, String), id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.prepare("SELECT 1 FROM rotating_smart_mirror_opt_ins WHERE account = ?1 AND channel = ?2 AND smart_id = ?3")?.exists(params![scope.0, scope.1, id])?)
    }

    pub fn set_rotating_mirror(&self, scope: &(String, String), id: &str, enabled: bool) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let sql = if enabled { "INSERT OR IGNORE INTO rotating_smart_mirror_opt_ins VALUES (?1, ?2, ?3)" }
            else { "DELETE FROM rotating_smart_mirror_opt_ins WHERE account = ?1 AND channel = ?2 AND smart_id = ?3" };
        conn.execute(sql, params![scope.0, scope.1, id])?;
        Ok(())
    }

    /// Only create receipts can back a binding. Legacy marker-based bindings are
    /// still hidden, but never returned here as targets of automated writes.
    pub fn smart_mirrors(&self, scope: &(String, String)) -> Result<Vec<SmartMirror>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT smart_id, m.playlist_id FROM local_smart_mirrors AS m JOIN local_smart_mirror_ids AS r USING(account, channel, playlist_id)
            WHERE m.account = ?1 AND m.channel = ?2 AND r.created")?;
        let rows = stmt.query_map(params![scope.0, scope.1], |r| Ok(SmartMirror {
            smart_id: r.get(0)?, playlist_id: r.get(1)?,
        }))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn record_mirror_nonce(&self, scope: &(String, String), smart: &str, marker: &str) -> Result<()> {
        self.conn.lock().unwrap().execute("INSERT INTO local_smart_mirror_nonces (account, channel, smart_id, marker)
            VALUES (?1, ?2, ?3, ?4)", params![scope.0, scope.1, smart, marker])?;
        Ok(())
    }

    pub fn mirror_nonces(&self, scope: &(String, String)) -> Result<HashSet<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT marker FROM local_smart_mirror_nonces WHERE account = ?1 AND channel = ?2")?;
        Ok(stmt.query_map(params![scope.0, scope.1], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn forget_smart_mirror(&self, scope: &(String, String), smart_id: &str) -> Result<()> {
        self.conn.lock().unwrap().execute("DELETE FROM local_smart_mirrors WHERE account = ?1 AND channel = ?2 AND smart_id = ?3", params![scope.0, scope.1, smart_id])?;
        Ok(())
    }

    /// Call only on a successful create response. Commit the receipt and binding together.
    pub fn record_mirror_create(&self, scope: &(String, String), smart: &str, id: &str) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        tx.execute("INSERT INTO local_smart_mirror_ids (account, channel, playlist_id, created)
            VALUES (?1, ?2, ?3, 1) ON CONFLICT(account, channel, playlist_id) DO UPDATE SET created = 1", params![scope.0, scope.1, id])?;
        tx.execute("INSERT INTO local_smart_mirrors (account, channel, smart_id, marker, playlist_id)
            VALUES (?1, ?2, ?3, '', ?4) ON CONFLICT(account, channel, smart_id) DO UPDATE SET playlist_id = excluded.playlist_id",
            params![scope.0, scope.1, smart, id])?;
        tx.commit()?;
        Ok(())
    }

    pub fn is_known_mirror(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.prepare("SELECT 1 FROM local_smart_mirror_ids WHERE playlist_id = ?1
            UNION ALL SELECT 1 FROM local_smart_mirrors WHERE playlist_id = ?1")?.exists([id])?)
    }

    pub fn known_mirror_ids(&self) -> Result<HashSet<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT playlist_id FROM local_smart_mirror_ids
            UNION SELECT playlist_id FROM local_smart_mirrors WHERE playlist_id IS NOT NULL")?;
        Ok(stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn record_mirror_copy(&self, scope: &(String, String), id: &str, marker: &str, owned: bool) -> Result<()> {
        self.conn.lock().unwrap().execute("INSERT INTO local_smart_mirror_ids (account, channel, playlist_id, duplicate_of, marker)
            SELECT account, channel, ?3, CASE WHEN ?5 THEN smart_id END, marker
            FROM local_smart_mirror_nonces WHERE account = ?1 AND channel = ?2 AND marker = ?4
            ON CONFLICT(account, channel, playlist_id) DO UPDATE SET duplicate_of = excluded.duplicate_of, marker = excluded.marker",
            params![scope.0, scope.1, id, marker, owned])?;
        Ok(())
    }

    /// Receipt-backed bindings aren't candidates, even if a scan saw their marker.
    pub fn mirror_duplicates(&self, scope: &(String, String)) -> Result<Vec<(String, String, String)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT n.smart_id, d.playlist_id, d.marker FROM local_smart_mirror_ids AS d
            JOIN local_smart_mirror_nonces AS n USING(account, channel, marker)
            WHERE d.account = ?1 AND d.channel = ?2 AND d.duplicate_of IS NOT NULL AND NOT (d.created AND EXISTS (
                SELECT 1 FROM local_smart_mirrors AS m WHERE m.account = d.account AND m.channel = d.channel AND m.playlist_id = d.playlist_id
            )) ORDER BY d.playlist_id")?;
        Ok(stmt.query_map(params![scope.0, scope.1], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn clear_mirror_duplicate(&self, scope: &(String, String), id: &str) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        // Remove a legacy binding too, or it would keep the disproven ID blocked
        // and reinsert it into the ledger on the next startup.
        tx.execute("DELETE FROM local_smart_mirrors WHERE account = ?1 AND channel = ?2 AND playlist_id = ?3
            AND NOT EXISTS (SELECT 1 FROM local_smart_mirror_ids
                WHERE account = ?1 AND channel = ?2 AND playlist_id = ?3 AND created)", params![scope.0, scope.1, id])?;
        tx.execute("DELETE FROM local_smart_mirror_ids
            WHERE account = ?1 AND channel = ?2 AND playlist_id = ?3 AND NOT created", params![scope.0, scope.1, id])?;
        tx.execute("UPDATE local_smart_mirror_ids SET duplicate_of = NULL, marker = NULL
            WHERE account = ?1 AND channel = ?2 AND playlist_id = ?3", params![scope.0, scope.1, id])?;
        tx.commit()?;
        Ok(())
    }

    // ---- Smart Playlist series ----

    pub fn list_smart_series(&self) -> Result<Vec<SmartSeries>> {
        Self::read_smart_series(&self.conn.lock().unwrap())
    }

    fn read_smart_series(conn: &Connection) -> Result<Vec<SmartSeries>> {
        let mut stmt = conn.prepare("SELECT def_json FROM smart_series ORDER BY updated_at ASC")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?.collect::<std::result::Result<Vec<_>, _>>()?;
        rows.iter().map(|j| serde_json::from_str(j).map_err(Into::into)).collect()
    }

    pub fn upsert_smart_series(&self, s: &SmartSeries) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        Self::write_smart_series(&tx, s)?;
        Self::validate_smart_graph(&tx)?;
        tx.commit()?;
        Ok(())
    }

    fn write_smart_series(conn: &Connection, s: &SmartSeries) -> Result<()> {
        conn.execute("INSERT OR REPLACE INTO smart_series (id, def_json, updated_at) VALUES (?1, ?2, ?3)", params![s.id, serde_json::to_string(s)?, s.updated_at])?;
        Ok(())
    }

    fn validate_smart_graph(conn: &Connection) -> Result<()> {
        smart_playlist::validate_graph(&Self::read_smart_playlists(conn)?, &Self::read_smart_series(conn)?)
    }

    /// Validate before changing anything; apply the new definition and its windows together.
    pub fn save_smart_series(&self, s: &SmartSeries, now: i64, replaces: Option<&str>) -> Result<String> {
        let tracks = self.all_tracks()?;
        let existing = self.list_smart_playlists()?;
        let up = series::update(s, &existing, &tracks, now, true)?;
        let current = series::local_date(now).and_then(|day| s.window_at(day)).context("series has no current window")?;
        let first = s.member_id(&current);
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        Self::write_smart_series(&tx, s)?;
        for p in up.add.iter().chain(&up.replace) {
            Self::write_smart_playlist(&tx, p)?;
        }
        for id in up.remove.iter().map(String::as_str).chain(replaces) {
            tx.execute("DELETE FROM smart_playlists WHERE id = ?1", params![id])?;
        }
        Self::validate_smart_graph(&tx)?;
        tx.commit()?;
        Ok(first)
    }

    /// The series and its playlists.
    pub fn delete_smart_series(&self, id: &str) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        Self::remove_smart_series(&tx, id)?;
        tx.commit()?;
        Ok(())
    }

    fn remove_smart_series(conn: &Connection, id: &str) -> Result<()> {
        conn.execute("DELETE FROM scoped_smart_frozen WHERE substr(playlist_id, 1, length(?1) + 1) = ?1 || '@'", [id])?;
        conn.execute("DELETE FROM smart_playlists WHERE substr(id, 1, length(?1) + 1) = ?1 || '@'", [id])?;
        conn.execute("DELETE FROM smart_series WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Give every series the playlists it should have by `now`: windows that have started
    /// since are added. `edited`: that series changed, so its playlists are made again
    /// (keeping their copies) and windows it no longer has go. Returns the ids of the
    /// playlists added or changed, and of those removed.
    pub fn update_series(&self, now: i64, edited: Option<&str>) -> Result<(Vec<String>, Vec<SmartPlaylist>)> {
        let all = self.list_series_inputs()?;
        let (series_list, existing, tracks) = all;
        let mut changed = Vec::new();
        let mut removed = Vec::new();
        let mut invalid = None;
        for s in &series_list {
            let up = match series::update(s, &existing, &tracks, now, edited == Some(s.id.as_str())) {
                Ok(up) => up,
                Err(e) if edited != Some(s.id.as_str()) => {
                    invalid = Some(anyhow::anyhow!("series {}: {e}", s.id));
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            if !up.add.is_empty() || !up.replace.is_empty() || !up.remove.is_empty() {
                let mut conn = self.conn.lock().unwrap();
                let tx = conn.transaction()?;
                for p in up.add.iter().chain(&up.replace) {
                    Self::write_smart_playlist(&tx, p)?;
                    changed.push(p.id.clone());
                }
                for id in &up.remove {
                    if let Some(p) = existing.iter().find(|p| &p.id == id) {
                        removed.push(p.clone());
                    }
                    tx.execute("DELETE FROM smart_playlists WHERE id = ?1", [id])?;
                    tx.execute("DELETE FROM scoped_smart_frozen WHERE playlist_id = ?1", [id])?;
                }
                Self::validate_smart_graph(&tx)?;
                tx.commit()?;
            }
        }
        if let Some(e) = invalid {
            return Err(e);
        }
        Ok((changed, removed))
    }

    fn list_series_inputs(&self) -> Result<(Vec<SmartSeries>, Vec<SmartPlaylist>, Vec<TrackRecord>)> {
        Ok((self.list_smart_series()?, self.list_smart_playlists()?, self.all_tracks()?))
    }

    // ---- Album ratings ----

    /// Rate an album 1-5 stars, or clear its rating (`stars` 0).
    pub fn set_album_rating(&self, browse_id: &str, title: &str, artist: &str, stars: u8) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        if stars == 0 {
            conn.execute("DELETE FROM album_ratings WHERE browse_id = ?1", params![browse_id])?;
        } else {
            conn.execute(
                "INSERT OR REPLACE INTO album_ratings (browse_id, title, artist, stars, rated_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![browse_id, title, artist, stars.min(5), now_unix()],
            )?;
        }
        Ok(())
    }

    pub fn album_ratings(&self) -> Result<Vec<AlbumRating>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT browse_id, title, artist, stars, rated_at FROM album_ratings ORDER BY rated_at DESC")?;
        let rows = stmt
            .query_map([], |r| Ok(AlbumRating { browse_id: r.get(0)?, title: r.get(1)?, artist: r.get(2)?, stars: r.get::<_, i64>(3)?.clamp(0, 5) as u8, rated_at: r.get(4)? }))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    // ---- Playlist settings ----

    /// Whether adding songs to the playlist likes them too (on unless turned off).
    pub fn like_on_add(&self, playlist_id: &str) -> bool {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT like_on_add FROM playlist_settings WHERE playlist_id = ?1", params![playlist_id], |r| r.get::<_, i32>(0))
            .optional()
            .ok()
            .flatten()
            .is_none_or(|v| v != 0)
    }

    /// The playlists adding to which doesn't like the songs.
    pub fn like_on_add_off(&self) -> Result<std::collections::HashSet<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT playlist_id FROM playlist_settings WHERE like_on_add = 0")?;
        let ids = stmt.query_map([], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
        Ok(ids)
    }

    pub fn set_like_on_add(&self, playlist_id: &str, on: bool) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO playlist_settings (playlist_id, like_on_add) VALUES (?1, ?2)
             ON CONFLICT(playlist_id) DO UPDATE SET like_on_add = excluded.like_on_add",
            params![playlist_id, on as i32],
        )?;
        Ok(())
    }

    // ---- Playlist Folders ----

    pub fn list_folders(&self) -> Result<Vec<PlaylistFolder>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, name, parent_id, position, source_uri, collapsed
             FROM playlist_folders ORDER BY position ASC, name ASC",
        )?;
        let mut folders: Vec<PlaylistFolder> = stmt
            .query_map([], |r| {
                Ok(PlaylistFolder {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    parent_id: r.get(2)?,
                    position: r.get(3)?,
                    source_uri: r.get(4)?,
                    collapsed: r.get::<_, i32>(5)? != 0,
                    playlist_ids: Vec::new(),
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let mut item_stmt = conn.prepare(
            "SELECT playlist_id FROM playlist_folder_items WHERE folder_id = ?1 ORDER BY position ASC",
        )?;
        for f in &mut folders {
            let ids: Vec<String> = item_stmt
                .query_map(params![&f.id], |r| r.get(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            f.playlist_ids = ids;
        }
        Ok(folders)
    }

    pub fn upsert_folder(&self, id: &str, name: &str, parent_id: Option<&str>, source_uri: Option<&str>) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let next_pos: i32 = conn
            .query_row("SELECT COALESCE(MAX(position) + 1, 0) FROM playlist_folders", [], |r| r.get(0))
            .unwrap_or(0);
        conn.execute(
            "INSERT INTO playlist_folders (id, name, parent_id, position, source_uri, collapsed)
             VALUES (?1, ?2, ?3, ?4, ?5, 0)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                parent_id = COALESCE(excluded.parent_id, playlist_folders.parent_id),
                source_uri = COALESCE(excluded.source_uri, playlist_folders.source_uri)",
            params![id, name, parent_id, next_pos, source_uri],
        )?;
        Ok(())
    }

    pub fn toggle_folder_collapsed(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE playlist_folders SET collapsed = CASE WHEN collapsed = 0 THEN 1 ELSE 0 END WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    pub fn delete_folder(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM playlist_folders WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn assign_playlist_to_folder(&self, folder_id: &str, playlist_id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let next_pos: i32 = conn
            .query_row(
                "SELECT COALESCE(MAX(position) + 1, 0) FROM playlist_folder_items WHERE folder_id = ?1",
                params![folder_id],
                |r| r.get(0),
            )
            .unwrap_or(0);
        conn.execute(
            "DELETE FROM playlist_folder_items WHERE playlist_id = ?1",
            params![playlist_id],
        )?;
        conn.execute(
            "INSERT INTO playlist_folder_items (folder_id, playlist_id, position) VALUES (?1, ?2, ?3)",
            params![folder_id, playlist_id, next_pos],
        )?;
        Ok(())
    }

    pub fn remove_playlist_from_folders(&self, playlist_id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM playlist_folder_items WHERE playlist_id = ?1",
            params![playlist_id],
        )?;
        Ok(())
    }

    // ---- Pending Uploads ----

    pub fn add_pending_upload(&self, job: &PendingUpload) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO pending_uploads (
                id, title, artist, album, dest_playlist_id, like_after, liked_at, created_at, status, sign_in, channel
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                job.id,
                job.title,
                job.artist,
                job.album,
                job.dest_playlist_id,
                job.like_after as i32,
                job.liked_at,
                job.created_at,
                job.status,
                job.owner.as_ref().map(|o| &o.0),
                job.owner.as_ref().map(|o| &o.1),
            ],
        )?;
        Ok(())
    }

    pub fn list_pending_uploads(&self) -> Result<Vec<PendingUpload>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, title, artist, album, dest_playlist_id, like_after, liked_at, created_at, status, sign_in, channel
             FROM pending_uploads WHERE status = 'processing' ORDER BY created_at ASC",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(PendingUpload {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    artist: r.get(2)?,
                    album: r.get(3)?,
                    dest_playlist_id: r.get(4)?,
                    like_after: r.get::<_, i32>(5)? != 0,
                    liked_at: r.get(6)?,
                    created_at: r.get(7)?,
                    status: r.get(8)?,
                    owner: match (r.get::<_, Option<String>>(9)?, r.get::<_, Option<String>>(10)?) {
                        (Some(sign_in), Some(channel)) => Some((sign_in, channel)),
                        _ => None,
                    },
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn update_pending_upload_status(&self, id: &str, status: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("UPDATE pending_uploads SET status = ?2 WHERE id = ?1", params![id, status])?;
        Ok(())
    }

    pub fn remove_pending_upload(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM pending_uploads WHERE id = ?1", params![id])?;
        Ok(())
    }

    // ---- Radio ----

    pub fn add_radio_capture(&self, c: &RadioCapture) -> Result<()> {
        self.add_radio_capture_if(c, || Some(())).map(drop)
    }

    /// Saves `c` if `wanted` still wants it once it's written: the write, and any wait for
    /// another writer, come before `wanted` is asked, and only the commit after. So whatever
    /// `wanted` locks is held for no I/O but the commit, and what it guards sees the capture
    /// wholly saved or not at all. Its guard comes back, still held, when it's saved.
    pub fn add_radio_capture_if<G>(&self, c: &RadioCapture, wanted: impl FnOnce() -> Option<G>) -> Result<Option<G>> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT OR REPLACE INTO radio_captures (id, station, heard_at_ms, title, artist, track_json, sure) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![c.id, c.station, c.heard_at_ms, c.title, c.artist, c.track_json, c.sure as i32],
        )?;
        Self::index_capture(&tx, c, false)?;
        // Not wanted: dropped, it's rolled back.
        let Some(guard) = wanted() else { return Ok(None) };
        tx.commit()?;
        Ok(Some(guard))
    }

    /// The newest first.
    pub fn radio_captures(&self, limit: usize) -> Result<Vec<RadioCapture>> {
        Self::read_radio_captures(&self.conn.lock().unwrap(), i64::try_from(limit).unwrap_or(i64::MAX))
    }

    fn read_radio_captures(conn: &Connection, limit: i64) -> Result<Vec<RadioCapture>> {
        let mut stmt = conn.prepare(
            "SELECT id, station, heard_at_ms, title, artist, track_json, sure FROM radio_captures ORDER BY heard_at_ms DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map([limit], Self::radio_capture_row)?.collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// The capture of this song (title and artist, in any case, "Élan" as "élan") on
    /// `station` in the same airing: heard within `within_ms` of `at_ms`, the nearest if
    /// more. However many captures came since.
    pub fn radio_capture_near(&self, station: &str, title: &str, artist: &str, at_ms: i64, within_ms: i64) -> Result<Option<RadioCapture>> {
        let conn = self.conn.lock().unwrap();
        // SQLite's NOCASE folds only ASCII: the station's captures in the airing, nearest
        // first, are compared here instead (a few dozen at most).
        let mut stmt = conn.prepare(
            "SELECT id, station, heard_at_ms, title, artist, track_json, sure FROM radio_captures
             WHERE station = ?1 AND heard_at_ms > ?2 - ?3 AND heard_at_ms < ?2 + ?3
             ORDER BY ABS(heard_at_ms - ?2)",
        )?;
        let (title, artist) = (fold_case(title), fold_case(artist));
        for c in stmt.query_map(params![station, at_ms, within_ms], Self::radio_capture_row)? {
            let c = c?;
            if fold_case(&c.title) == title && fold_case(&c.artist) == artist {
                return Ok(Some(c));
            }
        }
        Ok(None)
    }

    fn radio_capture_row(r: &rusqlite::Row) -> rusqlite::Result<RadioCapture> {
        Ok(RadioCapture {
            id: r.get(0)?,
            station: r.get(1)?,
            heard_at_ms: r.get(2)?,
            title: r.get(3)?,
            artist: r.get(4)?,
            track_json: r.get(5)?,
            sure: r.get::<_, i32>(6)? != 0,
        })
    }

    pub fn remove_radio_capture(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM radio_captures WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Saved again, a station keeps its logo, and any look for it still in hand.
    pub fn add_radio_station(&self, url: &str, name: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO radio_stations (url, name, added_at, generation) VALUES (?1, ?2, ?3, random())
             ON CONFLICT(url) DO UPDATE SET name = excluded.name, added_at = excluded.added_at",
            params![url, name, now_unix()],
        )?;
        Ok(())
    }

    pub fn radio_stations(&self) -> Result<Vec<RadioStation>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT url, name, added_at, logo FROM radio_stations ORDER BY added_at ASC")?;
        let rows = stmt
            .query_map([], |r| Ok(RadioStation { url: r.get(0)?, name: r.get(1)?, added_at: r.get(2)?, logo: r.get(3)? }))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// The user's stations whose logo is yet to be looked for.
    pub fn radio_logos_wanted(&self) -> Result<Vec<RadioLogoWanted>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT url, name, generation FROM radio_stations WHERE logo IS NULL ORDER BY added_at ASC")?;
        let rows = stmt
            .query_map([], |r| Ok(RadioLogoWanted { url: r.get(0)?, name: r.get(1)?, generation: r.get(2)? }))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// What looking for a station's logo found: its address, or empty for none. Kept only
    /// if it's still the station looked for (`wanted.generation`) and still without one;
    /// whether it was.
    pub fn set_radio_station_logo(&self, wanted: &RadioLogoWanted, logo: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let n = conn.execute(
            "UPDATE radio_stations SET logo = ?3 WHERE url = ?1 AND generation = ?2 AND logo IS NULL",
            params![wanted.url, wanted.generation, logo],
        )?;
        Ok(n != 0)
    }

    pub fn remove_radio_station(&self, url: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM radio_stations WHERE url = ?1", params![url])?;
        Ok(())
    }

    /// Every show followed, and those unfollowed (`following` false), one per series.
    pub fn radio_follows(&self) -> Result<Vec<crate::radio::follow::Follow>> {
        Self::read_radio_follows(&self.conn.lock().unwrap())
    }

    /// One per show (`follow::canonical`), but none for a show known by any ID
    /// (`Follow::ids`) of a row this version can't read: that row (a later version's,
    /// perhaps a later change) has the say over it here, until it's followed or unfollowed
    /// here.
    fn read_radio_follows(conn: &Connection) -> Result<Vec<crate::radio::follow::Follow>> {
        let (read, unread) = Self::radio_follow_rows(conn)?;
        let all = crate::radio::follow::canonical(read.into_iter().map(|(_, f)| f));
        Ok(all.into_iter().filter(|f| !f.ids().iter().any(|id| unread.contains(id))).collect())
    }

    /// Each row kept that this version can read, by its ID, and the IDs of those it can't
    /// (a later version wrote them differently), skipped rather than failing the rest.
    #[allow(clippy::type_complexity)]
    fn radio_follow_rows(conn: &Connection) -> Result<(Vec<(String, crate::radio::follow::Follow)>, Vec<String>)> {
        let mut stmt = conn.prepare("SELECT id, follow_json FROM radio_follows ORDER BY updated_at_ms ASC, id ASC")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect::<std::result::Result<Vec<_>, _>>()?;
        let (mut read, mut unread) = (Vec::new(), Vec::new());
        for (id, json) in rows {
            match serde_json::from_str(&json) {
                Ok(f) => read.push((id, f)),
                Err(_) => unread.push(id),
            }
        }
        Ok((read, unread))
    }

    /// Keeps `follow` (a follow or an unfollow) as one with whatever's kept for its show
    /// (`follow::canonical`), all at once or not at all. Whether its change is the one kept:
    /// not if a later one was already.
    pub fn set_radio_follow(&self, follow: &crate::radio::follow::Follow) -> Result<bool> {
        let follow = follow.clone().canonical();
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let kept = Self::keep_radio_follows(&tx, std::slice::from_ref(&follow), Some(&follow))?;
        tx.commit()?;
        let one = kept.iter().find(|k| k.same_series(&follow));
        Ok(one.is_some_and(|k| (k.updated_at_ms, k.following) == (follow.updated_at_ms, follow.following)))
    }

    /// Keeps `incoming` with what's kept, made again as a whole (`follow::canonical`): one
    /// per show, the same whatever order they came in. Within `conn`'s transaction, so a
    /// failure leaves what was kept as it was. What's kept now, of what was made again.
    ///
    /// With a row this version can't read (a later version's, perhaps a later change), a
    /// sync or the migration (`local` none) writes nothing at all: an older follow can't come
    /// back past it, under any ID. A follow or unfollow made here (`local`) still has the say
    /// over its show: it takes over every such row of an ID its show is known by; the rows of
    /// other shows known by one stay as they were, as does the row itself.
    fn keep_radio_follows(
        conn: &Connection,
        incoming: &[crate::radio::follow::Follow],
        local: Option<&crate::radio::follow::Follow>,
    ) -> Result<Vec<crate::radio::follow::Follow>> {
        debug_assert!(!conn.is_autocommit(), "follows are rewritten within a transaction");
        let (rows, unread) = Self::radio_follow_rows(conn)?;
        if local.is_none() && !unread.is_empty() {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| eprintln!("radio follows: {} kept by a later version, so follows aren't synced or migrated here", unread.len()));
            return Ok(Vec::new());
        }
        let all = crate::radio::follow::canonical(rows.iter().map(|(_, f)| f.clone()).chain(incoming.iter().cloned()));
        let theirs = |f: &crate::radio::follow::Follow| f.ids().iter().any(|id| unread.contains(id));
        let (held, all): (Vec<_>, Vec<_>) = all.into_iter().partition(|f| theirs(f) && !local.is_some_and(|l| f.same_series(l)));
        for (id, f) in &rows {
            if !held.iter().any(|h| h.same_series(f)) {
                conn.execute("DELETE FROM radio_follows WHERE id = ?1", params![id])?;
            }
        }
        for f in &all {
            for id in f.ids().iter().filter(|id| unread.contains(id)) {
                conn.execute("DELETE FROM radio_follows WHERE id = ?1", params![id])?;
            }
            conn.execute(
                "INSERT OR REPLACE INTO radio_follows (id, follow_json, updated_at_ms) VALUES (?1, ?2, ?3)",
                params![f.id, serde_json::to_string(f)?, f.updated_at_ms],
            )?;
        }
        Ok(all)
    }

    pub fn set_liked_at(&self, video_id: &str, liked_at: i64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE tracks SET liked_at = CASE WHEN liked_at IS NOT NULL THEN MIN(liked_at, ?2) ELSE ?2 END WHERE video_id = ?1",
            params![video_id, liked_at],
        )?;
        Ok(())
    }

    // ---- Google Takeout Importers ----

    /// Import Google Takeout Liked videos.csv (columns: Video ID,Playlist Video Creation Timestamp).
    /// Backfills exact liked_at timestamps for existing or new tracks.
    pub fn import_takeout_liked_csv(&self, path: &Path) -> Result<TakeoutImportStats> {
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let mut stats = TakeoutImportStats::default();
        let now = now_unix();
        let conn = self.conn.lock().unwrap();
        for (i, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || (i == 0 && line.to_lowercase().contains("video id")) {
                continue;
            }
            let mut parts = line.splitn(2, ',');
            let Some(vid) = parts.next().map(str::trim).filter(|s| !s.is_empty()) else {
                stats.skipped += 1;
                continue;
            };
            let Some(ts_str) = parts.next().map(str::trim) else {
                stats.skipped += 1;
                continue;
            };
            let Some(ts) = parse_iso_timestamp(ts_str) else {
                stats.skipped += 1;
                continue;
            };
            conn.execute(
                "INSERT INTO tracks (video_id, title, artist, is_upload, liked_at, first_seen_at, source)
                 VALUES (?1, '', '', 0, ?2, ?3, 'takeout')
                 ON CONFLICT(video_id) DO UPDATE SET
                    liked_at = CASE
                        WHEN tracks.liked_at IS NOT NULL THEN MIN(tracks.liked_at, excluded.liked_at)
                        ELSE excluded.liked_at
                    END",
                params![vid, ts, now],
            )?;
            stats.likes_imported += 1;
        }
        Ok(stats)
    }

    /// Import Google Takeout watch-history.json (YouTube / YouTube Music play events).
    /// Extracts video IDs, titles, artists, play counts, and most recent play timestamps.
    pub fn import_takeout_watch_history_json(&self, path: &Path) -> Result<TakeoutImportStats> {
        let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        let entries: Vec<serde_json::Value> = serde_json::from_slice(&bytes).context("parsing watch-history.json")?;
        let mut stats = TakeoutImportStats::default();
        let now = now_unix();
        let mut counts: std::collections::HashMap<String, (String, String, u32, i64, i64)> = std::collections::HashMap::new();
        let mut events = Vec::new();
        let mut occurrences = std::collections::HashMap::new();

        for entry in &entries {
            let header = entry["header"].as_str().unwrap_or("");
            let is_ytm = header.eq_ignore_ascii_case("YouTube Music");
            let Some(url) = entry["titleUrl"].as_str() else {
                stats.skipped += 1;
                continue;
            };
            let Some(vid) = extract_video_id(url) else {
                stats.skipped += 1;
                continue;
            };
            if !is_ytm && !url.contains("music.youtube.com") {
                stats.skipped += 1;
                continue;
            }
            let time = entry["time"].as_str().unwrap_or("");
            let time = takeout_time(time);
            let recorded_at = match time { TakeoutTime::Instant((seconds, _)) => Some(seconds), TakeoutTime::Raw(_) => None };
            let ts = recorded_at.unwrap_or(now);
            let title = entry["title"]
                .as_str()
                .unwrap_or("")
                .strip_prefix("Watched ")
                .unwrap_or(entry["title"].as_str().unwrap_or(""))
                .trim()
                .to_owned();
            let artist = entry["subtitles"]
                .as_array()
                .and_then(|a| a.first())
                .and_then(|s| s["name"].as_str())
                .map(|s| s.strip_suffix(" - Topic").unwrap_or(s).trim().to_owned())
                .unwrap_or_default();

            let occurrence = occurrences.entry((vid.clone(), time)).or_insert(0u32);
            let key = serde_json::to_string(&(&vid, time, *occurrence))?;
            *occurrence += 1;
            events.push((vid.clone(), ts, recorded_at, key));
            counts
                .entry(vid)
                .and_modify(|e| {
                    e.2 += 1;
                    e.3 = e.3.max(ts);
                    e.4 = e.4.min(ts);
                })
                .or_insert((title, artist, 1, ts, ts));
            stats.plays_imported += 1;
        }

        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        for (vid, (title, artist, count, last_ts, first_ts)) in counts {
            tx.execute(
                "INSERT INTO tracks (
                    video_id, title, artist, is_upload, first_seen_at, play_count, last_played_at, source, first_played_at
                 ) VALUES (?1, ?2, ?3, 0, ?4, ?5, ?6, 'takeout', ?7)
                 ON CONFLICT(video_id) DO UPDATE SET
                    title = CASE WHEN tracks.title = '' THEN excluded.title ELSE tracks.title END,
                    artist = CASE WHEN tracks.artist = '' THEN excluded.artist ELSE tracks.artist END,
                    play_count = MAX(tracks.play_count, excluded.play_count),
                    last_played_at = MAX(COALESCE(tracks.last_played_at, 0), excluded.last_played_at),
                    first_played_at = MIN(COALESCE(tracks.first_played_at, excluded.first_played_at), excluded.first_played_at)",
                params![vid, title, artist, now, count as i64, last_ts, first_ts],
            )?;
        }
        for (vid, ts, recorded_at, key) in events {
            // Attach the key to one known play if possible. Each occurrence (even
            // within the same second) claims a different row; repeated imports
            // with an existing key cannot consume another unkeyed row.
            tx.execute("UPDATE OR IGNORE play_events SET import_key = ?3 WHERE id = (
                SELECT id FROM play_events WHERE video_id = ?1 AND at = ?2 AND import_key IS NULL ORDER BY id LIMIT 1
            )", params![vid, recorded_at, key])?;
            tx.execute("INSERT OR IGNORE INTO play_events (video_id, at, import_key) VALUES (?1, ?2, ?3)", params![vid, ts, key])?;
        }
        tx.commit()?;
        Ok(stats)
    }
    /// Recent global play history (newest first), combining local and synced cross-device plays.
    pub fn recent_play_history(&self, limit: usize) -> Result<Vec<PlayEventSync>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT pe.video_id, COALESCE(t.title, ''), COALESCE(t.artist, ''), t.album,
                    t.duration_secs, t.art_url, COALESCE(t.is_upload, 0), pe.at
             FROM play_events pe
             LEFT JOIN tracks t ON t.video_id = pe.video_id
             WHERE COALESCE(t.title, '') != ''
             ORDER BY pe.at DESC, pe.id DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |r| {
            Ok(PlayEventSync {
                video_id: r.get(0)?,
                title: r.get(1)?,
                artist: r.get(2)?,
                album: r.get(3)?,
                duration_secs: r.get::<_, Option<i64>>(4)?.map(|v| v.max(0) as u32),
                art_url: r.get(5)?,
                is_upload: r.get::<_, i64>(6)? != 0,
                at: r.get(7)?,
            })
        })?;
        Ok(rows.filter_map(Result::ok).collect())
    }

    /// Export a JSON-serializable cross-device sync snapshot (Mac <-> iOS via iCloud Drive).
    pub fn export_sync_snapshot(&self) -> Result<SyncSnapshot> {
        Ok(SyncSnapshot {
            version: 1,
            exported_at: now_unix(),
            tracks: self.all_tracks()?,
            smart_playlists: self.list_smart_playlists()?,
            folders: self.list_folders()?,
            smart_series: self.list_smart_series()?,
            album_ratings: self.album_ratings()?,
            radio_captures: self.radio_captures(i64::MAX as usize)?,
            radio_stations: self.radio_stations()?,
            radio_follows: self.radio_follows()?,
            saved_albums: self.saved_albums()?,
            album_lists: self.album_lists()?,
            album_list_deletions: self.album_list_deletions()?,
            listen_later: self.list_listen_later()?,
            display_overrides: self.list_display_overrides()?,
            saved_labels: self.list_saved_labels()?,
            library_layout: Some(self.get_library_layout()?),
            play_events: self.recent_play_history(10_000)?,
        })
    }

    /// Compact sync snapshot for live Mac <-> iOS Handoff exchange (Listen Later, followed
    /// labels, display overrides, folders, pins, custom order, dividers, recent plays & loves).
    pub fn export_light_sync_snapshot(&self) -> Result<SyncSnapshot> {
        let layout = self.get_library_layout()?;
        let loved_tracks: Vec<TrackRecord> = self
            .all_tracks()?
            .into_iter()
            .filter(|t| t.loved_at.is_some())
            .collect();
        Ok(SyncSnapshot {
            version: 1,
            exported_at: now_unix(),
            tracks: loved_tracks,
            folders: self.list_folders()?,
            listen_later: self.list_listen_later()?,
            saved_labels: self.list_saved_labels()?,
            display_overrides: self.list_display_overrides()?,
            library_layout: (layout.updated_at > 0
                || !layout.pinned_ids.is_empty()
                || !layout.order.is_empty()
                || !layout.dividers.is_empty()
                || !layout.dj_playlists.is_empty())
            .then_some(layout),
            play_events: self.recent_play_history(100)?,
            ..Default::default()
        })
    }

    /// Merge a sync snapshot from another device (preserving earliest liked_at, max play/skip counts,
    /// newest Smart Playlist revisions, and union of folder memberships).
    pub fn merge_sync_snapshot(&self, snap: &SyncSnapshot) -> Result<usize> {
        let mut merged = 0usize;
        {
            let mut conn = self.conn.lock().unwrap();
            let tx = conn.transaction()?;
            let existing = Self::read_smart_playlists(&tx)?;
            for sp in &snap.smart_playlists {
                if existing.iter().find(|e| e.id == sp.id).is_none_or(|e| sp.updated_at >= e.updated_at) {
                    let mut sp = sp.clone();
                    smart_playlist::migrate_series_member(&mut sp);
                    Self::write_smart_playlist(&tx, &sp)?;
                }
            }
            let existing_series = Self::read_smart_series(&tx)?;
            for s in &snap.smart_series {
                if existing_series.iter().find(|e| e.id == s.id).is_none_or(|e| s.updated_at >= e.updated_at) {
                    Self::write_smart_series(&tx, s)?;
                }
            }
            Self::validate_smart_graph(&tx)?;
            for t in &snap.tracks {
                tx.execute(
                    "INSERT INTO tracks (
                        video_id, title, artist, album, duration_secs, art_url,
                        is_upload, liked_at, first_seen_at, play_count, skip_count,
                        last_played_at, release_year, bpm, musical_key, beat_offset_ms,
                        outro_cue_ms, intro_cue_ms, source, spotify_uri, loved_at, first_played_at, album_id, artist_id, first_artist,
                        energy, bass
                    ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27)
                    ON CONFLICT(video_id) DO UPDATE SET
                        title = CASE WHEN excluded.title != '' THEN excluded.title ELSE tracks.title END,
                        artist = CASE WHEN excluded.artist != '' THEN excluded.artist ELSE tracks.artist END,
                        album = COALESCE(tracks.album, excluded.album),
                        duration_secs = COALESCE(tracks.duration_secs, excluded.duration_secs),
                        art_url = COALESCE(tracks.art_url, excluded.art_url),
                        is_upload = MAX(tracks.is_upload, excluded.is_upload),
                        source = CASE WHEN excluded.source = 'upload' THEN 'upload' ELSE tracks.source END,
                        liked_at = CASE
                            WHEN tracks.liked_at IS NOT NULL AND excluded.liked_at IS NOT NULL
                                THEN MIN(tracks.liked_at, excluded.liked_at)
                            ELSE COALESCE(tracks.liked_at, excluded.liked_at)
                        END,
                        play_count = MAX(tracks.play_count, excluded.play_count),
                        skip_count = MAX(tracks.skip_count, excluded.skip_count),
                        last_played_at = CASE
                            WHEN tracks.last_played_at IS NOT NULL AND excluded.last_played_at IS NOT NULL
                                THEN MAX(tracks.last_played_at, excluded.last_played_at)
                            ELSE COALESCE(tracks.last_played_at, excluded.last_played_at)
                        END,
                        release_year = COALESCE(tracks.release_year, excluded.release_year),
                        bpm = COALESCE(tracks.bpm, excluded.bpm),
                        musical_key = COALESCE(tracks.musical_key, excluded.musical_key),
                        beat_offset_ms = COALESCE(tracks.beat_offset_ms, excluded.beat_offset_ms),
                        outro_cue_ms = COALESCE(tracks.outro_cue_ms, excluded.outro_cue_ms),
                        intro_cue_ms = COALESCE(tracks.intro_cue_ms, excluded.intro_cue_ms),
                        energy = COALESCE(tracks.energy, excluded.energy),
                        bass = COALESCE(tracks.bass, excluded.bass),
                        spotify_uri = COALESCE(tracks.spotify_uri, excluded.spotify_uri),
                        loved_at = CASE
                            WHEN tracks.loved_at IS NOT NULL AND excluded.loved_at IS NOT NULL
                                THEN MIN(tracks.loved_at, excluded.loved_at)
                            ELSE COALESCE(tracks.loved_at, excluded.loved_at)
                        END,
                        first_played_at = CASE
                            WHEN tracks.first_played_at IS NOT NULL AND excluded.first_played_at IS NOT NULL
                                THEN MIN(tracks.first_played_at, excluded.first_played_at)
                            ELSE COALESCE(tracks.first_played_at, excluded.first_played_at)
                        END,
                        album_id = COALESCE(tracks.album_id, excluded.album_id),
                        artist_id = CASE WHEN excluded.artist != '' AND excluded.artist != tracks.artist
                            THEN excluded.artist_id ELSE COALESCE(tracks.artist_id, excluded.artist_id) END,
                        first_artist = ?25",
                    params![
                        t.video_id,
                        t.title,
                        t.artist,
                        t.album,
                        t.duration_secs.map(|d| d as i64),
                        t.art_url,
                        t.is_upload as i32,
                        t.liked_at,
                        t.first_seen_at,
                        t.play_count as i64,
                        t.skip_count as i64,
                        t.last_played_at,
                        t.release_year,
                        t.bpm.map(|v| v as f64),
                        t.musical_key,
                        t.beat_offset_ms.map(|v| v as f64),
                        t.outro_cue_ms.map(|v| v as f64),
                        t.intro_cue_ms.map(|v| v as f64),
                        t.source,
                        t.spotify_uri,
                        t.loved_at,
                        t.first_played_at,
                        t.album_id,
                        t.artist_id,
                        Self::first_artist_after(&tx, &t.video_id, &t.artist, t.first_artist.as_deref())?,
                        t.energy.map(f64::from),
                        t.bass.map(f64::from),
                    ],
                )?;
                merged += 1;
            }
            Self::repair_spotify_matches(&tx)?;
            tx.commit()?;
        }
        for f in &snap.folders {
            self.upsert_folder(&f.id, &f.name, f.parent_id.as_deref(), f.source_uri.as_deref())?;
            for pid in &f.playlist_ids {
                self.assign_playlist_to_folder(&f.id, pid)?;
            }
        }
        let existing_ratings = self.album_ratings().unwrap_or_default();
        for r in &snap.album_ratings {
            if existing_ratings.iter().find(|e| e.browse_id == r.browse_id).is_none_or(|e| r.rated_at >= e.rated_at) {
                let conn = self.conn.lock().unwrap();
                conn.execute(
                    "INSERT OR REPLACE INTO album_ratings (browse_id, title, artist, stars, rated_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![r.browse_id, r.title, r.artist, r.stars.clamp(1, 5), r.rated_at],
                )?;
            }
        }
        if !snap.saved_albums.is_empty() || !snap.album_lists.is_empty() || !snap.album_list_deletions.is_empty() {
            self.merge_albums(&snap.saved_albums, &snap.album_lists, &snap.album_list_deletions)?;
        }
        if !snap.radio_follows.is_empty() {
            let mut conn = self.conn.lock().unwrap();
            let tx = conn.transaction()?;
            // One per show, whatever ID or title the other device kept it by; only a later
            // change wins (an older follow doesn't undo an unfollow made since).
            Self::keep_radio_follows(&tx, &snap.radio_follows, None)?;
            tx.commit()?;
        }
        if !snap.radio_captures.is_empty() || !snap.radio_stations.is_empty() {
            let mut conn = self.conn.lock().unwrap();
            let tx = conn.transaction()?;
            for c in &snap.radio_captures {
                let inserted = tx.execute(
                    "INSERT INTO radio_captures (id, station, heard_at_ms, title, artist, track_json, sure)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) ON CONFLICT(id) DO NOTHING",
                    params![c.id, c.station, c.heard_at_ms, c.title, c.artist, c.track_json, c.sure as i32],
                )?;
                if inserted != 0 {
                    Self::index_capture(&tx, c, true)?;
                }
            }
            for s in &snap.radio_stations {
                tx.execute(
                    "INSERT INTO radio_stations (url, name, added_at, generation) VALUES (?1, ?2, ?3, random())
                     ON CONFLICT(url) DO UPDATE SET name = excluded.name, added_at = excluded.added_at
                     WHERE excluded.added_at > radio_stations.added_at",
                    params![s.url, s.name, s.added_at],
                )?;
                // A logo found on the other device saves looking for it here.
                if let Some(logo) = &s.logo {
                    tx.execute("UPDATE radio_stations SET logo = ?2 WHERE url = ?1 AND logo IS NULL", params![s.url, logo])?;
                }
            }
            tx.commit()?;
        }
        if !snap.listen_later.is_empty() {
            let mut conn = self.conn.lock().unwrap();
            let tx = conn.transaction()?;
            for item in &snap.listen_later {
                tx.execute(
                    "INSERT INTO listen_later_items
                        (id, kind, item_id, title, artist, artist_id, album_name, album_id,
                         duration_secs, art_url, explicit, is_upload, added_at, listened_at, track_count)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
                     ON CONFLICT(id) DO UPDATE SET
                        title = CASE WHEN excluded.title != '' THEN excluded.title ELSE listen_later_items.title END,
                        artist = CASE WHEN excluded.artist != '' THEN excluded.artist ELSE listen_later_items.artist END,
                        artist_id = COALESCE(listen_later_items.artist_id, excluded.artist_id),
                        album_name = COALESCE(listen_later_items.album_name, excluded.album_name),
                        album_id = COALESCE(listen_later_items.album_id, excluded.album_id),
                        duration_secs = COALESCE(listen_later_items.duration_secs, excluded.duration_secs),
                        art_url = COALESCE(listen_later_items.art_url, excluded.art_url),
                        added_at = MAX(listen_later_items.added_at, excluded.added_at),
                        listened_at = CASE
                            WHEN excluded.added_at > listen_later_items.added_at THEN excluded.listened_at
                            WHEN listen_later_items.added_at > excluded.added_at THEN listen_later_items.listened_at
                            ELSE COALESCE(listen_later_items.listened_at, excluded.listened_at)
                        END,
                        track_count = MAX(listen_later_items.track_count, excluded.track_count)",
                    params![
                        &item.id,
                        item.kind.as_str(),
                        &item.item_id,
                        &item.title,
                        &item.artist,
                        &item.artist_id,
                        &item.album_name,
                        &item.album_id,
                        item.duration_secs.map(i64::from),
                        &item.art_url,
                        item.explicit as i32,
                        item.is_upload as i32,
                        item.added_at,
                        item.listened_at,
                        item.total_track_count() as i64,
                    ],
                )?;
                if item.kind == ListenLaterKind::Album && !item.tracks.is_empty() {
                    replace_album_tracks_tx(&tx, &item.item_id, &item.tracks, true)?;
                }
            }
            tx.commit()?;
        }
        if !snap.display_overrides.is_empty() {
            let mut conn = self.conn.lock().unwrap();
            let tx = conn.transaction()?;
            for ov in &snap.display_overrides {
                tx.execute(
                    "INSERT INTO track_display_overrides (video_id, title, artist, album, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(video_id) DO UPDATE SET
                        title = excluded.title,
                        artist = excluded.artist,
                        album = excluded.album,
                        updated_at = excluded.updated_at
                     WHERE excluded.updated_at >= track_display_overrides.updated_at",
                    params![ov.video_id, ov.title, ov.artist, ov.album, ov.updated_at],
                )?;
            }
            tx.commit()?;
        }
        if !snap.saved_labels.is_empty() {
            let mut conn = self.conn.lock().unwrap();
            let tx = conn.transaction()?;
            for label in &snap.saved_labels {
                tx.execute(
                    "INSERT INTO saved_labels (id, name, label_type, country, founded, disambiguation, saved_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                     ON CONFLICT(id) DO UPDATE SET
                        name = excluded.name,
                        label_type = COALESCE(excluded.label_type, saved_labels.label_type),
                        country = COALESCE(excluded.country, saved_labels.country),
                        founded = COALESCE(excluded.founded, saved_labels.founded),
                        disambiguation = COALESCE(excluded.disambiguation, saved_labels.disambiguation),
                        saved_at = MAX(saved_labels.saved_at, excluded.saved_at)",
                    params![
                        label.id,
                        label.name,
                        label.label_type,
                        label.country,
                        label.founded,
                        label.disambiguation,
                        label.saved_at,
                    ],
                )?;
            }
            tx.commit()?;
        }
        if let Some(incoming) = &snap.library_layout {
            let local = self.get_library_layout()?;
            if incoming.updated_at > local.updated_at
                || (local.updated_at == 0
                    && (!incoming.pinned_ids.is_empty()
                        || !incoming.order.is_empty()
                        || !incoming.dividers.is_empty()
                        || !incoming.dj_playlists.is_empty()))
            {
                self.save_library_layout_exact(incoming)?;
                for pid in &local.dj_playlists {
                    if !incoming.dj_playlists.contains(pid) {
                        let _ = self.set_playlist_dj(pid, false);
                    }
                }
                for pid in &incoming.dj_playlists {
                    let _ = self.set_playlist_dj(pid, true);
                }
            }
        }
        if !snap.play_events.is_empty() {
            let mut conn = self.conn.lock().unwrap();
            let tx = conn.transaction()?;
            let mut touched_vids = std::collections::HashSet::new();
            for ev in &snap.play_events {
                if ev.video_id.is_empty() || ev.at <= 0 {
                    continue;
                }
                let exists: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM play_events WHERE video_id = ?1 AND ABS(at - ?2) <= 2",
                    params![ev.video_id, ev.at],
                    |r| r.get(0),
                )?;
                if exists == 0 {
                    tx.execute(
                        "INSERT INTO tracks (video_id, title, artist, album, duration_secs, art_url, is_upload, first_seen_at, play_count, last_played_at, first_played_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, ?8, ?8)
                         ON CONFLICT(video_id) DO UPDATE SET
                            title = CASE WHEN tracks.title = '' THEN excluded.title ELSE tracks.title END,
                            artist = CASE WHEN tracks.artist = '' THEN excluded.artist ELSE tracks.artist END,
                            album = COALESCE(tracks.album, excluded.album),
                            duration_secs = COALESCE(tracks.duration_secs, excluded.duration_secs),
                            art_url = COALESCE(tracks.art_url, excluded.art_url),
                            last_played_at = MAX(COALESCE(tracks.last_played_at, 0), excluded.last_played_at),
                            first_played_at = CASE
                                WHEN tracks.first_played_at IS NOT NULL THEN MIN(tracks.first_played_at, excluded.first_played_at)
                                ELSE excluded.first_played_at
                            END",
                        params![
                            ev.video_id,
                            ev.title,
                            ev.artist,
                            ev.album,
                            ev.duration_secs.map(i64::from),
                            ev.art_url,
                            ev.is_upload as i32,
                            ev.at,
                        ],
                    )?;
                    tx.execute(
                        "INSERT INTO play_events (video_id, at) VALUES (?1, ?2)",
                        params![ev.video_id, ev.at],
                    )?;
                    touched_vids.insert(ev.video_id.clone());
                }
            }
            for vid in touched_vids {
                tx.execute(
                    "UPDATE tracks
                     SET play_count = MAX(play_count, (SELECT COUNT(*) FROM play_events WHERE video_id = ?1)),
                         last_played_at = MAX(COALESCE(last_played_at, 0), COALESCE((SELECT MAX(at) FROM play_events WHERE video_id = ?1), 0))
                     WHERE video_id = ?1",
                    params![vid],
                )?;
            }
            tx.commit()?;
        }
        Ok(merged)
    }

    pub fn get_library_layout(&self) -> Result<LibraryLayout> {
        let conn = self.conn.lock().unwrap();
        let row: Option<String> = conn
            .query_row("SELECT layout_json FROM library_layout WHERE id = 1", [], |r| r.get(0))
            .optional()?;
        match row {
            Some(json) => Ok(serde_json::from_str(&json).unwrap_or_default()),
            None => Ok(LibraryLayout::default()),
        }
    }

    pub fn save_library_layout(&self, layout: &mut LibraryLayout) -> Result<()> {
        layout.updated_at = now_unix().max(layout.updated_at + 1);
        self.save_library_layout_exact(layout)
    }

    fn save_library_layout_exact(&self, layout: &LibraryLayout) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let json = serde_json::to_string(layout)?;
        conn.execute(
            "INSERT INTO library_layout (id, layout_json, updated_at) VALUES (1, ?1, ?2)
             ON CONFLICT(id) DO UPDATE SET layout_json = excluded.layout_json, updated_at = excluded.updated_at",
            params![json, layout.updated_at],
        )?;
        Ok(())
    }

    pub fn toggle_pinned_playlist(&self, id: &str) -> Result<LibraryLayout> {
        let mut layout = self.get_library_layout()?;
        if let Some(pos) = layout.pinned_ids.iter().position(|p| p == id) {
            layout.pinned_ids.remove(pos);
        } else {
            layout.pinned_ids.push(id.to_owned());
        }
        self.save_library_layout(&mut layout)?;
        Ok(layout)
    }

    pub fn upsert_divider(&self, id: Option<&str>, label: &str) -> Result<(PlaylistDivider, LibraryLayout)> {
        let mut layout = self.get_library_layout()?;
        let now = now_unix();
        let div = if let Some(existing_id) = id
            && let Some(d) = layout.dividers.iter_mut().find(|d| d.id == existing_id)
        {
            d.label = label.trim().to_owned();
            d.updated_at = now;
            d.clone()
        } else {
            let new_id = id
                .map(str::to_owned)
                .unwrap_or_else(|| format!("div-{}", uuid::Uuid::new_v4()));
            let d = PlaylistDivider {
                id: new_id.clone(),
                label: label.trim().to_owned(),
                updated_at: now,
            };
            layout.dividers.push(d.clone());
            let key = format!("divider:{new_id}");
            if !layout.order.contains(&key) {
                layout.order.push(key);
            }
            d
        };
        self.save_library_layout(&mut layout)?;
        Ok((div, layout))
    }

    pub fn add_playlist_placeholder(&self, ph: &PlaylistPlaceholder) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let created = if ph.created_at > 0 { ph.created_at } else { now_unix() };
        conn.execute(
            "INSERT OR REPLACE INTO playlist_placeholders
             (id, playlist_id, playlist_name, position, title, artist, album, art_url, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                ph.id,
                ph.playlist_id,
                ph.playlist_name,
                ph.position as i64,
                ph.title,
                ph.artist,
                ph.album,
                ph.art_url,
                created,
            ],
        )?;
        Ok(())
    }

    pub fn list_playlist_placeholders(&self, playlist_id: &str, playlist_name: &str) -> Result<Vec<PlaylistPlaceholder>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, playlist_id, playlist_name, position, title, artist, album, art_url, created_at
             FROM playlist_placeholders
             WHERE (playlist_id != '' AND playlist_id = ?1)
                OR (playlist_name != '' AND LOWER(playlist_name) = LOWER(?2))
             ORDER BY position ASC, created_at ASC",
        )?;
        let rows = stmt.query_map(params![playlist_id, playlist_name], |r| {
            Ok(PlaylistPlaceholder {
                id: r.get(0)?,
                playlist_id: r.get(1)?,
                playlist_name: r.get(2)?,
                position: r.get::<_, i64>(3)?.max(0) as usize,
                title: r.get(4)?,
                artist: r.get(5)?,
                album: r.get(6)?,
                art_url: r.get(7)?,
                created_at: r.get(8)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn remove_playlist_placeholder(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM playlist_placeholders WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn delete_divider(&self, id: &str) -> Result<LibraryLayout> {
        let mut layout = self.get_library_layout()?;
        layout.dividers.retain(|d| d.id != id);
        let key = format!("divider:{id}");
        layout.order.retain(|k| k != &key);
        self.save_library_layout(&mut layout)?;
        Ok(layout)
    }

    pub fn save_label(&self, label: &SavedLabel) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let saved_at = if label.saved_at > 0 { label.saved_at } else { now_unix() };
        conn.execute(
            "INSERT INTO saved_labels (id, name, label_type, country, founded, disambiguation, saved_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                label_type = COALESCE(excluded.label_type, saved_labels.label_type),
                country = COALESCE(excluded.country, saved_labels.country),
                founded = COALESCE(excluded.founded, saved_labels.founded),
                disambiguation = COALESCE(excluded.disambiguation, saved_labels.disambiguation),
                saved_at = excluded.saved_at",
            params![
                label.id,
                label.name,
                label.label_type,
                label.country,
                label.founded,
                label.disambiguation,
                saved_at,
            ],
        )?;
        Ok(())
    }

    pub fn remove_saved_label(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.execute("DELETE FROM saved_labels WHERE id = ?1", [id])? > 0)
    }

    pub fn is_label_saved(&self, id: &str) -> bool {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT 1 FROM saved_labels WHERE id = ?1", [id], |_| Ok(()))
            .optional()
            .ok()
            .flatten()
            .is_some()
    }

    pub fn list_saved_labels(&self) -> Result<Vec<SavedLabel>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, name, label_type, country, founded, disambiguation, saved_at
             FROM saved_labels
             ORDER BY saved_at DESC, name COLLATE NOCASE ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(SavedLabel {
                id: r.get(0)?,
                name: r.get(1)?,
                label_type: r.get(2)?,
                country: r.get(3)?,
                founded: r.get(4)?,
                disambiguation: r.get(5)?,
                saved_at: r.get(6)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Save or update a display metadata override for a track. Empty strings clear that field;
    /// if all fields are empty, the override row is removed.
    pub fn set_display_override(
        &self,
        video_id: &str,
        title: Option<&str>,
        artist: Option<&str>,
        album: Option<&str>,
    ) -> Result<()> {
        let vid = video_id.trim();
        if vid.is_empty() {
            return Ok(());
        }
        let clean = |s: Option<&str>| s.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let (t, a, al) = (clean(title), clean(artist), clean(album));
        let conn = self.conn.lock().unwrap();
        if t.is_none() && a.is_none() && al.is_none() {
            conn.execute("DELETE FROM track_display_overrides WHERE video_id = ?1", [vid])?;
            return Ok(());
        }
        conn.execute(
            "INSERT INTO track_display_overrides (video_id, title, artist, album, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(video_id) DO UPDATE SET
                title = excluded.title,
                artist = excluded.artist,
                album = excluded.album,
                updated_at = excluded.updated_at",
            params![vid, t, a, al, now_unix()],
        )?;
        Ok(())
    }

    /// Save a display override only if the user hasn't already set one for this track.
    pub fn set_display_override_if_absent(
        &self,
        video_id: &str,
        title: Option<&str>,
        artist: Option<&str>,
        album: Option<&str>,
    ) -> Result<bool> {
        let vid = video_id.trim();
        if vid.is_empty() {
            return Ok(false);
        }
        let clean = |s: Option<&str>| s.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let (t, a, al) = (clean(title), clean(artist), clean(album));
        if t.is_none() && a.is_none() && al.is_none() {
            return Ok(false);
        }
        let conn = self.conn.lock().unwrap();
        let inserted = conn.execute(
            "INSERT OR IGNORE INTO track_display_overrides (video_id, title, artist, album, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![vid, t, a, al, now_unix()],
        )?;
        Ok(inserted > 0)
    }

    pub fn clear_display_override(&self, video_id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.execute("DELETE FROM track_display_overrides WHERE video_id = ?1", [video_id])? > 0)
    }

    pub fn list_display_overrides(&self) -> Result<Vec<TrackDisplayOverride>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT video_id, title, artist, album, updated_at
             FROM track_display_overrides
             ORDER BY updated_at DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(TrackDisplayOverride {
                video_id: r.get(0)?,
                title: r.get(1)?,
                artist: r.get(2)?,
                album: r.get(3)?,
                updated_at: r.get(4)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn display_overrides_map(&self) -> Result<HashMap<String, TrackDisplayOverride>> {
        Ok(self
            .list_display_overrides()?
            .into_iter()
            .map(|o| (o.video_id.clone(), o))
            .collect())
    }
}

// ------------------------------------------------------------------ DJ mixing

/// Songs' mixing analyses, playlists that always mix, and transitions saved for a pair
/// of songs: kept in tables of their own.
impl LibraryDb {
    fn init_dj(conn: &Connection) -> Result<()> {
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS dj_track_analysis (
                video_id TEXT PRIMARY KEY,
                version INTEGER NOT NULL,
                analysis_json TEXT NOT NULL,
                analyzed_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS playlist_dj (
                playlist_id TEXT PRIMARY KEY,
                enabled INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS dj_transition (
                out_id TEXT NOT NULL,
                in_id TEXT NOT NULL,
                spec_json TEXT NOT NULL,
                saved_at INTEGER NOT NULL,
                PRIMARY KEY (out_id, in_id)
            );
            ",
        )?;
        Ok(())
    }

    /// Keeps a song's analysis, and its BPM, key, cues and sound levels on its row (for
    /// smart playlists).
    pub fn save_track_analysis(&self, video_id: &str, a: &crate::dj::TrackAnalysis) -> Result<()> {
        let json = serde_json::to_string(a)?;
        {
            let conn = self.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO dj_track_analysis (video_id, version, analysis_json, analyzed_at) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(video_id) DO UPDATE SET version = excluded.version, analysis_json = excluded.analysis_json, analyzed_at = excluded.analyzed_at",
                params![video_id, a.version, json, now_unix()],
            )?;
            Self::save_sound_levels(&conn, video_id, a)?;
        }
        self.save_dj_analysis(video_id, &a.summary())
    }

    fn save_sound_levels(conn: &Connection, video_id: &str, a: &crate::dj::TrackAnalysis) -> Result<()> {
        conn.execute(
            "UPDATE tracks SET energy = ?2, bass = ?3 WHERE video_id = ?1",
            params![video_id, a.energy_level().map(f64::from), a.bass_level().map(f64::from)],
        )?;
        Ok(())
    }

    /// Sound levels for songs whose kept analysis came before them. One that no longer
    /// reads is left without, rather than stopping the library opening.
    fn backfill_sound_levels(conn: &Connection) -> Result<()> {
        let mut stmt = conn.prepare(
            "SELECT a.video_id, a.analysis_json FROM dj_track_analysis a JOIN tracks t USING(video_id)
             WHERE t.energy IS NULL OR t.bass IS NULL",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        for (video_id, json) in rows {
            if let Ok(a) = serde_json::from_str::<crate::dj::TrackAnalysis>(&json) {
                Self::save_sound_levels(conn, &video_id, &a)?;
            }
        }
        Ok(())
    }

    /// A song's analysis, if one of the current version is kept.
    pub fn track_analysis(&self, video_id: &str) -> Result<Option<crate::dj::TrackAnalysis>> {
        let conn = self.conn.lock().unwrap();
        let json: Option<String> = conn
            .query_row(
                "SELECT analysis_json FROM dj_track_analysis WHERE video_id = ?1 AND version = ?2",
                params![video_id, crate::dj::ANALYSIS_VERSION],
                |r| r.get(0),
            )
            .optional()?;
        Ok(json.and_then(|j| serde_json::from_str(&j).ok()))
    }

    /// Whether playing from this playlist always mixes.
    pub fn playlist_dj(&self, playlist_id: &str) -> bool {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT enabled FROM playlist_dj WHERE playlist_id = ?1", params![playlist_id], |r| r.get::<_, bool>(0)).unwrap_or(false)
    }

    pub fn set_playlist_dj(&self, playlist_id: &str, on: bool) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        if on {
            conn.execute("INSERT OR REPLACE INTO playlist_dj (playlist_id, enabled) VALUES (?1, 1)", params![playlist_id])?;
        } else {
            conn.execute("DELETE FROM playlist_dj WHERE playlist_id = ?1", params![playlist_id])?;
        }
        Ok(())
    }

    /// The transition saved from one song into another.
    pub fn dj_transition(&self, out_id: &str, in_id: &str) -> Option<crate::dj::TransitionSpec> {
        let conn = self.conn.lock().unwrap();
        let json: Option<String> = conn
            .query_row("SELECT spec_json FROM dj_transition WHERE out_id = ?1 AND in_id = ?2", params![out_id, in_id], |r| r.get(0))
            .optional()
            .ok()
            .flatten();
        json.and_then(|j| serde_json::from_str(&j).ok())
    }

    pub fn save_dj_transition(&self, out_id: &str, in_id: &str, spec: &crate::dj::TransitionSpec) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO dj_transition (out_id, in_id, spec_json, saved_at) VALUES (?1, ?2, ?3, ?4)",
            params![out_id, in_id, serde_json::to_string(spec)?, now_unix()],
        )?;
        Ok(())
    }
}

// ------------------------------------------------------------------ Album lists

/// What a saved album's row is read with, in this order (`album_row`).
const ALBUM_COLUMNS: &str = "browse_id, title, artist, art_url, year, saved_at, genres_json, genres_fetched_at";

/// Albums known (saved, or put in a list), and album lists with a manual list's albums:
/// kept in tables of their own.
impl LibraryDb {
    fn init_album_lists(conn: &Connection) -> Result<()> {
        conn.execute_batch(
            "
            -- Albums known: saved in the library (saved_at set, when first seen saved), or
            -- only put in a list or given genres. Genres by source, as JSON.
            CREATE TABLE IF NOT EXISTS saved_albums (
                browse_id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                artist TEXT NOT NULL,
                art_url TEXT,
                year INTEGER,
                saved_at INTEGER,
                genres_json TEXT,
                genres_fetched_at INTEGER
            );
            CREATE TABLE IF NOT EXISTS album_lists (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                kind TEXT NOT NULL,
                rules_json TEXT NOT NULL DEFAULT '[]',
                match_mode TEXT NOT NULL DEFAULT 'all',
                sort_by TEXT NOT NULL,
                sort_desc INTEGER NOT NULL DEFAULT 1,
                limit_count INTEGER,
                series_json TEXT,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS album_list_items (
                list_id TEXT NOT NULL REFERENCES album_lists(id) ON DELETE CASCADE,
                album_id TEXT NOT NULL,
                position INTEGER NOT NULL,
                added_at INTEGER NOT NULL,
                PRIMARY KEY (list_id, album_id)
            );
            -- Lists deleted, and when (UTC seconds): a copy of one changed before then,
            -- from another device, stays deleted.
            CREATE TABLE IF NOT EXISTS album_list_deletions (
                id TEXT PRIMARY KEY,
                deleted_at INTEGER NOT NULL
            );
            ",
        )?;
        // Rated albums are known ones: lists can show them without loading them.
        if conn.execute("INSERT OR IGNORE INTO library_migrations VALUES ('album_lists_v1')", [])? != 0 {
            conn.execute("INSERT OR IGNORE INTO saved_albums (browse_id, title, artist) SELECT browse_id, title, artist FROM album_ratings", [])?;
        }
        Ok(())
    }

    fn album_row(r: &rusqlite::Row) -> rusqlite::Result<SavedAlbum> {
        let genres: Option<String> = r.get(6)?;
        Ok(SavedAlbum {
            browse_id: r.get(0)?,
            title: r.get(1)?,
            artist: r.get(2)?,
            art_url: r.get(3)?,
            year: r.get(4)?,
            saved_at: r.get(5)?,
            genres: genres.and_then(|g| serde_json::from_str(&g).ok()).unwrap_or_default(),
            genres_fetched_at: r.get(7)?,
        })
    }

    fn read_albums(conn: &Connection) -> Result<Vec<SavedAlbum>> {
        let mut stmt = conn.prepare(&format!("SELECT {ALBUM_COLUMNS} FROM saved_albums ORDER BY saved_at IS NULL, saved_at DESC, title"))?;
        Ok(stmt.query_map([], Self::album_row)?.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    fn write_album(conn: &Connection, a: &SavedAlbum) -> Result<()> {
        let genres = (!a.genres.is_empty()).then(|| serde_json::to_string(&a.genres)).transpose()?;
        conn.execute(
            &format!("INSERT OR REPLACE INTO saved_albums ({ALBUM_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)"),
            params![a.browse_id, a.title, a.artist, a.art_url, a.year, a.saved_at, genres, a.genres_fetched_at],
        )?;
        Ok(())
    }

    /// Keep what's known of albums (title, artist, art, year), leaving whether they're
    /// saved, and their genres, as they are.
    fn remember_albums_in(conn: &Connection, albums: &[AlbumInput]) -> Result<()> {
        for a in albums.iter().filter(|a| !a.browse_id.is_empty()) {
            conn.execute(
                "INSERT INTO saved_albums (browse_id, title, artist, art_url, year) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(browse_id) DO UPDATE SET
                    title = CASE WHEN excluded.title != '' THEN excluded.title ELSE saved_albums.title END,
                    artist = CASE WHEN excluded.artist != '' THEN excluded.artist ELSE saved_albums.artist END,
                    art_url = COALESCE(excluded.art_url, saved_albums.art_url),
                    year = COALESCE(excluded.year, saved_albums.year)",
                params![a.browse_id, a.title, a.artist, a.art_url, a.year],
            )?;
        }
        Ok(())
    }

    /// Every album known, the saved ones first, newest saved first.
    pub fn saved_albums(&self) -> Result<Vec<SavedAlbum>> {
        Self::read_albums(&self.conn.lock().unwrap())
    }

    pub fn remember_albums(&self, albums: &[AlbumInput]) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        Self::remember_albums_in(&tx, albums)?;
        tx.commit()?;
        Ok(())
    }

    /// The library's saved albums as just read (newest saved first, as YouTube Music lists
    /// them): new ones are saved from `now` (a second apart down the list, to keep its
    /// order), those no longer there are no longer saved. Whether anything changed.
    pub fn sync_saved_albums(&self, albums: &[AlbumInput], now: i64) -> Result<bool> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let before = Self::read_albums(&tx)?;
        Self::remember_albums_in(&tx, albums)?;
        let listed: HashSet<&str> = albums.iter().map(|a| a.browse_id.as_str()).collect();
        for (i, a) in albums.iter().enumerate() {
            tx.execute("UPDATE saved_albums SET saved_at = ?2 WHERE browse_id = ?1 AND saved_at IS NULL", params![a.browse_id, now - i as i64])?;
        }
        for gone in before.iter().filter(|a| a.saved_at.is_some() && !listed.contains(a.browse_id.as_str())) {
            tx.execute("UPDATE saved_albums SET saved_at = NULL WHERE browse_id = ?1", params![gone.browse_id])?;
        }
        let changed = Self::read_albums(&tx)? != before;
        tx.commit()?;
        Ok(changed)
    }

    /// What MusicBrainz said of an album's genres (perhaps none), and when it was asked.
    pub fn set_musicbrainz_genres(&self, browse_id: &str, genres: &[String], at: i64) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let found = tx.query_row(&format!("SELECT {ALBUM_COLUMNS} FROM saved_albums WHERE browse_id = ?1"), params![browse_id], Self::album_row).optional()?;
        if let Some(mut a) = found {
            a.genres.musicbrainz = crate::album_list::merge_genres(genres);
            a.genres_fetched_at = Some(at);
            Self::write_album(&tx, &a)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// MusicBrainz's answer about an album couldn't be read: it's asked about again in a
    /// day (`musicbrainz::failed_stamp`), the genres it has kept, and those after it go first.
    pub fn set_musicbrainz_failed(&self, browse_id: &str, now: i64) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let found = tx.query_row(&format!("SELECT {ALBUM_COLUMNS} FROM saved_albums WHERE browse_id = ?1"), params![browse_id], Self::album_row).optional()?;
        if let Some(mut a) = found {
            a.genres_fetched_at = Some(crate::musicbrainz::failed_stamp(&a, now));
            Self::write_album(&tx, &a)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Genres Spotify gave an album (on import), added to those it had from Spotify.
    pub fn add_spotify_genres(&self, album: &AlbumInput, genres: &[String]) -> Result<()> {
        if genres.is_empty() || album.browse_id.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        Self::remember_albums_in(&tx, std::slice::from_ref(album))?;
        let mut a = tx.query_row(&format!("SELECT {ALBUM_COLUMNS} FROM saved_albums WHERE browse_id = ?1"), params![album.browse_id], Self::album_row)?;
        a.genres.spotify = crate::album_list::merge_genres(a.genres.spotify.iter().chain(genres));
        Self::write_album(&tx, &a)?;
        tx.commit()?;
        Ok(())
    }

    /// Albums due a MusicBrainz lookup (`musicbrainz::needs_lookup`), saved ones first.
    pub fn albums_needing_genres(&self, now: i64, limit: usize) -> Result<Vec<SavedAlbum>> {
        Ok(self.saved_albums()?.into_iter().filter(|a| crate::musicbrainz::needs_lookup(a, now)).take(limit).collect())
    }

    /// What album lists are made from.
    pub fn album_library(&self) -> Result<AlbumLibrary> {
        Ok(AlbumLibrary { albums: self.saved_albums()?, ratings: self.album_ratings()?, tracks: self.all_tracks()? })
    }

    fn read_album_lists(conn: &Connection) -> Result<Vec<AlbumList>> {
        let mut stmt = conn.prepare(
            "SELECT id, name, kind, rules_json, match_mode, sort_by, sort_desc, limit_count, series_json, created_at, updated_at
             FROM album_lists ORDER BY created_at, id",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, bool>(6)?,
                    r.get::<_, Option<i64>>(7)?,
                    r.get::<_, Option<String>>(8)?,
                    r.get::<_, i64>(9)?,
                    r.get::<_, i64>(10)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut items = conn.prepare("SELECT album_id, added_at FROM album_list_items WHERE list_id = ?1 ORDER BY position")?;
        let mut out = Vec::with_capacity(rows.len());
        for (id, name, kind, rules, mode, sort, sort_desc, limit, series, created_at, updated_at) in rows {
            let listed = items.query_map(params![id], |r| Ok(AlbumListItem { album_id: r.get(0)?, added_at: r.get(1)? }))?.collect::<rusqlite::Result<Vec<_>>>()?;
            out.push(AlbumList {
                kind: if kind == "smart" { AlbumListKind::Smart } else { AlbumListKind::Manual },
                // A list whose rules a later version wrote, and this one can't read, keeps
                // none rather than going missing.
                rules: serde_json::from_str(&rules).unwrap_or_default(),
                match_all: mode != "any",
                sort_by: serde_json::from_value(serde_json::Value::String(sort)).unwrap_or_default(),
                sort_desc,
                limit: limit.and_then(|l| usize::try_from(l).ok()),
                series: series.and_then(|s| serde_json::from_str(&s).ok()),
                items: listed,
                id,
                name,
                created_at,
                updated_at,
            });
        }
        Ok(out)
    }

    fn write_album_list(conn: &Connection, list: &AlbumList) -> Result<()> {
        let sort = serde_json::to_value(list.sort_by)?.as_str().unwrap_or("SavedDate").to_owned();
        let series = list.series.as_ref().map(serde_json::to_string).transpose()?;
        // An upsert, not a replace: replacing the row would take its albums with it.
        conn.execute(
            "INSERT INTO album_lists (id, name, kind, rules_json, match_mode, sort_by, sort_desc, limit_count, series_json, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(id) DO UPDATE SET name = excluded.name, kind = excluded.kind, rules_json = excluded.rules_json,
                match_mode = excluded.match_mode, sort_by = excluded.sort_by, sort_desc = excluded.sort_desc,
                limit_count = excluded.limit_count, series_json = excluded.series_json, created_at = excluded.created_at,
                updated_at = excluded.updated_at",
            params![
                list.id,
                list.name,
                if list.is_smart() { "smart" } else { "manual" },
                serde_json::to_string(&list.rules)?,
                if list.match_all { "all" } else { "any" },
                sort,
                list.sort_desc,
                list.limit.map(|l| l as i64),
                series,
                list.created_at,
                list.updated_at,
            ],
        )?;
        // Made again, or changed on another device since it was deleted here.
        conn.execute("DELETE FROM album_list_deletions WHERE id = ?1", params![list.id])?;
        conn.execute("DELETE FROM album_list_items WHERE list_id = ?1", params![list.id])?;
        let mut seen = HashSet::new();
        for (position, item) in list.items.iter().filter(|i| seen.insert(i.album_id.as_str())).enumerate() {
            conn.execute(
                "INSERT INTO album_list_items (list_id, album_id, position, added_at) VALUES (?1, ?2, ?3, ?4)",
                params![list.id, item.album_id, position as i64, item.added_at],
            )?;
        }
        Ok(())
    }

    /// Every album list, oldest made first.
    pub fn album_lists(&self) -> Result<Vec<AlbumList>> {
        Self::read_album_lists(&self.conn.lock().unwrap())
    }

    /// Save a list as it is (its albums too, for a manual one). Refused if it isn't one
    /// that can be saved (`album_list::list_valid`).
    pub fn save_album_list(&self, list: &AlbumList) -> Result<()> {
        anyhow::ensure!(crate::album_list::list_valid(list, now_unix()), "album list {} can't be saved as it is", list.id);
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        Self::write_album_list(&tx, list)?;
        tx.commit()?;
        Ok(())
    }

    /// Delete a list (its albums go with it), remembering when: later than it was last
    /// changed, so no copy of it from another device brings it back.
    pub fn delete_album_list(&self, id: &str) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let changed: Option<i64> = tx.query_row("SELECT updated_at FROM album_lists WHERE id = ?1", params![id], |r| r.get(0)).optional()?;
        tx.execute("DELETE FROM album_lists WHERE id = ?1", params![id])?;
        Self::keep_album_list_deletion(&tx, id, now_unix().max(changed.unwrap_or(0)))?;
        tx.commit()?;
        Ok(())
    }

    /// The lists deleted, and when.
    pub fn album_list_deletions(&self) -> Result<Vec<AlbumListDeletion>> {
        Self::read_album_list_deletions(&self.conn.lock().unwrap())
    }

    fn read_album_list_deletions(conn: &Connection) -> Result<Vec<AlbumListDeletion>> {
        let mut stmt = conn.prepare("SELECT id, deleted_at FROM album_list_deletions ORDER BY id")?;
        let rows = stmt.query_map([], |r| Ok(AlbumListDeletion { id: r.get(0)?, deleted_at: r.get(1)? }))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// A deletion, kept as the later of this and one kept already.
    fn keep_album_list_deletion(conn: &Connection, id: &str, at: i64) -> Result<()> {
        conn.execute(
            "INSERT INTO album_list_deletions (id, deleted_at) VALUES (?1, ?2)
             ON CONFLICT(id) DO UPDATE SET deleted_at = MAX(deleted_at, excluded.deleted_at)",
            params![id, at],
        )?;
        Ok(())
    }

    /// Put albums at the end of a manual list, keeping what's known of them so the list
    /// can show them. Whether any went in (none do if it's gone, or smart).
    pub fn add_to_album_list(&self, list_id: &str, albums: &[AlbumInput], now: i64) -> Result<bool> {
        // An album without an id is no album.
        let albums: Vec<AlbumInput> = albums.iter().filter(|a| !a.browse_id.trim().is_empty()).cloned().collect();
        if albums.is_empty() {
            return Ok(false);
        }
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        Self::remember_albums_in(&tx, &albums)?;
        let Some(mut list) = Self::read_album_lists(&tx)?.into_iter().find(|l| l.id == list_id && !l.is_smart()) else { return Ok(false) };
        let ids: Vec<String> = albums.iter().map(|a| a.browse_id.clone()).collect();
        let added = list.add(&ids, now);
        if added {
            Self::write_album_list(&tx, &list)?;
        }
        tx.commit()?;
        Ok(added)
    }

    /// Albums and lists from another device: an album's details where this one has none,
    /// saved since the earlier of the two, genres from both; a list as last changed, or
    /// deleted if that was later.
    fn merge_albums(&self, albums: &[SavedAlbum], lists: &[AlbumList], deletions: &[AlbumListDeletion]) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let here: HashMap<String, SavedAlbum> = Self::read_albums(&tx)?.into_iter().map(|a| (a.browse_id.clone(), a)).collect();
        for theirs in albums.iter().filter(|a| !a.browse_id.is_empty()) {
            let merged = match here.get(&theirs.browse_id) {
                None => theirs.clone(),
                Some(mine) => SavedAlbum {
                    browse_id: mine.browse_id.clone(),
                    title: if mine.title.is_empty() { theirs.title.clone() } else { mine.title.clone() },
                    artist: if mine.artist.is_empty() { theirs.artist.clone() } else { mine.artist.clone() },
                    art_url: mine.art_url.clone().or_else(|| theirs.art_url.clone()),
                    year: mine.year.or(theirs.year),
                    saved_at: match (mine.saved_at, theirs.saved_at) {
                        (Some(a), Some(b)) => Some(a.min(b)),
                        (a, b) => a.or(b),
                    },
                    genres: mine.genres.union(&theirs.genres),
                    genres_fetched_at: mine.genres_fetched_at.max(theirs.genres_fetched_at),
                },
            };
            Self::write_album(&tx, &merged)?;
        }
        let existing = Self::read_album_lists(&tx)?;
        // A deletion there of a list changed here since stays there.
        for d in deletions {
            match existing.iter().find(|e| e.id == d.id) {
                Some(e) if e.updated_at > d.deleted_at => {}
                _ => {
                    tx.execute("DELETE FROM album_lists WHERE id = ?1", params![d.id])?;
                    Self::keep_album_list_deletion(&tx, &d.id, d.deleted_at)?;
                }
            }
        }
        let deleted: HashMap<String, i64> = Self::read_album_list_deletions(&tx)?.into_iter().map(|d| (d.id, d.deleted_at)).collect();
        let existing = Self::read_album_lists(&tx)?;
        for list in lists {
            let newer = existing.iter().find(|e| e.id == list.id).is_none_or(|e| list.updated_at > e.updated_at);
            let deleted_since = deleted.get(&list.id).is_some_and(|&at| at >= list.updated_at);
            if newer && !deleted_since && list.id.starts_with(crate::album_list::ID_PREFIX) {
                Self::write_album_list(&tx, list)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    // ---- Listen Later ----

    /// All Listen Later entries: unlistened first (newest saved first), then listened
    /// (most recently listened first), with grouped album tracks attached in order.
    pub fn list_listen_later(&self) -> Result<Vec<ListenLaterItem>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, kind, item_id, title, artist, artist_id, album_name, album_id,
                    duration_secs, art_url, explicit, is_upload, added_at, listened_at, track_count
             FROM listen_later_items
             ORDER BY (listened_at IS NOT NULL) ASC,
                      CASE WHEN listened_at IS NULL THEN added_at ELSE listened_at END DESC,
                      added_at DESC",
        )?;
        let mut items: Vec<ListenLaterItem> = stmt
            .query_map([], |r| {
                let kind_str: String = r.get(1)?;
                let kind = ListenLaterKind::from_db(&kind_str).unwrap_or(ListenLaterKind::Song);
                Ok(ListenLaterItem {
                    id: r.get(0)?,
                    kind,
                    item_id: r.get(2)?,
                    title: r.get(3)?,
                    artist: r.get(4)?,
                    artist_id: r.get(5)?,
                    album_name: r.get(6)?,
                    album_id: r.get(7)?,
                    duration_secs: r.get::<_, Option<i64>>(8)?.and_then(|v| u32::try_from(v).ok()),
                    art_url: r.get(9)?,
                    explicit: r.get::<_, i32>(10)? != 0,
                    is_upload: r.get::<_, i32>(11)? != 0,
                    added_at: r.get(12)?,
                    listened_at: r.get(13)?,
                    track_count: r.get::<_, i64>(14)?.max(0) as usize,
                    tracks: Vec::new(),
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let mut track_stmt = conn.prepare(
            "SELECT position, video_id, title, artist, artist_id, duration_secs, art_url, explicit, listened_at
             FROM listen_later_album_tracks
             WHERE album_id = ?1
             ORDER BY position ASC",
        )?;
        for item in &mut items {
            if item.kind == ListenLaterKind::Album {
                let tracks: Vec<ListenLaterAlbumTrack> = track_stmt
                    .query_map(params![&item.item_id], |r| {
                        Ok(ListenLaterAlbumTrack {
                            position: r.get(0)?,
                            video_id: r.get(1)?,
                            title: r.get(2)?,
                            artist: r.get(3)?,
                            artist_id: r.get(4)?,
                            duration_secs: r.get::<_, Option<i64>>(5)?.and_then(|v| u32::try_from(v).ok()),
                            art_url: r.get(6)?,
                            explicit: r.get::<_, i32>(7)? != 0,
                            listened_at: r.get(8)?,
                        })
                    })?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                if !tracks.is_empty() {
                    item.track_count = tracks.len();
                    item.tracks = tracks;
                }
            }
        }
        Ok(items)
    }

    /// Save a song into Listen Later. If it was previously marked listened, moves it back
    /// into To Listen; if it is already unlistened, leaves it untouched.
    pub fn save_listen_later_song(&self, input: &SaveSongInput, now: i64) -> Result<SaveOutcome> {
        let id = song_entry_id(&input.video_id);
        let conn = self.conn.lock().unwrap();
        let existing: Option<Option<i64>> = conn
            .query_row("SELECT listened_at FROM listen_later_items WHERE id = ?1", params![&id], |r| r.get(0))
            .optional()?;
        match existing {
            Some(None) => Ok(SaveOutcome::AlreadySaved),
            Some(Some(_)) => {
                conn.execute(
                    "UPDATE listen_later_items
                     SET title = ?2, artist = ?3, artist_id = COALESCE(?4, artist_id),
                         album_name = COALESCE(?5, album_name), album_id = COALESCE(?6, album_id),
                         duration_secs = COALESCE(?7, duration_secs), art_url = COALESCE(?8, art_url),
                         explicit = ?9, is_upload = ?10, added_at = ?11, listened_at = NULL
                     WHERE id = ?1",
                    params![
                        &id,
                        &input.title,
                        &input.artist,
                        &input.artist_id,
                        &input.album_name,
                        &input.album_id,
                        input.duration_secs.map(i64::from),
                        &input.art_url,
                        input.explicit as i32,
                        input.is_upload as i32,
                        now,
                    ],
                )?;
                Ok(SaveOutcome::MovedBack)
            }
            None => {
                conn.execute(
                    "INSERT INTO listen_later_items
                        (id, kind, item_id, title, artist, artist_id, album_name, album_id,
                         duration_secs, art_url, explicit, is_upload, added_at, listened_at, track_count)
                     VALUES (?1, 'song', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, NULL, 0)",
                    params![
                        &id,
                        &input.video_id,
                        &input.title,
                        &input.artist,
                        &input.artist_id,
                        &input.album_name,
                        &input.album_id,
                        input.duration_secs.map(i64::from),
                        &input.art_url,
                        input.explicit as i32,
                        input.is_upload as i32,
                        now,
                    ],
                )?;
                Ok(SaveOutcome::Added)
            }
        }
    }

    /// Save an album into Listen Later as a grouped entry with optional tracks.
    /// Re-saving a listened album moves it back into To Listen and resets its tracks' listened state.
    pub fn save_listen_later_album(&self, input: &SaveAlbumInput, now: i64) -> Result<SaveOutcome> {
        let id = album_entry_id(&input.album_id);
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing: Option<Option<i64>> = tx
            .query_row("SELECT listened_at FROM listen_later_items WHERE id = ?1", params![&id], |r| r.get(0))
            .optional()?;
        let outcome = match existing {
            Some(None) => {
                if !input.tracks.is_empty() {
                    replace_album_tracks_tx(&tx, &input.album_id, &input.tracks, true)?;
                    tx.execute(
                        "UPDATE listen_later_items
                         SET title = CASE WHEN ?2 != '' THEN ?2 ELSE title END,
                             artist = CASE WHEN ?3 != '' THEN ?3 ELSE artist END,
                             artist_id = COALESCE(?4, artist_id),
                             art_url = COALESCE(?5, art_url),
                             track_count = ?6
                         WHERE id = ?1",
                        params![&id, &input.title, &input.artist, &input.artist_id, &input.art_url, input.tracks.len() as i64],
                    )?;
                }
                SaveOutcome::AlreadySaved
            }
            Some(Some(_)) => {
                tx.execute(
                    "UPDATE listen_later_items
                     SET title = CASE WHEN ?2 != '' THEN ?2 ELSE title END,
                         artist = CASE WHEN ?3 != '' THEN ?3 ELSE artist END,
                         artist_id = COALESCE(?4, artist_id),
                         art_url = COALESCE(?5, art_url),
                         added_at = ?6,
                         listened_at = NULL,
                         track_count = CASE WHEN ?7 > 0 THEN ?7 ELSE track_count END
                     WHERE id = ?1",
                    params![&id, &input.title, &input.artist, &input.artist_id, &input.art_url, now, input.tracks.len() as i64],
                )?;
                if !input.tracks.is_empty() {
                    replace_album_tracks_tx(&tx, &input.album_id, &input.tracks, false)?;
                } else {
                    tx.execute("UPDATE listen_later_album_tracks SET listened_at = NULL WHERE album_id = ?1", params![&input.album_id])?;
                }
                SaveOutcome::MovedBack
            }
            None => {
                tx.execute(
                    "INSERT INTO listen_later_items
                        (id, kind, item_id, title, artist, artist_id, album_name, album_id,
                         duration_secs, art_url, explicit, is_upload, added_at, listened_at, track_count)
                     VALUES (?1, 'album', ?2, ?3, ?4, ?5, NULL, ?2, NULL, ?6, 0, 0, ?7, NULL, ?8)",
                    params![&id, &input.album_id, &input.title, &input.artist, &input.artist_id, &input.art_url, now, input.tracks.len() as i64],
                )?;
                if !input.tracks.is_empty() {
                    replace_album_tracks_tx(&tx, &input.album_id, &input.tracks, false)?;
                }
                SaveOutcome::Added
            }
        };
        tx.commit()?;
        Ok(outcome)
    }

    /// Populate or refresh tracks for an already-saved Listen Later album while preserving
    /// any per-track listened timestamps that were already recorded.
    pub fn set_listen_later_album_tracks(&self, album_id: &str, tracks: &[ListenLaterAlbumTrack]) -> Result<bool> {
        if tracks.is_empty() {
            return Ok(false);
        }
        let id = album_entry_id(album_id);
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let exists: Option<Option<i64>> = tx
            .query_row("SELECT listened_at FROM listen_later_items WHERE id = ?1", params![&id], |r| r.get(0))
            .optional()?;
        let Some(album_listened_at) = exists else {
            return Ok(false);
        };
        replace_album_tracks_tx(&tx, album_id, tracks, true)?;
        if let Some(at) = album_listened_at {
            tx.execute(
                "UPDATE listen_later_album_tracks SET listened_at = COALESCE(listened_at, ?2) WHERE album_id = ?1",
                params![album_id, at],
            )?;
        }
        tx.execute(
            "UPDATE listen_later_items SET track_count = ?2 WHERE id = ?1",
            params![&id, tracks.len() as i64],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Record that the given track video IDs (e.g. a song and any `stands_for` video id) were
    /// heard past the listen threshold. Marks matching unlistened songs listened, updates
    /// matching saved album tracks, and marks a saved album listened once all its tracks are heard.
    pub fn mark_listen_later_heard(&self, video_ids: &[&str], now: i64) -> Result<HeardOutcome> {
        let mut outcome = HeardOutcome::default();
        if video_ids.is_empty() {
            return Ok(outcome);
        }
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut touched_albums: HashSet<String> = HashSet::new();

        for &vid in video_ids {
            if vid.is_empty() {
                continue;
            }
            let sid = song_entry_id(vid);
            if tx.execute(
                "UPDATE listen_later_items SET listened_at = ?2 WHERE id = ?1 AND listened_at IS NULL",
                params![&sid, now],
            )? > 0
            {
                outcome.marked_songs.push(vid.to_owned());
            }

            let affected_albums: Vec<String> = {
                let mut stmt = tx.prepare(
                    "SELECT album_id FROM listen_later_album_tracks WHERE video_id = ?1 AND listened_at IS NULL",
                )?;
                stmt.query_map(params![vid], |r| r.get(0))?
                    .collect::<std::result::Result<Vec<_>, _>>()?
            };
            if !affected_albums.is_empty() {
                tx.execute(
                    "UPDATE listen_later_album_tracks SET listened_at = ?2 WHERE video_id = ?1 AND listened_at IS NULL",
                    params![vid, now],
                )?;
                touched_albums.extend(affected_albums);
            }
        }

        for album_id in touched_albums {
            let aid = album_entry_id(&album_id);
            let is_unlistened: bool = tx
                .query_row("SELECT listened_at IS NULL FROM listen_later_items WHERE id = ?1", params![&aid], |r| r.get::<_, i32>(0))
                .optional()?
                .is_some_and(|v| v != 0);
            if !is_unlistened {
                continue;
            }
            let (total, heard): (i64, i64) = tx.query_row(
                "SELECT COUNT(*), COUNT(listened_at) FROM listen_later_album_tracks WHERE album_id = ?1",
                params![&album_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            if total > 0 && heard >= total {
                tx.execute(
                    "UPDATE listen_later_items SET listened_at = ?2 WHERE id = ?1 AND listened_at IS NULL",
                    params![&aid, now],
                )?;
                outcome.marked_albums.push(album_id);
            } else {
                outcome.updated_albums.push(album_id);
            }
        }

        tx.commit()?;
        Ok(outcome)
    }

    /// Manually mark a Listen Later item listened or unlistened.
    pub fn set_listen_later_listened(&self, id: &str, listened: bool, now: i64) -> Result<bool> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let kind_and_item: Option<(String, String)> = tx
            .query_row("SELECT kind, item_id FROM listen_later_items WHERE id = ?1", params![id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let Some((kind, item_id)) = kind_and_item else {
            return Ok(false);
        };
        let ts = listened.then_some(now);
        tx.execute("UPDATE listen_later_items SET listened_at = ?2 WHERE id = ?1", params![id, ts])?;
        if kind == "album" {
            if listened {
                tx.execute(
                    "UPDATE listen_later_album_tracks SET listened_at = COALESCE(listened_at, ?2) WHERE album_id = ?1",
                    params![&item_id, now],
                )?;
            } else {
                tx.execute("UPDATE listen_later_album_tracks SET listened_at = NULL WHERE album_id = ?1", params![&item_id])?;
            }
        }
        tx.commit()?;
        Ok(true)
    }

    /// Remove one entry from Listen Later (and its album tracks, if an album).
    pub fn remove_listen_later(&self, id: &str) -> Result<bool> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let kind_and_item: Option<(String, String)> = tx
            .query_row("SELECT kind, item_id FROM listen_later_items WHERE id = ?1", params![id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let Some((kind, item_id)) = kind_and_item else {
            return Ok(false);
        };
        tx.execute("DELETE FROM listen_later_items WHERE id = ?1", params![id])?;
        if kind == "album" {
            tx.execute("DELETE FROM listen_later_album_tracks WHERE album_id = ?1", params![&item_id])?;
        }
        tx.commit()?;
        Ok(true)
    }

    /// Delete every item in Listen Later that has already been marked listened.
    pub fn clear_listened_listen_later(&self) -> Result<usize> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "DELETE FROM listen_later_album_tracks
             WHERE album_id IN (SELECT item_id FROM listen_later_items WHERE kind = 'album' AND listened_at IS NOT NULL)",
            [],
        )?;
        let removed = tx.execute("DELETE FROM listen_later_items WHERE listened_at IS NOT NULL", [])?;
        tx.commit()?;
        Ok(removed)
    }
}

fn replace_album_tracks_tx(
    tx: &rusqlite::Transaction<'_>,
    album_id: &str,
    tracks: &[ListenLaterAlbumTrack],
    preserve_listened: bool,
) -> rusqlite::Result<()> {
    let prev: HashMap<String, i64> = if preserve_listened {
        let mut stmt = tx.prepare("SELECT video_id, listened_at FROM listen_later_album_tracks WHERE album_id = ?1 AND listened_at IS NOT NULL")?;
        stmt.query_map(params![album_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
            .collect::<std::result::Result<HashMap<_, _>, _>>()?
    } else {
        HashMap::new()
    };
    tx.execute("DELETE FROM listen_later_album_tracks WHERE album_id = ?1", params![album_id])?;
    let mut insert = tx.prepare(
        "INSERT OR REPLACE INTO listen_later_album_tracks
            (album_id, position, video_id, title, artist, artist_id, duration_secs, art_url, explicit, listened_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
    )?;
    for (idx, t) in tracks.iter().enumerate() {
        let listened_at = if preserve_listened {
            prev.get(&t.video_id).copied().or(t.listened_at)
        } else {
            None
        };
        insert.execute(params![
            album_id,
            idx as i32,
            &t.video_id,
            &t.title,
            &t.artist,
            &t.artist_id,
            t.duration_secs.map(i64::from),
            &t.art_url,
            t.explicit as i32,
            listened_at,
        ])?;
    }
    Ok(())
}

/// `s` in one case and one form, Unicode-wide: what case-insensitive comparison goes by
/// ("ß" as "SS", a final "ς" as "σ", an "É" typed as "E" and an accent as the one "É").
/// Canonical forms only, as Swift's `caseInsensitiveCompare`: "ﬁ" stays apart from "fi".
fn fold_case(s: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    s.nfd().collect::<String>().to_uppercase().to_lowercase().nfc().collect()
}

pub fn now_unix() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

// A numeric pair distinguishes normalized keys from legacy timestamp strings and
// preserves subsecond precision. Unparseable times keep their original identity.
#[derive(Clone, Copy, PartialEq, Eq, Hash, serde::Serialize)]
#[serde(untagged)]
enum TakeoutTime<'a> {
    Instant((i64, u32)),
    Raw(&'a str),
}

fn takeout_time(s: &str) -> TakeoutTime<'_> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(s.trim()) {
        TakeoutTime::Instant((dt.timestamp(), dt.timestamp_subsec_nanos()))
    } else if let Some(seconds) = parse_iso_timestamp(s) {
        TakeoutTime::Instant((seconds, 0))
    } else {
        TakeoutTime::Raw(s)
    }
}

pub fn parse_iso_timestamp(s: &str) -> Option<i64> {
    let s = s.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(dt.timestamp());
    }
    if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(s.trim_end_matches(" UTC"), "%Y-%m-%d %H:%M:%S") {
        return Some(naive.and_utc().timestamp());
    }
    smart_playlist::parse_date_start(s)
}

/// A capture's YouTube Music match (the app's track record, as JSON) as an input to index.
fn capture_input(json: &str) -> Option<TrackInput> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let text = |v: &serde_json::Value| v.as_str().map(str::to_owned);
    let artists: Vec<&str> = v["artists"].as_array().map(|a| a.iter().filter_map(|a| a["name"].as_str()).collect()).unwrap_or_default();
    let art = v["thumbs"].as_array().and_then(|t| t.iter().rev().find_map(|t| t["url"].as_str())).map(str::to_owned);
    Some(TrackInput {
        video_id: text(&v["id"]).filter(|id| !id.is_empty())?,
        title: text(&v["title"]).unwrap_or_default(),
        artist: artists.join(", "),
        album: text(&v["album"]["name"]),
        duration_secs: v["duration"].as_u64().map(|d| d as u32),
        art_url: art,
        is_upload: false,
        album_id: text(&v["album"]["id"]),
        artist_id: text(&v["artists"][0]["id"]),
        // Named beside a credit kept whole (an iPhone's match); else the first of a credit
        // read link by link. One name alone may be a whole credit ("Diplo & DJ Fresh").
        first_artist: text(&v["first_artist"]).or_else(|| (artists.len() > 1).then(|| artists[0].to_owned())),
    })
}

fn extract_video_id(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    for (k, v) in parsed.query_pairs() {
        if k == "v" && !v.is_empty() {
            return Some(v.into_owned());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn sqlite_roundtrip_tracks_folders_and_smart_playlists() {
        let db = LibraryDb::open_in_memory().unwrap();
        assert!(db.list_smart_playlists().unwrap().len() >= 4);

        let ts = parse_iso_timestamp("2025-07-04T18:30:00Z").unwrap();
        db.record_spotify_import(
            "vid123",
            "Groovy Track",
            "DJ Test",
            Some("Club EP"),
            Some(245),
            Some("https://example.com/art.jpg"),
            || Some(ts),
            Some(2025),
            Some("spotify:track:abc"),
            false,
        )
        .unwrap();

        let ytm_track = TrackInput {
            video_id: "vid123".to_owned(),
            title: "Groovy Track".to_owned(),
            artist: "DJ Test".to_owned(),
            ..Default::default()
        };
        db.upsert_track(&ytm_track, Some(true)).unwrap();
        let all = db.all_tracks().unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].liked_at, Some(ts));
        assert_eq!(all[0].release_year, Some(2025));

        db.upsert_folder("f-techno", "Techno", None, Some("spotify:user:x:folder:1")).unwrap();
        db.assign_playlist_to_folder("f-techno", "PL123").unwrap();
        let folders = db.list_folders().unwrap();
        assert_eq!(folders.len(), 1);
        assert_eq!(folders[0].playlist_ids, vec!["PL123"]);
    }

    #[test]
    fn loved_album_ratings_and_series_travel_in_the_sync_snapshot() {
        let db = LibraryDb::open_in_memory().unwrap();
        let t = TrackInput { video_id: "v1".into(), title: "Song".into(), artist: "A".into(), ..Default::default() };
        db.set_loved(&t, true).unwrap();
        let rec = &db.all_tracks().unwrap()[0];
        assert!(rec.liked_at.is_some() && rec.loved_at.is_some());
        assert!(db.loved_ids().unwrap().contains("v1"));
        // Unliking takes the love too.
        db.record_like_input(&t, false).unwrap();
        assert!(db.all_tracks().unwrap()[0].loved_at.is_none());
        db.set_loved(&t, true).unwrap();

        db.set_album_rating("MPREb_1", "Album", "A", 4).unwrap();
        db.set_album_rating("MPREb_2", "Other", "B", 2).unwrap();
        db.set_album_rating("MPREb_2", "Other", "B", 0).unwrap();
        assert_eq!(db.album_ratings().unwrap().iter().map(|r| (r.browse_id.as_str(), r.stars)).collect::<Vec<_>>(), [("MPREb_1", 4)]);

        assert!(db.like_on_add("PLx"));
        db.set_like_on_add("PLx", false).unwrap();
        assert!(!db.like_on_add("PLx"));
        assert!(db.like_on_add_off().unwrap().contains("PLx"));

        let series = crate::series::SmartSeries {
            id: "series-1".into(),
            name: "By month".into(),
            field: smart_playlist::RuleField::LikedDate,
            length: 1,
            unit: crate::series::WindowUnit::Months,
            anchor: "2026-01-01".into(),
            labels: Vec::new(),
            name_template: "{month} {year}".into(),
            year_rule: Default::default(),
            match_all: true,
            rules: Vec::new(),
            sort_by: smart_playlist::SortBy::LikedDate,
            sort_desc: true,
            limit: None,
            output: Default::default(),
            created_at: 1,
            updated_at: 1,
        };
        db.upsert_smart_series(&series).unwrap();
        let (changed, _) = db.update_series(now_unix(), None).unwrap();
        assert_eq!(changed.len(), 1);
        assert_eq!(db.update_series(now_unix(), None).unwrap().0.len(), 0);

        let invalid = SmartSeries { anchor: "2025-02-30".into(), ..series.clone() };
        let before = db.list_smart_playlists().unwrap();
        let error = db.save_smart_series(&invalid, now_unix(), None).unwrap_err();
        assert_eq!(error.downcast_ref(), Some(&crate::series::ExpansionError::InvalidAnchor));
        assert_eq!(db.list_smart_playlists().unwrap(), before);
        assert_eq!(db.list_smart_series().unwrap(), std::slice::from_ref(&series));

        let snap: SyncSnapshot = serde_json::from_str(&serde_json::to_string(&db.export_sync_snapshot().unwrap()).unwrap()).unwrap();
        let other = LibraryDb::open_in_memory().unwrap();
        other.merge_sync_snapshot(&snap).unwrap();
        assert!(other.loved_ids().unwrap().contains("v1"));
        assert_eq!(other.album_ratings().unwrap().len(), 1);
        assert_eq!(other.list_smart_series().unwrap(), [series]);
        // An older snapshot (without the new parts) still reads.
        let old: SyncSnapshot = serde_json::from_str(r#"{"version":1,"exported_at":0,"tracks":[],"smart_playlists":[],"folders":[]}"#).unwrap();
        assert!(old.album_ratings.is_empty());
    }

    #[test]
    fn undo_unlike_restores_the_original_love_and_like_dates() {
        let db = LibraryDb::open_in_memory().unwrap();
        let t = TrackInput { video_id: "love".into(), ..Default::default() };
        db.set_loved(&t, true).unwrap();
        db.restore_love_dates(&[("love".into(), (Some(10), 20))]).unwrap();
        let dates = db.love_dates("love").unwrap().unwrap();
        db.record_like_input(&t, false).unwrap();
        assert!(!db.loved_ids().unwrap().contains("love"));
        assert!(db.all_tracks().unwrap()[0].liked_at.is_none());
        db.restore_love_dates(&[("love".into(), dates)]).unwrap();
        assert_eq!(db.love_dates("love").unwrap(), Some((Some(10), 20)));
        assert!(db.loved_ids().unwrap().contains("love"));
    }

    #[test]
    fn snapshot_cannot_set_mirror_provenance_and_local_delete_retains_it() {
        let db = LibraryDb::open_in_memory().unwrap();
        let scope = ("account".to_owned(), "channel".to_owned());
        let mut p = db.list_smart_playlists().unwrap().remove(0);
        db.record_mirror_create(&scope, &p.id, "PLours").unwrap();
        p.ytm_mirror_playlist_id = Some("PLnotOurs".into());
        p.updated_at += 100;
        db.merge_sync_snapshot(&SyncSnapshot { smart_playlists: vec![p.clone()], ..Default::default() }).unwrap();
        assert!(db.list_smart_playlists().unwrap().iter().all(|p| p.ytm_mirror_playlist_id.is_none()));
        assert_eq!(db.smart_mirrors(&scope).unwrap()[0].playlist_id, "PLours");
        assert!(db.smart_mirrors(&(scope.0.clone(), "other channel".into())).unwrap().is_empty());
        assert!(db.smart_mirrors(&("other account".into(), scope.1.clone())).unwrap().is_empty());
        db.delete_smart_playlist(&p.id).unwrap();
        let rows = db.smart_mirrors(&scope).unwrap();
        assert_eq!(rows[0].playlist_id, "PLours");
        assert_eq!(rows[0].playlist_id, "PLours");
        db.forget_smart_mirror(&scope, &p.id).unwrap();
        assert!(db.smart_mirrors(&scope).unwrap().is_empty());
    }

    #[test]
    fn radio_snapshot_roundtrips_without_duplicate_captures_or_stations() {
        let from = LibraryDb::open_in_memory().unwrap();
        let capture = RadioCapture {
            id: "capture-1".into(),
            station: "NTS 1".into(),
            heard_at_ms: 30_000,
            title: "Track".into(),
            artist: "Artist".into(),
            track_json: Some(r#"{"id":"video-id","title":"Track","artists":[{"name":"Artist"}]}"#.into()),
            sure: true,
        };
        from.add_radio_capture(&capture).unwrap();
        from.add_radio_station("https://example.test/stream", "Station").unwrap();
        let wanted = from.radio_logos_wanted().unwrap().remove(0);
        assert!(from.set_radio_station_logo(&wanted, "https://example.test/logo.png").unwrap());

        let json = serde_json::to_string(&from.export_sync_snapshot().unwrap()).unwrap();
        let snapshot = serde_json::from_str(&json).unwrap();
        let to = LibraryDb::open_in_memory().unwrap();
        to.merge_sync_snapshot(&snapshot).unwrap();
        to.merge_sync_snapshot(&snapshot).unwrap();
        assert_eq!(to.radio_captures(10).unwrap(), [capture]);
        assert_eq!(to.radio_stations().unwrap(), from.radio_stations().unwrap());
        assert_eq!(to.radio_stations().unwrap().len(), 1);
        assert_eq!(to.radio_stations().unwrap()[0].logo.as_deref(), Some("https://example.test/logo.png"));
        assert_eq!(
            to.library(0).unwrap().origins["video-id"],
            [Origin { source: Source::Radio, name: "NTS 1".into() }]
        );
    }

    #[test]
    fn follows_sync_with_the_latest_change_winning() {
        use crate::radio::follow::Follow;
        use crate::radio::shows::Show;
        let nts = "https://stream-relay-geo.ntslive.net/stream";
        let show = Show { title: "THE EARLY BIRD SHOW".into(), hosts: Some("JACK ROLLO".into()), key: Some("ebs".into()), ..Default::default() };
        let mac = LibraryDb::open_in_memory().unwrap();
        let phone = LibraryDb::open_in_memory().unwrap();
        let f = Follow::new(nts, "NTS 1", &show, 100).unwrap();
        assert!(mac.set_radio_follow(&f).unwrap());
        phone.merge_sync_snapshot(&mac.export_sync_snapshot().unwrap()).unwrap();
        assert_eq!(phone.radio_follows().unwrap(), std::slice::from_ref(&f));
        // Unfollowed on the phone later: the Mac's older follow doesn't bring it back, and
        // the unfollow reaches the Mac.
        let off = Follow { following: false, updated_at_ms: 200, ..f.clone() };
        phone.set_radio_follow(&off).unwrap();
        phone.merge_sync_snapshot(&mac.export_sync_snapshot().unwrap()).unwrap();
        assert_eq!(phone.radio_follows().unwrap(), std::slice::from_ref(&off));
        assert!(!phone.set_radio_follow(&f).unwrap());
        mac.merge_sync_snapshot(&phone.export_sync_snapshot().unwrap()).unwrap();
        assert_eq!(mac.radio_follows().unwrap(), [off]);
    }

    #[test]
    fn one_series_followed_on_two_devices_syncs_as_one_follow() {
        use crate::radio::follow::{Follow, FollowedAs};
        use crate::radio::shows::Show;
        let nts = "https://stream-relay-geo.ntslive.net/stream";
        let episode = |host: &str, key: &str| Show { title: format!("THE EARLY BIRD SHOW W/ {host}"), key: Some(key.into()), ..Default::default() };
        let mac = LibraryDb::open_in_memory().unwrap();
        let phone = LibraryDb::open_in_memory().unwrap();
        // Maria's episode followed on the Mac, Jack's on the phone: the same show.
        let maria = Follow::new(nts, "NTS 1", &episode("MARIA SOMERVILLE", "early-bird-show-maria-somerville"), 100).unwrap();
        let jack = Follow::new(nts, "NTS 1", &episode("JACK ROLLO", "early-bird-show-jack-rollo"), 150).unwrap();
        mac.set_radio_follow(&maria).unwrap();
        phone.set_radio_follow(&jack).unwrap();
        mac.merge_sync_snapshot(&phone.export_sync_snapshot().unwrap()).unwrap();
        // Jack's, the later, knowing Maria's too.
        let one = Follow { also: vec![FollowedAs { key: maria.key.clone(), title: maria.title.clone() }], ..jack.clone() };
        assert_eq!(mac.radio_follows().unwrap(), std::slice::from_ref(&one));
        // A snapshot from a version that kept them by host: the same one follow.
        let mut old = phone.export_sync_snapshot().unwrap();
        old.radio_follows = vec![
            Follow { id: "nts:early-bird-show-maria-somerville".into(), key: Some("early-bird-show-maria-somerville".into()), ..maria.clone() },
            Follow { id: "nts:early-bird-show-jack-rollo".into(), key: Some("early-bird-show-jack-rollo".into()), ..jack.clone() },
        ];
        mac.merge_sync_snapshot(&old).unwrap();
        assert_eq!(mac.radio_follows().unwrap(), std::slice::from_ref(&one));
        // Unfollowed on the Mac: nothing of it is followed, there or, once synced, on the phone.
        mac.set_radio_follow(&Follow { following: false, updated_at_ms: 200, ..maria }).unwrap();
        assert!(mac.radio_follows().unwrap().iter().all(|f| !f.following));
        phone.merge_sync_snapshot(&mac.export_sync_snapshot().unwrap()).unwrap();
        assert!(phone.radio_follows().unwrap().iter().all(|f| !f.following));
        assert_eq!(phone.radio_follows().unwrap().len(), 1);
    }

    /// The review's case: Rhythm Section followed by its long title on the Mac and its
    /// short one on the phone. Synced either way, it's one follow; unfollowed by it on
    /// either, neither title's airings alert on either.
    #[test]
    fn one_show_followed_by_two_titles_syncs_as_one_follow() {
        use crate::radio::follow::{Ahead, Follow, Schedule, plan};
        use crate::radio::shows::{Lineup, Show};
        let nts = "https://stream-relay-geo.ntslive.net/stream";
        let h = 3_600_000;
        let airing = |title: &str, start: i64| Show { title: title.into(), key: Some("rhythmsection".into()), start_ms: start, end_ms: start + h, ..Default::default() };
        let (long, short) = (airing("BRADLEY ZERO PRESENTS: RHYTHM SECTION", 10 * h), airing("Rhythm Section w/ Bradley Zero", 178 * h));
        let schedule = Schedule { lineup: Lineup { shows: vec![long.clone(), short.clone()], ..Default::default() }, complete: true, ..Default::default() };
        let alerts = |db: &LibraryDb| plan(&db.radio_follows().unwrap(), &[Ahead { url: nts, name: "NTS 1", schedule: &schedule }], 0, false, 64);

        let mac = LibraryDb::open_in_memory().unwrap();
        let phone = LibraryDb::open_in_memory().unwrap();
        mac.set_radio_follow(&Follow::new(nts, "NTS 1", &long, 100).unwrap()).unwrap();
        phone.set_radio_follow(&Follow::new(nts, "NTS 1", &short, 150).unwrap()).unwrap();
        mac.merge_sync_snapshot(&phone.export_sync_snapshot().unwrap()).unwrap();
        phone.merge_sync_snapshot(&mac.export_sync_snapshot().unwrap()).unwrap();
        for db in [&mac, &phone] {
            let follows = db.radio_follows().unwrap();
            assert_eq!(follows.len(), 1);
            let rows: i64 = db.conn.lock().unwrap().query_row("SELECT COUNT(*) FROM radio_follows", [], |r| r.get(0)).unwrap();
            assert_eq!(rows, 1);
            assert_eq!(alerts(db).alerts.iter().map(|a| a.start_ms).collect::<Vec<_>>(), [long.start_ms, short.start_ms]);
        }
        let pending: Vec<String> = alerts(&phone).alerts.iter().map(|a| a.id.clone()).collect();

        // Unfollowed on the Mac, by its one row: no alert for either title, there or on the
        // phone once synced.
        let one = mac.radio_follows().unwrap().remove(0);
        assert!(mac.set_radio_follow(&Follow { following: false, updated_at_ms: 200, ..one }).unwrap());
        phone.merge_sync_snapshot(&mac.export_sync_snapshot().unwrap()).unwrap();
        for db in [&mac, &phone] {
            assert!(alerts(db).alerts.is_empty());
            assert_eq!(alerts(db).reconcile(&pending).remove, pending);
            assert_eq!(db.radio_follows().unwrap().len(), 1);
        }
        // The Mac's older follow of the long title, synced again, doesn't bring it back.
        phone.set_radio_follow(&Follow::new(nts, "NTS 1", &long, 100).unwrap()).unwrap();
        assert!(alerts(&phone).alerts.is_empty());
    }

    /// The fourth review's case: three snapshots, each from a device that followed one of
    /// Bradley Zero's two titles under `rhythmsection` or another show called just "Rhythm
    /// Section", imported in each of the six orders: the same rows and the same airings
    /// planned every time, the other show's among them; unfollowed by its row, none, on
    /// every device, whatever comes in after.
    #[test]
    fn follows_imported_in_any_order_are_kept_the_same() {
        use crate::radio::follow::{Ahead, Follow, Schedule, plan};
        use crate::radio::shows::{Lineup, Show};
        let (nts1, nts2) = ("https://stream-relay-geo.ntslive.net/stream", "https://stream-relay-geo.ntslive.net/stream2");
        let h = 3_600_000;
        let airing = |title: &str, key: &str, start: i64| Show { title: title.into(), key: Some(key.into()), start_ms: start, end_ms: start + h, ..Default::default() };
        let long = airing("BRADLEY ZERO PRESENTS: RHYTHM SECTION", "rhythmsection", 10 * h);
        let short = airing("Rhythm Section w/ Bradley Zero", "rhythmsection", 34 * h);
        let separate = airing("Rhythm Section", "rhythm-section-other", 58 * h);
        let snapshot = |url: &str, show: &Show, at: i64| {
            let db = LibraryDb::open_in_memory().unwrap();
            db.set_radio_follow(&Follow::new(url, "NTS", show, at).unwrap()).unwrap();
            db.export_sync_snapshot().unwrap()
        };
        let snapshots = [snapshot(nts1, &long, 100), snapshot(nts2, &short, 200), snapshot(nts1, &separate, 150)];
        let schedule = Schedule { lineup: Lineup { shows: vec![long.clone(), short.clone(), separate.clone()], ..Default::default() }, complete: true, ..Default::default() };
        let planned = |db: &LibraryDb| plan(&db.radio_follows().unwrap(), &[Ahead { url: nts1, name: "NTS 1", schedule: &schedule }], 0, false, 64);
        let orders = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];
        let rows = |db: &LibraryDb| {
            let conn = db.conn.lock().unwrap();
            let mut stmt = conn.prepare("SELECT id, follow_json, updated_at_ms FROM radio_follows ORDER BY id").unwrap();
            stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?))).unwrap().collect::<std::result::Result<Vec<_>, _>>().unwrap()
        };
        let mut devices = Vec::new();
        for order in orders {
            let db = LibraryDb::open_in_memory().unwrap();
            for i in order {
                db.merge_sync_snapshot(&snapshots[i]).unwrap();
            }
            devices.push(db);
        }
        let first = rows(&devices[0]);
        assert_eq!(first.len(), 1);
        let ids: Vec<String> = planned(&devices[0]).alerts.iter().map(|a| a.id.clone()).collect();
        assert_eq!(planned(&devices[0]).alerts.iter().map(|a| a.start_ms).collect::<Vec<_>>(), [long.start_ms, short.start_ms, separate.start_ms]);
        for (db, order) in devices.iter().zip(orders) {
            assert_eq!(rows(db), first, "{order:?}");
            assert_eq!(planned(db).alerts.iter().map(|a| a.id.clone()).collect::<Vec<_>>(), ids, "{order:?}");
        }

        // Unfollowed on one device by its one row: nothing alerts there; and on each of the
        // others once synced, whatever older follow of any of them comes in after.
        let row = devices[0].radio_follows().unwrap().remove(0);
        assert!(devices[0].set_radio_follow(&Follow { following: false, updated_at_ms: 300, ..row }).unwrap());
        assert!(planned(&devices[0]).alerts.is_empty());
        assert_eq!(planned(&devices[0]).reconcile(&ids).remove, ids);
        let tombstone = devices[0].export_sync_snapshot().unwrap();
        for (db, order) in devices.iter().zip(orders).skip(1) {
            db.merge_sync_snapshot(&tombstone).unwrap();
            for i in order {
                db.merge_sync_snapshot(&snapshots[i]).unwrap();
            }
            assert!(planned(db).alerts.is_empty(), "{order:?}");
            assert_eq!(rows(db), rows(&devices[0]), "{order:?}");
        }
        // A device that only ever had the other show's follow: off too.
        let other = LibraryDb::open_in_memory().unwrap();
        other.merge_sync_snapshot(&snapshots[2]).unwrap();
        other.merge_sync_snapshot(&tombstone).unwrap();
        assert!(planned(&other).alerts.is_empty() && other.radio_follows().unwrap().len() == 1);
    }

    /// The fourth review's case: a follow's write failing partway (its insert, here) leaves
    /// what was kept as it was, unfollow, follow, import and migration alike.
    #[test]
    fn a_follow_write_failing_keeps_what_was_kept() {
        use crate::radio::follow::Follow;
        use crate::radio::shows::Show;
        let nts = "https://stream-relay-geo.ntslive.net/stream";
        let show = |title: &str, key: &str| Show { title: title.into(), key: Some(key.into()), ..Default::default() };
        let db = LibraryDb::open_in_memory().unwrap();
        let f = Follow::new(nts, "NTS 1", &show("BRADLEY ZERO PRESENTS: RHYTHM SECTION", "rhythmsection"), 100).unwrap();
        assert!(db.set_radio_follow(&f).unwrap());
        let before = db.radio_follows().unwrap();
        db.conn.lock().unwrap().execute_batch("CREATE TEMP TRIGGER fail_follow BEFORE INSERT ON radio_follows BEGIN SELECT RAISE(ABORT, 'injected'); END;").unwrap();
        assert!(db.set_radio_follow(&Follow { following: false, updated_at_ms: 200, ..f.clone() }).is_err());
        assert_eq!(db.radio_follows().unwrap(), before);
        assert!(db.set_radio_follow(&Follow::new(nts, "NTS 1", &show("Rhythm Section w/ Bradley Zero", "rhythmsection"), 300).unwrap()).is_err());
        assert_eq!(db.radio_follows().unwrap(), before);
        let other = LibraryDb::open_in_memory().unwrap();
        other.set_radio_follow(&Follow::new(nts, "NTS 1", &show("The Early Bird Show", "ebs"), 300).unwrap()).unwrap();
        assert!(db.merge_sync_snapshot(&other.export_sync_snapshot().unwrap()).is_err());
        assert_eq!(db.radio_follows().unwrap(), before);
        let tx_failed = {
            let mut conn = db.conn.lock().unwrap();
            let tx = conn.transaction().unwrap();
            let failed = LibraryDb::keep_radio_follows(&tx, &[], None).is_err();
            drop(tx);
            failed
        };
        assert!(tx_failed);
        assert_eq!(db.radio_follows().unwrap(), before);
        // Once writes work again, the unfollow is kept.
        db.conn.lock().unwrap().execute_batch("DROP TRIGGER fail_follow;").unwrap();
        assert!(db.set_radio_follow(&Follow { following: false, updated_at_ms: 200, ..f }).unwrap());
        assert!(db.radio_follows().unwrap().iter().all(|f| !f.following));
    }

    /// The fifth review's case: a row this version can't read (a later one's) stays as it
    /// is through an unrelated follow, unfollow, import and the migration; the import and the
    /// migration write no follow at all meanwhile, and the rest of the sync goes on.
    #[test]
    fn a_follow_row_not_read_is_left_as_it_is() {
        use crate::radio::follow::Follow;
        use crate::radio::shows::Show;
        let dir = std::env::temp_dir().join(format!("ytm-follows-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let nts = "https://stream-relay-geo.ntslive.net/stream";
        let show = |title: &str, key: &str| Show { title: title.into(), key: Some(key.into()), ..Default::default() };
        let unknown = ("nts:future-show".to_owned(), r#"{"id":"nts:future-show","shape":"a later version's"}"#.to_owned(), 50_i64);
        let row = |db: &LibraryDb| {
            db.conn.lock().unwrap().query_row("SELECT id, follow_json, updated_at_ms FROM radio_follows WHERE id = ?1", params![unknown.0], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional().unwrap()
        };
        {
            let db = LibraryDb::open(&dir).unwrap();
            db.conn.lock().unwrap().execute("INSERT INTO radio_follows (id, follow_json, updated_at_ms) VALUES (?1, ?2, ?3)", params![unknown.0, unknown.1, unknown.2]).unwrap();
            // An unrelated follow imported, then one followed and unfollowed here.
            let other = LibraryDb::open_in_memory().unwrap();
            other.set_radio_follow(&Follow::new(nts, "NTS 1", &show("The Early Bird Show", "ebs"), 100).unwrap()).unwrap();
            other.add_radio_station("https://example.test/stream", "Station").unwrap();
            db.merge_sync_snapshot(&other.export_sync_snapshot().unwrap()).unwrap();
            assert_eq!(row(&db), Some(unknown.clone()));
            assert!(db.radio_follows().unwrap().is_empty());
            assert_eq!(db.radio_stations().unwrap().len(), 1);
            let f = Follow::new(nts, "NTS 1", &show("Rhythm Section", "rhythmsection"), 200).unwrap();
            assert!(db.set_radio_follow(&f).unwrap());
            assert!(db.set_radio_follow(&Follow { following: false, updated_at_ms: 300, ..f }).unwrap());
            assert_eq!(row(&db), Some(unknown.clone()));
            assert_eq!(db.radio_follows().unwrap().len(), 1);
            db.conn.lock().unwrap().execute("DELETE FROM library_migrations WHERE name = 'radio_follow_series_v4'", []).unwrap();
        }
        // The migration, again.
        let db = LibraryDb::open(&dir).unwrap();
        assert_eq!(row(&db), Some(unknown.clone()));
        let rows: i64 = db.conn.lock().unwrap().query_row("SELECT COUNT(*) FROM radio_follows", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 2);
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The seventh review's cases: a row this version can't read, by one of the IDs a show
    /// is known by. A snapshot can't bring the show back under another (its `also`), nor a
    /// migration; a group known by it at all is hidden; with no such row, an import goes as
    /// it always did; a follow made here still takes the ID over.
    #[test]
    fn a_follow_row_not_read_holds_its_show_under_any_id() {
        use crate::radio::follow::{Ahead, Follow, Schedule, plan};
        use crate::radio::shows::{Lineup, Show};
        let nts = "https://stream-relay-geo.ntslive.net/stream";
        let h = 3_600_000;
        let airing = |title: &str, start: i64| Show { title: title.into(), key: Some("rhythmsection".into()), start_ms: start, end_ms: start + h, ..Default::default() };
        let (long, short) = (airing("BRADLEY ZERO PRESENTS: RHYTHM SECTION", 10 * h), airing("Rhythm Section", 34 * h));
        let schedule = Schedule { lineup: Lineup { shows: vec![long.clone(), short.clone()], ..Default::default() }, complete: true, ..Default::default() };
        let planned = |db: &LibraryDb| plan(&db.radio_follows().unwrap(), &[Ahead { url: nts, name: "NTS 1", schedule: &schedule }], 0, false, 64).alerts.len();
        let (long_id, short_id) = (Follow::new(nts, "NTS 1", &long, 0).unwrap().id, Follow::new(nts, "NTS 1", &short, 0).unwrap().id);
        let unreadable = |id: &str| (id.to_owned(), format!(r#"{{"id":"{id}","following":false,"shape":"a later version's"}}"#), 9_999_i64);
        let all_rows = |db: &LibraryDb| -> Vec<(String, String, i64)> {
            let conn = db.conn.lock().unwrap();
            let mut stmt = conn.prepare("SELECT id, follow_json, updated_at_ms FROM radio_follows ORDER BY id").unwrap();
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().collect::<std::result::Result<Vec<_>, _>>().unwrap()
        };
        let seed = |db: &LibraryDb, row: &(String, String, i64)| {
            db.conn.lock().unwrap().execute("INSERT INTO radio_follows (id, follow_json, updated_at_ms) VALUES (?1, ?2, ?3)", params![row.0, row.1, row.2]).unwrap();
        };
        // The snapshot at 251: one follow called by the long title, the short one's ID in its `also`.
        let mac = LibraryDb::open_in_memory().unwrap();
        mac.set_radio_follow(&Follow::new(nts, "NTS 1", &long, 250).unwrap()).unwrap();
        mac.set_radio_follow(&Follow::new(nts, "NTS 1", &short, 251).unwrap()).unwrap();
        let merged = mac.export_sync_snapshot().unwrap();
        assert_eq!(merged.radio_follows.len(), 1);
        assert_eq!(merged.radio_follows[0].id, long_id);
        assert!(merged.radio_follows[0].ids().contains(&short_id));

        // The short title's tombstone unreadable at 9999: the snapshot is ignored entirely.
        let phone = LibraryDb::open_in_memory().unwrap();
        let held = unreadable(&short_id);
        seed(&phone, &held);
        let before = all_rows(&phone);
        let exported = phone.export_sync_snapshot().unwrap().radio_follows;
        phone.merge_sync_snapshot(&merged).unwrap();
        assert_eq!(all_rows(&phone), before);
        assert!(phone.radio_follows().unwrap().is_empty());
        assert_eq!(planned(&phone), 0);
        assert_eq!(phone.export_sync_snapshot().unwrap().radio_follows, exported);
        // A group known by the held ID at all is hidden, called by whichever title: as
        // here, kept before the row came.
        let kept = LibraryDb::open_in_memory().unwrap();
        kept.merge_sync_snapshot(&merged).unwrap();
        assert_eq!(kept.radio_follows().unwrap().len(), 1);
        seed(&kept, &held);
        assert!(kept.radio_follows().unwrap().is_empty() && kept.export_sync_snapshot().unwrap().radio_follows.is_empty());
        assert_eq!(planned(&kept), 0);
        // A follow made here takes the ID over: kept as one, shown and alerting again.
        assert!(kept.set_radio_follow(&Follow::new(nts, "NTS 1", &short, 10_000).unwrap()).unwrap());
        let now = kept.radio_follows().unwrap();
        assert!(now.len() == 1 && now[0].following && now[0].ids().contains(&long_id));
        assert!(all_rows(&kept).iter().all(|(_, json, _)| serde_json::from_str::<Follow>(json).is_ok()));
        assert_eq!(planned(&kept), 2);

        // The other way round: the long title's held, the short one followed here. The
        // snapshot that links them isn't imported, so the short one stays as it was, shown
        // and alerting (for its own title's airings), as it was here before.
        let reverse = LibraryDb::open_in_memory().unwrap();
        reverse.set_radio_follow(&Follow::new(nts, "NTS 1", &short, 100).unwrap()).unwrap();
        seed(&reverse, &unreadable(&long_id));
        let before = all_rows(&reverse);
        reverse.merge_sync_snapshot(&merged).unwrap();
        assert_eq!(all_rows(&reverse), before);
        let shown = reverse.radio_follows().unwrap();
        assert!(shown.len() == 1 && shown[0].id == short_id && !shown[0].ids().contains(&long_id));
        assert!(planned(&reverse) > 0);

        // With no row it can't read, the same snapshot imports as it always did.
        let clean = LibraryDb::open_in_memory().unwrap();
        clean.set_radio_follow(&Follow::new(nts, "NTS 1", &short, 100).unwrap()).unwrap();
        clean.merge_sync_snapshot(&merged).unwrap();
        assert_eq!(clean.radio_follows().unwrap(), merged.radio_follows);
        assert_eq!(planned(&clean), 2);
    }

    /// The migration, run again with a row this version can't read: no follow row written
    /// or removed, the old way's left for a version that can read them all.
    #[test]
    fn the_follow_migration_waits_while_a_row_is_not_read() {
        let dir = std::env::temp_dir().join(format!("ytm-follows-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let nts = "https://stream-relay-geo.ntslive.net/stream";
        let rows = |db: &LibraryDb| -> Vec<(String, String, i64)> {
            let conn = db.conn.lock().unwrap();
            let mut stmt = conn.prepare("SELECT id, follow_json, updated_at_ms FROM radio_follows ORDER BY id").unwrap();
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().collect::<std::result::Result<Vec<_>, _>>().unwrap()
        };
        let before = {
            let db = LibraryDb::open(&dir).unwrap();
            let conn = db.conn.lock().unwrap();
            for (id, key, title) in [("nts:early-bird-show-maria-somerville", "early-bird-show-maria-somerville", "The Early Bird Show"), ("nts:early-bird-show-jack-rollo", "early-bird-show-jack-rollo", "The Early Bird Show")] {
                let json = serde_json::json!({"id": id, "network": "nts", "key": key, "title_key": "the early bird show", "title": title,
                    "station_url": nts, "station_name": "NTS 1", "updated_at_ms": 100, "following": true});
                conn.execute("INSERT INTO radio_follows (id, follow_json, updated_at_ms) VALUES (?1, ?2, 100)", params![id, json.to_string()]).unwrap();
            }
            conn.execute("INSERT INTO radio_follows (id, follow_json, updated_at_ms) VALUES ('nts:title:other', '{\"later\":true}', 9999)", []).unwrap();
            conn.execute("DELETE FROM library_migrations WHERE name = 'radio_follow_series_v4'", []).unwrap();
            drop(conn);
            rows(&db)
        };
        let db = LibraryDb::open(&dir).unwrap();
        assert_eq!(rows(&db), before);
        assert_eq!(before.len(), 3);
        // Read all the same, as one.
        assert_eq!(db.radio_follows().unwrap().len(), 1);
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The sixth review's cases: a row this version can't read, a later unfollow at 9999,
    /// by the ID an older follow would be kept by. Neither a sync bringing that follow at
    /// 250 nor the migration run again with it kept the old way replaces the row or brings
    /// the follow back; a follow or unfollow made here does.
    #[test]
    fn a_follow_row_not_read_has_the_say_over_its_id_but_here() {
        use crate::radio::follow::Follow;
        use crate::radio::shows::Show;
        let dir = std::env::temp_dir().join(format!("ytm-follows-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let nts = "https://stream-relay-geo.ntslive.net/stream";
        let rhythm = Show { title: "Rhythm Section".into(), key: Some("rhythmsection".into()), ..Default::default() };
        let id = Follow::new(nts, "NTS 1", &rhythm, 0).unwrap().id;
        let later = (id.clone(), format!(r#"{{"id":"{id}","following":false,"shape":"a later version's"}}"#), 9_999_i64);
        let row = |db: &LibraryDb, id: &str| -> Option<(String, String, i64)> {
            db.conn.lock().unwrap().query_row("SELECT id, follow_json, updated_at_ms FROM radio_follows WHERE id = ?1", params![id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional().unwrap()
        };
        let legacy_id = "nts:rhythmsection";
        {
            let db = LibraryDb::open(&dir).unwrap();
            db.conn.lock().unwrap().execute("INSERT INTO radio_follows (id, follow_json, updated_at_ms) VALUES (?1, ?2, ?3)", params![later.0, later.1, later.2]).unwrap();
            // A sync bringing the follow, older, at 250.
            let other = LibraryDb::open_in_memory().unwrap();
            other.set_radio_follow(&Follow::new(nts, "NTS 1", &rhythm, 250).unwrap()).unwrap();
            db.merge_sync_snapshot(&other.export_sync_snapshot().unwrap()).unwrap();
            assert_eq!(row(&db, &id), Some(later.clone()));
            assert!(db.radio_follows().unwrap().is_empty());
            // Kept the old way, by NTS's ID, at 250, and not migrated yet.
            let json = serde_json::json!({"id": legacy_id, "network": "nts", "key": "rhythmsection", "title_key": "rhythm section",
                "title": "Rhythm Section", "station_url": nts, "station_name": "NTS 1", "updated_at_ms": 250, "following": true});
            let conn = db.conn.lock().unwrap();
            conn.execute("INSERT INTO radio_follows (id, follow_json, updated_at_ms) VALUES (?1, ?2, 250)", params![legacy_id, json.to_string()]).unwrap();
            conn.execute("DELETE FROM library_migrations WHERE name = 'radio_follow_series_v4'", []).unwrap();
        }
        let db = LibraryDb::open(&dir).unwrap();
        assert_eq!(row(&db, &id), Some(later.clone()));
        assert!(row(&db, legacy_id).is_some(), "what's read for it stays as it was too");
        assert!(db.radio_follows().unwrap().is_empty());
        assert!(db.export_sync_snapshot().unwrap().radio_follows.is_empty());
        // Followed here: that has the say, and it's kept as one with the old way's.
        let here = Follow::new(nts, "NTS 1", &rhythm, 10_000).unwrap();
        assert!(db.set_radio_follow(&here).unwrap());
        let (_, json, at) = row(&db, &id).unwrap();
        assert_eq!((serde_json::from_str::<Follow>(&json).unwrap().following, at), (true, 10_000));
        assert!(row(&db, legacy_id).is_none());
        assert_eq!(db.radio_follows().unwrap().len(), 1);
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn follows_kept_by_host_open_as_one_per_series() {
        let dir = std::env::temp_dir().join(format!("ytm-follows-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        {
            let db = LibraryDb::open(&dir).unwrap();
            // As earlier versions kept them, and as if they hadn't been migrated yet: NTS's
            // by their host's show's ID, Worldwide FM's by Radiocult's slot, or by a title
            // with what's in brackets after it.
            let conn = db.conn.lock().unwrap();
            let nts = "https://stream-relay-geo.ntslive.net/stream";
            let wwfm = "https://worldwide-fm.radiocult.fm/stream";
            for (id, key, title, title_key, at, following) in [
                ("nts:early-bird-show-maria-somerville", Some("early-bird-show-maria-somerville"), "THE EARLY BIRD SHOW", "the early bird show", 100, true),
                ("nts:early-bird-show-jack-rollo", Some("early-bird-show-jack-rollo"), "The Early Bird Show", "the early bird show", 300, false),
                ("nts:rhythmsection", Some("rhythmsection"), "Rhythm Section", "rhythm section", 50, true),
                ("nts:title:bradley zero presents: rhythm section", Some("rhythmsection"), "BRADLEY ZERO PRESENTS: RHYTHM SECTION", "bradley zero presents: rhythm section", 40, true),
                ("radiocult:worldwide-fm:slot-miche", Some("slot-miche"), "Miche", "miche", 60, true),
                ("radiocult:worldwide-fm:title:miche (live from djoon)", None, "Miche (Live From DJOON)", "miche (live from djoon)", 70, true),
            ] {
                let (network, url) = if id.starts_with("nts") { ("nts", nts) } else { ("radiocult:worldwide-fm", wwfm) };
                let json = serde_json::json!({"id": id, "network": network, "key": key, "title_key": title_key,
                    "title": title, "station_url": url, "station_name": "Radio", "updated_at_ms": at, "following": following});
                conn.execute("INSERT INTO radio_follows (id, follow_json, updated_at_ms) VALUES (?1, ?2, ?3)", params![id, json.to_string(), at]).unwrap();
            }
            conn.execute("DELETE FROM library_migrations WHERE name = 'radio_follow_series_v4'", []).unwrap();
        }
        let db = LibraryDb::open(&dir).unwrap();
        let follows = db.radio_follows().unwrap();
        let ids: Vec<(&str, bool)> = follows.iter().map(|f| (f.id.as_str(), f.following)).collect();
        assert_eq!(ids, [("nts:title:bradley zero presents: rhythm section", true), ("radiocult:worldwide-fm:title:miche", true), ("nts:title:the early bird show", false)]);
        // Each keeps the ID it was followed from, and its latest change; Rhythm Section's
        // two titles are one follow.
        assert_eq!(follows[1].updated_at_ms, 70);
        assert_eq!(follows[0].key.as_deref(), Some("rhythmsection"));
        let rows: i64 = db.conn.lock().unwrap().query_row("SELECT COUNT(*) FROM radio_follows", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 3);
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_profile_from_before_follows_opens_with_none() {
        let dir = std::env::temp_dir().join(format!("ytm-follows-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        {
            let db = LibraryDb::open(&dir).unwrap();
            db.add_radio_station("https://example.test/stream", "Kept").unwrap();
            // As a profile from before follows were kept.
            db.conn.lock().unwrap().execute_batch("DROP TABLE radio_follows;").unwrap();
        }
        let db = LibraryDb::open(&dir).unwrap();
        assert!(db.radio_follows().unwrap().is_empty());
        assert_eq!(db.radio_stations().unwrap()[0].name, "Kept");
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_legacy_snapshot_imports_without_affecting_local_radio_rows() {
        let old: SyncSnapshot = serde_json::from_str(r#"{"version":1,"exported_at":0,"tracks":[],"smart_playlists":[],"folders":[]}"#).unwrap();
        assert!(old.radio_captures.is_empty());
        assert!(old.radio_stations.is_empty());
        let db = LibraryDb::open_in_memory().unwrap();
        db.add_radio_station("https://example.test/stream", "Local").unwrap();
        db.merge_sync_snapshot(&old).unwrap();
        assert_eq!(db.radio_stations().unwrap()[0].name, "Local");
    }

    #[test]
    fn cyclic_snapshot_rolls_back_and_even_negated_cycles_fail_closed() {
        use smart_playlist::{Evaluator, Node, Rule, RuleField, RuleOp};
        let db = LibraryDb::open_in_memory().unwrap();
        let template = smart_playlist::starter_presets(0).remove(0);
        let playlist = |id: &str, target: &str| SmartPlaylist {
            id: id.into(),
            rules: vec![Node::Rule(Rule { field: RuleField::Playlist, op: RuleOp::IsIn, value: target.into(), value2: String::new(), negate: true })],
            ..template.clone()
        };
        let a = playlist("sp-a", "sp-b");
        let b = playlist("sp-b", "sp-a");
        let before = db.list_smart_playlists().unwrap();
        let snap = SyncSnapshot { smart_playlists: vec![a.clone(), b.clone()], ..Default::default() };
        assert!(db.merge_sync_snapshot(&snap).is_err());
        assert_eq!(db.list_smart_playlists().unwrap(), before);
        db.upsert_smart_playlist(&a).unwrap();
        assert!(db.upsert_smart_playlist(&b).is_err());
        let mut window = template.clone();
        window.id = "ss-kept@2026-01-01".into();
        db.upsert_smart_playlist(&window).unwrap();
        assert!(db.save_smart_playlist(&b, Some("ss-kept")).is_err());
        assert!(db.list_smart_playlists().unwrap().iter().any(|p| p.id == window.id));
        db.upsert_track(&TrackInput { video_id: "v1".into(), ..Default::default() }, None).unwrap();
        let mut lib = db.library(0).unwrap();
        lib.smart.push(b);
        assert!(Evaluator::new(&lib, 0).playlist(&a).is_err());
        assert!(smart_playlist::evaluate(&a, &lib, 0).is_empty());
    }

    /// A song keeps its artist's id while its credit stays, an upsert without one leaves it,
    /// and a new credit without an id drops the old one (it named someone else).
    #[test]
    fn a_songs_artist_id_follows_its_credit() {
        let db = LibraryDb::open_in_memory().unwrap();
        let id = |db: &LibraryDb| db.all_tracks().unwrap()[0].artist_id.clone();
        let song = |artist: &str, artist_id: Option<&str>| TrackInput {
            video_id: "v1".into(), title: "EARFQUAKE".into(), artist: artist.into(), artist_id: artist_id.map(str::to_owned), ..Default::default()
        };
        db.upsert_track(&song("Tyler, The Creator", Some("UCsQBsZJltmLzlsJNG7HevBg")), None).unwrap();
        assert_eq!(id(&db).as_deref(), Some("UCsQBsZJltmLzlsJNG7HevBg"));
        db.upsert_track(&song("Tyler, The Creator", None), None).unwrap();
        assert_eq!(id(&db).as_deref(), Some("UCsQBsZJltmLzlsJNG7HevBg"));
        db.upsert_track(&song("Someone Else", None), None).unwrap();
        assert_eq!(id(&db), None);
        // A sync snapshot brings it too.
        let other = LibraryDb::open_in_memory().unwrap();
        other.upsert_track(&song("Someone Else", Some("UCother")), None).unwrap();
        db.merge_sync_snapshot(&other.export_sync_snapshot().unwrap()).unwrap();
        assert_eq!(id(&db).as_deref(), Some("UCother"));
    }

    /// Names match by the table the iPhone's probe runs too, so both agree on which first
    /// artist a credit keeps.
    #[test]
    fn artist_names_match_as_the_shared_table_says() {
        let table: serde_json::Value = serde_json::from_str(include_str!("../testdata/artist_names.json")).unwrap();
        let rows = |k: &str| table[k].as_array().unwrap().iter().map(|r| (r[0].as_str().unwrap(), r[1].as_str().unwrap(), r[2].as_bool().unwrap())).collect::<Vec<_>>();
        for (credit, first, want) in rows("starts") {
            assert_eq!(credit_starts_with(credit, first), want, "{credit:?} starts with {first:?}");
        }
        for (a, b, want) in rows("same") {
            assert_eq!((same_name(a, b), same_name(b, a)), (want, want), "{a:?} is {b:?}");
        }
        assert!(rows("starts").len() >= 20 && rows("same").len() >= 5);
    }

    /// A partly linked credit's first artist's name is kept beside it, follows the credit as
    /// its id does, and goes across in a sync snapshot.
    #[test]
    fn a_songs_first_artist_follows_its_credit() {
        let db = LibraryDb::open_in_memory().unwrap();
        let first = |db: &LibraryDb| db.all_tracks().unwrap()[0].first_artist.clone();
        let song = |artist: &str, first_artist: Option<&str>| TrackInput {
            video_id: "v1".into(), title: "Earthquake".into(), artist: artist.into(), first_artist: first_artist.map(str::to_owned), ..Default::default()
        };
        let stored = |db: &LibraryDb| db.conn.lock().unwrap().query_row("SELECT first_artist FROM tracks", [], |r| r.get::<_, Option<String>>(0)).unwrap();
        db.upsert_track(&song("Diplo & DJ Fresh", Some("Diplo")), None).unwrap();
        assert_eq!(first(&db).as_deref(), Some("Diplo"));
        db.upsert_track(&song("Diplo & DJ Fresh", None), None).unwrap();
        assert_eq!(first(&db).as_deref(), Some("Diplo"), "kept while the credit is");
        db.upsert_track(&song("Diplo & DJ Fresh", Some("Diplo & DJ Fresh")), None).unwrap();
        assert_eq!(first(&db).as_deref(), Some("Diplo"), "not replaced by a broader one (a capture's whole credit)");
        db.upsert_track(&song("", Some("Diplomat")), None).unwrap();
        assert_eq!(first(&db).as_deref(), Some("Diplo"), "nor by one the credit doesn't start with");
        db.upsert_track(&song("Someone Else", None), None).unwrap();
        assert_eq!(first(&db), None, "a new credit's first artist isn't the old one's");
        // A broad one gives way to a narrower one.
        db.upsert_track(&song("Diplo & DJ Fresh", Some("Diplo & DJ Fresh")), None).unwrap();
        db.upsert_track(&song("Diplo & DJ Fresh", Some("diplo")), None).unwrap();
        assert_eq!(first(&db).as_deref(), Some("diplo"));
        // An older build changes the credit and leaves the column as it was: the name no
        // longer counts, read or written over.
        db.upsert_track(&song("Diplo & DJ Fresh", Some("Diplo")), None).unwrap();
        db.conn.lock().unwrap().execute("UPDATE tracks SET artist = 'Someone Else'", []).unwrap();
        assert_eq!((stored(&db).as_deref(), first(&db)), (Some("Diplo"), None));
        assert_eq!(db.all_tracks().unwrap()[0].trusted_first_artist(), None);
        db.upsert_track(&song("Someone Else", None), None).unwrap();
        assert_eq!(stored(&db), None, "dropped once written again");
        db.upsert_track(&song("Diplo & DJ Fresh", Some("Diplo")), None).unwrap();
        let other = LibraryDb::open_in_memory().unwrap();
        other.upsert_track(&song("Diplo & DJ Fresh", Some("Diplo")), None).unwrap();
        db.merge_sync_snapshot(&other.export_sync_snapshot().unwrap()).unwrap();
        assert_eq!(first(&db).as_deref(), Some("Diplo"));
        // A capture's match names its first artist: link by link, or beside a whole credit.
        let input = capture_input(r#"{"id":"v2","title":"T","artists":[{"name":"Diplo"},{"name":"DJ Fresh","id":"UCfresh"}]}"#).unwrap();
        assert_eq!((input.first_artist.as_deref(), input.artist_id), (Some("Diplo"), None));
        let input = capture_input(r#"{"id":"v1","title":"T","artists":[{"name":"Diplo & DJ Fresh"}],"first_artist":"Diplo"}"#).unwrap();
        assert_eq!((input.artist.as_str(), input.first_artist.as_deref()), ("Diplo & DJ Fresh", Some("Diplo")));
        // An older iPhone's, its credit whole as one name: none, and the song's kept.
        let old = r#"{"id":"v1","title":"T","artists":[{"name":"Diplo & DJ Fresh","id":"UCdiplo"}]}"#;
        assert_eq!(capture_input(old).unwrap().first_artist, None);
        let capture = |json: &str| RadioCapture {
            id: uuid::Uuid::new_v4().to_string(), station: "S".into(), heard_at_ms: 1, title: "T".into(), artist: "A".into(), track_json: Some(json.into()), sure: true,
        };
        db.add_radio_capture(&capture(old)).unwrap();
        db.add_radio_capture(&capture(r#"{"id":"v1","title":"T","artists":[{"name":"Diplo & DJ Fresh"}],"first_artist":"Diplo & DJ Fresh"}"#)).unwrap();
        assert_eq!(first(&db).as_deref(), Some("Diplo"), "a capture never widens it");
    }

    #[test]
    fn plays_first_plays_and_origins_are_recorded() {
        let db = LibraryDb::open_in_memory().unwrap();
        let t = TrackInput { video_id: "v1".into(), title: "Song".into(), artist: "A".into(), album_id: Some("MPREb_9".into()), ..Default::default() };
        db.upsert_track(&t, None).unwrap();
        let now = now_unix();
        db.record_play_at("v1", now - 1).unwrap();
        db.record_play_at("v1", now).unwrap();
        let rec = &db.all_tracks().unwrap()[0];
        assert_eq!((rec.play_count, rec.album_id.as_deref()), (2, Some("MPREb_9")));
        assert_eq!(rec.first_played_at, Some(now - 1));
        assert_eq!(rec.last_played_at, Some(now));
        db.record_skip_input(&t).unwrap();
        assert_eq!(db.all_tracks().unwrap()[0].skip_count, 1);
        db.record_origin("v1", Source::Spotify, "Night Drive").unwrap();
        db.record_origin("v1", Source::Spotify, "Night Drive").unwrap();
        let scope = ("a".to_owned(), "c".to_owned());
        db.set_seen_playlist(&scope, "PLx", "Mine", &["v1".into(), "v2".into()]).unwrap();
        db.set_seen_playlist(&scope, "PLx", "Mine", &["v2".into()]).unwrap();
        let lib = db.library_scoped(now_unix(), Some(&scope)).unwrap();
        assert_eq!(lib.plays["v1"].len(), 2);
        assert_eq!(lib.origins["v1"], [Origin { source: Source::Spotify, name: "Night Drive".into() }]);
        assert_eq!(lib.playlists, [SeenPlaylist { id: "PLx".into(), title: "Mine".into(), songs: ["v2".to_owned()].into() }]);
        // A copy of a smart playlist isn't one of "my playlists".
        db.record_mirror_create(&scope, "sp-1", "PLx").unwrap();
        assert!(db.library_scoped(now_unix(), Some(&scope)).unwrap().playlists.is_empty());
    }

    #[test]
    fn plays_in_the_same_second_are_distinct_and_old_events_are_retained() {
        let db = LibraryDb::open_in_memory().unwrap();
        let now = now_unix();
        let old = now - 731 * 86_400;
        db.upsert_track(&TrackInput { video_id: "v1".into(), ..Default::default() }, None).unwrap();
        for at in [old, now, now] { db.record_play_at("v1", at).unwrap(); }
        let db = LibraryDb::init(Arc::try_unwrap(db).ok().unwrap().conn.into_inner().unwrap()).unwrap();
        assert_eq!(db.library(now).unwrap().plays["v1"], [old, now, now]);
        assert_eq!(db.all_tracks().unwrap()[0].play_count, 3);
    }

    #[test]
    fn takeout_reimport_matches_instants_and_keeps_distinct_plays() {
        let file = std::env::temp_dir().join(format!("ytm-takeout-{}.json", uuid::Uuid::new_v4()));
        let db = LibraryDb::open_in_memory().unwrap();
        let at = parse_iso_timestamp("2025-07-04T18:30:00Z").unwrap();
        db.upsert_track(&TrackInput { video_id: "v1".into(), ..Default::default() }, None).unwrap();
        {
            let conn = db.conn.lock().unwrap();
            conn.execute("DELETE FROM library_migrations WHERE name = 'takeout_instants_v1'", []).unwrap();
            for occurrence in 0..2 {
                let key = serde_json::to_string(&("v1", "2025-07-04T18:30:00.10Z", occurrence)).unwrap();
                conn.execute("INSERT INTO play_events (video_id, at, import_key) VALUES ('v1', ?1, ?2)", params![at, key]).unwrap();
            }
        }
        let db = LibraryDb::init(Arc::try_unwrap(db).ok().unwrap().conn.into_inner().unwrap()).unwrap();
        let import = |times: &[&str]| {
            let entries: Vec<_> = times.iter().map(|time| serde_json::json!({
                "header": "YouTube Music", "title": "Watched Track",
                "titleUrl": "https://music.youtube.com/watch?v=v1", "time": time,
            })).collect();
            std::fs::write(&file, serde_json::to_vec(&entries).unwrap()).unwrap();
            db.import_takeout_watch_history_json(&file).unwrap();
            std::fs::remove_file(&file).unwrap();
        };
        import(&["2025-07-04T18:30:00.1+00:00", "2025-07-04T20:30:00.100+02:00"]);
        assert_eq!(db.library(at).unwrap().plays["v1"], [at; 2]);
        import(&["2025-07-04T18:30:00.100Z", "2025-07-04T18:30:00.2Z", "2025-07-04T18:30:00.1Z"]);
        import(&["2025-07-04T18:30:00.2+00:00"]);
        assert_eq!(db.library(at).unwrap().plays["v1"], [at; 3]);
    }

    #[test]
    fn analysed_songs_keep_their_sound_levels_and_older_analyses_get_them() {
        use crate::dj::analysis::tests::{four_to_the_floor, pad};
        let club = four_to_the_floor(1.0, [0.8, 0.2, 0.05]);
        let ambient = pad(0.05, [0.05, 0.4, 0.3]);
        let db = LibraryDb::open_in_memory().unwrap();
        for id in ["club", "ambient", "corrupt", "unanalysed"] {
            db.upsert_track(&TrackInput { video_id: id.into(), title: id.into(), ..Default::default() }, None).unwrap();
        }
        let levels = |db: &LibraryDb| -> std::collections::HashMap<String, (Option<f32>, Option<f32>)> {
            db.all_tracks().unwrap().into_iter().map(|t| (t.video_id, (t.energy, t.bass))).collect()
        };
        db.save_track_analysis("club", &club).unwrap();
        assert_eq!(levels(&db)["club"], (club.energy_level(), club.bass_level()));
        assert!(club.energy_level().unwrap() >= 0.65 && club.bass_level().unwrap() >= 0.65);

        // A library from before the levels were kept: no columns, analyses kept already,
        // one of which no longer reads.
        {
            let conn = db.conn.lock().unwrap();
            conn.execute_batch("ALTER TABLE tracks DROP COLUMN energy; ALTER TABLE tracks DROP COLUMN bass;
                DELETE FROM library_migrations WHERE name = 'sound_levels_v1';").unwrap();
            let keep = |id: &str, json: &str| conn.execute("INSERT OR REPLACE INTO dj_track_analysis VALUES (?1, 2, ?2, 0)", params![id, json]).unwrap();
            keep("ambient", &serde_json::to_string(&ambient).unwrap());
            keep("corrupt", "{\"version\":2,\"bass\":\"zz");
        }
        let db = LibraryDb::init(Arc::try_unwrap(db).ok().unwrap().conn.into_inner().unwrap()).unwrap();
        let after = levels(&db);
        assert_eq!(after["club"], (club.energy_level(), club.bass_level()));
        assert_eq!(after["ambient"], (ambient.energy_level(), ambient.bass_level()));
        assert!(ambient.energy_level().unwrap() < 0.35 && ambient.bass_level().unwrap() < 0.35);
        assert_eq!(after["corrupt"], (None, None));
        assert_eq!(after["unanalysed"], (None, None));

        // They go to the other device with the rest of the song.
        let other = LibraryDb::open_in_memory().unwrap();
        other.merge_sync_snapshot(&db.export_sync_snapshot().unwrap()).unwrap();
        assert_eq!(levels(&other)["club"], (club.energy_level(), club.bass_level()));
    }

    #[test]
    fn takeout_reimport_reconciles_migrated_plays_one_at_a_time() {
        let dir = std::env::temp_dir().join(format!("ytm-takeout-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("history.json");
        let recent = now_unix() - 1;
        let old = recent - 731 * 86_400;
        let entries: Vec<_> = [old, recent, recent].into_iter().map(|at| serde_json::json!({
            "header": "YouTube Music", "title": "Watched Track",
            "titleUrl": "https://music.youtube.com/watch?v=v1",
            "time": DateTime::from_timestamp(at, 0).unwrap().to_rfc3339(),
        })).collect();
        std::fs::write(&file, serde_json::to_vec(&entries).unwrap()).unwrap();
        let db = LibraryDb::open_in_memory().unwrap();
        db.conn.lock().unwrap().execute_batch("DELETE FROM library_migrations WHERE name = 'play_events_v1';
            CREATE TABLE plays (video_id TEXT NOT NULL, at INTEGER NOT NULL, PRIMARY KEY(video_id, at));").unwrap();
        db.conn.lock().unwrap().execute("INSERT INTO tracks (video_id, title, artist, first_seen_at, play_count, last_played_at)
            VALUES ('v1', 'Track', '', 0, 2, ?1)", [recent]).unwrap();
        db.conn.lock().unwrap().execute("INSERT INTO plays VALUES ('v1', ?1), ('v1', ?2)", [old, recent]).unwrap();
        let db = LibraryDb::init(Arc::try_unwrap(db).ok().unwrap().conn.into_inner().unwrap()).unwrap();
        for _ in 0..2 { db.import_takeout_watch_history_json(&file).unwrap(); }
        let mut plays = db.library(recent).unwrap().plays.remove("v1").unwrap();
        plays.sort_unstable();
        assert_eq!(plays, [old, recent, recent]);
        assert_eq!(db.all_tracks().unwrap()[0].play_count, 3);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn spotify_match_repair_only_clears_flags_with_catalog_match_evidence() {
        let conn = Connection::open_in_memory().unwrap();
        let db = LibraryDb::init(conn).unwrap();
        db.conn.lock().unwrap().execute_batch("DELETE FROM library_migrations WHERE name = 'spotify_match_flags_v1';
            INSERT INTO tracks (video_id, title, artist, first_seen_at, source, is_upload, spotify_uri) VALUES
            ('legacy-import', '', '', 0, 'spotify_import', 1, NULL),
            ('ambiguous-upload', '', '', 0, 'ytm', 1, 'spotify:track:x'),
            ('actual-upload', '', '', 0, 'upload', 1, 'spotify:track:y'),
            ('verified-match', '', '', 0, 'ytm', 1, NULL);
            INSERT INTO track_origins (video_id, source, name, at) VALUES
            ('verified-match', 'spotify', 'Matched playlist', 0), ('actual-upload', 'spotify', 'Matched playlist', 0);").unwrap();
        let before = db.export_sync_snapshot().unwrap();
        let db = LibraryDb::init(Arc::try_unwrap(db).ok().unwrap().conn.into_inner().unwrap()).unwrap();
        let check = || {
            let flags: std::collections::HashMap<_, _> = db.all_tracks().unwrap().into_iter().map(|t| (t.video_id, t.is_upload)).collect();
            assert!(flags["legacy-import"] && flags["ambiguous-upload"] && flags["actual-upload"]);
            assert!(!flags["verified-match"]);
        };
        check();
        db.merge_sync_snapshot(&before).unwrap();
        check();
    }

    #[test]
    fn membership_and_frozen_songs_are_scoped_to_account_and_channel() {
        use smart_playlist::{Node, Refresh, Rule, RuleField, RuleOp};
        let db = LibraryDb::open_in_memory().unwrap();
        let a = ("a".into(), "c".into());
        let b = ("b".into(), "c".into());
        let d = ("a".into(), "d".into());
        for (scope, song) in [(&a, "v1"), (&b, "v2"), (&d, "v3")] {
            db.upsert_track(&TrackInput { video_id: song.into(), ..Default::default() }, None).unwrap();
            db.set_seen_playlist(scope, "PLx", song, &[song.into()]).unwrap();
        }
        let mut p = smart_playlist::starter_presets(0).remove(0);
        p.rules = vec![Node::Rule(Rule::new(RuleField::Playlist, RuleOp::IsIn, "PLx", ""))];
        p.output.refresh = Refresh::Daily;
        db.upsert_smart_playlist(&p).unwrap();
        for (scope, song) in [(&a, "v1"), (&b, "v2"), (&d, "v3"), (&a, "v1")] {
            let lib = db.library_scoped(0, Some(scope)).unwrap();
            assert_eq!(lib.playlists[0].title, song);
            assert_eq!(lib.frozen[&p.id].ids, [song]);
        }
        let offline = db.library(0).unwrap();
        assert!(offline.playlists.is_empty());
        assert!(offline.frozen[&p.id].ids.is_empty());

        let verified = ("real-a".into(), "c".into());
        db.verify_smart_library_account(&a, &verified).unwrap();
        let first = db.library_scoped(0, Some(&a)).unwrap();
        assert_eq!(first.frozen[&p.id].ids, ["v1"]);
        let reauthenticated = ("new-a".into(), "c".into());
        assert!(db.library_scoped(0, Some(&reauthenticated)).unwrap().playlists.is_empty());
        db.verify_smart_library_account(&reauthenticated, &verified).unwrap();
        db.set_seen_playlist(&reauthenticated, "PLx", "Updated", &["v2".into()]).unwrap();
        let second = db.library_scoped(0, Some(&reauthenticated)).unwrap();
        assert_eq!(second.playlists[0].title, "Updated");
        assert_eq!(second.frozen[&p.id].ids, ["v1"]);
        assert_eq!(db.library_scoped(0, Some(&b)).unwrap().playlists[0].title, "v2");
    }

    #[test]
    fn radio_origin_backfill_does_not_overwrite_existing_track_metadata() {
        let db = LibraryDb::open_in_memory().unwrap();
        for (id, song) in [("capture-1", "existing"), ("capture-2", "missing")] {
            db.add_radio_capture(&RadioCapture {
                id: id.into(), station: "Radio".into(), heard_at_ms: 1000,
                title: "Capture title".into(), artist: "Capture artist".into(), sure: true,
                track_json: Some(serde_json::json!({ "id": song, "title": "Capture title", "artists": [{ "name": "Capture artist" }] }).to_string()),
            }).unwrap();
        }
        db.upsert_track(&TrackInput { video_id: "existing".into(), title: "Current title".into(), artist: "Current artist".into(), ..Default::default() }, None).unwrap();
        db.conn.lock().unwrap().execute_batch("DELETE FROM library_migrations WHERE name = 'capture_origins_v1';
            DELETE FROM track_origins; DELETE FROM tracks WHERE video_id = 'missing';").unwrap();
        let db = LibraryDb::init(Arc::try_unwrap(db).ok().unwrap().conn.into_inner().unwrap()).unwrap();
        let lib = db.library(now_unix()).unwrap();
        let existing = lib.tracks.iter().find(|t| t.video_id == "existing").unwrap();
        assert_eq!((existing.title.as_str(), existing.artist.as_str()), ("Current title", "Current artist"));
        assert_eq!(lib.tracks.iter().find(|t| t.video_id == "missing").unwrap().title, "Capture title");
        for id in ["existing", "missing"] { assert_eq!(lib.origins[id][0].name, "Radio"); }
    }

    /// A song kept before artists' ids were gets its id from a capture of it on the next
    /// open, while its credit is the one the capture names; a credit since changed, or an
    /// id already there, stays. Opening again changes nothing.
    #[test]
    fn songs_without_artist_ids_get_their_captures_ids_once() {
        let db = LibraryDb::open_in_memory().unwrap();
        let capture = |id: &str, video: &str, artist: &str, artist_id: Option<&str>| RadioCapture {
            id: id.into(), station: "NTS 1".into(), heard_at_ms: 1000, title: "Song".into(), artist: artist.into(), sure: true,
            track_json: Some(serde_json::json!({ "id": video, "title": "Song", "artists": [{ "name": artist, "id": artist_id }] }).to_string()),
        };
        db.add_radio_capture(&capture("c1", "same", "Tyler, The Creator", Some("UCtyler"))).unwrap();
        db.add_radio_capture(&capture("c2", "renamed", "Old Name", Some("UCold"))).unwrap();
        db.add_radio_capture(&capture("c3", "kept", "Phoenix", Some("UCwrong"))).unwrap();
        db.add_radio_capture(&capture("c4", "unlinked", "DJ Fresh", None)).unwrap();
        // As stored before ids: none, and one credit changed since.
        db.conn.lock().unwrap().execute_batch("UPDATE tracks SET artist_id = NULL WHERE video_id != 'kept';
            UPDATE tracks SET artist_id = 'UCphoenix' WHERE video_id = 'kept';
            UPDATE tracks SET artist = 'New Name' WHERE video_id = 'renamed';
            DELETE FROM library_migrations WHERE name = 'capture_artist_ids_v1';").unwrap();
        let ids = |db: &LibraryDb| {
            let mut ids: Vec<_> = db.all_tracks().unwrap().into_iter().map(|t| (t.video_id, t.artist_id)).collect();
            ids.sort();
            ids
        };
        let want = [("kept".into(), Some("UCphoenix".into())), ("renamed".into(), None), ("same".into(), Some("UCtyler".into())), ("unlinked".into(), None)];
        let reopen = |db: Arc<LibraryDb>| LibraryDb::init(Arc::try_unwrap(db).ok().unwrap().conn.into_inner().unwrap()).unwrap();
        let db = reopen(db);
        assert_eq!(ids(&db), want);
        // Again, even with the migration's mark gone: the same.
        db.conn.lock().unwrap().execute_batch("DELETE FROM library_migrations WHERE name = 'capture_artist_ids_v1';").unwrap();
        assert_eq!(ids(&reopen(db)), want);
    }

    #[test]
    fn sure_radio_captures_are_indexed_with_their_station() {
        let db = LibraryDb::open_in_memory().unwrap();
        let json = r#"{"id":"vR","title":"Heard","artists":[{"name":"X","id":null},{"name":"Y","id":null}],"album":{"name":"LP","id":"MPREb_r"},"duration":200,"thumbs":[{"url":"small","width":60,"height":60},{"url":"big","width":544,"height":544}]}"#;
        let capture = |id: &str, sure| RadioCapture { id: id.into(), station: "NTS 1".into(), heard_at_ms: 1, title: "Heard".into(), artist: "X".into(), track_json: Some(json.replace("vR", id)), sure };
        db.add_radio_capture(&capture("vR", true)).unwrap();
        db.add_radio_capture(&capture("vMaybe", false)).unwrap();
        let tracks = db.all_tracks().unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!((tracks[0].artist.as_str(), tracks[0].album_id.as_deref(), tracks[0].art_url.as_deref()), ("X, Y", Some("MPREb_r"), Some("big")));
        assert_eq!(db.library(0).unwrap().origins["vR"], [Origin { source: Source::Radio, name: "NTS 1".into() }]);
    }

    #[test]
    fn a_partially_migrated_database_is_brought_forward_once() {
        let now = now_unix();
        let dir = std::env::temp_dir().join(format!("ytm-core-migrate-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        {
            let conn = Connection::open(dir.join("library.db")).unwrap();
            conn.execute_batch(
                "CREATE TABLE tracks (video_id TEXT PRIMARY KEY, title TEXT NOT NULL, artist TEXT NOT NULL, album TEXT, duration_secs INTEGER, art_url TEXT,
                    is_upload INTEGER NOT NULL DEFAULT 0, liked_at INTEGER, first_seen_at INTEGER NOT NULL, play_count INTEGER NOT NULL DEFAULT 0,
                    skip_count INTEGER NOT NULL DEFAULT 0, last_played_at INTEGER, release_year INTEGER, bpm REAL, musical_key TEXT, beat_offset_ms REAL,
                    outro_cue_ms REAL, intro_cue_ms REAL, source TEXT NOT NULL DEFAULT 'ytm', spotify_uri TEXT, loved_at INTEGER);
                 INSERT INTO tracks (video_id, title, artist, first_seen_at, play_count, last_played_at) VALUES ('once', 'Once', 'A', 0, 1, 500), ('twice', 'Twice', 'A', 0, 2, 900);
                 CREATE TABLE smart_playlists (id TEXT PRIMARY KEY, name TEXT NOT NULL, match_all INTEGER NOT NULL DEFAULT 1, rules_json TEXT NOT NULL,
                    sort_by TEXT NOT NULL, sort_desc INTEGER NOT NULL DEFAULT 1, limit_count INTEGER, ytm_mirror_playlist_id TEXT, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
                 INSERT INTO smart_playlists VALUES ('sp-old', 'Old', 0, '[{\"field\":\"PlayCount\",\"op\":\"GreaterOrEqual\",\"value\":\"2\",\"value2\":\"\"},{\"field\":\"IsUpload\",\"op\":\"IsTrue\",\"value\":\"\",\"value2\":\"\"}]', '\"PlayCount\"', 1, 5, NULL, 1, 1);
                 INSERT INTO smart_playlists VALUES ('ss-s@2025-12-01', 'Winter', 0, '[{\"field\":\"LastPlayed\",\"op\":\"Between\",\"value\":\"2025-12-01\",\"value2\":\"2026-02-28\"},{\"field\":\"Title\",\"op\":\"Equals\",\"value\":\"x\",\"value2\":\"\"}]', '\"Title\"', 0, NULL, NULL, 1, 1);
                 CREATE TABLE radio_captures (id TEXT PRIMARY KEY, station TEXT NOT NULL, heard_at_ms INTEGER NOT NULL, title TEXT NOT NULL, artist TEXT NOT NULL, track_json TEXT, sure INTEGER NOT NULL DEFAULT 0);
                 INSERT INTO radio_captures VALUES ('c1', 'NTS 2', 1, 'T', 'A', '{\"id\":\"vCap\",\"title\":\"T\",\"artists\":[{\"name\":\"A\"}]}', 1);
                 ALTER TABLE tracks ADD COLUMN first_played_at INTEGER;
                 CREATE TABLE plays (video_id TEXT NOT NULL, at INTEGER NOT NULL, PRIMARY KEY (video_id, at));
                 CREATE TABLE track_origins (video_id TEXT NOT NULL, source TEXT NOT NULL, name TEXT NOT NULL DEFAULT '', at INTEGER NOT NULL, PRIMARY KEY (video_id, source, name));",
            )
            .unwrap();
            conn.execute("UPDATE tracks SET last_played_at = ?1 + last_played_at", [now]).unwrap();
            conn.execute("INSERT INTO plays VALUES ('twice', ?1)", [now + 900]).unwrap();
        }
        let db = LibraryDb::open(&dir).unwrap();
        let old = db.list_smart_playlists().unwrap();
        let flat = old.iter().find(|p| p.id == "sp-old").unwrap();
        assert!(!flat.match_all);
        assert_eq!((flat.rules.len(), flat.limit, &flat.output), (2, Some(5), &smart_playlist::Output::default()));
        db.upsert_smart_playlist(flat).unwrap();
        let saved = db.list_smart_playlists().unwrap().into_iter().find(|p| p.id == flat.id).unwrap();
        assert_eq!(serde_json::to_value(saved).unwrap(), serde_json::to_value(flat).unwrap());
        let winter = old.iter().find(|p| p.id == "ss-s@2025-12-01").unwrap();
        assert!(winter.match_all && matches!(&winter.rules[1], smart_playlist::Node::Group(g) if !g.match_all && g.rules.len() == 1));
        let tracks = db.all_tracks().unwrap();
        let once = tracks.iter().find(|t| t.video_id == "once").unwrap();
        let twice = tracks.iter().find(|t| t.video_id == "twice").unwrap();
        assert_eq!((once.first_played_at, twice.first_played_at), (Some(now + 500), None));
        let lib = db.library(now).unwrap();
        assert_eq!(lib.plays["once"], [now + 500]);
        assert_eq!(lib.plays["twice"], [now + 900]);
        assert_eq!(lib.origins["vCap"][0].name, "NTS 2");
        drop(db);
        // Opening again backfills nothing twice.
        let db = LibraryDb::open(&dir).unwrap();
        assert_eq!(db.library(now).unwrap().plays["once"].len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Uploads waiting from before owners were kept stay, unowned; those kept since keep
    /// their sign-in and channel across reopening.
    #[test]
    fn pending_uploads_keep_their_owner_and_older_ones_have_none() {
        let dir = std::env::temp_dir().join(format!("ytm-core-pending-owner-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        Connection::open(dir.join("library.db")).unwrap().execute_batch(
            "CREATE TABLE pending_uploads (id TEXT PRIMARY KEY, title TEXT NOT NULL, artist TEXT NOT NULL, album TEXT, dest_playlist_id TEXT,
                like_after INTEGER NOT NULL DEFAULT 0, liked_at INTEGER, created_at INTEGER NOT NULL, status TEXT NOT NULL DEFAULT 'processing');
             INSERT INTO pending_uploads VALUES ('old', 'Old', 'A', 'Al', 'PLx', 1, 5, 10, 'processing');",
        ).unwrap();
        let db = LibraryDb::open(&dir).unwrap();
        let old = PendingUpload {
            id: "old".into(), title: "Old".into(), artist: "A".into(), album: Some("Al".into()), dest_playlist_id: Some("PLx".into()),
            like_after: true, liked_at: Some(5), created_at: 10, status: "processing".into(), owner: None,
        };
        assert_eq!(db.list_pending_uploads().unwrap(), std::slice::from_ref(&old));
        let new = PendingUpload { id: "new".into(), created_at: 20, owner: Some(("sign-in".into(), "UCbrand".into())), ..old.clone() };
        db.add_pending_upload(&new).unwrap();
        drop(db);
        let db = LibraryDb::open(&dir).unwrap();
        assert_eq!(db.list_pending_uploads().unwrap(), [old, new]);
        drop(db);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_daily_playlist_is_frozen_until_the_next_day() {
        let db = LibraryDb::open_in_memory().unwrap();
        let mut p = smart_playlist::starter_presets(0).remove(1);
        p.id = "sp-daily".into();
        p.output = smart_playlist::Output { refresh: smart_playlist::Refresh::Daily, ..Default::default() };
        db.upsert_smart_playlist(&p).unwrap();
        let play = |id: &str, times| {
            let t = TrackInput { video_id: id.into(), title: id.into(), artist: "A".into(), ..Default::default() };
            for _ in 0..times {
                db.record_play_input(&t).unwrap();
            }
        };
        play("a", 3);
        let noon = chrono::Local.from_local_datetime(&chrono::NaiveDate::from_ymd_opt(2026, 3, 1).unwrap().and_hms_opt(12, 0, 0).unwrap()).unwrap().timestamp();
        let songs = |now| {
            let lib = db.library(now).unwrap();
            let p = lib.smart.iter().find(|q| q.id == "sp-daily").unwrap().clone();
            smart_playlist::evaluate(&p, &lib, now).into_iter().map(|t| t.video_id).collect::<Vec<_>>()
        };
        assert_eq!(songs(noon), ["a"]);
        play("b", 3);
        // Later the same day: still this morning's list.
        assert_eq!(songs(noon + 3600 * 6), ["a"]);
        // The next day it's made again.
        assert_eq!(songs(noon + 86_400).len(), 2);
        // Going back across the date boundary (e.g. on a timezone change) reuses that date.
        assert_eq!(songs(noon), ["a"]);
        // An edit in the same second makes it again at once.
        p.limit = Some(1);
        db.upsert_smart_playlist(&p).unwrap();
        assert_eq!(songs(noon + 86_400).len(), 1);
    }

    #[test]
    fn radio_captures_and_stations_roundtrip() {
        let db = LibraryDb::open_in_memory().unwrap();
        for (id, at) in [("a", 1_000), ("b", 3_000), ("c", 2_000)] {
            let c = RadioCapture { id: id.into(), station: "NTS 1".into(), heard_at_ms: at, title: id.into(), artist: "X".into(), track_json: None, sure: id == "b" };
            db.add_radio_capture(&c).unwrap();
        }
        let got = db.radio_captures(2).unwrap();
        assert_eq!(got.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["b", "c"]);
        assert!(got[0].sure);
        db.remove_radio_capture("b").unwrap();
        assert_eq!(db.radio_captures(10).unwrap().len(), 2);

        db.add_radio_station("https://a/stream", "A").unwrap();
        assert_eq!(db.radio_stations().unwrap()[0].logo, None, "yet to be looked for");
        let wanted = db.radio_logos_wanted().unwrap().remove(0);
        assert!(db.set_radio_station_logo(&wanted, "").unwrap());
        assert_eq!(db.radio_stations().unwrap()[0].logo.as_deref(), Some(""), "looked for, none found");
        assert!(db.radio_logos_wanted().unwrap().is_empty());
        db.add_radio_station("https://a/stream", "A renamed").unwrap();
        assert_eq!(db.radio_stations().unwrap()[0].name, "A renamed");
        db.remove_radio_station("https://a/stream").unwrap();
        assert!(db.radio_stations().unwrap().is_empty());
    }

    #[test]
    fn the_same_airing_is_found_however_many_captures_came_since() {
        let db = LibraryDb::open_in_memory().unwrap();
        let t = 1_700_000_000_000;
        let add = |id: &str, station: &str, title: &str, at: i64| {
            db.add_radio_capture(&RadioCapture { id: id.into(), station: station.into(), heard_at_ms: at, title: title.into(), artist: "Artist".into(), track_json: None, sure: true }).unwrap();
        };
        add("a", "Rinse FM", "Song A", t);
        add("a-earlier", "Rinse FM", "Song A", t - 10 * 60_000);
        // Twelve songs since, newer than it, and the same song on another station.
        for n in 0..12 {
            add(&format!("n{n}"), "Rinse FM", &format!("Song {n}"), t + (n + 1) * 4 * 60_000);
        }
        add("other", "NTS 1", "Song A", t + 60_000);
        let near = |station: &str, title: &str, artist: &str, at: i64| db.radio_capture_near(station, title, artist, at, 15 * 60_000).unwrap().map(|c| c.id);
        // Rewound to A an hour of captures later: A's, in any case, the nearest of two.
        assert_eq!(near("Rinse FM", "song a", "ARTIST", t + 2 * 60_000).as_deref(), Some("a"));
        assert_eq!(near("Rinse FM", "Song A", "Artist", t - 9 * 60_000).as_deref(), Some("a-earlier"));
        // Another station's, or long after: none.
        assert_eq!(near("NTS 2", "Song A", "Artist", t).as_deref(), None);
        assert_eq!(near("Rinse FM", "Song A", "Artist", t + 16 * 60_000).as_deref(), None);
        assert_eq!(near("Rinse FM", "Song A", "Someone Else", t).as_deref(), None);
        // In any case beyond ASCII too, as the iPhone always matched them.
        db.add_radio_capture(&RadioCapture { id: "élan".into(), station: "FIP".into(), heard_at_ms: t, title: "Élan".into(), artist: "Ólafur Arnalds".into(), track_json: None, sure: true }).unwrap();
        db.add_radio_capture(&RadioCapture { id: "straße".into(), station: "FIP".into(), heard_at_ms: t + 60_000, title: "Straße".into(), artist: "ΣΟΦΙΑ".into(), track_json: None, sure: true }).unwrap();
        assert_eq!(near("FIP", "élan", "ólafur arnalds", t + 30_000).as_deref(), Some("élan"));
        assert_eq!(near("FIP", "ÉLAN", "ÓLAFUR ARNALDS", t).as_deref(), Some("élan"));
        assert_eq!(near("FIP", "STRASSE", "σοφια", t + 60_000).as_deref(), Some("straße"));
        assert_eq!(near("FIP", "Elan", "Olafur Arnalds", t).as_deref(), None, "an accent is still a different letter");
        // Either side in another normal form (NFD: "E" then a combining acute), as stored by
        // an older version or as Shazam or the iPhone spells it.
        assert_eq!(near("FIP", "E\u{301}LAN", "O\u{301}LAFUR ARNALDS", t).as_deref(), Some("élan"));
        db.add_radio_capture(&RadioCapture { id: "nfd".into(), station: "FIP".into(), heard_at_ms: t + 2 * 60_000, title: "Cafe\u{301}".into(), artist: "Zoe\u{308}".into(), track_json: None, sure: true }).unwrap();
        assert_eq!(near("FIP", "CAFÉ", "zoë", t + 2 * 60_000).as_deref(), Some("nfd"), "a stored row in NFD still matches");
        assert_eq!(near("FIP", "Cafe", "Zoe", t + 2 * 60_000).as_deref(), None, "an accent apart is still a different letter");
    }

    #[test]
    fn saving_a_station_again_keeps_its_logo_and_the_look_for_it() {
        let db = LibraryDb::open_in_memory().unwrap();
        db.add_radio_station("https://a/stream", "A").unwrap();
        let wanted = db.radio_logos_wanted().unwrap().remove(0);
        db.add_radio_station("https://a/stream", "A again").unwrap();
        assert_eq!(db.radio_logos_wanted().unwrap(), [RadioLogoWanted { name: "A again".into(), ..wanted.clone() }], "the same station");
        assert!(db.set_radio_station_logo(&wanted, "https://a/logo.png").unwrap(), "the look begun before still counts");
        db.add_radio_station("https://a/stream", "A once more").unwrap();
        let saved = db.radio_stations().unwrap().remove(0);
        assert_eq!((saved.name.as_str(), saved.logo.as_deref()), ("A once more", Some("https://a/logo.png")));
        assert!(db.radio_logos_wanted().unwrap().is_empty(), "nothing to look for again");
        assert!(!db.set_radio_station_logo(&wanted, "").unwrap(), "a second answer doesn't replace the first");
        assert_eq!(db.radio_stations().unwrap()[0].logo.as_deref(), Some("https://a/logo.png"));
    }

    #[test]
    fn a_look_for_a_removed_station_doesnt_reach_it_added_again() {
        let db = LibraryDb::open_in_memory().unwrap();
        db.add_radio_station("https://a/stream", "A").unwrap();
        let old = db.radio_logos_wanted().unwrap().remove(0);
        db.remove_radio_station("https://a/stream").unwrap();
        assert!(!db.set_radio_station_logo(&old, "https://a/old.png").unwrap(), "removed");
        db.add_radio_station("https://a/stream", "A").unwrap();
        let new = db.radio_logos_wanted().unwrap().remove(0);
        assert_ne!(old.generation, new.generation);
        assert!(!db.set_radio_station_logo(&old, "").unwrap(), "the old look ends after it's added again");
        assert_eq!(db.radio_stations().unwrap()[0].logo, None, "still to be looked for");
        assert!(db.set_radio_station_logo(&new, "https://a/new.png").unwrap());
        assert_eq!(db.radio_stations().unwrap()[0].logo.as_deref(), Some("https://a/new.png"));
    }

    fn album(id: &str, title: &str) -> AlbumInput {
        AlbumInput { browse_id: id.into(), title: title.into(), artist: "Artist".into(), art_url: Some(format!("https://art/{id}")), year: Some(2020) }
    }

    #[test]
    fn saved_albums_follow_the_library_and_keep_when_they_were_saved() {
        let db = LibraryDb::open_in_memory().unwrap();
        assert!(db.sync_saved_albums(&[album("MPREb_new", "New"), album("MPREb_old", "Old")], 1_000).unwrap());
        let albums = db.saved_albums().unwrap();
        let saved: Vec<(&str, Option<i64>)> = albums.iter().map(|a| (a.browse_id.as_str(), a.saved_at)).collect();
        assert_eq!(saved, [("MPREb_new", Some(1_000)), ("MPREb_old", Some(999))], "the library's order kept");
        assert!(!db.sync_saved_albums(&[album("MPREb_new", "New"), album("MPREb_old", "Old")], 2_000).unwrap(), "nothing new");
        // One unsaved, one saved since: the first keeps its details, the new one its date.
        assert!(db.sync_saved_albums(&[album("MPREb_later", "Later"), album("MPREb_new", "New")], 3_000).unwrap());
        let albums = db.saved_albums().unwrap();
        let saved: Vec<(&str, Option<i64>)> = albums.iter().map(|a| (a.browse_id.as_str(), a.saved_at)).collect();
        assert_eq!(saved, [("MPREb_later", Some(3_000)), ("MPREb_new", Some(1_000)), ("MPREb_old", None)]);
        assert_eq!(albums[2].art_url.as_deref(), Some("https://art/MPREb_old"));
    }

    #[test]
    fn genres_are_kept_by_source_and_lookups_wait_their_turn() {
        let db = LibraryDb::open_in_memory().unwrap();
        db.sync_saved_albums(&[album("MPREb_1", "One"), album("MPREb_2", "Two")], 1_000).unwrap();
        assert_eq!(db.albums_needing_genres(1_000, 10).unwrap().len(), 2);
        db.set_musicbrainz_genres("MPREb_1", &["House".into(), "Deep House".into()], 1_000).unwrap();
        db.set_musicbrainz_genres("MPREb_2", &[], 1_000).unwrap();
        assert!(db.albums_needing_genres(1_001, 10).unwrap().is_empty(), "both asked: found or not");
        let month = crate::musicbrainz::MISSING_TTL_SECS;
        assert_eq!(db.albums_needing_genres(1_000 + month, 10).unwrap().iter().map(|a| a.browse_id.as_str()).collect::<Vec<_>>(), ["MPREb_2"]);
        // Spotify's, on import, beside MusicBrainz's; an album not saved is kept for them.
        db.add_spotify_genres(&album("MPREb_1", "One"), &["house".into(), "uk garage".into()]).unwrap();
        db.add_spotify_genres(&album("MPREb_3", "Three"), &["Jazz".into()]).unwrap();
        db.set_musicbrainz_genres("MPREb_1", &["house".into()], 2_000).unwrap();
        let albums = db.saved_albums().unwrap();
        let one = albums.iter().find(|a| a.browse_id == "MPREb_1").unwrap();
        assert_eq!((one.genres.musicbrainz.clone(), one.genres.spotify.clone()), (vec!["house".to_owned()], vec!["house".to_owned(), "uk garage".to_owned()]));
        assert_eq!(one.genres.all(), ["house", "uk garage"]);
        let three = albums.iter().find(|a| a.browse_id == "MPREb_3").unwrap();
        assert_eq!((three.saved_at, three.genres.all()), (None, vec!["jazz".to_owned()]));
    }

    #[test]
    fn album_lists_round_trip_with_their_albums_in_order_and_travel_in_the_sync_snapshot() {
        use crate::album_list::{AlbumField, AlbumNode, AlbumSeries, AlbumSort};
        let db = LibraryDb::open_in_memory().unwrap();
        db.sync_saved_albums(&[album("MPREb_1", "One"), album("MPREb_2", "Two")], 1_000).unwrap();
        db.set_musicbrainz_genres("MPREb_1", &["house".into()], 1_000).unwrap();
        let manual = AlbumList::manual("al-trip", "Road trip", 10);
        db.save_album_list(&manual).unwrap();
        assert!(db.add_to_album_list("al-trip", &[album("MPREb_2", "Two"), album("MPREb_x", "Unsaved")], 11).unwrap());
        assert!(!db.add_to_album_list("al-trip", &[album("MPREb_2", "Two")], 12).unwrap(), "already in it");
        let mut smart = AlbumList::smart("al-house", "House", 20);
        smart.rules = vec![AlbumNode::Rule(crate::album_list::AlbumRule::new(AlbumField::Genre, smart_playlist::RuleOp::Contains, "house", ""))];
        smart.match_all = false;
        smart.sort_by = AlbumSort::Year;
        smart.limit = Some(10);
        smart.series = Some(AlbumSeries::seasons(now_unix()));
        db.save_album_list(&smart).unwrap();
        assert!(!db.add_to_album_list("al-house", &[album("MPREb_2", "Two")], 21).unwrap(), "a smart list takes no albums");
        assert!(db.save_album_list(&AlbumList::manual("al-bad", " ", 0)).is_err());

        let lists = db.album_lists().unwrap();
        assert_eq!(lists.len(), 2);
        assert_eq!(lists[0].items.iter().map(|i| i.album_id.as_str()).collect::<Vec<_>>(), ["MPREb_2", "MPREb_x"]);
        assert_eq!(lists[1], smart);
        let shown = crate::album_list::evaluate(&lists[0], &db.album_library().unwrap(), now_unix()).unwrap();
        assert_eq!(shown[0].albums.iter().map(|m| m.album.title.as_str()).collect::<Vec<_>>(), ["Two", "Unsaved"]);

        // To a phone that knows one album differently, and has an older copy of the list.
        let phone = LibraryDb::open_in_memory().unwrap();
        phone.sync_saved_albums(&[album("MPREb_1", "One")], 500).unwrap();
        phone.add_spotify_genres(&album("MPREb_1", "One"), &["garage".into()]).unwrap();
        phone.save_album_list(&AlbumList::manual("al-trip", "Old name", 5)).unwrap();
        let snap: SyncSnapshot = serde_json::from_str(&serde_json::to_string(&db.export_sync_snapshot().unwrap()).unwrap()).unwrap();
        phone.merge_sync_snapshot(&snap).unwrap();
        let albums = phone.saved_albums().unwrap();
        let one = albums.iter().find(|a| a.browse_id == "MPREb_1").unwrap();
        assert_eq!(one.saved_at, Some(500), "saved since the earlier");
        assert_eq!(one.genres.all(), ["house", "garage"]);
        assert_eq!(phone.album_lists().unwrap(), lists, "the newer lists win, albums and all");
        // Merging it again changes nothing.
        phone.merge_sync_snapshot(&snap).unwrap();
        assert_eq!(phone.album_lists().unwrap(), lists);
    }

    fn list_items(db: &LibraryDb, id: &str) -> i64 {
        db.conn.lock().unwrap().query_row("SELECT COUNT(*) FROM album_list_items WHERE list_id = ?1", params![id], |r| r.get(0)).unwrap()
    }

    #[test]
    fn a_deleted_album_list_stays_deleted_when_an_older_copy_comes_back() {
        let mac = LibraryDb::open_in_memory().unwrap();
        mac.save_album_list(&AlbumList::manual("al-trip", "Road trip", 10)).unwrap();
        assert!(mac.add_to_album_list("al-trip", &[album("MPREb_1", "One"), album("MPREb_2", "Two")], 11).unwrap());
        mac.save_album_list(&AlbumList::smart("al-new", "New", 12)).unwrap();
        let older = mac.export_sync_snapshot().unwrap();
        // The phone has both, then deletes the manual one, albums and all.
        let phone = LibraryDb::open_in_memory().unwrap();
        phone.merge_sync_snapshot(&older).unwrap();
        assert_eq!(list_items(&phone, "al-trip"), 2);
        phone.delete_album_list("al-trip").unwrap();
        assert_eq!(list_items(&phone, "al-trip"), 0, "its albums go with it");
        let ids = |db: &LibraryDb| db.album_lists().unwrap().into_iter().map(|l| l.id).collect::<Vec<_>>();
        assert_eq!(ids(&phone), ["al-new"]);
        // The Mac's older copy doesn't bring it back...
        phone.merge_sync_snapshot(&older).unwrap();
        assert_eq!(ids(&phone), ["al-new"]);
        assert_eq!(list_items(&phone, "al-trip"), 0);
        // ...and the deletion goes to the Mac.
        mac.merge_sync_snapshot(&phone.export_sync_snapshot().unwrap()).unwrap();
        assert_eq!(ids(&mac), ["al-new"]);
        assert_eq!(list_items(&mac, "al-trip"), 0);
        assert_eq!(mac.album_list_deletions().unwrap().iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), ["al-trip"]);
        // A list changed after it was deleted elsewhere wins, here and there.
        let deleted_at = phone.album_list_deletions().unwrap()[0].deleted_at;
        let mut again = AlbumList::manual("al-trip", "Road trip again", deleted_at + 60);
        again.add(&["MPREb_2".to_owned()], deleted_at + 60);
        let tablet = LibraryDb::open_in_memory().unwrap();
        tablet.save_album_list(&again).unwrap();
        phone.merge_sync_snapshot(&tablet.export_sync_snapshot().unwrap()).unwrap();
        assert_eq!(ids(&phone), ["al-new", "al-trip"]);
        assert_eq!(list_items(&phone, "al-trip"), 1);
        assert!(phone.album_list_deletions().unwrap().is_empty());
        mac.merge_sync_snapshot(&phone.export_sync_snapshot().unwrap()).unwrap();
        assert_eq!(ids(&mac), ["al-new", "al-trip"]);
        // A deletion older than a list's last change here leaves it be.
        let stale = SyncSnapshot { album_list_deletions: vec![AlbumListDeletion { id: "al-trip".into(), deleted_at: deleted_at + 1 }], ..Default::default() };
        mac.merge_sync_snapshot(&stale).unwrap();
        assert_eq!(ids(&mac), ["al-new", "al-trip"]);
    }

    #[test]
    fn an_album_without_an_id_isnt_put_in_a_list() {
        let db = LibraryDb::open_in_memory().unwrap();
        db.save_album_list(&AlbumList::manual("al-trip", "Road trip", 10)).unwrap();
        assert!(!db.add_to_album_list("al-trip", &[album("", "Nothing"), album("  ", "Blank")], 11).unwrap());
        assert!(db.add_to_album_list("al-trip", &[album(" ", "Blank"), album("MPREb_1", "One")], 12).unwrap());
        assert_eq!(db.album_lists().unwrap()[0].items.iter().map(|i| i.album_id.as_str()).collect::<Vec<_>>(), ["MPREb_1"]);
        assert!(db.saved_albums().unwrap().iter().all(|a| !a.browse_id.trim().is_empty()));
    }

    #[test]
    fn rated_albums_become_known_albums_once() {
        let dir = std::env::temp_dir().join(format!("ytm-core-albums-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        {
            let db = LibraryDb::open(&dir).unwrap();
            db.set_album_rating("MPREb_r", "Rated", "Someone", 4).unwrap();
            let conn = db.conn.lock().unwrap();
            conn.execute_batch("DROP TABLE album_list_items; DROP TABLE album_lists; DROP TABLE saved_albums; DELETE FROM library_migrations WHERE name = 'album_lists_v1';").unwrap();
        }
        let db = LibraryDb::open(&dir).unwrap();
        let albums = db.saved_albums().unwrap();
        assert_eq!(albums.iter().map(|a| (a.browse_id.as_str(), a.title.as_str(), a.saved_at)).collect::<Vec<_>>(), [("MPREb_r", "Rated", None)]);
        db.conn.lock().unwrap().execute("DELETE FROM saved_albums", []).unwrap();
        drop(db);
        assert!(LibraryDb::open(&dir).unwrap().saved_albums().unwrap().is_empty(), "the migration runs once");
        std::fs::remove_dir_all(&dir).ok();
    }
}
