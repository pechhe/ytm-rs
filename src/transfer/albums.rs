//! Resolve a Spotify album once, even when several of its tracks are matched at once.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{StreamExt, stream};
use tokio::{sync::{Mutex as AsyncMutex, Semaphore}, time::Instant};

use super::{Api, Track, YtTrack, gap, norm, recording::{exact_title, primary_name, same_recording}, ytm};
use crate::backend::Collection;
use crate::model::{Card, Target};

type AlbumKey = (String, String, Option<i32>);
type AlbumSlot = Arc<AsyncMutex<Slot>>;
const RETRY_COOLDOWN: Duration = Duration::from_secs(5);
const RELEASE_BROWSES: usize = 4;

#[derive(Default)]
enum Lookup {
    #[default]
    Untried,
    RetryAt(Instant),
    Done,
}

#[derive(Default)]
struct Releases {
    loaded: Vec<Collection>,
    failed: Vec<String>,
}

#[derive(Default)]
struct Slot {
    lookup: Lookup,
    releases: Option<Releases>,
}

#[derive(Default)]
pub(super) struct AlbumRows {
    pub(super) rows: Vec<YtTrack>,
    pub(super) incomplete: bool,
}

pub(super) struct Albums {
    slots: Mutex<HashMap<AlbumKey, AlbumSlot>>,
    browses: Semaphore,
}

impl Default for Albums {
    fn default() -> Self {
        Self { slots: Mutex::default(), browses: Semaphore::new(RELEASE_BROWSES) }
    }
}

impl Albums {
    pub(super) async fn find(&self, api: &Api, track: &Track, wait_for_retry: bool) -> AlbumRows {
        let (Some(album), Some(artist)) = (&track.album, track.artists.first()) else { return AlbumRows::default() };
        let artist = primary_name(artist);
        let key = (norm(artist), exact_title(album), track.release_year);
        if key.0.is_empty() || key.1.is_empty() {
            return AlbumRows::default();
        }
        let key = &key;
        self.find_with(key, track, wait_for_retry, |failed| async move {
            let ids = if let Some(ids) = failed {
                ids
            } else {
                let query = format!("{} {}", artist.trim(), album.trim());
                let cards = ytm::search_albums_in_english(api, &query).await?;
                album_ids(&cards, key).into_iter().map(str::to_owned).collect()
            };
            Ok(self.browse_releases(ids, |id| async move { ytm::album_in_english(api, &id).await }).await)
        }).await
    }

    async fn browse_releases<F: Future<Output = anyhow::Result<Collection>>>(
        &self, ids: Vec<String>, browse: impl Fn(String) -> F,
    ) -> Releases {
        let browse = &browse;
        let mut results = stream::iter(ids).map(|id| async move {
            let _permit = self.browses.acquire().await.expect("album semaphore is never closed");
            let result = browse(id.clone()).await;
            (id, result)
        }).buffer_unordered(RELEASE_BROWSES);
        let mut releases = Releases::default();
        while let Some((id, result)) = results.next().await {
            match result {
                Ok(album) => releases.loaded.push(album),
                Err(e) => {
                    log::debug!("transfer album browse {id}: {e:#}");
                    releases.failed.push(id);
                }
            }
        }
        releases
    }

