//! NTS Discover: what NTS publishes as open JSON at `www.nts.live/api/v2` (no key), read
//! for both apps. Only the addresses and the reading live here; each app fetches, keeps
//! what it fetched for [`fresh_for_ms`], and hands the bodies back.
//!
//! - `/mixtapes`: the Infinite Mixtapes, NTS's non-stop themed streams, as stations
//!   ([`Mixtape::station`]): the same ICY MP3 as NTS 1 and 2, so the radio's own ingest,
//!   rewind and "What's this song?" take them as they are. A copy read when this was
//!   written is built in ([`bundled_mixtapes`]), for when NTS can't be reached.
//! - `/genres` and `/moods`: what episodes can be browsed by ([`Tag`]).
//! - `/collections/recently-added`, `/search/episodes?genres[]=` (or `moods[]=`) and
//!   `/search?q=`: lists of episodes ([`Listing`]), in two shapes, read alike.
//! - `/shows/<show>/episodes/<episode>`: one episode ([`Episode`]) with its tracklist,
//!   which [`song_of`] turns into what a song search looks for.

use chrono::{DateTime, NaiveDate};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::radio::Station;

pub const API: &str = "https://www.nts.live/api/v2";
const SITE: &str = "https://www.nts.live";
/// Episodes asked for at a time.
pub const PAGE: usize = 24;

/// One of the Infinite Mixtapes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Mixtape {
    pub alias: String,
    pub title: String,
    /// A line about what it plays.
    pub subtitle: String,
    pub description: String,
    /// Its stream: the ICY MP3 one, as NTS 1 and 2's.
    pub stream: String,
    /// Its artwork, cropped square, 800 px.
    pub picture: Option<String>,
    /// The shows its mixes are from.
    pub credits: Vec<String>,
}

impl Mixtape {
    /// The mixtape as a station like any other: its title, its line, its artwork as its logo.
    pub fn station(&self) -> Station {
        let about = if self.subtitle.is_empty() { &self.description } else { &self.subtitle };
        Station { name: self.title.clone(), url: self.stream.clone(), about: about.clone(), added: false, logo: self.picture.clone() }
    }
}

/// The mixtapes in a `/mixtapes` response, in NTS's order; those without a stream left out.
pub fn parse_mixtapes(body: &str) -> Result<Vec<Mixtape>, String> {
    let v = json(body)?;
    let rows = results(&v)?;
    Ok(rows
        .iter()
        .filter_map(|m| {
            let stream = text(m, "audio_stream_endpoint")?;
            let title = text(m, "title")?;
            url::Url::parse(&stream).ok().filter(|u| u.scheme() == "https")?;
            let picture = m.get("media").and_then(|media| picture(media, &["picture_medium_large", "picture_large", "picture_medium"], 800));
            let credits = m.get("credits").and_then(Value::as_array).map(|c| c.iter().filter_map(|c| text(c, "name")).collect()).unwrap_or_default();
            Some(Mixtape {
                alias: text(m, "mixtape_alias").unwrap_or_default(),
                title,
                subtitle: text(m, "subtitle").unwrap_or_default(),
                description: text(m, "description").unwrap_or_default(),
                stream,
                picture,
                credits,
            })
        })
        .collect())
}

/// The mixtapes as NTS listed them when this was built: what's shown while NTS can't be
/// reached and nothing newer was kept, and what tells a mixtape kept as a station by its
/// address alone.
pub fn bundled_mixtapes() -> &'static [Mixtape] {
    static ALL: std::sync::OnceLock<Vec<Mixtape>> = std::sync::OnceLock::new();
    ALL.get_or_init(|| parse_mixtapes(include_str!("mixtapes.json")).unwrap_or_default())
}

/// The mixtape streaming from `url`, among those built in.
pub fn mixtape_of(url: &str) -> Option<&'static Mixtape> {
    let key = stream_key(url)?;
    bundled_mixtapes().iter().find(|m| stream_key(&m.stream).as_deref() == Some(key.as_str()))
}

