//! Resolve a Spotify album once, even when several of its tracks are matched at once.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};

use tokio::sync::OnceCell;

use super::{Api, Track, YtTrack, gap, norm, ytm};
use crate::backend::Collection;
use crate::model::{Card, Target};

type AlbumKey = (String, String);
type AlbumSlot = Arc<OnceCell<Option<Collection>>>;

#[derive(Default)]
pub(super) struct Albums(Mutex<HashMap<AlbumKey, AlbumSlot>>);

impl Albums {
    pub(super) async fn find(&self, api: &Api, track: &Track) -> Option<YtTrack> {
        let album = track.album.as_deref()?.trim();
        let artist = track.artists.first()?.trim();
        let key = (norm(artist), exact_title(album));
        if key.0.is_empty() || key.1.is_empty() {
            return None;
        }
        self.find_with(&key, track, || async {
            let query = format!("{artist} {album}");
            let Ok(cards) = ytm::search_albums_in_english(api, &query)
                .await
                .inspect_err(|e| log::debug!("transfer album search: {e:#}"))
            else {
                return None;
            };
            let id = album_id(&cards, &key)?;
            ytm::album_in_english(api, id).await.inspect_err(|e| log::debug!("transfer album browse: {e:#}")).ok()
        })
        .await
    }

    async fn find_with<F: Future<Output = Option<Collection>>>(&self, key: &AlbumKey, track: &Track, load: impl FnOnce() -> F) -> Option<YtTrack> {
        let slot = self.0.lock().unwrap().entry(key.clone()).or_default().clone();
        let album = slot.get_or_init(load).await.as_ref()?;
        album_track(album, key, track).cloned()
    }
}

// Exact artist and album names prevent a similarly titled album or cover from being
// trusted. The remaining ties (e.g. two releases) retain YouTube's search order.
fn album_id<'a>(cards: &'a [Card], (artist, album): &AlbumKey) -> Option<&'a str> {
    cards.iter().find_map(|card| {
        let Target::Album(id) = &card.target else { return None };
        (exact_title(&card.title) == *album && card.links.iter().any(|a| norm(&a.name) == *artist)).then_some(id.as_str())
    })
}

fn album_track<'a>(album: &'a Collection, (artist, name): &AlbumKey, track: &Track) -> Option<&'a YtTrack> {
    if exact_title(&album.title) != *name || !album.artists.iter().any(|a| norm(&a.name) == *artist) {
        return None;
    }
    let title = exact_title(&track.name);
    if title.is_empty() {
        return None;
    }
    album
        .tracks
        .iter()
        .filter_map(|hit| {
            let seconds = gap(hit, track).filter(|&g| g <= 3)?;
            (exact_title(&hit.title) == title && hit.artists.iter().any(|a| norm(&a.name) == *artist) && guests_match(hit, track)).then_some(((hit.has_video(), seconds), hit))
        })
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, hit)| hit)
}

/// Unlike the looser song-search heuristics, don't flatten recording variants such
/// as "(Live)" into the original when choosing inside a particular album.
pub(super) fn exact_title(title: &str) -> String {
    norm(title_parts(title).0)
}

/// The featured artists can be in the title or byline. A track missing explicit
/// guests may be another recording of the same length (e.g. the solo "Levitating").
pub(super) fn guests_match(hit: &YtTrack, track: &Track) -> bool {
    if track.artists.len() <= 1 || !title_parts(&track.name).1 {
        return true;
    }
    let credits = norm(&format!("{} {}", hit.title, hit.artist_line()));
    track.artists.iter().skip(1).all(|a| credits.contains(&norm(a)))
}

