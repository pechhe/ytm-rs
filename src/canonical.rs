//! Canonical album version preference and on-demand "Find album version" resolver.
//!
//! YouTube Music often returns music videos, community/label uploads, singles, or
//! compilations before the canonical studio album track. This module prefers official
//! album audio tracks when recording identity and duration match, while keeping
//! underground/vinyl-only uploads safely untouched when no official album track exists.

use anyhow::Result;
use ytm_core::normalize::{names_look_similar, normalise_for_compare, normalize_track_display};

use crate::model::Track;
use crate::ytm;
use crate::ytmapi::Api;

const COMPILATION_HINTS: &[&str] = &[
    "greatest hits",
    "best of",
    "the essential",
    "essential ",
    "anthology",
    "very best",
    "ultimate collection",
    "platinum collection",
    "now that's what i call",
    "ministry of sound",
    "clubland",
    "top hits",
    "hits collection",
    "definitive collection",
    "complete collection",
    "singles collection",
    "various artists",
    "soundtrack",
    "original motion picture",
];

const VERSION_MARKERS: &[&str] = &[
    "remix",
    "dub",
    "live",
    "acoustic",
    "instrumental",
    "radio edit",
    "extended",
    "club mix",
    "vip",
    "rework",
    "demo",
    "unplugged",
    "session",
    "edit",
    "karaoke",
    "cover",
    "tribute",
    "sped up",
    "slowed",
];

pub fn is_compilation_album(album_name: &str) -> bool {
    let lower = album_name.to_ascii_lowercase();
    COMPILATION_HINTS.iter().any(|h| lower.contains(h))
}

fn is_single_like_album(track_title: &str, album_name: &str) -> bool {
    let nt = normalise_for_compare(track_title);
    let na = normalise_for_compare(album_name);
    if nt.is_empty() || na.is_empty() {
        return false;
    }
    na == nt || na == format!("{nt} single") || na.ends_with(" ep")
}

/// Extract version markers (remix/dub/live/acoustic/etc.) so we never swap an
/// original track for a remix or vice versa.
fn version_markers(title: &str) -> Vec<&'static str> {
    let lower = title.to_ascii_lowercase();
    VERSION_MARKERS
        .iter()
        .copied()
        .filter(|m| lower.contains(m))
        .collect()
}

/// Preference score for a track candidate representing the same recording:
/// studio album audio > single/EP audio > compilation audio > non-album audio > video > upload.
pub fn canonical_score(t: &Track) -> i32 {
    let mut score = 0i32;
    if t.is_upload() {
        score -= 50;
    }
    if t.music_video || t.video {
        score -= 35;
    } else {
        score += 20;
    }
    match &t.album {
        Some(a) if !a.name.trim().is_empty() => {
            if is_compilation_album(&a.name) {
                score += 10;
            } else if is_single_like_album(&t.title, &a.name) {
                score += 22;
            } else {
                // Full studio album (distinct album name, official audio)
                score += 40;
            }
            if a.id.is_some() {
                score += 8;
            }
        }
        _ => {
            score -= 10;
        }
    }
    if t.plays.is_some() {
        score += 3;
    }
    score
}

