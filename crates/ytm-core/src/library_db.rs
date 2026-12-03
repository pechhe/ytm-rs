//! Local SQLite library index (library.db) storing rich track metadata,
//! playlist folders, Apple Music-style Smart Playlists, DJ analysis cache,
//! and pending upload jobs.
//!
//! Designed with zero UI dependencies so it can be shared identically between
//! desktop ytm-rs and the native iOS app via ytm-core.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use chrono::DateTime;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::smart_playlist::{self, SmartPlaylist};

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
}

/// Cross-device sync snapshot (Mac <-> iOS via iCloud Drive or JSON file).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SyncSnapshot {
    pub version: u32,
    pub exported_at: i64,
    pub tracks: Vec<TrackRecord>,
    pub smart_playlists: Vec<SmartPlaylist>,
    pub folders: Vec<PlaylistFolder>,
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
}

/// Summary of a Google Takeout import run.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TakeoutImportStats {
    pub likes_imported: usize,
    pub plays_imported: usize,
    pub skipped: usize,
}

pub struct LibraryDb {
    conn: Mutex<Connection>,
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

    fn init(conn: Connection) -> Result<Arc<Self>> {
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA foreign_keys = ON;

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
            ",
        )?;

        Self::init_dj(&conn)?;
        let db = Arc::new(Self { conn: Mutex::new(conn) });
        db.seed_default_smart_playlists()?;
        Ok(db)
    }

    fn seed_default_smart_playlists(&self) -> Result<()> {
        let count: i64 = {
            let conn = self.conn.lock().unwrap();
            conn.query_row("SELECT COUNT(*) FROM smart_playlists", [], |r| r.get(0))?
        };
        if count == 0 {
            let now = now_unix();
            for sp in smart_playlist::starter_presets(now) {
                self.upsert_smart_playlist(&sp)?;
            }
        }
        Ok(())
    }

    /// Upsert a track seen in YouTube Music (Liked Music, Uploads, playback, etc.).
    /// Never overwrites an existing richer liked_at, play_count, bpm, or spotify_uri.
    pub fn upsert_track(&self, track: &TrackInput, liked: Option<bool>) -> Result<()> {
        let now = now_unix();
        let liked_at = match liked {
            Some(true) => Some(now),
            _ => None,
        };
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO tracks (
                video_id, title, artist, album, duration_secs, art_url,
                is_upload, liked_at, first_seen_at, source
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
            ON CONFLICT(video_id) DO UPDATE SET
                title = CASE WHEN excluded.title != '' THEN excluded.title ELSE tracks.title END,
                artist = CASE WHEN excluded.artist != '' THEN excluded.artist ELSE tracks.artist END,
                album = COALESCE(excluded.album, tracks.album),
                duration_secs = COALESCE(excluded.duration_secs, tracks.duration_secs),
                art_url = COALESCE(excluded.art_url, tracks.art_url),
                is_upload = MAX(tracks.is_upload, excluded.is_upload),
                liked_at = CASE
                    WHEN ?11 = 1 THEN COALESCE(tracks.liked_at, excluded.liked_at)
                    WHEN ?11 = 0 THEN NULL
                    ELSE tracks.liked_at
                END",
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
                }
            ],
        )?;
        Ok(())
    }

    /// Record rich metadata from a Spotify import (preserving Spotify's added_at as liked_at).
    #[allow(clippy::too_many_arguments)]
    pub fn record_spotify_import(
        &self,
        video_id: &str,
        title: &str,
        artist: &str,
        album: Option<&str>,
        duration_secs: Option<u32>,
        art_url: Option<&str>,
        liked_at: Option<i64>,
        release_year: Option<i32>,
        spotify_uri: Option<&str>,
        is_upload: bool,
    ) -> Result<()> {
        let now = now_unix();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO tracks (
                video_id, title, artist, album, duration_secs, art_url,
                is_upload, liked_at, first_seen_at, release_year, source, spotify_uri
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'spotify_import', ?11)
            ON CONFLICT(video_id) DO UPDATE SET
                title = CASE WHEN excluded.title != '' THEN excluded.title ELSE tracks.title END,
                artist = CASE WHEN excluded.artist != '' THEN excluded.artist ELSE tracks.artist END,
                album = COALESCE(excluded.album, tracks.album),
                duration_secs = COALESCE(excluded.duration_secs, tracks.duration_secs),
                art_url = COALESCE(excluded.art_url, tracks.art_url),
                is_upload = MAX(tracks.is_upload, excluded.is_upload),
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
        Ok(())
    }

    pub fn record_play_input(&self, track: &TrackInput) -> Result<()> {
        self.upsert_track(track, None)?;
        let now = now_unix();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE tracks SET play_count = play_count + 1, last_played_at = ?2 WHERE video_id = ?1",
            params![track.video_id, now],
        )?;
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
                    intro_cue_ms, source, spotify_uri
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
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, name, match_all, rules_json, sort_by, sort_desc, limit_count,
                    ytm_mirror_playlist_id, created_at, updated_at
             FROM smart_playlists ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let rules_json: String = r.get(3)?;
            let sort_json: String = r.get(4)?;
            let rules = serde_json::from_str(&rules_json).unwrap_or_default();
            let sort_by = serde_json::from_str(&sort_json).unwrap_or(smart_playlist::SortBy::LikedDate);
            Ok(SmartPlaylist {
                id: r.get(0)?,
                name: r.get(1)?,
                match_all: r.get::<_, i32>(2)? != 0,
                rules,
                sort_by,
                sort_desc: r.get::<_, i32>(5)? != 0,
                limit: r.get::<_, Option<i64>>(6)?.map(|n| n.max(0) as usize),
                ytm_mirror_playlist_id: r.get(7)?,
                created_at: r.get(8)?,
                updated_at: r.get(9)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn upsert_smart_playlist(&self, sp: &SmartPlaylist) -> Result<()> {
        let rules_json = serde_json::to_string(&sp.rules)?;
        let sort_json = serde_json::to_string(&sp.sort_by)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO smart_playlists (
                id, name, match_all, rules_json, sort_by, sort_desc,
                limit_count, ytm_mirror_playlist_id, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                match_all = excluded.match_all,
                rules_json = excluded.rules_json,
                sort_by = excluded.sort_by,
                sort_desc = excluded.sort_desc,
                limit_count = excluded.limit_count,
                ytm_mirror_playlist_id = COALESCE(excluded.ytm_mirror_playlist_id, smart_playlists.ytm_mirror_playlist_id),
                updated_at = excluded.updated_at",
            params![
                sp.id,
                sp.name,
                sp.match_all as i32,
                rules_json,
                sort_json,
                sp.sort_desc as i32,
                sp.limit.map(|l| l as i64),
                sp.ytm_mirror_playlist_id,
                sp.created_at,
                sp.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn delete_smart_playlist(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM smart_playlists WHERE id = ?1", params![id])?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn set_smart_playlist_mirror(&self, id: &str, ytm_playlist_id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE smart_playlists SET ytm_mirror_playlist_id = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, ytm_playlist_id, now_unix()],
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
                id, title, artist, album, dest_playlist_id, like_after, liked_at, created_at, status
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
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
            ],
        )?;
        Ok(())
    }

    pub fn list_pending_uploads(&self) -> Result<Vec<PendingUpload>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, title, artist, album, dest_playlist_id, like_after, liked_at, created_at, status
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
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO radio_captures (id, station, heard_at_ms, title, artist, track_json, sure) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![c.id, c.station, c.heard_at_ms, c.title, c.artist, c.track_json, c.sure as i32],
        )?;
        Ok(())
    }

    /// The newest first.
    pub fn radio_captures(&self, limit: usize) -> Result<Vec<RadioCapture>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, station, heard_at_ms, title, artist, track_json, sure FROM radio_captures ORDER BY heard_at_ms DESC LIMIT ?1",
        )?;
        let rows = stmt
            .query_map(params![limit as i64], |r| {
                Ok(RadioCapture {
                    id: r.get(0)?,
                    station: r.get(1)?,
                    heard_at_ms: r.get(2)?,
                    title: r.get(3)?,
                    artist: r.get(4)?,
                    track_json: r.get(5)?,
                    sure: r.get::<_, i32>(6)? != 0,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn remove_radio_capture(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM radio_captures WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn add_radio_station(&self, url: &str, name: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO radio_stations (url, name, added_at) VALUES (?1, ?2, ?3)",
            params![url, name, now_unix()],
        )?;
        Ok(())
    }

    pub fn radio_stations(&self) -> Result<Vec<RadioStation>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT url, name, added_at FROM radio_stations ORDER BY added_at ASC")?;
        let rows = stmt
            .query_map([], |r| Ok(RadioStation { url: r.get(0)?, name: r.get(1)?, added_at: r.get(2)? }))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn remove_radio_station(&self, url: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM radio_stations WHERE url = ?1", params![url])?;
        Ok(())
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
        let mut counts: std::collections::HashMap<String, (String, String, u32, i64)> = std::collections::HashMap::new();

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
            let ts = entry["time"].as_str().and_then(parse_iso_timestamp).unwrap_or(now);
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

            counts
                .entry(vid)
                .and_modify(|e| {
                    e.2 += 1;
                    if ts > e.3 {
                        e.3 = ts;
                    }
                })
                .or_insert((title, artist, 1, ts));
            stats.plays_imported += 1;
        }

        let conn = self.conn.lock().unwrap();
        for (vid, (title, artist, count, last_ts)) in counts {
            conn.execute(
                "INSERT INTO tracks (
                    video_id, title, artist, is_upload, first_seen_at, play_count, last_played_at, source
                 ) VALUES (?1, ?2, ?3, 0, ?4, ?5, ?6, 'takeout')
                 ON CONFLICT(video_id) DO UPDATE SET
                    title = CASE WHEN tracks.title = '' THEN excluded.title ELSE tracks.title END,
                    artist = CASE WHEN tracks.artist = '' THEN excluded.artist ELSE tracks.artist END,
                    play_count = MAX(tracks.play_count, excluded.play_count),
                    last_played_at = MAX(COALESCE(tracks.last_played_at, 0), excluded.last_played_at)",
                params![vid, title, artist, now, count as i64, last_ts],
            )?;
        }
        Ok(stats)
    }
    /// Export a JSON-serializable cross-device sync snapshot (Mac <-> iOS via iCloud Drive).
    pub fn export_sync_snapshot(&self) -> Result<SyncSnapshot> {
        Ok(SyncSnapshot {
            version: 1,
            exported_at: now_unix(),
            tracks: self.all_tracks()?,
            smart_playlists: self.list_smart_playlists()?,
            folders: self.list_folders()?,
        })
    }

    /// Merge a sync snapshot from another device (preserving earliest liked_at, max play/skip counts,
    /// newest Smart Playlist revisions, and union of folder memberships).
    pub fn merge_sync_snapshot(&self, snap: &SyncSnapshot) -> Result<usize> {
        let mut merged = 0usize;
        {
            let conn = self.conn.lock().unwrap();
            for t in &snap.tracks {
                conn.execute(
                    "INSERT INTO tracks (
                        video_id, title, artist, album, duration_secs, art_url,
                        is_upload, liked_at, first_seen_at, play_count, skip_count,
                        last_played_at, release_year, bpm, musical_key, beat_offset_ms,
                        outro_cue_ms, intro_cue_ms, source, spotify_uri
                    ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20)
                    ON CONFLICT(video_id) DO UPDATE SET
                        title = CASE WHEN excluded.title != '' THEN excluded.title ELSE tracks.title END,
                        artist = CASE WHEN excluded.artist != '' THEN excluded.artist ELSE tracks.artist END,
                        album = COALESCE(tracks.album, excluded.album),
                        duration_secs = COALESCE(tracks.duration_secs, excluded.duration_secs),
                        art_url = COALESCE(tracks.art_url, excluded.art_url),
                        is_upload = MAX(tracks.is_upload, excluded.is_upload),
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
                        spotify_uri = COALESCE(tracks.spotify_uri, excluded.spotify_uri)",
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
                    ],
                )?;
                merged += 1;
            }
        }
        let existing_sps = self.list_smart_playlists().unwrap_or_default();
        for sp in &snap.smart_playlists {
            let existing = existing_sps.iter().find(|e| e.id == sp.id);
            if existing.is_none_or(|e| sp.updated_at >= e.updated_at) {
                self.upsert_smart_playlist(sp)?;
            }
        }
        for f in &snap.folders {
            self.upsert_folder(&f.id, &f.name, f.parent_id.as_deref(), f.source_uri.as_deref())?;
            for pid in &f.playlist_ids {
                self.assign_playlist_to_folder(&f.id, pid)?;
            }
        }
        Ok(merged)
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

    /// Keeps a song's analysis, and its BPM, key and cues on its row (for smart playlists).
    pub fn save_track_analysis(&self, video_id: &str, a: &crate::dj::TrackAnalysis) -> Result<()> {
        let json = serde_json::to_string(a)?;
        {
            let conn = self.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO dj_track_analysis (video_id, version, analysis_json, analyzed_at) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(video_id) DO UPDATE SET version = excluded.version, analysis_json = excluded.analysis_json, analyzed_at = excluded.analyzed_at",
                params![video_id, a.version, json, now_unix()],
            )?;
        }
        self.save_dj_analysis(video_id, &a.summary())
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

pub fn now_unix() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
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
            Some(ts),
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
        db.add_radio_station("https://a/stream", "A renamed").unwrap();
        assert_eq!(db.radio_stations().unwrap()[0].name, "A renamed");
        db.remove_radio_station("https://a/stream").unwrap();
        assert!(db.radio_stations().unwrap().is_empty());
    }
}