    async fn find_with<F: Future<Output = anyhow::Result<Releases>>>(
        &self, key: &AlbumKey, track: &Track, wait_for_retry: bool, mut load: impl FnMut(Option<Vec<String>>) -> F,
    ) -> AlbumRows {
        let slot = self.slots.lock().unwrap().entry(key.clone()).or_default().clone();
        // Same-album requests share one in-flight load, including on the single retry.
        let mut state = slot.lock().await;
        loop {
            let retry = match state.lookup {
                Lookup::Untried => false,
                Lookup::RetryAt(at) if wait_for_retry || Instant::now() >= at => {
                    if Instant::now() < at {
                        tokio::time::sleep_until(at).await;
                    }
                    true
                }
                Lookup::RetryAt(_) | Lookup::Done => break,
            };
            let failed = state.releases.as_ref().map(|r| r.failed.clone());
            let complete = match load(failed).await {
                Ok(releases) => {
                    let cached = state.releases.get_or_insert_with(Releases::default);
                    cached.loaded.extend(releases.loaded);
                    cached.failed = releases.failed;
                    cached.failed.is_empty()
                }
                Err(e) => {
                    log::debug!("transfer album lookup: {e:#}");
                    false
                }
            };
            state.lookup = if complete || retry { Lookup::Done } else { Lookup::RetryAt(Instant::now() + RETRY_COOLDOWN) };
            if !wait_for_retry {
                break;
            }
        }
        state.releases.as_ref().map_or_else(AlbumRows::default, |r| AlbumRows {
            rows: album_tracks(&r.loaded, key, track),
            incomplete: !r.failed.is_empty(),
        })
    }
}

fn year(subtitle: &str) -> Option<i32> {
    subtitle.rsplit(" • ").next().filter(|s| s.len() == 4)?.parse().ok()
}

// Prefer exact release years over undated cards; a known different year isn't
// evidence for this album. Check the browse year too when search left it out.
fn album_ids<'a>(cards: &'a [Card], (artist, album, want_year): &AlbumKey) -> Vec<&'a str> {
    let mut hits: Vec<_> = cards.iter().filter_map(|card| {
        let Target::Album(id) = &card.target else { return None };
        let release = year(&card.subtitle);
        (exact_title(&card.title) == *album && card.links.iter().any(|a| norm(&a.name) == *artist) && years_agree(release, *want_year))
            .then_some((want_year.is_some() && release == *want_year, id.as_str()))
    }).collect();
    if hits.iter().any(|&(same_year, _)| same_year) {
        hits.retain(|&(same_year, _)| same_year);
    }
    let mut ids: Vec<_> = hits.into_iter().map(|(_, id)| id).collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

fn years_agree(got: Option<i32>, want: Option<i32>) -> bool {
    got.zip(want).is_none_or(|(got, want)| got == want)
}