/// Re-order duplicate or same-recording entries within a search result list so that
/// when YouTube Music returns multiple versions of the same song (single, album, video),
/// the canonical studio album track appears first without shuffling unrelated songs.
pub fn prefer_canonical_in_search(tracks: &mut [Track]) {
    if tracks.len() < 2 {
        return;
    }
    // Group indices by (normalized base title, normalized primary artist, version markers).
    // Within each duplicate group, place the highest canonical_score first at the earliest slot.
    let keys: Vec<(String, String, Vec<&'static str>)> = tracks
        .iter()
        .map(|t| {
            let norm = normalize_track_display(&t.title, &t.artist_line(), t.album.is_some());
            let primary_artist = t
                .artists
                .first()
                .map(|a| a.name.as_str())
                .unwrap_or(&norm.artist);
            (
                normalise_for_compare(&norm.title),
                normalise_for_compare(primary_artist),
                version_markers(&norm.title),
            )
        })
        .collect();

    let mut visited = vec![false; tracks.len()];
    for i in 0..tracks.len() {
        if visited[i] || keys[i].0.is_empty() || keys[i].1.is_empty() {
            continue;
        }
        let mut group = vec![i];
        visited[i] = true;
        for j in (i + 1)..tracks.len() {
            if visited[j] {
                continue;
            }
            if keys[j] == keys[i] {
                let dur_ok = match (tracks[i].duration, tracks[j].duration) {
                    (Some(a), Some(b)) => a.abs_diff(b) <= 12,
                    _ => true,
                };
                if dur_ok {
                    group.push(j);
                    visited[j] = true;
                }
            }
        }
        if group.len() > 1 {
            let best_idx = group
                .iter()
                .copied()
                .max_by_key(|&idx| (canonical_score(&tracks[idx]), std::cmp::Reverse(idx)))
                .unwrap_or(i);
            if best_idx != i {
                tracks.swap(i, best_idx);
            }
        }
    }
}

/// Search YouTube Music for the canonical official album version of `track`.
///
/// Uses normalized artist + title (so messy YouTube/label uploads search cleanly),
/// verifies recording match (title, artist, mix/version markers, and duration within ±15s),
/// and returns `Ok(Some(best))` only when a cleaner/more canonical official track exists.
/// Returns `Ok(None)` when no official album version matches (e.g. vinyl-only promo).
pub async fn find_album_version(api: &Api, track: &Track) -> Result<Option<Track>> {
    let resolved = crate::display_meta::resolve_track(track);
    let clean_title = resolved.title.trim();
    let clean_artist = resolved.artist.trim();
    if clean_title.is_empty() {
        return Ok(None);
    }

    let query = if clean_artist.is_empty() {
        clean_title.to_owned()
    } else {
        format!("{clean_artist} {clean_title}")
    };

    let hits = ytm::search_songs(api, &query, false).await?;
    let target_title = normalise_for_compare(clean_title);
    let target_versions = version_markers(clean_title);
    let current_score = canonical_score(track);

    let mut best: Option<(i32, u32, Track)> = None;
    for hit in hits {
        if hit.id == track.id {
            continue;
        }
        if hit.music_video || hit.video || hit.is_upload() {
            continue;
        }
        // Must actually belong to an album.
        let Some(alb) = &hit.album else {
            continue;
        };
        if alb.name.trim().is_empty() {
            continue;
        }
        // Check title & recording version match.
        let hit_norm = normalize_track_display(&hit.title, &hit.artist_line(), true);
        let hit_title = normalise_for_compare(&hit_norm.title);
        if hit_title != target_title {
            continue;
        }
        if version_markers(&hit_norm.title) != target_versions {
            continue;
        }
        // Check artist similarity.
        if !clean_artist.is_empty()
            && !names_look_similar(Some(clean_artist), Some(&hit.artist_line()))
            && !hit
                .artists
                .iter()
                .any(|a| names_look_similar(Some(clean_artist), Some(&a.name)))
        {
            continue;
        }
        // Check duration proximity (never swap a 3m radio edit with a 9m club dub).
        let dur_diff = match (track.duration, hit.duration) {
            (Some(a), Some(b)) => {
                let d = a.abs_diff(b);
                if d > 15 {
                    continue;
                }
                d
            }
            _ => 0,
        };

        let score = canonical_score(&hit);
        // Only recommend an upgrade if it's strictly better (or current track had no album / was video / compilation).
        let already_clean_studio = !track.music_video
            && !track.video
            && !track.is_upload()
            && track.album.as_ref().is_some_and(|a| !a.name.is_empty() && !is_compilation_album(&a.name) && !is_single_like_album(&track.title, &a.name));
        if already_clean_studio && score <= current_score {
            continue;
        }
        let replace = match &best {
            None => true,
            Some((bs, bd, _)) => score > *bs || (score == *bs && dur_diff < *bd),
        };
        if replace {
            best = Some((score, dur_diff, hit));
        }
    }

    Ok(best.map(|(_, _, t)| t))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Link;

    fn mk(id: &str, title: &str, artist: &str, album: Option<&str>, video: bool) -> Track {
        Track {
            id: id.into(),
            title: title.into(),
            artists: vec![Link { name: artist.into(), id: None }],
            album: album.map(|a| Link { name: a.into(), id: Some(format!("MPREb_{a}")) }),
            duration: Some(240),
            video,
            music_video: video,
            ..Default::default()
        }
    }

    #[test]
    fn prefers_studio_album_over_single_compilation_and_video() {
        let video = mk("v1", "Digital Love", "Daft Punk", None, true);
        let single = mk("s1", "Digital Love", "Daft Punk", Some("Digital Love"), false);
        let comp = mk("c1", "Digital Love", "Daft Punk", Some("Greatest Hits"), false);
        let album = mk("a1", "Digital Love", "Daft Punk", Some("Discovery"), false);

        assert!(canonical_score(&album) > canonical_score(&single));
        assert!(canonical_score(&single) > canonical_score(&comp));
        assert!(canonical_score(&comp) > canonical_score(&video));

        let mut list = vec![video, comp, single, album];
        prefer_canonical_in_search(&mut list);
        assert_eq!(list[0].id, "a1");
    }

    #[test]
    fn does_not_merge_remix_with_original() {
        let orig = mk("o1", "Digital Love", "Daft Punk", Some("Digital Love"), false);
        let remix = mk("r1", "Digital Love (Boris Dlugosch Remix)", "Daft Punk", Some("Daft Club"), false);
        let mut list = vec![orig.clone(), remix.clone()];
        prefer_canonical_in_search(&mut list);
        assert_eq!(list[0].id, "o1");
        assert_eq!(list[1].id, "r1");
    }
}
