//! Playlist suggestions for a liked song: which of the listener's chosen playlists (their
//! "sorting targets") it fits, from what each has in it already, with the reasons why.
//!
//! Deterministic and cheap: a target is learned once from its songs (their artists, albums,
//! release years and whatever audio analysis is cached for them) and its one-line
//! description, and a liked song is then scored against each learned target with no
//! network and no audio decoding. Songs already in any target are never suggested.

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::dj::best_bpm_ratio;
use crate::library_db::{LibraryDb, TrackInput, now_unix};
use crate::smart_playlist::camelot_compatible;

/// The least score a target needs to be suggested at all.
pub const THRESHOLD: f32 = 0.3;
/// The most targets suggested for one song.
pub const MOST: usize = 3;
/// Tempo, key and era are only learned from this many of a target's songs that have them.
const FEW: usize = 3;

/// One of the listener's playlists that liked songs are sorted into.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SortTarget {
    pub playlist_id: String,
    pub title: String,
    /// The listener's own words for it ("late-night, slow, warm"); may be empty.
    pub description: String,
    pub added_at: i64,
    /// When its songs were last read whole; `None` until they have been.
    pub synced_at: Option<i64>,
}

/// What's known of a song here, for learning a target from it or scoring it.
///
/// The audio features are those already analysed and cached in the library (`tracks.bpm`,
/// `tracks.musical_key`): nothing is downloaded or decoded for them. A later bulk analysis
/// of the library would fill the same columns, and these pick it up with no other change.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SongFacts {
    pub video_id: String,
    pub title: String,
    /// Artists, joined with ", ".
    pub artist: String,
    pub album: Option<String>,
    pub bpm: Option<f32>,
    /// Camelot key, e.g. "8A".
    pub key: Option<String>,
    pub year: Option<i32>,
}

/// Why a song fits a target, most telling first.
#[derive(Clone, Debug, PartialEq)]
pub enum Reason {
    /// The target has `songs` songs by this artist.
    Artist { name: String, songs: usize },
    /// The target has `songs` songs from the song's album.
    Album { songs: usize },
    /// The song's tempo is close to the target's usual tempo (`bpm`, rounded).
    Tempo { bpm: u32 },
    /// The song's key mixes with most of the target's.
    Key { key: String },
    /// The song came out in the years most of the target's did.
    Era { from: i32, to: i32 },
    /// A word of the target's description fits the song.
    Words { word: String },
}

/// A target suggested for a song: its score (0 up to about 1) and why.
#[derive(Clone, Debug, PartialEq)]
pub struct Suggestion {
    pub playlist_id: String,
    pub title: String,
    pub score: f32,
    pub reasons: Vec<Reason>,
}

/// A target as learned from its songs and description.
#[derive(Clone, Debug, Default)]
pub struct Profile {
    pub playlist_id: String,
    pub title: String,
    pub songs: usize,
    members: HashSet<String>,
    /// By normalized name: the name as shown and how many of its songs are by them.
    artists: HashMap<String, (String, usize)>,
    albums: HashMap<String, usize>,
    /// The median tempo of the songs analysed, when enough are.
    tempo: Option<f32>,
    keys: Vec<String>,
    /// The middle half of its songs' release years, when enough have one.
    era: Option<(i32, i32)>,
    words: Vec<String>,
}

impl Profile {
    pub fn learn(target: &SortTarget, songs: &[SongFacts]) -> Self {
        let mut artists: HashMap<String, (String, usize)> = HashMap::new();
        let mut albums: HashMap<String, usize> = HashMap::new();
        for s in songs {
            // A song by two artists counts once for each, not twice for either.
            let mut seen = HashSet::new();
            for name in artist_names(&s.artist) {
                if seen.insert(norm(name)) {
                    artists.entry(norm(name)).or_insert_with(|| (name.to_owned(), 0)).1 += 1;
                }
            }
            if let Some(a) = s.album.as_deref().map(norm).filter(|a| !a.is_empty()) {
                *albums.entry(a).or_default() += 1;
            }
        }
        let mut bpms: Vec<f32> = songs.iter().filter_map(|s| s.bpm).filter(|b| *b > 1.0).collect();
        bpms.sort_by(f32::total_cmp);
        let tempo = (bpms.len() >= FEW).then(|| bpms[bpms.len() / 2]);
        let keys: Vec<String> = songs.iter().filter_map(|s| s.key.clone()).collect();
        let mut years: Vec<i32> = songs.iter().filter_map(|s| s.year).collect();
        years.sort_unstable();
        let era = (years.len() >= FEW).then(|| (years[years.len() / 4], years[(years.len() * 3) / 4]));
        Self {
            playlist_id: target.playlist_id.clone(),
            title: target.title.clone(),
            songs: songs.len(),
            members: songs.iter().map(|s| s.video_id.clone()).collect(),
            artists,
            albums,
            tempo,
            keys: if keys.len() >= FEW { keys } else { Vec::new() },
            era,
            words: description_words(&target.description),
        }
    }