/// A stream's host and path, without case or a trailing slash, to tell it by.
fn stream_key(url: &str) -> Option<String> {
    let u = url::Url::parse(url.trim()).ok()?;
    Some(format!("{}{}", u.host_str()?.to_ascii_lowercase(), u.path().trim_end_matches('/')))
}

/// A station kept by the user that's one of the mixtapes says what it plays, as the
/// mixtape does, and has its artwork as its logo (over any the directory gave its address:
/// NTS's own mark, at best, the same for all sixteen).
pub fn describe(station: &mut Station) {
    let Some(m) = mixtape_of(&station.url) else { return };
    let shown = m.station();
    station.about = shown.about;
    station.logo = shown.logo;
}

/// A genre or a mood, to browse episodes by.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tag {
    pub id: String,
    pub name: String,
}

/// The top genres in a `/genres` response, their names with a capital (NTS writes them
/// in lower case: "ambient / new age").
pub fn parse_genres(body: &str) -> Result<Vec<Tag>, String> {
    tags(body, |name| {
        let mut c = name.trim().chars();
        c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
    })
}

/// The moods in a `/moods` response, named as NTS names them: they're its own names.
pub fn parse_moods(body: &str) -> Result<Vec<Tag>, String> {
    tags(body, |name| name.trim().to_owned())
}

fn tags(body: &str, name: impl Fn(&str) -> String) -> Result<Vec<Tag>, String> {
    let v = json(body)?;
    Ok(results(&v)?.iter().filter_map(|t| Some(Tag { id: text(t, "id")?, name: name(&text(t, "name")?) })).filter(|t| !t.name.is_empty()).collect())
}

/// What episodes can be listed by.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Browse {
    Recent,
    Genre(String),
    Mood(String),
    Search(String),
}

impl Browse {
    /// The address of `PAGE` of these episodes from `offset`.
    pub fn url(&self, offset: usize) -> String {
        let mut u = url::Url::parse(API).expect("the API's address");
        {
            let mut path = u.path_segments_mut().expect("a base");
            match self {
                Browse::Recent => path.extend(["collections", "recently-added"]),
                Browse::Genre(_) | Browse::Mood(_) => path.extend(["search", "episodes"]),
                Browse::Search(_) => path.push("search"),
            };
        }
        {
            let mut q = u.query_pairs_mut();
            if let Browse::Search(text) = self {
                q.append_pair("q", text.trim()).append_pair("version", "2");
            }
            q.append_pair("offset", &offset.to_string()).append_pair("limit", &PAGE.to_string());
            match self {
                Browse::Genre(id) => drop(q.append_pair("genres[]", id)),
                Browse::Mood(id) => drop(q.append_pair("moods[]", id)),
                Browse::Search(_) => drop(q.append_pair("types[]", "episode")),
                Browse::Recent => {}
            }
        }
        u.into()
    }
}

pub fn mixtapes_url() -> String {
    format!("{API}/mixtapes")
}

pub fn genres_url() -> String {
    format!("{API}/genres")
}

pub fn moods_url() -> String {
    format!("{API}/moods")
}

/// An episode's address, by its path on the site (`/shows/<show>/episodes/<episode>`);
/// none for any other path.
pub fn episode_url(path: &str) -> Option<String> {
    valid_path(path).then(|| format!("{API}{path}"))
}

/// The episode's own page on the site.
pub fn web_url(path: &str) -> Option<String> {
    valid_path(path).then(|| format!("{SITE}{path}"))
}

