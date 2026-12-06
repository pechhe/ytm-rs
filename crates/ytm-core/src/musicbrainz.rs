//! MusicBrainz genres for albums: the addresses to ask, their answers read, and the
//! etiquette MusicBrainz asks of clients (a descriptive User-Agent, at most one request a
//! second, backing off when told to, and not asking again about the same album for a
//! while). No network here: the desktop app's fetcher (`src/musicbrainz.rs`) sends the
//! requests, so all of this is tested without one.
//!
//! An album is found by searching release groups for its title and artist; its genres
//! are the release group's, or else its artist's.

use serde_json::Value;

use crate::album_list::{SavedAlbum, normalize_genre};

pub const BASE: &str = "https://musicbrainz.org/ws/2";

/// The fewest milliseconds between two requests: a little over a second.
pub const MIN_GAP_MS: u64 = 1_100;
/// How often one request is tried, when MusicBrainz says it's busy.
pub const MAX_ATTEMPTS: u32 = 4;
/// Not asked again for this long after an album's genres were found…
pub const FOUND_TTL_SECS: i64 = 180 * 86_400;
/// …or after none were.
pub const MISSING_TTL_SECS: i64 = 30 * 86_400;
/// Asked again this long after an answer about it that couldn't be read (a server error,
/// say), so the albums after it aren't held up by it meanwhile.
pub const FAILED_RETRY_SECS: i64 = 86_400;
/// The most genres kept for an album, most voted first.
pub const MAX_GENRES: usize = 6;
/// The lowest search score taken as the album (MusicBrainz scores 0-100).
const MIN_SCORE: i64 = 85;

/// What MusicBrainz asks clients to send: the app, its version, and how to reach its makers.
pub fn user_agent(app: &str, version: &str) -> String {
    format!("{app}/{version} ( https://github.com/pechhe/ytm-rs )")
}

/// Whether an album is due a lookup: never asked, or asked long enough ago.
pub fn needs_lookup(album: &SavedAlbum, now: i64) -> bool {
    match album.genres_fetched_at {
        None => true,
        Some(at) => {
            let ttl = if album.genres.musicbrainz.is_empty() { MISSING_TTL_SECS } else { FOUND_TTL_SECS };
            now - at >= ttl
        }
    }
}

/// When an album whose lookup failed counts as asked about: so that it's due again
/// [`FAILED_RETRY_SECS`] from `now`, and the genres it has are kept meanwhile.
pub fn failed_stamp(album: &SavedAlbum, now: i64) -> i64 {
    let ttl = if album.genres.musicbrainz.is_empty() { MISSING_TTL_SECS } else { FOUND_TTL_SECS };
    now - ttl + FAILED_RETRY_SECS
}

/// Whether a status means "busy, ask again later" rather than an answer.
pub fn should_retry(status: u16) -> bool {
    status == 429 || status == 503
}

/// One request at a time, a gap apart, shared by every lookup: `reserve` says how long to
/// wait before sending, `back_off` pushes the next request back when MusicBrainz is busy.
#[derive(Clone, Debug, Default)]
pub struct RateLimit {
    next_ms: u64,
}

impl RateLimit {
    pub const fn new() -> Self {
        RateLimit { next_ms: 0 }
    }

    /// Take the next slot: the milliseconds from `now_ms` until it.
    pub fn reserve(&mut self, now_ms: u64) -> u64 {
        let at = self.next_ms.max(now_ms);
        self.next_ms = at + MIN_GAP_MS;
        at - now_ms
    }

    /// MusicBrainz said it's busy (`attempt` from 1): nothing is sent for what it asked
    /// (`Retry-After`), else for 2, 4, 8… seconds, at most ten minutes. The wait, in ms.
    pub fn back_off(&mut self, now_ms: u64, retry_after_secs: Option<u64>, attempt: u32) -> u64 {
        let wait = retry_after_secs.map_or(2_000u64 << attempt.saturating_sub(1).min(8), |s| s.saturating_mul(1_000)).min(600_000);
        self.next_ms = self.next_ms.max(now_ms + wait);
        wait
    }
}

/// One album's lookup: the next address to ask, and each answer read in turn until its
/// genres are known (perhaps none).
#[derive(Clone, Debug, PartialEq)]
pub struct Lookup {
    title: String,
    artist: String,
    state: State,
}

#[derive(Clone, Debug, PartialEq)]
enum State {
    Search,
    ReleaseGroup { id: String, artist_id: Option<String> },
    Artist { id: String },
    Done(Vec<String>),
    /// An answer that didn't read: this album is asked about again later.
    Failed,
}

