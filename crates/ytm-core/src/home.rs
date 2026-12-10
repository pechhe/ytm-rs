//! Local "Your Music" Home feed builder driven by `LibraryDb`.
//!
//! Computes personalized, deterministic shelves from the listener's own library
//! (recent plays, forgotten favorites, Listen Later backlog, recent uploads/grabs,
//! and top artists for filtering new releases) — shared between Mac and iOS.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::library_db::{LibraryDb, TrackRecord};
use crate::listen_later::ListenLaterItem;
use crate::normalize::normalise_for_compare;

const SECS_PER_DAY: i64 = 86_400;

/// An artist the listener genuinely listens to, derived from local plays, likes,
/// loves, and saved albums.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PreferredArtist {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist_id: Option<String>,
    pub score: f32,
}

/// Complete local "Your Music" snapshot for the top half of the unified Home screen.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LocalHome {
    /// Most recently played songs, newest first.
    pub jump_back_in: Vec<TrackRecord>,
    /// Unlistened Listen Later items (preview for Home).
    pub listen_later: Vec<ListenLaterItem>,
    pub listen_later_total: usize,
    /// Well-liked / heavily played tracks not heard in a while, with low skip rate.
    pub forgotten_favorites: Vec<TrackRecord>,
    /// Recently added local/Grab uploads, newest first.
    pub recent_uploads: Vec<TrackRecord>,
    /// Ranked list of the listener's real top artists (for filtering new releases).
    pub preferred_artists: Vec<PreferredArtist>,
}

impl LibraryDb {
    /// Build the local "Your Music" shelves for the unified Home page.
    pub fn local_home(&self, now_unix: i64) -> anyhow::Result<LocalHome> {
        let tracks = self.all_tracks()?;
        let saved_albums = self.saved_albums().unwrap_or_default();
        let all_ll = self.list_listen_later().unwrap_or_default();

        let unlistened_ll: Vec<ListenLaterItem> = all_ll.into_iter().filter(|i| !i.is_listened()).collect();
        let listen_later_total = unlistened_ll.len();
        let listen_later: Vec<ListenLaterItem> = unlistened_ll.into_iter().take(12).collect();

        // ---- Jump back in (recently played)
        let mut played: Vec<&TrackRecord> = tracks
            .iter()
            .filter(|t| t.last_played_at.is_some())
            .collect();
        played.sort_by(|a, b| {
            b.last_played_at
                .unwrap_or(0)
                .cmp(&a.last_played_at.unwrap_or(0))
                .then_with(|| b.play_count.cmp(&a.play_count))
        });
        let jump_back_in: Vec<TrackRecord> = played.into_iter().take(16).cloned().collect();

        // ---- Forgotten favorites: loved or liked/frequently played, low skip ratio,
        // not played recently (prefer >= 30 days quiet; fall back to >= 14 days for young libraries).
        let forgotten_favorites = pick_forgotten_favorites(&tracks, now_unix, 30 * SECS_PER_DAY)
            .or_else(|| pick_forgotten_favorites(&tracks, now_unix, 14 * SECS_PER_DAY))
            .unwrap_or_default();

        // ---- Recent uploads / grabbed tracks
        let mut uploads: Vec<&TrackRecord> = tracks.iter().filter(|t| t.is_upload).collect();
        uploads.sort_by_key(|a| std::cmp::Reverse(a.first_seen_at));
        let recent_uploads: Vec<TrackRecord> = uploads.into_iter().take(12).cloned().collect();

        // ---- Preferred artists (plays + likes + loves + saved albums)
        let mut artist_scores: HashMap<String, (String, Option<String>, f32)> = HashMap::new();
        let mut add_artist = |name: &str, id: Option<&str>, weight: f32| {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                return;
            }
            let key = normalise_for_compare(trimmed);
            if key.is_empty() {
                return;
            }
            let entry = artist_scores
                .entry(key)
                .or_insert_with(|| (trimmed.to_owned(), None, 0.0));
            entry.2 += weight;
            if entry.1.is_none()
                && let Some(aid) = id.filter(|s| !s.is_empty())
            {
                entry.1 = Some(aid.to_owned());
            }
        };

        for t in &tracks {
            let primary = t.first_artist.as_deref().unwrap_or(&t.artist);
            let mut w = (t.play_count as f32).min(25.0) * 1.5;
            if t.loved_at.is_some() {
                w += 6.0;
            } else if t.liked_at.is_some() {
                w += 2.5;
            }
            if t.last_played_at.is_some_and(|lp| now_unix - lp <= 45 * SECS_PER_DAY) {
                w += 2.0;
            }
            if t.skip_count > t.play_count.saturating_add(1) {
                w *= 0.4;
            }
            if w > 0.0 {
                add_artist(primary, t.artist_id.as_deref(), w);
            }
        }
        for alb in &saved_albums {
            add_artist(&alb.artist, None, 5.0);
        }