fn valid_path(path: &str) -> bool {
    let parts: Vec<&str> = path.split('/').collect();
    matches!(parts.as_slice(), ["", "shows", show, "episodes", ep] if [show, ep].iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')))
}

/// How long what's read from `url` stays good: the mixtapes, genres and moods a day, an
/// episode six hours (its tracklist can come later), lists a quarter of an hour.
pub fn fresh_for_ms(url: &str) -> i64 {
    const MIN: i64 = 60_000;
    let path = url.strip_prefix(API).unwrap_or(url).split('?').next().unwrap_or_default();
    match path {
        "/mixtapes" | "/genres" | "/moods" => 24 * 60 * MIN,
        p if p.starts_with("/shows/") => 6 * 60 * MIN,
        _ => 15 * MIN,
    }
}

/// An episode in a list.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Card {
    /// Its path on the site, `/shows/<show>/episodes/<episode>` (see [`episode_url`]).
    pub path: String,
    pub title: String,
    /// When it aired, `YYYY-MM-DD`.
    pub date: Option<String>,
    pub location: String,
    /// Its picture, cropped square, 400 px.
    pub image: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Listing {
    pub cards: Vec<Card>,
    /// How many there are in all.
    pub total: usize,
    /// Where the next page starts, if there's more: where NTS says this one started, on by
    /// as many rows as it sent (NTS sends fewer than `PAGE` asked for, and a search's
    /// rows that aren't episodes aren't cards), never by `PAGE` or the cards kept.
    #[serde(default)]
    pub next: Option<usize>,
}

impl Listing {
    /// `page` after these: its cards that aren't here already (by path), and where it
    /// says the next page starts.
    pub fn extend(&mut self, page: &Listing) {
        let mut have: std::collections::HashSet<String> = self.cards.iter().map(|c| c.path.clone()).collect();
        self.cards.extend(page.cards.iter().filter(|c| have.insert(c.path.clone())).cloned());
        self.total = page.total;
        self.next = page.next;
    }
}

/// The episodes in a list read from `asked` (the offset asked for): the recently added
/// collection's episodes, or a search's results (of which only episodes are kept).
pub fn parse_list(body: &str, asked: usize) -> Result<Listing, String> {
    let v = json(body)?;
    let rows = results(&v)?;
    let cards = rows
        .iter()
        .filter_map(|r| {
            if r.get("article_type").is_some() {
                // A search result.
                (text(r, "article_type")? == "episode").then_some(())?;
                let path = r.pointer("/article/path").and_then(Value::as_str)?.to_owned();
                valid_path(&path).then_some(())?;
                let date = text(r, "local_date").and_then(|d| NaiveDate::parse_from_str(&d, "%d %b %Y").ok()).map(|d| d.to_string());
                let image = r.get("image").and_then(|i| picture(i, &["medium", "medium_large", "small"], 400));
                Some(Card { path, title: clean(&text(r, "title")?), date, location: text(r, "location").unwrap_or_default(), image })
            } else {
                let (show, ep) = (text(r, "show_alias")?, text(r, "episode_alias")?);
                let path = format!("/shows/{show}/episodes/{ep}");
                valid_path(&path).then_some(())?;
                let image = r.get("media").and_then(|m| picture(m, &["picture_medium", "picture_medium_large", "picture_small"], 400));
                Some(Card { path, title: clean(&text(r, "name")?), date: broadcast_date(r), location: text(r, "location_long").unwrap_or_default(), image })
            }
        })
        .collect();
    let set = |key: &str| v.pointer(&format!("/metadata/resultset/{key}")).and_then(Value::as_u64);
    let total = set("count").map_or(0, |n| usize::try_from(n).unwrap_or(usize::MAX));
    // Where NTS says it started (else where it was asked to), on by the rows it sent: a
    // next page only if that's past where this one was asked for, so a page sent again
    // (or an offset too big to add to) ends the list rather than asking for it forever.
    let start = set("offset").map_or(Some(asked), |n| usize::try_from(n).ok());
    let next = start.and_then(|s| s.checked_add(rows.len())).filter(|&n| !rows.is_empty() && n > asked && n < total);
    Ok(Listing { cards, total, next })
}

/// Where the mix can be heard.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listen {
    /// `soundcloud`, `mixcloud`, or `nts` for the episode's own page.
    pub source: String,
    pub url: String,
}