impl Lookup {
    /// Without a title or an artist to search by, nothing is asked: no genres (another
    /// artist's album of the same name isn't this one).
    pub fn new(title: &str, artist: &str) -> Self {
        let state = if key(title).is_empty() || key(artist).is_empty() { State::Done(Vec::new()) } else { State::Search };
        Lookup { title: title.to_owned(), artist: artist.to_owned(), state }
    }

    /// What to ask next; none once it's done.
    pub fn url(&self) -> Option<String> {
        match &self.state {
            State::Search => Some(search_url(&self.title, &self.artist)),
            State::ReleaseGroup { id, .. } => Some(format!("{BASE}/release-group/{id}?inc=genres&fmt=json")),
            State::Artist { id } => Some(format!("{BASE}/artist/{id}?inc=genres&fmt=json")),
            State::Done(_) | State::Failed => None,
        }
    }

    /// [`Lookup::url`] isn't there (404): no genres.
    pub fn not_found(&mut self) {
        self.state = State::Done(Vec::new());
    }

    /// Asking failed (an error status, an answer too big): see [`Lookup::failed`].
    pub fn fail(&mut self) {
        self.state = State::Failed;
    }

    /// Read the answer to [`Lookup::url`]. One that finds nothing ends the lookup with no
    /// genres; one that doesn't read, [`Lookup::failed`].
    pub fn read(&mut self, body: &str) {
        let json: Option<Value> = serde_json::from_str(body).ok();
        self.state = match (std::mem::replace(&mut self.state, State::Failed), json) {
            (State::Search, Some(v)) => match pick_release_group(&v, &self.title, &self.artist) {
                Some((id, artist_id)) => State::ReleaseGroup { id, artist_id },
                None => State::Done(Vec::new()),
            },
            (State::ReleaseGroup { artist_id, .. }, Some(v)) => {
                let genres = genres(&v);
                match artist_id {
                    Some(id) if genres.is_empty() => State::Artist { id },
                    _ => State::Done(genres),
                }
            }
            (State::Artist { .. }, Some(v)) => State::Done(genres(&v)),
            (done @ (State::Done(_) | State::Failed), _) => done,
            (_, None) => State::Failed,
        };
    }

    /// The genres found, once it's done.
    pub fn genres(&self) -> Option<&[String]> {
        match &self.state {
            State::Done(g) => Some(g),
            _ => None,
        }
    }

    /// It ended without an answer that read: neither genres nor their absence is known.
    pub fn failed(&self) -> bool {
        self.state == State::Failed
    }
}

/// A release-group search for a title by an artist (Lucene phrases, quoted).
pub fn search_url(title: &str, artist: &str) -> String {
    let phrase = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
    let query = format!("releasegroup:{} AND artist:{}", phrase(&strip_edition(title)), phrase(artist));
    let mut url = url::Url::parse(&format!("{BASE}/release-group/")).expect("MusicBrainz base parses");
    url.query_pairs_mut().append_pair("query", &query).append_pair("fmt", "json").append_pair("limit", "5");
    url.into()
}

/// A title without what's in brackets after it ("Currents (Deluxe)" is "Currents").
fn strip_edition(title: &str) -> String {
    let mut out = String::new();
    let mut depth = 0u32;
    for c in title.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            c if depth == 0 => out.push(c),
            _ => {}
        }
    }
    let out = out.trim();
    if out.is_empty() { title.trim().to_owned() } else { out.to_owned() }
}