/// The base title and whether a removed decoration mentioned featured artists.
fn title_parts(title: &str) -> (&str, bool) {
    fn decoration(s: &str) -> Option<bool> {
        let lower = s.trim().to_lowercase();
        let first = lower.split(|c: char| !c.is_alphanumeric()).next().unwrap_or("");
        if matches!(first, "feat" | "ft" | "featuring") {
            Some(true)
        } else {
            lower.split(|c: char| !c.is_alphanumeric()).any(|w| matches!(w, "remaster" | "remastered")).then_some(false)
        }
    }
    let (mut title, mut featured) = (title.trim(), false);
    loop {
        if title.ends_with([')', ']'])
            && let Some(open) = title.rfind(['(', '['])
            && let Some(guest) = decoration(&title[open + 1..title.len() - 1])
        {
            featured |= guest;
            title = title[..open].trim_end();
        } else if let Some((base, suffix)) = title.rsplit_once(" - ")
            && let Some(guest) = decoration(suffix)
        {
            featured |= guest;
            title = base.trim_end();
        } else {
            return (title, featured);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transfer::{matches, matching_live::afterglow_tracks, rank_candidates};
    use serde_json::Value;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn fixture(json: &str) -> Value {
        serde_json::from_str(json).unwrap()
    }

    fn album_fixture(id: &str) -> Collection {
        let browse = fixture(include_str!("../testdata/transfer-afterglow-album-browse.json"));
        let queue = fixture(include_str!("../testdata/transfer-afterglow-album-queue.json"));
        let (mut album, videos) = ytm::parse_album(&browse, id).unwrap();
        assert!(album.tracks[4].has_video());
        assert!(ytm::restore_album_songs(&mut album, &videos, &queue, None).unwrap() > 0);
        album
    }

    #[tokio::test]
    async fn afterglow_matches_in_one_album_lookup() {
        let search = fixture(include_str!("../testdata/transfer-afterglow-album-search.json"));
        let tracks = afterglow_tracks();
        let key = (norm("FKA twigs"), exact_title("EUSEXUA Afterglow"));
        let albums = Albums::default();
        let lookups = AtomicUsize::new(0);
        use futures_util::{StreamExt, stream};
        let hits: Vec<_> = stream::iter(&tracks)
            .map(|track| {
                albums.find_with(&key, track, || async {
                    lookups.fetch_add(1, Ordering::Relaxed);
                    tokio::task::yield_now().await;
                    let cards = ytm::parse_album_search(&search);
                    // Don't mistake EUSEXUA for EUSEXUA Afterglow, regardless of search order.
                    let cards: Vec<_> = cards.into_iter().rev().collect();
                    let id = album_id(&cards, &key).unwrap();
                    assert_eq!(id, "MPREb_SbChNsf7tlk");
                    Some(album_fixture(id))
                })
            })
            .buffered(tracks.len())
            .collect()
            .await;
        assert_eq!(lookups.load(Ordering::Relaxed), 1);
        for (i, (t, hit)) in tracks.iter().zip(hits.iter()).enumerate() {
            let song = hit.as_ref().unwrap();
            assert!(!song.has_video());
            assert_eq!(song.track_nr, Some(i as u16 + 1));
            assert_eq!(song.album.as_ref().unwrap().name, "EUSEXUA Afterglow");
            assert!(matches(song, t));
        }
        let songs = ytm::track_page(&fixture(include_str!("../testdata/transfer-cheap-hotel-songs.json"))).tracks;
        let videos = ytm::track_page(&fixture(include_str!("../testdata/transfer-cheap-hotel-videos.json"))).tracks;
        assert_eq!(songs.len(), 20);
        assert!(!songs.iter().any(|h| h.title == "Cheap Hotel"));
        assert_eq!(videos[0].title, "Cheap Hotel");
        assert_eq!(videos[0].duration, Some(427));
        let choices = rank_candidates(hits[4].clone(), songs, videos, &tracks[4]);
        assert_eq!(choices[0].0.id, "1FlambHOszQ");
        assert_eq!(choices[0].0.duration, Some(213));
        assert!(!choices[0].1);
        assert!(choices.iter().any(|(h, video)| h.title == "Cheap Hotel" && *video));
    }

    #[test]
    fn album_duration_and_song_preference() {
        let key = (norm("FKA twigs"), exact_title("EUSEXUA Afterglow"));
        let mut album = album_fixture("MPREb_SbChNsf7tlk");
        let song = album.tracks[4].clone();
        let mut track = afterglow_tracks().remove(4);
        track.duration = Some(210);
        let video = YtTrack {
            id: "video".into(),
            video: true,
            duration: track.duration,
            ..song.clone()
        };
        album.tracks.insert(0, video);
        // Both titles match and the video is closer in length, but favor the album song.
        assert_eq!(album_track(&album, &key, &track), Some(&song));
        track.duration = Some(209);
        assert!(album_track(&album, &key, &track).unwrap().has_video());
        track.duration = Some(206);
        assert!(album_track(&album, &key, &track).is_none());
    }

    #[test]
    fn title_decorations() {
        assert_eq!(exact_title("Wild And Alone (feat. PinkPantheress)"), exact_title("WILD and Alone [ft. PinkPantheress]"));
        assert_eq!(exact_title("Come Together (Remastered 2009)"), exact_title("COME TOGETHER - 2009 Remaster"));
        assert_eq!(exact_title("What’s Your Pleasure? - Remastered"), exact_title("What's Your Pleasure"));
        assert_ne!(exact_title("Cheap Hotel (Live)"), exact_title("Cheap Hotel"));
    }
}