/// One row of a tracklist.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TrackRow {
    pub artist: String,
    pub title: String,
    /// Seconds into the mix, where NTS has it.
    pub offset_s: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Episode {
    pub path: String,
    pub title: String,
    /// When it aired, `YYYY-MM-DD`.
    pub date: Option<String>,
    pub location: String,
    pub description: String,
    /// Its picture, cropped square, 800 px.
    pub image: Option<String>,
    pub genres: Vec<String>,
    pub moods: Vec<String>,
    /// Where to hear the mix: its SoundCloud or Mixcloud upload first, then its page.
    pub listen: Vec<Listen>,
    pub tracklist: Vec<TrackRow>,
}

impl Episode {
    /// Where "Listen to the mix" goes: the original upload, else the episode's page.
    pub fn listen_url(&self) -> Option<&Listen> {
        self.listen.first()
    }

    /// The name a playlist made of it gets: its title and when it aired.
    pub fn playlist_name(&self) -> String {
        match self.date.as_deref().and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok()) {
            Some(d) => format!("{} · {}", self.title, d.format("%b %-d, %Y")),
            None => self.title.clone(),
        }
    }
}

/// An episode from `/shows/<show>/episodes/<episode>`, its tracklist embedded.
pub fn parse_episode(body: &str) -> Result<Episode, String> {
    let v = json(body)?;
    let (show, ep) = (text(&v, "show_alias").ok_or("not an episode")?, text(&v, "episode_alias").ok_or("not an episode")?);
    let path = format!("/shows/{show}/episodes/{ep}");
    if !valid_path(&path) {
        return Err("not an episode".into());
    }
    let names = |key: &str| -> Vec<String> {
        v.get(key).and_then(Value::as_array).map(|a| a.iter().filter_map(|g| text(g, "value").or_else(|| text(g, "name"))).collect()).unwrap_or_default()
    };
    let mut listen: Vec<Listen> = v
        .get("audio_sources")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|s| {
                    let url = plain_link(&text(s, "url")?)?;
                    let source = text(s, "source").unwrap_or_default().to_ascii_lowercase();
                    matches!(source.as_str(), "soundcloud" | "mixcloud").then_some(Listen { source, url })
                })
                .collect()
        })
        .unwrap_or_default();
    listen.extend(web_url(&path).map(|url| Listen { source: "nts".into(), url }));
    let tracklist = v
        .pointer("/embeds/tracklist/results")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .map(|r| TrackRow {
                    artist: clean(&text(r, "artist").unwrap_or_default()),
                    title: clean(&text(r, "title").unwrap_or_default()),
                    offset_s: ["offset", "offset_estimate"].iter().find_map(|k| r.get(*k).and_then(Value::as_u64)).and_then(|s| u32::try_from(s).ok()),
                })
                .filter(|r| !r.artist.is_empty() || !r.title.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let image = v.get("media").and_then(|m| picture(m, &["picture_medium_large", "picture_large", "picture_medium"], 800));
    Ok(Episode {
        path,
        title: clean(&text(&v, "name").ok_or("not an episode")?),
        date: broadcast_date(&v),
        location: text(&v, "location_long").unwrap_or_default(),
        description: clean(&text(&v, "description").unwrap_or_default()),
        image,
        genres: names("genres"),
        moods: names("moods"),
        listen,
        tracklist,
    })
}

/// A song a tracklist row names, as a song search looks for it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Song {
    pub title: String,
    /// The first is the main one.
    pub artists: Vec<String>,
}