    pub fn contains(&self, video_id: &str) -> bool {
        self.members.contains(video_id)
    }

    /// How well `song` fits, and why. Each kind of reason counts once.
    pub fn score(&self, song: &SongFacts) -> (f32, Vec<Reason>) {
        let mut score = 0.0;
        let mut reasons = Vec::new();
        // The artist it has most songs by.
        let artist = artist_names(&song.artist)
            .filter_map(|n| self.artists.get(&norm(n)))
            .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)));
        if let Some((name, n)) = artist {
            score += match n {
                1 => 0.35,
                2 => 0.45,
                _ => 0.55,
            };
            reasons.push(Reason::Artist { name: name.clone(), songs: *n });
        }
        if let Some(&n) = song.album.as_deref().map(norm).filter(|a| !a.is_empty()).and_then(|a| self.albums.get(&a)) {
            score += 0.1;
            reasons.push(Reason::Album { songs: n });
        }
        if let (Some(tempo), Some(bpm)) = (self.tempo, song.bpm.filter(|b| *b > 1.0)) {
            // Half or double time counts as the same tempo, as it does when mixing.
            let off = (best_bpm_ratio(tempo, bpm) - 1.0).abs();
            if off <= 0.08 {
                score += if off <= 0.04 { 0.2 } else { 0.12 };
                reasons.push(Reason::Tempo { bpm: tempo.round() as u32 });
            }
        }
        if let Some(key) = song.key.as_deref().filter(|_| !self.keys.is_empty()) {
            let fits = self.keys.iter().filter(|k| camelot_compatible(k, key)).count();
            if fits * 5 >= self.keys.len() * 2 {
                score += 0.1;
                reasons.push(Reason::Key { key: key.to_owned() });
            }
        }
        if let (Some((from, to)), Some(year)) = (self.era, song.year)
            && (from - 1..=to + 1).contains(&year)
        {
            score += 0.05;
            reasons.push(Reason::Era { from, to });
        }
        let text: HashSet<String> = words(&format!("{} {} {}", song.title, song.artist, song.album.as_deref().unwrap_or_default())).collect();
        let mut described = 0.0;
        for word in &self.words {
            let fits = text.contains(word) || tempo_word(word).zip(song.bpm).is_some_and(|(range, bpm)| range.contains(&bpm));
            if fits && described < 0.3 {
                described += 0.15;
                reasons.push(Reason::Words { word: word.clone() });
            }
        }
        (score + described, reasons)
    }
}

/// The targets to suggest for `song`, best first: none when it's in any of them already,
/// and only those scoring [`THRESHOLD`] or more, at most [`MOST`].
pub fn suggest(profiles: &[Profile], song: &SongFacts) -> Vec<Suggestion> {
    if profiles.iter().any(|p| p.contains(&song.video_id)) {
        return Vec::new();
    }
    let mut out: Vec<Suggestion> = profiles
        .iter()
        .map(|p| {
            let (score, reasons) = p.score(song);
            Suggestion { playlist_id: p.playlist_id.clone(), title: p.title.clone(), score, reasons }
        })
        .filter(|s| s.score >= THRESHOLD)
        .collect();
    // Ties go by name, then id, so the same library always suggests the same way.
    out.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.title.cmp(&b.title)).then_with(|| a.playlist_id.cmp(&b.playlist_id)));
    out.truncate(MOST);
    out
}

/// A liked song waiting to be sorted.
#[derive(Clone, Debug, PartialEq)]
pub struct Liked {
    pub facts: SongFacts,
    pub liked_at: i64,
    /// The platform's own record of the song, to add it to a playlist with.
    pub track_json: Option<String>,
    /// For showing it without that record.
    pub art_url: Option<String>,
    pub duration_secs: Option<u32>,
}

/// The songs to sort: liked here since suggestions were turned on (`enabled_at`), and with
/// `older`, every other liked song too; newest first, each once. Songs in any target, or
/// dismissed, aren't; nor are those no longer liked.
pub fn to_sort(new: Vec<Liked>, older: Vec<Liked>, enabled_at: Option<i64>, profiles: &[Profile], dismissed: &HashSet<String>, liked: impl Fn(&str) -> bool) -> Vec<Liked> {
    let Some(enabled_at) = enabled_at else { return Vec::new() };
    let mut seen = HashSet::new();
    let mut new: Vec<Liked> = new.into_iter().filter(|l| l.liked_at >= enabled_at).collect();
    new.sort_by_key(|l| std::cmp::Reverse(l.liked_at));
    let mut older = older;
    older.sort_by_key(|l| std::cmp::Reverse(l.liked_at));
    new.into_iter()
        .chain(older)
        .filter(|l| seen.insert(l.facts.video_id.clone()))
        .filter(|l| !dismissed.contains(&l.facts.video_id) && liked(&l.facts.video_id))
        .filter(|l| !profiles.iter().any(|p| p.contains(&l.facts.video_id)))
        .collect()
}