fn album_tracks(albums: &[Collection], (artist, name, want_year): &AlbumKey, track: &Track) -> Vec<YtTrack> {
    let title = exact_title(&track.name);
    if title.is_empty() {
        return Vec::new();
    }
    let at_position = |hit: &YtTrack| track.track_nr.is_some() && hit.track_nr == track.track_nr;
    let mut releases = Vec::new();
    for album in albums {
        let release = year(&album.subtitle);
        if exact_title(&album.title) != *name || !album.artists.iter().any(|a| norm(&a.name) == *artist) || !years_agree(release, *want_year) {
            continue;
        }
        let mut hits: Vec<_> = album.tracks.iter().filter_map(|hit| {
            gap(hit, track).filter(|&g| g <= 3)?;
            (exact_title(&hit.title) == title && hit.artists.iter().any(|a| norm(&a.name) == *artist) && same_recording(hit, track))
                .then_some(((at_position(hit), !hit.has_video()), hit))
        }).collect();
        if let Some(best) = hits.iter().map(|&(rank, _)| rank).max() {
            hits.retain(|&(rank, _)| rank == best);
            releases.push(((want_year.is_some() && release == *want_year, best.0), hits));
        }
    }
    let Some(best) = releases.iter().map(|(rank, _)| *rank).max() else { return Vec::new() };
    let mut result: Vec<_> = releases.into_iter().filter(|(rank, _)| *rank == best)
        .flat_map(|(_, hits)| hits.into_iter().map(|(_, hit)| hit.clone())).collect();
    result.sort_by(|a, b| a.id.cmp(&b.id));
    result.dedup_by(|a, b| a.id == b.id);
    result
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
        let key = (norm("FKA twigs"), exact_title("EUSEXUA Afterglow"), Some(2025));
        let albums = Albums::default();
        let lookups = AtomicUsize::new(0);
        use futures_util::{StreamExt, stream};
        let hits: Vec<_> = stream::iter(&tracks)
            .map(|track| {
                albums.find_with(&key, track, false, |_| async {
                    lookups.fetch_add(1, Ordering::Relaxed);
                    tokio::task::yield_now().await;
                    let cards = ytm::parse_album_search(&search);
                    // Don't mistake EUSEXUA for EUSEXUA Afterglow, regardless of search order.
                    let cards: Vec<_> = cards.into_iter().rev().collect();
                    let ids = album_ids(&cards, &key);
                    assert_eq!(ids, ["MPREb_SbChNsf7tlk"]);
                    Ok(Releases { loaded: vec![album_fixture(ids[0])], ..Default::default() })
                })
            })
            .buffered(tracks.len())
            .collect()
            .await;
        assert_eq!(lookups.load(Ordering::Relaxed), 1);
        for (i, (t, hit)) in tracks.iter().zip(hits.iter()).enumerate() {
            let [song] = hit.rows.as_slice() else { panic!("expected one album song: {}", t.name) };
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
        let choices = rank_candidates(hits[4].rows.clone(), songs, videos, &tracks[4]);
        assert_eq!(choices.rows[0].0.id, "1FlambHOszQ");
        assert_eq!(choices.rows[0].0.duration, Some(213));
        assert!(!choices.rows[0].1);
        assert!(choices.rows.iter().any(|(h, video)| h.title == "Cheap Hotel" && *video));
    }

    #[tokio::test(start_paused = true)]
    async fn transient_lookup_is_retried_after_cooldown() {
        let albums = Albums::default();
        let key = (norm("FKA twigs"), exact_title("EUSEXUA Afterglow"), None);
        let track = &afterglow_tracks()[4];
        let failure = |_| async { anyhow::bail!("temporary search failure") };
        assert!(albums.find_with(&key, track, false, failure).await.rows.is_empty());
        assert!(albums.find_with(&key, track, false, |_| async { panic!("retried before cooldown") }).await.rows.is_empty());
        tokio::time::advance(RETRY_COOLDOWN).await;
        let hits = albums.find_with(&key, track, false, |_| async { Ok(Releases { loaded: vec![album_fixture("MPREb_SbChNsf7tlk")], ..Default::default() }) }).await;
        assert_eq!(hits.rows.len(), 1);
        assert_eq!(hits.rows[0].id, "1FlambHOszQ");

        let failed = Albums::default();
        assert!(failed.find_with(&key, track, false, failure).await.rows.is_empty());
        tokio::time::advance(RETRY_COOLDOWN).await;
        assert!(failed.find_with(&key, track, false, failure).await.rows.is_empty());
        let missed = Albums::default();
        assert!(missed.find_with(&key, track, false, |_| async { Ok(Releases::default()) }).await.rows.is_empty());
        tokio::time::advance(RETRY_COOLDOWN).await;
        assert!(failed.find_with(&key, track, false, |_| async { panic!("third attempt") }).await.rows.is_empty());
        assert!(missed.find_with(&key, track, false, |_| async { panic!("retried a definitive miss") }).await.rows.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn review_waits_for_the_shared_album_retry() {
        use std::future::ready;
        use crate::transfer::candidates_with;

        let albums = Albums::default();
        let key = (norm("FKA twigs"), exact_title("EUSEXUA Afterglow"), None);
        let track = &afterglow_tracks()[4];
        let start = Instant::now();
        let attempts = AtomicUsize::new(0);
        albums.find_with(&key, track, false, |_| async { anyhow::bail!("initial failure") }).await;
        let review = || candidates_with(track, |wait| albums.find_with(&key, track, wait, |_| async {
            assert!(Instant::now() >= start + RETRY_COOLDOWN);
            attempts.fetch_add(1, Ordering::Relaxed);
            Ok(Releases { loaded: vec![album_fixture("MPREb_SbChNsf7tlk")], ..Default::default() })
        }), ready(Ok(vec![])), ready(Ok(vec![])));
        let (a, b) = tokio::join!(review(), review());
        for choices in [a, b] {
            assert_eq!(choices.automatic_pick(track).map(|hit| hit.id.as_str()), Some("1FlambHOszQ"));
        }
        assert_eq!(attempts.load(Ordering::Relaxed), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn browse_keeps_successes_and_limits_concurrency_across_albums() {
        let albums = Albums::default();
        let active = &AtomicUsize::new(0);
        let peak = &AtomicUsize::new(0);
        let browse = |id: String| async move {
            let count = active.fetch_add(1, Ordering::Relaxed) + 1;
            peak.fetch_max(count, Ordering::Relaxed);
            tokio::time::sleep(Duration::from_secs(1)).await;
            active.fetch_sub(1, Ordering::Relaxed);
            if id == "unavailable" {
                anyhow::bail!("temporary browse failure");
            }
            Ok(album_fixture(&id))
        };
        let ids = |xs: [&str; 3]| xs.map(str::to_owned).to_vec();
        let (a, b) = tokio::join!(albums.browse_releases(ids(["unavailable", "b", "c"]), browse), albums.browse_releases(ids(["d", "e", "f"]), browse));
        assert_eq!(a.loaded.len(), 2);
        assert_eq!(a.failed, ["unavailable"]);
        assert_eq!(b.loaded.len(), 3);
        assert!(b.failed.is_empty());
        assert_eq!(peak.load(Ordering::Relaxed), RELEASE_BROWSES);
    }

    #[tokio::test(start_paused = true)]
    async fn partial_album_rows_stay_doubtful_until_all_releases_are_loaded() {
        use crate::transfer::{candidates_with, search_with_album};
        use std::future::ready;

        let key = (norm("FKA twigs"), exact_title("EUSEXUA Afterglow"), None);
        let track = &afterglow_tracks()[4];
        for recovered in [false, true] {
            let albums = Albums::default();
            let initial = albums.find_with(&key, track, false, |failed| async move {
                assert!(failed.is_none());
                Ok(Releases { loaded: vec![album_fixture("MPREb_SbChNsf7tlk")], failed: vec!["other-release".into()] })
            }).await;
            let [song] = initial.rows.as_slice() else { panic!("successful browse lost") };
            let song = song.clone();
            let found = search_with_album(track, initial, ready(Ok(None))).await.unwrap();
            assert_eq!(found, Some((song.clone(), false)));
            let empty = AlbumRows { incomplete: true, ..Default::default() };
            let found = search_with_album(track, empty, ready(Ok(Some((song.clone(), true))))).await.unwrap();
            assert_eq!(found, Some((song.clone(), false)));

            let choices = candidates_with(track, |wait| albums.find_with(&key, track, wait, |failed| async move {
                assert_eq!(failed.unwrap(), ["other-release"]);
                let mut releases = Releases::default();
                if recovered {
                    // The other release doesn't carry this track; the cached song is now unique.
                    let mut other = album_fixture("other-release");
                    other.tracks.clear();
                    releases.loaded.push(other);
                } else {
                    releases.failed.push("other-release".into());
                }
                Ok(releases)
            }), ready(Ok(vec![])), ready(Ok(vec![]))).await;
            assert_eq!(choices.rows.as_slice(), &[(song.clone(), false)]);
            assert_eq!(choices.automatic_pick(track), recovered.then_some(&song));
            let cached = albums.find_with(&key, track, true, |_| async { panic!("third attempt") }).await;
            assert_eq!(cached.incomplete, !recovered);
        }
    }

    #[test]
    fn album_duration_and_song_preference() {
        let key = (norm("FKA twigs"), exact_title("EUSEXUA Afterglow"), None);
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
        assert_eq!(album_tracks(std::slice::from_ref(&album), &key, &track), [song]);
        track.duration = Some(209);
        assert!(album_tracks(std::slice::from_ref(&album), &key, &track)[0].has_video());
        track.duration = Some(206);
        assert!(album_tracks(&[album], &key, &track).is_empty());
    }

    #[test]
    fn duration_alone_does_not_break_an_album_tie() {
        let key = (norm("FKA twigs"), exact_title("EUSEXUA Afterglow"), None);
        let mut track = afterglow_tracks().remove(4);
        track.track_nr = None;
        assert_eq!(track.duration, Some(212));
        let mut album = album_fixture("MPREb_SbChNsf7tlk");
        assert_eq!(album.tracks[4].duration, Some(213));
        album.tracks.push(YtTrack { id: "exact-duration".into(), duration: track.duration, ..album.tracks[4].clone() });
        let rows = album_tracks(&[album], &key, &track);
        assert_eq!(rows.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(), ["1FlambHOszQ", "exact-duration"]);
        assert!(rank_candidates(rows, vec![], vec![], &track).automatic_pick(&track).is_none());
    }

    #[test]
    fn tied_release_and_track_ids_are_not_clean() {
        let search = fixture(include_str!("../testdata/transfer-afterglow-album-search.json"));
        let mut key = (norm("FKA twigs"), exact_title("EUSEXUA Afterglow"), None);
        let mut cards = ytm::parse_album_search(&search);
        let mut second = cards.iter().find(|c| exact_title(&c.title) == key.1).unwrap().clone();
        second.target = Target::Album("other-release".into());
        second.subtitle = second.subtitle.replace("2025", "2024");
        cards.insert(0, second);
        assert_eq!(album_ids(&cards, &key), ["MPREb_SbChNsf7tlk", "other-release"]);
        key.2 = Some(2025);
        assert_eq!(album_ids(&cards, &key), ["MPREb_SbChNsf7tlk"]);
        key.2 = None;

        let mut track = afterglow_tracks().remove(4);
        track.track_nr = None;
        let mut album = album_fixture("MPREb_SbChNsf7tlk");
        let song = album.tracks[4].clone();
        let other = YtTrack { id: "other-recording".into(), track_nr: Some(12), ..song.clone() };
        let mut second_album = album_fixture("other-release");
        second_album.tracks[4] = other.clone();
        let rows = album_tracks(&[second_album, album_fixture("MPREb_SbChNsf7tlk")], &key, &track);
        assert_eq!(rows, [song.clone(), other.clone()]);
        let candidates = rank_candidates(rows, vec![], vec![], &track);
        assert!(candidates.automatic_pick(&track).is_none());

        album.tracks.insert(0, other.clone());
        let rows = album_tracks(std::slice::from_ref(&album), &key, &track);
        assert_eq!(rows, [song.clone(), other]);
        assert!(rank_candidates(rows, vec![song.clone()], vec![], &track).automatic_pick(&track).is_none());
        track.track_nr = song.track_nr;
        assert_eq!(album_tracks(&[album], &key, &track), [song]);
    }

    #[test]
    fn equal_length_live_video_from_search_stays_in_review() {
        let track = &afterglow_tracks()[4];
        let page = ytm::track_page(&fixture(include_str!("../testdata/transfer-live-recording.json")));
        let choices = rank_candidates(vec![], vec![], page.tracks, track);
        assert_eq!(choices.rows.len(), 1);
        assert!(choices.rows[0].1);
        assert_eq!(choices.rows[0].0.duration, track.duration);
        assert!(choices.automatic_pick(track).is_none());
    }

    #[test]
    fn title_decorations() {
        assert_eq!(exact_title("Wild And Alone (feat. PinkPantheress)"), exact_title("WILD and Alone [ft. PinkPantheress]"));
        assert_eq!(exact_title("Come Together (Remastered 2009)"), exact_title("COME TOGETHER - 2009 Remaster"));
        assert_eq!(exact_title("What’s Your Pleasure? - Remastered"), exact_title("What's Your Pleasure"));
        assert_ne!(exact_title("Cheap Hotel (Live)"), exact_title("Cheap Hotel"));
        assert_eq!(exact_title("Cheap Hotel - Remastered 2011 / Live"), exact_title("Cheap Hotel (Live)"));
    }
}