/// What to look for, for one tracklist row: its title without a leading track number
/// ("01 Bike Shed" is "Bike Shed"), and its artists apart ("A feat. B", "A, B"; "A & B"
/// stays one, as a duo's name). None for a row that names no song: an unreleased "ID", or
/// one missing its title or artist.
pub fn song_of(row: &TrackRow) -> Option<Song> {
    let unknown = |s: &str| matches!(s.trim().to_ascii_lowercase().as_str(), "" | "id" | "unknown" | "unknown artist" | "?" | "??" | "-");
    if unknown(&row.title) || unknown(&row.artist) {
        return None;
    }
    let title = without_track_number(row.title.trim());
    let mut artists: Vec<String> = Vec::new();
    for part in split_any(&row.artist, &[", ", " feat. ", " Feat. ", " ft. ", " Ft. ", " featuring ", " Featuring "]) {
        let part = part.trim();
        if !part.is_empty() && !artists.iter().any(|a| a.eq_ignore_ascii_case(part)) {
            artists.push(part.to_owned());
        }
    }
    (!artists.is_empty() && !title.is_empty()).then(|| Song { title: title.to_owned(), artists })
}

/// "01 Title", "07. Title", "3. Title" as "Title"; "1999" and "22 Acacia Avenue" as they are.
fn without_track_number(title: &str) -> &str {
    let digits = title.bytes().take_while(u8::is_ascii_digit).count();
    let rest = &title[digits..];
    let numbered = match digits {
        1 | 2 if rest.starts_with(". ") || rest.starts_with(") ") => true,
        2 if title.starts_with('0') => rest.starts_with([' ', '-', '_']),
        _ => false,
    };
    if !numbered {
        return title;
    }
    match rest.trim_start_matches(['.', ')', ' ', '-', '_']).trim() {
        "" => title,
        t => t,
    }
}

fn split_any<'a>(s: &'a str, seps: &[&str]) -> Vec<&'a str> {
    let mut out = vec![s];
    for sep in seps {
        out = out.into_iter().flat_map(|p| p.split(sep)).collect();
    }
    out
}

// ---- Reading ------------------------------------------------------------------------

fn json(body: &str) -> Result<Value, String> {
    serde_json::from_str(body).map_err(|e| format!("not JSON: {e}"))
}

fn results(v: &Value) -> Result<&Vec<Value>, String> {
    v.get("results").and_then(Value::as_array).ok_or_else(|| "no results".to_owned())
}

fn text(v: &Value, key: &str) -> Option<String> {
    v.get(key)?.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

fn clean(s: &str) -> String {
    crate::radio::shows::clean_text(s)
}

/// The first of `keys` that's a picture, square at `side` px: NTS's pictures are mostly
/// 16:9, and its image server crops one square as asked (`/crop/800x800/` for
/// `/resize/800x800/`, which keeps the shape). A square is what a station's logo and
/// every tile here is.
fn picture(media: &Value, keys: &[&str], side: u32) -> Option<String> {
    let url = keys.iter().find_map(|k| text(media, k))?;
    let Some((host, rest)) = url.split_once("/resize/") else { return Some(url) };
    let file = rest.split_once('/').map_or(rest, |(_, file)| file);
    Some(format!("{host}/crop/{side}x{side}/{file}"))
}

/// The day an episode aired, as it was where it aired.
fn broadcast_date(v: &Value) -> Option<String> {
    DateTime::parse_from_rfc3339(&text(v, "broadcast")?).ok().map(|d| d.date_naive().to_string())
}

/// A link to the mix without its tracking parameters; only web addresses.
fn plain_link(link: &str) -> Option<String> {
    let mut u = url::Url::parse(link).ok().filter(|u| u.scheme() == "https" || u.scheme() == "http")?;
    let kept: Vec<(String, String)> = u.query_pairs().filter(|(k, _)| !k.starts_with("utm_")).map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
    if kept.is_empty() {
        u.set_query(None);
    } else {
        u.query_pairs_mut().clear().extend_pairs(kept);
    }
    Some(u.into())
}

#[cfg(test)]
mod tests;