fn norm(s: &str) -> String {
    s.trim().to_lowercase()
}

/// The artists of an artist line ("A, B & C").
fn artist_names(line: &str) -> impl Iterator<Item = &str> {
    line.split([',', '&']).map(str::trim).filter(|n| !n.is_empty())
}

fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric() && c != '-').map(norm).filter(|w| !w.is_empty())
}

/// The description's words worth matching: the short and the common left out.
fn description_words(description: &str) -> Vec<String> {
    const COMMON: [&str; 12] = ["the", "and", "for", "with", "songs", "song", "music", "vibes", "mood", "playlist", "some", "that"];
    let mut out: Vec<String> = Vec::new();
    for w in words(description) {
        if w.chars().count() >= 3 && !COMMON.contains(&w.as_str()) && !out.contains(&w) {
            out.push(w);
        }
    }
    out
}

/// What a tempo word in a description means, in beats per minute.
fn tempo_word(word: &str) -> Option<std::ops::Range<f32>> {
    match word {
        "slow" | "chill" | "calm" | "mellow" | "downtempo" | "sleepy" | "ballad" | "ballads" => Some(0.0..100.0),
        "fast" | "upbeat" | "uptempo" | "energetic" | "dance" | "workout" | "gym" | "running" | "party" => Some(118.0..400.0),
        _ => None,
    }
}

// ---- Storage, in library.db ----

const SORT_TABLES: [(&str, &str); 5] = [
    ("sort_targets", "playlist_id, title, description, added_at, synced_at"),
    ("sort_target_songs", "playlist_id, video_id, title, artist, album"),
    ("sort_likes", "video_id, title, artist, album, liked_at, track_json"),
    ("sort_dismissed", "video_id, dismissed_at"),
    ("sort_settings", "key, value"),
];

pub(crate) fn migrate(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    // Older builds could stop after creating only some of the sorting tables.
    let mut legacy = Vec::new();
    for (table, columns) in SORT_TABLES {
        let unscoped: bool = tx.query_row(
            "SELECT COUNT(*) > 0 AND COUNT(*) FILTER (WHERE name = 'owner') = 0 FROM pragma_table_info(?1)",
            [table], |row| row.get(0),
        )?;
        if unscoped {
            tx.execute_batch(&format!("ALTER TABLE {table} RENAME TO {table}_legacy"))?;
            legacy.push((table, columns));
        }
    }
    tx.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS sort_targets (
            owner TEXT NOT NULL DEFAULT '',
            playlist_id TEXT NOT NULL,
            title TEXT NOT NULL,
            description TEXT NOT NULL DEFAULT '',
            added_at INTEGER NOT NULL,
            synced_at INTEGER,
            PRIMARY KEY(owner, playlist_id)
        );
        CREATE TABLE IF NOT EXISTS sort_target_songs (
            owner TEXT NOT NULL DEFAULT '',
            playlist_id TEXT NOT NULL,
            video_id TEXT NOT NULL,
            title TEXT NOT NULL,
            artist TEXT NOT NULL,
            album TEXT,
            PRIMARY KEY(owner, playlist_id, video_id)
        );
        -- Likes made here while suggestions were on, waiting to be sorted.
        CREATE TABLE IF NOT EXISTS sort_likes (
            owner TEXT NOT NULL DEFAULT '',
            video_id TEXT NOT NULL,
            title TEXT NOT NULL,
            artist TEXT NOT NULL,
            album TEXT,
            liked_at INTEGER NOT NULL,
            track_json TEXT,
            PRIMARY KEY(owner, video_id)
        );
        CREATE TABLE IF NOT EXISTS sort_dismissed (
            owner TEXT NOT NULL DEFAULT '',
            video_id TEXT NOT NULL,
            dismissed_at INTEGER NOT NULL,
            PRIMARY KEY(owner, video_id)
        );
        CREATE TABLE IF NOT EXISTS sort_settings (
            owner TEXT NOT NULL DEFAULT '',
            key TEXT NOT NULL,
            value TEXT NOT NULL,
            PRIMARY KEY(owner, key)
        );
        ",
    )?;
    for (table, columns) in legacy {
        tx.execute_batch(&format!("INSERT INTO {table} ({columns}) SELECT {columns} FROM {table}_legacy; DROP TABLE {table}_legacy;"))?;
    }
    tx.commit()?;
    Ok(())
}

/// The song's facts: the given ones, with the library's audio features and year joined on.
const FACTS: &str = "LEFT JOIN tracks AS t ON t.video_id = s.video_id";

fn facts_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<SongFacts> {
    Ok(SongFacts {
        video_id: r.get(0)?,
        title: r.get(1)?,
        artist: r.get(2)?,
        album: r.get(3)?,
        bpm: r.get::<_, Option<f64>>(4)?.map(|b| b as f32),
        key: r.get(5)?,
        year: r.get(6)?,
    })
}