/// A title or name compared without case, accents or punctuation.
fn key(s: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    s.nfd()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The search's release group that is the album: scored highly, the same title, by an
/// artist the album credits (or credited by it). Its id, and its first artist's.
/// The title as it is first, then without its edition ("Currents (Deluxe)" finds
/// "Currents", but "Currents" doesn't take "Currents (Live)").
pub fn pick_release_group(v: &Value, title: &str, artist: &str) -> Option<(String, Option<String>)> {
    let artist = key(artist);
    // Every name starts with no name: without one, no album is this one.
    if artist.is_empty() {
        return None;
    }
    let groups = v["release-groups"].as_array()?;
    let pick = |title: String| {
        groups.iter().find_map(|g| {
            let score = g["score"].as_i64().or_else(|| g["score"].as_str()?.parse().ok()).unwrap_or(0);
            let credits = g["artist-credit"].as_array().map(Vec::as_slice).unwrap_or_default();
            let named = credits.iter().any(|c| {
                let name = key(c["name"].as_str().or(c["artist"]["name"].as_str()).unwrap_or_default());
                !name.is_empty() && (artist.starts_with(&name) || name.starts_with(&artist))
            });
            (score >= MIN_SCORE && key(g["title"].as_str()?) == title && named)
                .then(|| Some((g["id"].as_str()?.to_owned(), credits.first().and_then(|c| c["artist"]["id"].as_str()).map(str::to_owned))))
                .flatten()
        })
    };
    pick(key(title)).or_else(|| pick(key(&strip_edition(title))))
}

/// A release group's or artist's genres, most voted first, normalized.
pub fn genres(v: &Value) -> Vec<String> {
    let mut found: Vec<(i64, String)> = v["genres"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|g| Some((g["count"].as_i64().unwrap_or(0), normalize_genre(g["name"].as_str()?))))
        .filter(|(count, name)| *count > 0 && !name.is_empty())
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let names: Vec<String> = found.into_iter().map(|(_, g)| g).collect();
    crate::album_list::merge_genres(&names).into_iter().take(MAX_GENRES).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::album_list::AlbumGenres;

    const SEARCH: &str = r#"{"release-groups":[
        {"id":"rg-live","score":100,"title":"Currents (Live)","artist-credit":[{"name":"Tame Impala","artist":{"id":"ar-tame","name":"Tame Impala"}}]},
        {"id":"rg-other","score":95,"title":"Currents","artist-credit":[{"name":"Someone Else","artist":{"id":"ar-else"}}]},
        {"id":"rg-low","score":40,"title":"Currents","artist-credit":[{"name":"Tame Impala","artist":{"id":"ar-tame"}}]},
        {"id":"rg-currents","score":"92","title":"Currents","artist-credit":[{"name":"Tame Impala","artist":{"id":"ar-tame","name":"Tame Impala"}}]}
    ]}"#;

    #[test]
    fn the_search_asks_politely_for_the_album_and_picks_it_from_the_answer() {
        let url = search_url("Currents (Deluxe Edition)", "Tame \"Impala\"");
        assert!(url.starts_with("https://musicbrainz.org/ws/2/release-group/?query="), "{url}");
        let query: String = url::Url::parse(&url).unwrap().query_pairs().find(|(k, _)| k == "query").unwrap().1.into_owned();
        assert_eq!(query, r#"releasegroup:"Currents" AND artist:"Tame \"Impala\"""#);
        assert!(url.ends_with("&fmt=json&limit=5"));
        let v: Value = serde_json::from_str(SEARCH).unwrap();
        // Not the live album, another artist's, or one scored low.
        assert_eq!(pick_release_group(&v, "currents", "TAME IMPALA"), Some(("rg-currents".into(), Some("ar-tame".into()))));
        assert_eq!(pick_release_group(&v, "Currents (Live)", "Tame Impala"), Some(("rg-live".into(), Some("ar-tame".into()))));
        assert_eq!(pick_release_group(&v, "Currents [Deluxe]", "Tame Impala"), Some(("rg-currents".into(), Some("ar-tame".into()))), "without its edition");
        assert_eq!(pick_release_group(&v, "Innerspeaker", "Tame Impala"), None);
        assert_eq!(user_agent("PeachMusic", "0.4.1"), "PeachMusic/0.4.1 ( https://github.com/pechhe/ytm-rs )");
    }

    #[test]
    fn genres_are_the_most_voted_normalized_and_capped() {
        let v: Value = serde_json::from_str(r#"{"genres":[
            {"name":"neo-psychedelia","count":3},{"name":"Psychedelic Pop","count":7},{"name":"psychedelic  pop","count":1},
            {"name":"zero","count":0},{"name":"a","count":1},{"name":"b","count":1},{"name":"c","count":1},{"name":"d","count":1}
        ]}"#).unwrap();
        assert_eq!(genres(&v), ["psychedelic pop", "neo-psychedelia", "a", "b", "c", "d"]);
        assert!(genres(&serde_json::json!({"tags": [{"name": "seen live", "count": 9}]})).is_empty(), "tags aren't genres");
    }

    #[test]
    fn a_lookup_falls_back_to_the_artist_and_ends_without_genres_when_nothing_is_found() {
        let mut l = Lookup::new("Currents", "Tame Impala");
        assert!(l.url().unwrap().contains("release-group/?query="));
        l.read(SEARCH);
        assert_eq!(l.url().as_deref(), Some("https://musicbrainz.org/ws/2/release-group/rg-currents?inc=genres&fmt=json"));
        l.read(r#"{"genres":[]}"#);
        assert_eq!(l.url().as_deref(), Some("https://musicbrainz.org/ws/2/artist/ar-tame?inc=genres&fmt=json"));
        l.read(r#"{"genres":[{"name":"Psychedelic Rock","count":4}]}"#);
        assert_eq!((l.url(), l.genres()), (None, Some(&["psychedelic rock".to_owned()][..])));

        let mut found = Lookup::new("Currents", "Tame Impala");
        found.read(SEARCH);
        found.read(r#"{"genres":[{"name":"Synth-pop","count":2}]}"#);
        assert_eq!(found.genres(), Some(&["synth-pop".to_owned()][..]), "the artist isn't asked");

        let mut missing = Lookup::new("Nothing", "Nobody");
        missing.read(r#"{"release-groups":[]}"#);
        assert_eq!((missing.url(), missing.genres()), (None, Some(&[][..])));
        let mut broken = Lookup::new("Currents", "Tame Impala");
        broken.read("<html>busy</html>");
        assert_eq!((broken.url(), broken.genres(), broken.failed()), (None, None, true), "an answer that doesn't read isn't an answer");
        let mut gone = Lookup::new("Currents", "Tame Impala");
        gone.read(SEARCH);
        gone.not_found();
        assert_eq!((gone.genres(), gone.failed()), (Some(&[][..]), false));
    }

    #[test]
    fn an_album_without_an_artist_isnt_looked_up_or_taken_for_anothers() {
        for artist in ["", "   ", "!?"] {
            let l = Lookup::new("Currents", artist);
            assert_eq!((l.url(), l.genres()), (None, Some(&[][..])), "{artist:?}: nothing asked, no genres");
        }
        assert_eq!(Lookup::new("  ", "Tame Impala").url(), None);
        let v: Value = serde_json::from_str(SEARCH).unwrap();
        assert_eq!(pick_release_group(&v, "Currents", ""), None, "not Tame Impala's");
        assert_eq!(pick_release_group(&v, "Currents", " "), None);
    }

    #[test]
    fn a_failed_lookup_is_due_again_in_a_day_keeping_its_genres() {
        let now = 1_000_000_000;
        let mut album = SavedAlbum { browse_id: "MPREb_1".into(), title: "T".into(), artist: "A".into(), ..Default::default() };
        for genres in [vec![], vec!["house".to_owned()]] {
            album.genres.musicbrainz = genres;
            album.genres_fetched_at = Some(failed_stamp(&album, now));
            assert!(!needs_lookup(&album, now), "not again at once");
            assert!(!needs_lookup(&album, now + FAILED_RETRY_SECS - 1));
            assert!(needs_lookup(&album, now + FAILED_RETRY_SECS), "a day later");
        }
    }

    #[test]
    fn requests_are_a_second_apart_and_back_off_when_busy() {
        let mut limit = RateLimit::default();
        assert_eq!(limit.reserve(10_000), 0);
        assert_eq!(limit.reserve(10_000), MIN_GAP_MS, "the second waits its turn");
        assert_eq!(limit.reserve(10_500), 2 * MIN_GAP_MS - 500);
        assert_eq!(limit.reserve(60_000), 0, "after a quiet spell, at once");
        assert_eq!(limit.back_off(60_000, Some(30), 1), 30_000);
        assert_eq!(limit.reserve(60_000), 30_000, "nothing before Retry-After");
        assert_eq!(limit.back_off(0, None, 1), 2_000);
        assert_eq!(limit.back_off(0, None, 3), 8_000);
        assert_eq!(limit.back_off(0, None, 30), 512_000);
        assert_eq!(limit.back_off(0, Some(86_400), 1), 600_000, "at most ten minutes");
        assert!(should_retry(429) && should_retry(503) && !should_retry(404) && !should_retry(200));
    }

    #[test]
    fn albums_are_asked_about_once_until_their_answer_goes_stale() {
        let now = 1_000_000_000;
        let mut album = SavedAlbum { browse_id: "MPREb_1".into(), title: "T".into(), artist: "A".into(), ..Default::default() };
        assert!(needs_lookup(&album, now), "never asked");
        album.genres_fetched_at = Some(now - 86_400);
        assert!(!needs_lookup(&album, now), "nothing found yesterday: not yet");
        album.genres_fetched_at = Some(now - MISSING_TTL_SECS);
        assert!(needs_lookup(&album, now), "nothing found a month ago: again");
        album.genres = AlbumGenres { musicbrainz: vec!["house".into()], spotify: Vec::new() };
        assert!(!needs_lookup(&album, now), "found: kept longer");
        album.genres_fetched_at = Some(now - FOUND_TTL_SECS);
        assert!(needs_lookup(&album, now));
    }
}