        let mut preferred_artists: Vec<PreferredArtist> = artist_scores
            .into_values()
            .map(|(name, artist_id, score)| PreferredArtist { name, artist_id, score })
            .collect();
        preferred_artists.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.name.cmp(&b.name))
        });
        preferred_artists.truncate(60);

        Ok(LocalHome {
            jump_back_in,
            listen_later,
            listen_later_total,
            forgotten_favorites,
            recent_uploads,
            preferred_artists,
        })
    }
}

fn pick_forgotten_favorites(
    tracks: &[TrackRecord],
    now_unix: i64,
    min_quiet_secs: i64,
) -> Option<Vec<TrackRecord>> {
    let cutoff = now_unix.saturating_sub(min_quiet_secs);
    let mut scored: Vec<(f32, &TrackRecord)> = tracks
        .iter()
        .filter_map(|t| {
            let liked = t.liked_at.is_some();
            let loved = t.loved_at.is_some();
            if !loved && !(liked && t.play_count >= 1) && t.play_count < 3 {
                return None;
            }
            // Low skip ratio.
            if t.skip_count > t.play_count.saturating_add(1) {
                return None;
            }
            // Must have been quiet since `cutoff` (either played before cutoff, or liked before cutoff and never replayed recently).
            let reference = match t.last_played_at {
                Some(lp) if lp <= cutoff => lp,
                Some(_) => return None,
                None => match t.liked_at.or(t.loved_at) {
                    Some(ts) if ts <= cutoff => ts,
                    _ => return None,
                },
            };
            let days_quiet = ((now_unix - reference).max(0) as f32 / SECS_PER_DAY as f32).min(365.0);
            let affinity = (t.play_count as f32).min(20.0) * 1.4
                + if loved { 8.0 } else if liked { 3.0 } else { 0.0 };
            let score = affinity * (1.0 + (days_quiet / 90.0));
            Some((score, t))
        })
        .collect();
    if scored.is_empty() {
        return None;
    }
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    // Avoid filling the shelf with 6 tracks from the same artist.
    let mut out = Vec::with_capacity(16);
    let mut per_artist: HashMap<String, usize> = HashMap::new();
    for (_, t) in scored {
        let key = normalise_for_compare(t.first_artist.as_deref().unwrap_or(&t.artist));
        let count = per_artist.entry(key).or_insert(0);
        if *count >= 2 {
            continue;
        }
        *count += 1;
        out.push(t.clone());
        if out.len() >= 16 {
            break;
        }
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library_db::TrackInput;

    #[test]
    fn builds_jump_back_in_forgotten_and_preferred_artists() {
        let db = LibraryDb::open_in_memory().unwrap();
        let now = 1_750_000_000;
        let old = now - 60 * SECS_PER_DAY;
        let recent = now - 3600;

        db.upsert_track(
            &TrackInput {
                video_id: "recent1".into(),
                title: "Recent Song".into(),
                artist: "Artist A".into(),
                artist_id: Some("UC_A".into()),
                ..Default::default()
            },
            Some(true),
        )
        .unwrap();
        db.upsert_track(
            &TrackInput {
                video_id: "old_fav".into(),
                title: "Forgotten Gem".into(),
                artist: "Artist B".into(),
                artist_id: Some("UC_B".into()),
                ..Default::default()
            },
            Some(true),
        )
        .unwrap();

        // Simulate playback timestamps directly.
        {
            let conn = db.conn.lock().unwrap();
            conn.execute(
                "UPDATE tracks SET play_count = 5, last_played_at = ?1 WHERE video_id = 'recent1'",
                [recent],
            )
            .unwrap();
            conn.execute(
                "UPDATE tracks SET play_count = 8, last_played_at = ?1, loved_at = ?1 WHERE video_id = 'old_fav'",
                [old],
            )
            .unwrap();
        }

        let home = db.local_home(now).unwrap();
        assert_eq!(home.jump_back_in.len(), 2);
        assert_eq!(home.jump_back_in[0].video_id, "recent1");
        assert_eq!(home.forgotten_favorites.len(), 1);
        assert_eq!(home.forgotten_favorites[0].video_id, "old_fav");
        assert!(home.preferred_artists.iter().any(|a| a.artist_id.as_deref() == Some("UC_B")));
    }
}