/// Sorting data for one account and channel.
pub struct SortStore<'a> {
    db: &'a LibraryDb,
    owner: &'a str,
}

impl LibraryDb {
    pub fn sorting<'a>(&'a self, owner: &'a str) -> SortStore<'a> {
        SortStore { db: self, owner }
    }
}

impl SortStore<'_> {
    pub fn claim_unowned(&self) -> Result<()> {
        if self.owner.is_empty() {
            return Ok(());
        }
        let mut conn = self.db.conn.lock().unwrap();
        let tx = conn.transaction()?;
        for (table, _) in SORT_TABLES {
            // A scoped row takes precedence if the key was also set while signed out.
            tx.execute(&format!("UPDATE OR IGNORE {table} SET owner = ?1 WHERE owner = ''"), [self.owner])?;
            tx.execute(&format!("DELETE FROM {table} WHERE owner = ''"), [])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn sort_targets(&self) -> Result<Vec<SortTarget>> {
        let conn = self.db.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT playlist_id, title, description, added_at, synced_at FROM sort_targets WHERE owner = ?1 ORDER BY added_at, playlist_id")?;
        let rows = stmt.query_map([self.owner], |r| Ok(SortTarget { playlist_id: r.get(0)?, title: r.get(1)?, description: r.get(2)?, added_at: r.get(3)?, synced_at: r.get(4)? }))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Sort liked songs into this playlist (`on`), or stop. The first one turned on starts
    /// the count of likes to sort.
    pub fn set_sort_target(&self, playlist_id: &str, title: &str, on: bool) -> Result<()> {
        let mut conn = self.db.conn.lock().unwrap();
        let tx = conn.transaction()?;
        if on {
            let now = now_unix();
            tx.execute(
                "INSERT INTO sort_targets (owner, playlist_id, title, added_at) VALUES (?4, ?1, ?2, ?3)
                 ON CONFLICT(owner, playlist_id) DO UPDATE SET title = excluded.title",
                params![playlist_id, title, now, self.owner],
            )?;
            tx.execute("INSERT OR IGNORE INTO sort_settings (owner, key, value) VALUES (?2, 'enabled_at', ?1)", params![now.to_string(), self.owner])?;
        } else {
            tx.execute("DELETE FROM sort_targets WHERE playlist_id = ?1 AND owner = ?2", params![playlist_id, self.owner])?;
            tx.execute("DELETE FROM sort_target_songs WHERE playlist_id = ?1 AND owner = ?2", params![playlist_id, self.owner])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn set_sort_target_description(&self, playlist_id: &str, description: &str) -> Result<()> {
        self.db.conn.lock().unwrap().execute("UPDATE sort_targets SET description = ?2 WHERE playlist_id = ?1 AND owner = ?3", params![playlist_id, description.trim(), self.owner])?;
        Ok(())
    }

    /// The target's songs as read whole: they replace what was kept.
    pub fn set_sort_target_songs(&self, playlist_id: &str, songs: &[TrackInput]) -> Result<()> {
        let mut conn = self.db.conn.lock().unwrap();
        let tx = conn.transaction()?;
        if tx.query_row("SELECT 1 FROM sort_targets WHERE playlist_id = ?1 AND owner = ?2", params![playlist_id, self.owner], |_| Ok(())).optional()?.is_none() {
            return Ok(());
        }
        tx.execute("DELETE FROM sort_target_songs WHERE playlist_id = ?1 AND owner = ?2", params![playlist_id, self.owner])?;
        self.insert_target_songs(&tx, playlist_id, songs)?;
        tx.execute("UPDATE sort_targets SET synced_at = ?2 WHERE playlist_id = ?1 AND owner = ?3", params![playlist_id, now_unix(), self.owner])?;
        tx.commit()?;
        Ok(())
    }

    /// Songs added to the target here, before it's next read whole.
    pub fn add_sort_target_songs(&self, playlist_id: &str, songs: &[TrackInput]) -> Result<()> {
        let conn = self.db.conn.lock().unwrap();
        if conn.query_row("SELECT 1 FROM sort_targets WHERE playlist_id = ?1 AND owner = ?2", params![playlist_id, self.owner], |_| Ok(())).optional()?.is_some() {
            self.insert_target_songs(&conn, playlist_id, songs)?;
        }
        Ok(())
    }

    fn insert_target_songs(&self, conn: &Connection, playlist_id: &str, songs: &[TrackInput]) -> Result<()> {
        let mut stmt = conn.prepare("INSERT OR REPLACE INTO sort_target_songs (owner, playlist_id, video_id, title, artist, album) VALUES (?6, ?1, ?2, ?3, ?4, ?5)")?;
        for s in songs {
            stmt.execute(params![playlist_id, s.video_id, s.title, s.artist, s.album, self.owner])?;
        }
        Ok(())
    }

    pub fn sort_target_songs(&self, playlist_id: &str) -> Result<Vec<SongFacts>> {
        let conn = self.db.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT s.video_id, s.title, s.artist, s.album, t.bpm, t.musical_key, t.release_year FROM sort_target_songs AS s {FACTS} WHERE s.playlist_id = ?1 AND s.owner = ?2"
        ))?;
        Ok(stmt.query_map(params![playlist_id, self.owner], facts_row)?.collect::<rusqlite::Result<_>>()?)
    }

    /// A like made here while suggestions are on. Liked again, it keeps its first time.
    pub fn record_sort_like(&self, song: &TrackInput, track_json: Option<&str>, at: i64) -> Result<()> {
        self.db.conn.lock().unwrap().execute(
            "INSERT INTO sort_likes (owner, video_id, title, artist, album, liked_at, track_json) VALUES (?7, ?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(owner, video_id) DO UPDATE SET track_json = COALESCE(excluded.track_json, sort_likes.track_json)",
            params![song.video_id, song.title, song.artist, song.album, at, track_json, self.owner],
        )?;
        Ok(())
    }

    pub fn sort_likes(&self) -> Result<Vec<Liked>> {
        let conn = self.db.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT s.video_id, s.title, s.artist, s.album, t.bpm, t.musical_key, t.release_year, s.liked_at, s.track_json, t.art_url, t.duration_secs FROM sort_likes AS s {FACTS} WHERE s.owner = ?1"
        ))?;
        let rows = stmt.query_map([self.owner], |r| Ok(Liked { facts: facts_row(r)?, liked_at: r.get(7)?, track_json: r.get(8)?, art_url: r.get(9)?, duration_secs: r.get::<_, Option<i64>>(10)?.map(|d| d.max(0) as u32) }))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Every other liked song the library knows, for "Include older likes".
    pub fn older_likes(&self) -> Result<Vec<Liked>> {
        let conn = self.db.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT video_id, title, artist, album, bpm, musical_key, release_year, liked_at, art_url, duration_secs FROM tracks AS s
             WHERE liked_at IS NOT NULL AND title != '' AND NOT EXISTS (SELECT 1 FROM sort_likes AS l WHERE l.video_id = s.video_id AND l.owner = ?1)",
        )?;
        let rows = stmt.query_map([self.owner], |r| {
            Ok(Liked { facts: facts_row(r)?, liked_at: r.get(7)?, track_json: None, art_url: r.get(8)?, duration_secs: r.get::<_, Option<i64>>(9)?.map(|d| d.max(0) as u32) })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn dismiss_sort(&self, video_id: &str) -> Result<()> {
        self.db.conn.lock().unwrap().execute("INSERT OR REPLACE INTO sort_dismissed (owner, video_id, dismissed_at) VALUES (?3, ?1, ?2)", params![video_id, now_unix(), self.owner])?;
        Ok(())
    }

    pub fn sort_dismissed(&self) -> Result<HashSet<String>> {
        let conn = self.db.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT video_id FROM sort_dismissed WHERE owner = ?1")?;
        Ok(stmt.query_map([self.owner], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    /// When the first target was turned on; `None` before.
    pub fn sort_enabled_at(&self) -> Option<i64> {
        self.sort_setting("enabled_at").and_then(|v| v.parse().ok())
    }

    pub fn sort_include_older(&self) -> bool {
        self.sort_setting("include_older").as_deref() == Some("1")
    }

    pub fn set_sort_include_older(&self, on: bool) -> Result<()> {
        self.db.conn.lock().unwrap().execute(
            "INSERT INTO sort_settings (owner, key, value) VALUES (?2, 'include_older', ?1) ON CONFLICT(owner, key) DO UPDATE SET value = excluded.value",
            params![if on { "1" } else { "0" }, self.owner],
        )?;
        Ok(())
    }

    fn sort_setting(&self, key: &str) -> Option<String> {
        let conn = self.db.conn.lock().unwrap();
        conn.query_row("SELECT value FROM sort_settings WHERE key = ?1 AND owner = ?2", params![key, self.owner], |r| r.get(0)).optional().ok().flatten()
    }
}

impl LibraryDb {
    /// A song's facts, with what the library knows of it.
    pub fn song_facts(&self, song: &TrackInput) -> Result<SongFacts> {
        let conn = self.conn.lock().unwrap();
        let known = conn
            .query_row("SELECT bpm, musical_key, release_year FROM tracks WHERE video_id = ?1", params![song.video_id], |r| {
                Ok((r.get::<_, Option<f64>>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<i32>>(2)?))
            })
            .optional()?
            .unwrap_or_default();
        Ok(SongFacts { video_id: song.video_id.clone(), title: song.title.clone(), artist: song.artist.clone(), album: song.album.clone(), bpm: known.0.map(|b| b as f32), key: known.1, year: known.2 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_only_unowned_rows_and_preserves_both_scopes() {
        let db = LibraryDb::open_in_memory().unwrap();
        {
            let conn = db.conn.lock().unwrap();
            for (table, _) in SORT_TABLES {
                conn.execute_batch(&format!("DROP TABLE {table};")).unwrap();
            }
            conn.execute_batch(
                "
        CREATE TABLE IF NOT EXISTS sort_targets (
            playlist_id TEXT PRIMARY KEY,
            title TEXT NOT NULL,
            description TEXT NOT NULL DEFAULT '',
            added_at INTEGER NOT NULL,
            synced_at INTEGER
        );
        CREATE TABLE IF NOT EXISTS sort_target_songs (
            playlist_id TEXT NOT NULL,
            video_id TEXT NOT NULL,
            title TEXT NOT NULL,
            artist TEXT NOT NULL,
            album TEXT,
            PRIMARY KEY (playlist_id, video_id)
        );
        -- Likes made here while suggestions were on, waiting to be sorted.
        CREATE TABLE IF NOT EXISTS sort_likes (
            video_id TEXT PRIMARY KEY,
            title TEXT NOT NULL,
            artist TEXT NOT NULL,
            album TEXT,
            liked_at INTEGER NOT NULL,
            track_json TEXT
        );
        CREATE TABLE IF NOT EXISTS sort_dismissed (
            video_id TEXT PRIMARY KEY,
            dismissed_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS sort_settings (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );
                INSERT INTO sort_targets VALUES ('PL1', 'Account A', 'original', 10, 20);
                INSERT INTO sort_target_songs VALUES ('PL1', 'a-song', 'Song', 'Artist', NULL);
                INSERT INTO sort_likes VALUES ('v', 'Liked on A', 'Artist', NULL, 11, NULL);
                INSERT INTO sort_dismissed VALUES ('dismissed-a', 12);
                INSERT INTO sort_settings VALUES ('enabled_at', '10'), ('include_older', '1');
                ",
            ).unwrap();
            migrate(&conn).unwrap();
            migrate(&conn).unwrap();
        }

        let a = db.sorting("account-a:brand-a");
        let b = db.sorting("account-b:");
        let unowned = db.sorting("");
        unowned.claim_unowned().unwrap();
        assert!(a.sort_targets().unwrap().is_empty());
        assert_eq!(unowned.sort_targets().unwrap()[0].description, "original");

        a.claim_unowned().unwrap();
        assert!(unowned.sort_targets().unwrap().is_empty());
        assert_eq!(a.sort_targets().unwrap()[0].synced_at, Some(20));
        assert_eq!(a.sort_target_songs("PL1").unwrap()[0].video_id, "a-song");
        assert_eq!(a.sort_likes().unwrap()[0].facts.title, "Liked on A");
        assert!(a.sort_dismissed().unwrap().contains("dismissed-a"));
        assert_eq!(a.sort_enabled_at(), Some(10));
        assert!(a.sort_include_older());

        b.claim_unowned().unwrap();
        assert!(b.sort_targets().unwrap().is_empty());
        assert!(b.sort_target_songs("PL1").unwrap().is_empty());
        assert!(b.sort_likes().unwrap().is_empty());
        assert!(b.sort_dismissed().unwrap().is_empty());
        assert!(!b.sort_include_older());
        b.set_sort_target("PL1", "Account B", true).unwrap();
        b.set_sort_target_description("PL1", "separate").unwrap();
        b.set_sort_target_songs("PL1", &[input("b-song", "Other Artist")]).unwrap();
        b.record_sort_like(&input("v", "Other Artist"), None, 100).unwrap();
        b.dismiss_sort("dismissed-b").unwrap();
        assert_eq!(b.sort_targets().unwrap()[0].description, "separate");
        assert_eq!(b.sort_target_songs("PL1").unwrap()[0].video_id, "b-song");

        a.claim_unowned().unwrap();
        assert_eq!(a.sort_targets().unwrap()[0].description, "original");
        assert_eq!(a.sort_target_songs("PL1").unwrap()[0].video_id, "a-song");
        assert_eq!(a.sort_likes().unwrap()[0].liked_at, 11);
        assert!(!a.sort_dismissed().unwrap().contains("dismissed-b"));
    }

    #[test]
    fn an_interrupted_legacy_schema_keeps_its_target_and_creates_missing_tables() {
        let db = LibraryDb::open_in_memory().unwrap();
        {
            let conn = db.conn.lock().unwrap();
            for (table, _) in SORT_TABLES {
                conn.execute(&format!("DROP TABLE {table}"), []).unwrap();
            }
            conn.execute_batch(
                "CREATE TABLE sort_targets (
                    playlist_id TEXT PRIMARY KEY, title TEXT NOT NULL,
                    description TEXT NOT NULL DEFAULT '', added_at INTEGER NOT NULL, synced_at INTEGER
                );
                INSERT INTO sort_targets VALUES ('PL1', 'Late Night', 'slow', 10, 20);",
            ).unwrap();
            migrate(&conn).unwrap();
        }
        let store = db.sorting("");
        let targets = store.sort_targets().unwrap();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].description, "slow");
        assert_eq!(targets[0].synced_at, Some(20));
        assert!(store.sort_target_songs("PL1").unwrap().is_empty());
        assert!(store.sort_likes().unwrap().is_empty());
        assert!(store.sort_dismissed().unwrap().is_empty());
        store.set_sort_include_older(true).unwrap();
        assert!(store.sort_include_older());
    }

    fn target(id: &str, title: &str, description: &str) -> SortTarget {
        SortTarget { playlist_id: id.into(), title: title.into(), description: description.into(), added_at: 0, synced_at: None }
    }

    fn song(id: &str, artist: &str) -> SongFacts {
        SongFacts { video_id: id.into(), title: format!("Song {id}"), artist: artist.into(), ..Default::default() }
    }

    fn timed(id: &str, artist: &str, bpm: f32, key: &str) -> SongFacts {
        SongFacts { bpm: Some(bpm), key: Some(key.into()), ..song(id, artist) }
    }

    fn input(id: &str, artist: &str) -> TrackInput {
        TrackInput { video_id: id.into(), title: format!("Song {id}"), artist: artist.into(), ..Default::default() }
    }

    #[test]
    fn artists_in_common_suggest_the_target_and_say_how_many_songs() {
        let late = Profile::learn(&target("PL1", "Late Night", ""), &[song("a", "Mira Vale"), song("b", "Mira Vale, Red Atlas"), song("c", "Mira Vale"), song("d", "Juniper")]);
        let got = suggest(&[late], &song("new", "Red Atlas & Mira Vale"));
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].playlist_id, "PL1");
        assert_eq!(got[0].reasons, vec![Reason::Artist { name: "Mira Vale".into(), songs: 3 }]);
        assert!((got[0].score - 0.55).abs() < 1e-6);
    }

    #[test]
    fn tempo_and_key_alone_can_suggest_a_dj_set() {
        let dj = Profile::learn(&target("PL2", "DJ set", ""), &[timed("a", "X", 124.0, "8A"), timed("b", "Y", 126.0, "9A"), timed("c", "Z", 125.0, "8A")]);
        // Half time counts as the same tempo.
        let got = suggest(std::slice::from_ref(&dj), &timed("new", "Someone else", 62.5, "8A"));
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].reasons, vec![Reason::Tempo { bpm: 125 }, Reason::Key { key: "8A".into() }]);
        // Far off in tempo and key: nothing in common, nothing suggested.
        assert!(suggest(&[dj], &timed("other", "Someone else", 90.0, "2B")).is_empty());
    }

    #[test]
    fn too_few_analysed_songs_teach_no_tempo() {
        let dj = Profile::learn(&target("PL2", "DJ set", ""), &[timed("a", "X", 124.0, "8A"), song("b", "Y")]);
        let (score, reasons) = dj.score(&timed("new", "Z", 124.0, "8A"));
        assert_eq!(score, 0.0);
        assert!(reasons.is_empty());
    }

    #[test]
    fn description_words_match_the_song_and_tempo_words_its_tempo() {
        let late = Profile::learn(&target("PL1", "Late Night", "late-night, slow, warm"), &[song("a", "X")]);
        let slow = SongFacts { title: "Warm Static".into(), bpm: Some(84.0), ..song("new", "Y") };
        let (score, reasons) = late.score(&slow);
        assert_eq!(reasons, vec![Reason::Words { word: "slow".into() }, Reason::Words { word: "warm".into() }]);
        assert!((score - 0.3).abs() < 1e-6);
        assert_eq!(suggest(&[late], &slow).len(), 1);
    }

    #[test]
    fn below_the_threshold_nothing_is_suggested() {
        let late = Profile::learn(&target("PL1", "Late Night", "warm"), &[song("a", "X")]);
        let (score, _) = late.score(&SongFacts { title: "Warm".into(), ..song("new", "Y") });
        assert!(score > 0.0 && score < THRESHOLD);
        assert!(suggest(&[late], &SongFacts { title: "Warm".into(), ..song("new", "Y") }).is_empty());
    }

    #[test]
    fn a_song_in_any_target_is_never_suggested() {
        let a = Profile::learn(&target("PL1", "A", ""), &[song("in-a", "Mira Vale")]);
        let b = Profile::learn(&target("PL2", "B", ""), &[song("x", "Mira Vale")]);
        assert!(suggest(&[a, b], &song("in-a", "Mira Vale")).is_empty());
    }

    #[test]
    fn suggestions_are_best_first_at_most_three_and_ties_go_by_name() {
        let profiles: Vec<Profile> = ["Delta", "Alpha", "Charlie", "Bravo"]
            .iter()
            .enumerate()
            .map(|(i, name)| Profile::learn(&target(&format!("PL{i}"), name, ""), &[song(&format!("s{i}"), "Mira Vale")]))
            .chain([Profile::learn(&target("PLbest", "Zulu", ""), &[song("z1", "Mira Vale"), song("z2", "Mira Vale")])])
            .collect();
        let got: Vec<String> = suggest(&profiles, &song("new", "Mira Vale")).into_iter().map(|s| s.title).collect();
        assert_eq!(got, ["Zulu", "Alpha", "Bravo"]);
    }

    #[test]
    fn to_sort_has_new_likes_unless_sorted_dismissed_or_unliked() {
        let liked = |id: &str, at: i64| Liked { facts: song(id, "X"), liked_at: at, track_json: None, art_url: None, duration_secs: None };
        let sorted = Profile::learn(&target("PL1", "A", ""), &[song("sorted", "X")]);
        let dismissed: HashSet<String> = ["dismissed".to_owned()].into();
        let new = vec![liked("before", 50), liked("kept", 150), liked("newest", 200), liked("sorted", 160), liked("dismissed", 170), liked("unliked", 180)];
        let older = vec![liked("old", 10), liked("kept", 150)];
        let is_liked = |id: &str| id != "unliked";
        let ids = |v: Vec<Liked>| v.into_iter().map(|l| l.facts.video_id).collect::<Vec<_>>();
        // Only likes since it was turned on, newest first.
        assert_eq!(ids(to_sort(new.clone(), Vec::new(), Some(100), std::slice::from_ref(&sorted), &dismissed, is_liked)), ["newest", "kept"]);
        // With older likes too, after the new ones, each once.
        assert_eq!(ids(to_sort(new.clone(), older, Some(100), std::slice::from_ref(&sorted), &dismissed, is_liked)), ["newest", "kept", "old"]);
        // Never turned on: nothing to sort.
        assert!(to_sort(new, Vec::new(), None, &[sorted], &dismissed, is_liked).is_empty());
    }

    #[test]
    fn targets_their_songs_likes_and_dismissals_are_kept() {
        let db = LibraryDb::open_in_memory().unwrap();
        let store = db.sorting("a:");
        assert_eq!(store.sort_enabled_at(), None);
        store.set_sort_target("PL1", "Late Night", true).unwrap();
        let enabled = store.sort_enabled_at().expect("turning one on starts the count");
        store.set_sort_target_description("PL1", " late-night, slow ").unwrap();
        store.set_sort_target_songs("PL1", &[input("a", "Mira Vale"), input("b", "Red Atlas")]).unwrap();
        store.add_sort_target_songs("PL1", &[input("c", "Juniper")]).unwrap();
        // Not a target: nothing kept for it.
        store.set_sort_target_songs("PL9", &[input("x", "X")]).unwrap();
        store.add_sort_target_songs("PL9", &[input("x", "X")]).unwrap();
        let targets = store.sort_targets().unwrap();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].description, "late-night, slow");
        assert!(targets[0].synced_at.is_some());
        assert_eq!(store.sort_target_songs("PL1").unwrap().len(), 3);
        assert!(store.sort_target_songs("PL9").unwrap().is_empty());
        // Read whole again, its songs are what it has now.
        store.set_sort_target_songs("PL1", &[input("a", "Mira Vale")]).unwrap();
        assert_eq!(store.sort_target_songs("PL1").unwrap().len(), 1);

        // Audio features come from the library's analysis of the song.
        db.upsert_track(&input("new", "Mira Vale"), Some(true)).unwrap();
        db.save_dj_analysis("new", &crate::library_db::DjAnalysis { bpm: 92.0, musical_key: "8A".into(), beat_offset_ms: 0.0, intro_cue_ms: 0.0, outro_cue_ms: 0.0 }).unwrap();
        let facts = db.song_facts(&input("new", "Mira Vale")).unwrap();
        assert_eq!((facts.bpm, facts.key.as_deref()), (Some(92.0), Some("8A")));

        store.record_sort_like(&input("new", "Mira Vale"), Some("{}"), enabled + 5).unwrap();
        store.record_sort_like(&input("new", "Mira Vale"), None, enabled + 50).unwrap();
        let likes = store.sort_likes().unwrap();
        assert_eq!(likes.len(), 1);
        assert_eq!((likes[0].liked_at, likes[0].track_json.as_deref(), likes[0].facts.bpm), (enabled + 5, Some("{}"), Some(92.0)));
        // Older likes are the library's other liked songs.
        db.upsert_track(&input("old", "X"), Some(true)).unwrap();
        assert_eq!(store.older_likes().unwrap().iter().map(|l| l.facts.video_id.as_str()).collect::<Vec<_>>(), ["old"]);

        store.dismiss_sort("old").unwrap();
        assert!(store.sort_dismissed().unwrap().contains("old"));
        assert!(!store.sort_include_older());
        store.set_sort_include_older(true).unwrap();
        assert!(store.sort_include_older());

        // Turned off, its songs go; the count of likes keeps its start.
        store.set_sort_target("PL1", "Late Night", false).unwrap();
        assert!(store.sort_targets().unwrap().is_empty() && store.sort_target_songs("PL1").unwrap().is_empty());
        assert_eq!(store.sort_enabled_at(), Some(enabled));
    }
}
