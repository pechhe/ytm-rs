//! Album lists: albums gathered by hand (a manual list, in the order they were put in), or
//! by rules over the saved albums (a smart list), shared by the desktop app and the iPhone.
//!
//! A smart list's rules are over each album as a whole: its stars, when it was saved, how
//! many of its songs are liked or loved and when the first of them was, its artist, year
//! and genres (from MusicBrainz and Spotify). Rules nest in groups, and any rule or group
//! can be negated, as a smart playlist's do. A smart list can repeat over a date window
//! ("saved per season"), as a smart playlist series does: one section of albums per window,
//! worked out when shown, so there's nothing to keep in step.

use std::collections::{HashMap, HashSet};

use chrono::{Datelike, Local, NaiveDate, TimeZone};
use serde::{Deserialize, Serialize};

use crate::library_db::{AlbumRating, TrackRecord, same_name};
use crate::series::{ExpansionError, SmartSeries, Window, WindowUnit, YearRule};
use crate::smart_playlist::{self, Output, Rule, RuleField, RuleOp, SortBy, Span};

/// The prefix of an album list's id (YouTube Music's own ids never start so).
pub const ID_PREFIX: &str = "al-";

/// What `RuleOp::InThis` takes, besides a [`WindowUnit`] key: the current season
/// (December to February, March to May, June to August, September to November).
pub const SEASON: &str = "season";

/// An album the app knows: one saved in the library (`saved_at` set), or one only put in
/// a list or given genres, kept so it can be shown without loading it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SavedAlbum {
    pub browse_id: String,
    pub title: String,
    pub artist: String,
    #[serde(default)]
    pub art_url: Option<String>,
    #[serde(default)]
    pub year: Option<i32>,
    /// When the app first saw it saved in the library (UTC seconds); none while it isn't.
    #[serde(default)]
    pub saved_at: Option<i64>,
    #[serde(default)]
    pub genres: AlbumGenres,
    /// When MusicBrainz was last asked about it, found or not.
    #[serde(default)]
    pub genres_fetched_at: Option<i64>,
}

/// What a library sync knows of a saved album.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AlbumInput {
    pub browse_id: String,
    pub title: String,
    pub artist: String,
    #[serde(default)]
    pub art_url: Option<String>,
    #[serde(default)]
    pub year: Option<i32>,
}

/// An album's genres, by where they came from. Each is kept apart so a later lookup
/// replaces its own without losing the other's.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AlbumGenres {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub musicbrainz: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spotify: Vec<String>,
}

impl AlbumGenres {
    /// Every genre once, MusicBrainz's first: "Hip-Hop" from one and "hip hop" from the
    /// other are the same one.
    pub fn all(&self) -> Vec<String> {
        merge_genres(self.musicbrainz.iter().chain(&self.spotify))
    }

    pub fn is_empty(&self) -> bool {
        self.musicbrainz.is_empty() && self.spotify.is_empty()
    }

    /// Both sources' genres together, each kept once (sync from another device).
    pub fn union(&self, other: &AlbumGenres) -> AlbumGenres {
        AlbumGenres {
            musicbrainz: merge_genres(self.musicbrainz.iter().chain(&other.musicbrainz)),
            spotify: merge_genres(self.spotify.iter().chain(&other.spotify)),
        }
    }
}

/// A genre as shown and kept: lower case, single spaces, underscores as spaces.
pub fn normalize_genre(name: &str) -> String {
    name.replace('_', " ").split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// What two genres are compared by: hyphens as spaces too ("hip-hop" is "hip hop").
fn genre_key(name: &str) -> String {
    normalize_genre(&name.replace(['-', '‐', '–'], " "))
}

/// `genres` normalized, each once (by [`genre_key`]), in their order; empty ones dropped.
pub fn merge_genres<'a>(genres: impl IntoIterator<Item = &'a String>) -> Vec<String> {
    let mut seen = HashSet::new();
    genres.into_iter().map(|g| normalize_genre(g)).filter(|g| !g.is_empty() && seen.insert(genre_key(g))).collect()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlbumListKind {
    /// Albums put in by hand, in their order.
    #[default]
    Manual,
    /// The saved albums its rules match.
    Smart,
}

/// What a smart list's rule is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AlbumField {
    /// The album's stars, 1-5.
    Stars,
    /// When it was saved in the library.
    SavedDate,
    /// How many of its songs are liked or loved.
    LikedSongs,
    /// When the first of its songs was liked.
    FirstLiked,
    Artist,
    /// Its release year.
    Year,
    /// One of its genres.
    Genre,
}

impl AlbumField {
    pub const ALL: &'static [AlbumField] =
        &[AlbumField::Stars, AlbumField::SavedDate, AlbumField::LikedSongs, AlbumField::FirstLiked, AlbumField::Artist, AlbumField::Year, AlbumField::Genre];

    /// The fields that hold a date: the ones a repeating window can go by.
    pub const DATES: &'static [AlbumField] = &[AlbumField::SavedDate, AlbumField::FirstLiked];

    pub fn is_date(self) -> bool {
        Self::DATES.contains(&self)
    }

    pub fn allowed_ops(self) -> &'static [RuleOp] {
        const DATE: &[RuleOp] = &[RuleOp::InLastDays, RuleOp::NotInLastDays, RuleOp::InThis, RuleOp::Between, RuleOp::After, RuleOp::Before, RuleOp::IsSet, RuleOp::IsNotSet];
        match self {
            Self::Stars => &[RuleOp::GreaterOrEqual, RuleOp::LessOrEqual, RuleOp::Equals, RuleOp::IsSet, RuleOp::IsNotSet],
            Self::SavedDate => &DATE[..6],
            Self::FirstLiked => DATE,
            Self::LikedSongs => &[RuleOp::GreaterOrEqual, RuleOp::LessOrEqual, RuleOp::Equals, RuleOp::Between],
            Self::Artist => &[RuleOp::Contains, RuleOp::Equals, RuleOp::NotContains],
            Self::Year => &[RuleOp::Equals, RuleOp::Before, RuleOp::After, RuleOp::Between],
            Self::Genre => &[RuleOp::Contains, RuleOp::IsAnyOf, RuleOp::NotContains],
        }
    }

    pub fn default_rule(self) -> AlbumRule {
        let (value, value2) = match self {
            Self::Stars => ("4", ""),
            Self::SavedDate | Self::FirstLiked => ("90", ""),
            Self::LikedSongs => ("3", ""),
            Self::Year => ("2020", ""),
            Self::Artist | Self::Genre => ("", ""),
        };
        AlbumRule::new(self, self.allowed_ops()[0], value, value2)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AlbumRule {
    pub field: AlbumField,
    pub op: RuleOp,
    /// Text, a number, a span ("30", "6 months"), a period (`InThis`), a date
    /// (YYYY-MM-DD), or genres separated by commas (`IsAnyOf`).
    pub value: String,
    /// The end of a range (`Between`).
    #[serde(default)]
    pub value2: String,
    /// Match what the rule doesn't.
    #[serde(default, skip_serializing_if = "is_false")]
    pub negate: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl AlbumRule {
    pub fn new(field: AlbumField, op: RuleOp, value: impl Into<String>, value2: impl Into<String>) -> Self {
        AlbumRule { field, op, value: value.into(), value2: value2.into(), negate: false }
    }

    /// The same test as a song rule, for the matching a smart playlist already does with
    /// dates, numbers and text (it reads only the operator and values).
    fn as_song_rule(&self) -> Rule {
        Rule::new(RuleField::LikedDate, self.op, self.value.clone(), self.value2.clone())
    }
}

/// One entry of a group: a rule, or a group of its own.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AlbumNode {
    Rule(AlbumRule),
    Group(AlbumGroup),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AlbumGroup {
    pub match_all: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub negate: bool,
    pub rules: Vec<AlbumNode>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AlbumSort {
    #[default]
    SavedDate,
    FirstLiked,
    LikedSongs,
    Stars,
    Title,
    Artist,
    Year,
}

impl AlbumSort {
    pub const ALL: &'static [AlbumSort] =
        &[AlbumSort::SavedDate, AlbumSort::FirstLiked, AlbumSort::LikedSongs, AlbumSort::Stars, AlbumSort::Title, AlbumSort::Artist, AlbumSort::Year];
}

/// A smart list repeating over a date window: one section per window, from the one
/// holding now back to the one holding the field's earliest date. The window is a smart
/// playlist series' ([`SmartSeries`]): N days, weeks, months or years from an anchor,
/// named from a template with cycling labels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AlbumSeries {
    pub field: AlbumField,
    pub length: u32,
    pub unit: WindowUnit,
    /// Where windows start, YYYY-MM-DD.
    pub anchor: String,
    #[serde(default)]
    pub labels: Vec<String>,
    /// Each section's name: `{label}`, `{year}`, `{month}`, `{start}` and `{end}`.
    pub name_template: String,
    #[serde(default)]
    pub year_rule: YearRule,
}

impl AlbumSeries {
    /// One a season, named by it ("Winter 2026"), from this December.
    pub fn seasons(now: i64) -> Self {
        let today = crate::series::local_date(now).unwrap_or_default();
        let year = if today.month() == 12 { today.year() } else { today.year() - 1 };
        AlbumSeries {
            field: AlbumField::SavedDate,
            length: 3,
            unit: WindowUnit::Months,
            anchor: format!("{year}-12-01"),
            labels: ["Winter", "Spring", "Summer", "Fall"].map(str::to_owned).to_vec(),
            name_template: "{label} {year}".to_owned(),
            year_rule: YearRule::Midpoint,
        }
    }

    /// The window arithmetic, borrowed from a smart playlist series.
    fn windows(&self) -> SmartSeries {
        SmartSeries {
            id: String::new(),
            name: String::new(),
            field: RuleField::LikedDate,
            length: self.length,
            unit: self.unit,
            anchor: self.anchor.clone(),
            labels: self.labels.clone(),
            name_template: self.name_template.clone(),
            year_rule: self.year_rule,
            match_all: true,
            rules: Vec::new(),
            sort_by: SortBy::LikedDate,
            sort_desc: true,
            limit: None,
            output: Output::default(),
            created_at: 0,
            updated_at: 0,
        }
    }
}

/// An album put in a manual list, and when.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AlbumListItem {
    pub album_id: String,
    pub added_at: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AlbumList {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub kind: AlbumListKind,
    /// A smart list's top group: all of `rules`, or any.
    #[serde(default = "yes")]
    pub match_all: bool,
    #[serde(default)]
    pub rules: Vec<AlbumNode>,
    #[serde(default)]
    pub sort_by: AlbumSort,
    #[serde(default = "yes")]
    pub sort_desc: bool,
    #[serde(default)]
    pub limit: Option<usize>,
    /// A smart list's repeating window, when it has one.
    #[serde(default)]
    pub series: Option<AlbumSeries>,
    /// A manual list's albums, in order.
    #[serde(default)]
    pub items: Vec<AlbumListItem>,
    pub created_at: i64,
    pub updated_at: i64,
}

fn yes() -> bool {
    true
}

impl AlbumList {
    /// A new manual list, empty.
    pub fn manual(id: impl Into<String>, name: impl Into<String>, now: i64) -> Self {
        AlbumList {
            id: id.into(),
            name: name.into(),
            kind: AlbumListKind::Manual,
            match_all: true,
            rules: Vec::new(),
            sort_by: AlbumSort::SavedDate,
            sort_desc: true,
            limit: None,
            series: None,
            items: Vec::new(),
            created_at: now,
            updated_at: now,
        }
    }

    /// A new smart list: albums with three or more liked songs, newest saved first.
    pub fn smart(id: impl Into<String>, name: impl Into<String>, now: i64) -> Self {
        AlbumList { kind: AlbumListKind::Smart, rules: vec![AlbumNode::Rule(AlbumField::LikedSongs.default_rule())], ..Self::manual(id, name, now) }
    }

    pub fn is_smart(&self) -> bool {
        self.kind == AlbumListKind::Smart
    }

    pub fn contains(&self, album_id: &str) -> bool {
        self.items.iter().any(|i| i.album_id == album_id)
    }

    /// Put albums at the end of a manual list; those already in it stay where they are.
    /// Whether any went in.
    pub fn add(&mut self, album_ids: &[String], now: i64) -> bool {
        let before = self.items.len();
        for id in album_ids {
            if !self.contains(id) {
                self.items.push(AlbumListItem { album_id: id.clone(), added_at: now });
            }
        }
        let added = self.items.len() != before;
        if added {
            self.updated_at = now;
        }
        added
    }

    pub fn remove(&mut self, album_id: &str, now: i64) -> bool {
        let before = self.items.len();
        self.items.retain(|i| i.album_id != album_id);
        let removed = self.items.len() != before;
        if removed {
            self.updated_at = now;
        }
        removed
    }

    /// Move the album at `from` to `to` (both clamped into the list).
    pub fn move_item(&mut self, from: usize, to: usize, now: i64) {
        if from >= self.items.len() {
            return;
        }
        let item = self.items.remove(from);
        self.items.insert(to.min(self.items.len()), item);
        self.updated_at = now;
    }
}

/// A list deleted, and when (UTC seconds): what sync carries so an older copy of it from
/// another device doesn't bring it back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlbumListDeletion {
    pub id: String,
    pub deleted_at: i64,
}

/// An album with what a rule needs to know of it besides its own record.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AlbumMatch {
    pub album: SavedAlbum,
    pub stars: Option<u8>,
    /// How many of its songs are liked or loved.
    pub liked_songs: u32,
    /// When the first of them was liked.
    pub first_liked: Option<i64>,
}

impl AlbumMatch {
    fn timestamp(&self, field: AlbumField) -> Option<i64> {
        match field {
            AlbumField::SavedDate => self.album.saved_at,
            AlbumField::FirstLiked => self.first_liked,
            _ => None,
        }
    }
}

/// A list's albums as shown: one section, or one per window of a repeating list (newest
/// window first), each with its name.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AlbumSection {
    pub name: String,
    /// The window's first and last days (YYYY-MM-DD), for a repeating list's sections.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<String>,
    pub albums: Vec<AlbumMatch>,
}

/// What album lists are made from: the albums known, their stars, and the songs (whose
/// likes count for their album).
#[derive(Clone, Debug, Default)]
pub struct AlbumLibrary {
    pub albums: Vec<SavedAlbum>,
    pub ratings: Vec<AlbumRating>,
    pub tracks: Vec<TrackRecord>,
}

impl AlbumLibrary {
    /// Every known album with its stars and liked songs, in the order they're kept.
    pub fn matches(&self) -> Vec<AlbumMatch> {
        album_matches(&self.albums, &self.ratings, &self.tracks)
    }

    pub fn album(&self, id: &str) -> Option<&SavedAlbum> {
        self.albums.iter().find(|a| a.browse_id == id)
    }
}

/// Every album with its stars and its liked songs (`tracks`'): what rules match on.
pub fn album_matches(albums: &[SavedAlbum], ratings: &[AlbumRating], tracks: &[TrackRecord]) -> Vec<AlbumMatch> {
    let stars: HashMap<&str, u8> = ratings.iter().map(|r| (r.browse_id.as_str(), r.stars)).collect();
    let by_id: HashMap<&str, usize> = albums.iter().enumerate().map(|(i, a)| (a.browse_id.as_str(), i)).collect();
    let mut likes: Vec<(u32, Option<i64>)> = vec![(0, None); albums.len()];
    for t in tracks {
        let Some(liked) = t.liked_at.or(t.loved_at) else { continue };
        let Some(i) = t.album_id.as_deref().and_then(|id| by_id.get(id).copied()).or_else(|| album_by_name(albums, t)) else { continue };
        let (count, first) = &mut likes[i];
        *count += 1;
        *first = Some(first.map_or(liked, |f| f.min(liked)));
    }
    albums
        .iter()
        .zip(likes)
        .map(|(a, (liked_songs, first_liked))| AlbumMatch { album: a.clone(), stars: stars.get(a.browse_id.as_str()).copied(), liked_songs, first_liked })
        .collect()
}

/// The album a song without its album's id is on: the same title, by an artist the
/// song's credit starts with (songs kept before albums' ids were).
fn album_by_name(albums: &[SavedAlbum], t: &TrackRecord) -> Option<usize> {
    if t.album_id.is_some() {
        return None;
    }
    let title = t.album.as_deref()?;
    albums.iter().position(|a| {
        same_name(&a.title, title) && (crate::library_db::credit_starts_with(&t.artist, &a.artist) || crate::library_db::credit_starts_with(&a.artist, t.trusted_first_artist().unwrap_or(&t.artist)))
    })
}

/// A list's albums now: a manual list's in their order; a smart list's, those saved that
/// its rules match, in its order and up to its limit, a section a window when it repeats.
pub fn evaluate(list: &AlbumList, library: &AlbumLibrary, now: i64) -> Result<Vec<AlbumSection>, ExpansionError> {
    evaluate_matches(list, &library.matches(), now)
}

/// [`evaluate`], from the albums as [`album_matches`] gave them.
pub fn evaluate_matches(list: &AlbumList, all: &[AlbumMatch], now: i64) -> Result<Vec<AlbumSection>, ExpansionError> {
    if !list.is_smart() {
        let by_id: HashMap<&str, &AlbumMatch> = all.iter().map(|m| (m.album.browse_id.as_str(), m)).collect();
        let albums = list.items.iter().filter_map(|i| by_id.get(i.album_id.as_str()).map(|m| (*m).clone())).collect();
        return Ok(vec![AlbumSection { name: list.name.clone(), albums, ..Default::default() }]);
    }
    let saved: Vec<&AlbumMatch> = all.iter().filter(|m| m.album.saved_at.is_some() && matches_group(list.match_all, false, &list.rules, m, now)).collect();
    let Some(series) = &list.series else {
        return Ok(vec![AlbumSection { name: list.name.clone(), albums: arrange(list, saved), ..Default::default() }]);
    };
    let windows = series.windows();
    let earliest = saved.iter().filter_map(|m| m.timestamp(series.field)).min();
    Ok(windows
        .windows_back(now, earliest)?
        .iter()
        .map(|w| {
            let inside = saved.iter().copied().filter(|m| in_window(m.timestamp(series.field), w)).collect();
            AlbumSection {
                name: windows.window_name(w),
                start: Some(w.start.format("%Y-%m-%d").to_string()),
                end: Some(w.end.format("%Y-%m-%d").to_string()),
                albums: arrange(list, inside),
            }
        })
        .collect())
}

/// Whether a moment falls on one of a window's days (local time).
fn in_window(ts: Option<i64>, w: &Window) -> bool {
    ts.and_then(crate::series::local_date).is_some_and(|d| d >= w.start && d <= w.end)
}

fn arrange(list: &AlbumList, mut albums: Vec<&AlbumMatch>) -> Vec<AlbumMatch> {
    let title = |m: &AlbumMatch| m.album.title.to_lowercase();
    albums.sort_by(|a, b| {
        let order = match list.sort_by {
            AlbumSort::Title => title(a).cmp(&title(b)),
            AlbumSort::Artist => a.album.artist.to_lowercase().cmp(&b.album.artist.to_lowercase()),
            AlbumSort::SavedDate => last_if_none(a.album.saved_at, b.album.saved_at, list.sort_desc),
            AlbumSort::FirstLiked => last_if_none(a.first_liked, b.first_liked, list.sort_desc),
            AlbumSort::LikedSongs => a.liked_songs.cmp(&b.liked_songs),
            AlbumSort::Stars => last_if_none(a.stars, b.stars, list.sort_desc),
            AlbumSort::Year => last_if_none(a.album.year, b.album.year, list.sort_desc),
        };
        let order = if list.sort_desc { order.reverse() } else { order };
        order.then_with(|| title(a).cmp(&title(b)))
    });
    albums.into_iter().take(list.limit.unwrap_or(usize::MAX)).cloned().collect()
}

/// Compares two optional values so those without one end up last, whichever way the
/// list is then turned.
fn last_if_none<T: Ord>(a: Option<T>, b: Option<T>, desc: bool) -> std::cmp::Ordering {
    use std::cmp::Ordering::*;
    match (a, b) {
        (Some(a), Some(b)) => a.cmp(&b),
        (None, None) => Equal,
        (None, Some(_)) => if desc { Less } else { Greater },
        (Some(_), None) => if desc { Greater } else { Less },
    }
}

fn matches_group(match_all: bool, negate: bool, rules: &[AlbumNode], m: &AlbumMatch, now: i64) -> bool {
    let one = |n: &AlbumNode| match n {
        AlbumNode::Rule(r) => matches_rule(r, m, now) != r.negate,
        AlbumNode::Group(g) => matches_group(g.match_all, g.negate, &g.rules, m, now),
    };
    let hit = if rules.is_empty() { true } else if match_all { rules.iter().all(one) } else { rules.iter().any(one) };
    hit != negate
}

/// Whether one rule (before its negation) matches an album.
pub fn matches_rule(rule: &AlbumRule, m: &AlbumMatch, now: i64) -> bool {
    match rule.field {
        AlbumField::Stars => match rule.op {
            RuleOp::IsSet => m.stars.is_some(),
            RuleOp::IsNotSet => m.stars.is_none(),
            _ => matches_whole(m.stars.map(i64::from), rule),
        },
        AlbumField::LikedSongs => matches_whole(Some(i64::from(m.liked_songs)), rule),
        AlbumField::SavedDate | AlbumField::FirstLiked => {
            let ts = m.timestamp(rule.field);
            if rule.op == RuleOp::InThis && rule.value.trim().eq_ignore_ascii_case(SEASON) {
                return season_start(now).is_some_and(|start| ts.is_some_and(|t| t >= start && t <= now + 86_400));
            }
            smart_playlist::matches_timestamp(ts, &rule.as_song_rule(), now, true)
        }
        AlbumField::Artist => smart_playlist::matches_text(&m.album.artist, &rule.as_song_rule()),
        AlbumField::Year => matches_whole(m.album.year.map(i64::from), rule),
        AlbumField::Genre => {
            let genres: Vec<String> = m.album.genres.all().iter().map(|g| genre_key(g)).collect();
            match rule.op {
                RuleOp::IsAnyOf => {
                    let wanted: Vec<String> = rule.value.split(',').map(genre_key).filter(|g| !g.is_empty()).collect();
                    genres.iter().any(|g| wanted.contains(g))
                }
                RuleOp::Contains | RuleOp::NotContains => {
                    let needle = genre_key(&rule.value);
                    if needle.is_empty() {
                        return true;
                    }
                    genres.iter().any(|g| g.contains(&needle)) == (rule.op == RuleOp::Contains)
                }
                _ => false,
            }
        }
    }
}

/// A whole number as a rule's value has it (stars, liked songs and years are all whole):
/// "2020.5", "NaN" and "inf" aren't.
fn whole(s: &str) -> Option<i64> {
    s.trim().parse().ok()
}

/// A stars, liked-songs or year rule against an album's: `None` (no stars, no year) never
/// matches.
fn matches_whole(v: Option<i64>, rule: &AlbumRule) -> bool {
    let (Some(v), Some(x)) = (v, whole(&rule.value)) else { return false };
    match rule.op {
        RuleOp::GreaterOrEqual => v >= x,
        RuleOp::LessOrEqual => v <= x,
        RuleOp::Equals => v == x,
        RuleOp::Before => v < x,
        RuleOp::After => v > x,
        RuleOp::Between => whole(&rule.value2).is_some_and(|hi| v >= x && v <= hi),
        _ => false,
    }
}

/// The first moment of the current season, local time: from the first of December, March,
/// June or September.
pub fn season_start(now: i64) -> Option<i64> {
    let today = crate::series::local_date(now)?;
    let (year, month) = match today.month() {
        12 => (today.year(), 12),
        1 | 2 => (today.year() - 1, 12),
        m => (today.year(), m - (m % 3)),
    };
    let first = NaiveDate::from_ymd_opt(year, month, 1)?;
    Local.from_local_datetime(&first.and_hms_opt(0, 0, 0)?).earliest().map(|d| d.timestamp())
}

/// Whether a rule's value makes sense for its operator (the editor can only save one whose
/// rules all do): what [`matches_rule`] can read.
pub fn rule_valid(rule: &AlbumRule) -> bool {
    if !rule.field.allowed_ops().contains(&rule.op) {
        return false;
    }
    let number = |s: &str| whole(s).is_some();
    match (rule.field, rule.op) {
        (_, RuleOp::IsSet | RuleOp::IsNotSet) => true,
        (_, RuleOp::InLastDays | RuleOp::NotInLastDays) => Span::parse(&rule.value).is_some(),
        (_, RuleOp::InThis) => rule.value.trim().eq_ignore_ascii_case(SEASON) || WindowUnit::from_key(&rule.value).is_some(),
        (f, RuleOp::After | RuleOp::Before) if f.is_date() => smart_playlist::parse_date_start(&rule.value).is_some(),
        (f, RuleOp::Between) if f.is_date() => smart_playlist::parse_date_start(&rule.value).is_some() && smart_playlist::parse_date_end(&rule.value2).is_some(),
        (_, RuleOp::Between) => number(&rule.value) && number(&rule.value2),
        (AlbumField::Artist | AlbumField::Genre, _) => true,
        _ => number(&rule.value),
    }
}

/// Every rule of a tree, depth first.
pub fn each_rule<'a>(rules: &'a [AlbumNode], f: &mut impl FnMut(&'a AlbumRule)) {
    for n in rules {
        match n {
            AlbumNode::Rule(r) => f(r),
            AlbumNode::Group(g) => each_rule(&g.rules, f),
        }
    }
}

/// Whether a list can be saved: a name, and for a smart one rules that all read and a
/// window that expands.
pub fn list_valid(list: &AlbumList, now: i64) -> bool {
    if list.name.trim().is_empty() || !list.id.starts_with(ID_PREFIX) {
        return false;
    }
    if !list.is_smart() {
        return true;
    }
    let mut ok = true;
    each_rule(&list.rules, &mut |r| ok &= rule_valid(r));
    ok && list.series.as_ref().is_none_or(|s| s.field.is_date() && s.windows().windows_back(now, None).is_ok())
}

/// Every genre among the albums, most common first: what a Genre rule offers.
pub fn known_genres(albums: &[SavedAlbum]) -> Vec<String> {
    let mut counts: HashMap<String, (usize, String)> = HashMap::new();
    for a in albums.iter().filter(|a| a.saved_at.is_some()) {
        for g in a.genres.all() {
            counts.entry(genre_key(&g)).or_insert((0, g)).0 += 1;
        }
    }
    let mut out: Vec<(usize, String)> = counts.into_values().collect();
    out.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    out.into_iter().map(|(_, g)| g).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smart_playlist::parse_date_start;

    fn album(id: &str, title: &str, artist: &str, year: Option<i32>, saved_at: Option<i64>, genres: &[&str]) -> SavedAlbum {
        SavedAlbum {
            browse_id: id.into(),
            title: title.into(),
            artist: artist.into(),
            art_url: None,
            year,
            saved_at,
            genres: AlbumGenres { musicbrainz: genres.iter().map(|g| g.to_string()).collect(), spotify: Vec::new() },
            genres_fetched_at: None,
        }
    }

    fn track(id: &str, album_id: Option<&str>, album: &str, artist: &str, liked_at: Option<i64>, loved_at: Option<i64>) -> TrackRecord {
        TrackRecord {
            video_id: id.into(),
            title: id.into(),
            artist: artist.into(),
            album: Some(album.into()),
            duration_secs: None,
            art_url: None,
            is_upload: false,
            liked_at,
            loved_at,
            first_seen_at: 0,
            play_count: 0,
            skip_count: 0,
            last_played_at: None,
            release_year: None,
            bpm: None,
            musical_key: None,
            beat_offset_ms: None,
            outro_cue_ms: None,
            intro_cue_ms: None,
            source: "ytm".into(),
            spotify_uri: None,
            first_played_at: None,
            album_id: album_id.map(str::to_owned),
            artist_id: None,
            first_artist: None,
            energy: None,
            bass: None,
        }
    }

    fn at(date: &str) -> i64 {
        parse_date_start(date).unwrap() + 12 * 3600
    }

    /// Three saved albums and one only known; likes on two of them.
    fn library() -> AlbumLibrary {
        AlbumLibrary {
            albums: vec![
                album("MPREb_brat", "BRAT", "Charli XCX", Some(2024), Some(at("2025-01-10")), &["Hyperpop", "dance-pop"]),
                album("MPREb_currents", "Currents", "Tame Impala", Some(2015), Some(at("2025-04-02")), &["psychedelic pop"]),
                album("MPREb_disc", "Settle", "Disclosure", Some(2013), Some(at("2025-07-20")), &["uk garage", "house"]),
                album("MPREb_known", "Known Only", "Nobody", Some(1999), None, &["house"]),
            ],
            ratings: vec![AlbumRating { browse_id: "MPREb_brat".into(), title: "BRAT".into(), artist: "Charli XCX".into(), stars: 5, rated_at: 0 }],
            tracks: vec![
                track("a", Some("MPREb_brat"), "BRAT", "Charli XCX", Some(at("2025-02-01")), None),
                track("b", Some("MPREb_brat"), "BRAT", "Charli XCX", Some(at("2025-01-15")), Some(at("2025-03-01"))),
                track("c", Some("MPREb_brat"), "BRAT", "Charli XCX", None, None),
                // No album id: found by its title and artist.
                track("d", None, "Currents", "Tame Impala", Some(at("2025-05-01")), None),
                track("e", None, "Currents", "Someone Else", Some(at("2025-05-02")), None),
            ],
        }
    }

    fn smart(rules: Vec<AlbumNode>) -> AlbumList {
        AlbumList { rules, sort_by: AlbumSort::Title, sort_desc: false, ..AlbumList::smart("al-x", "X", 0) }
    }

    fn rule(field: AlbumField, op: RuleOp, value: &str, value2: &str) -> AlbumNode {
        AlbumNode::Rule(AlbumRule::new(field, op, value, value2))
    }

    fn titles(list: &AlbumList, now: i64) -> Vec<String> {
        evaluate(list, &library(), now).unwrap().remove(0).albums.into_iter().map(|m| m.album.title).collect()
    }

    #[test]
    fn songs_likes_count_for_their_album_by_id_or_by_title_and_artist() {
        let m = library().matches();
        assert_eq!((m[0].liked_songs, m[0].first_liked, m[0].stars), (2, Some(at("2025-01-15")), Some(5)));
        assert_eq!((m[1].liked_songs, m[1].first_liked), (1, Some(at("2025-05-01"))), "another artist's Currents doesn't count");
        assert_eq!((m[2].liked_songs, m[2].first_liked, m[2].stars), (0, None, None));
    }

    #[test]
    fn each_of_the_seven_rules_matches_saved_albums() {
        let now = at("2025-08-01");
        let cases: Vec<(AlbumNode, Vec<&str>)> = vec![
            (rule(AlbumField::Stars, RuleOp::GreaterOrEqual, "4", ""), vec!["BRAT"]),
            (rule(AlbumField::Stars, RuleOp::IsNotSet, "", ""), vec!["Currents", "Settle"]),
            (rule(AlbumField::SavedDate, RuleOp::InLastDays, "4 months", ""), vec!["Currents", "Settle"]),
            (rule(AlbumField::SavedDate, RuleOp::Between, "2025-01-01", "2025-03-31"), vec!["BRAT"]),
            (rule(AlbumField::SavedDate, RuleOp::After, "2025-04-01", ""), vec!["Currents", "Settle"]),
            (rule(AlbumField::SavedDate, RuleOp::InThis, "year", ""), vec!["BRAT", "Currents", "Settle"]),
            (rule(AlbumField::SavedDate, RuleOp::InThis, SEASON, ""), vec!["Settle"]),
            (rule(AlbumField::LikedSongs, RuleOp::GreaterOrEqual, "2", ""), vec!["BRAT"]),
            (rule(AlbumField::LikedSongs, RuleOp::Equals, "0", ""), vec!["Settle"]),
            (rule(AlbumField::FirstLiked, RuleOp::Before, "2025-02-01", ""), vec!["BRAT"]),
            (rule(AlbumField::FirstLiked, RuleOp::IsNotSet, "", ""), vec!["Settle"]),
            (rule(AlbumField::Artist, RuleOp::Contains, "impala", ""), vec!["Currents"]),
            (rule(AlbumField::Artist, RuleOp::Equals, "charli xcx", ""), vec!["BRAT"]),
            (rule(AlbumField::Artist, RuleOp::NotContains, "c", ""), vec!["Currents"]),
            (rule(AlbumField::Year, RuleOp::Equals, "2015", ""), vec!["Currents"]),
            (rule(AlbumField::Year, RuleOp::Before, "2015", ""), vec!["Settle"]),
            (rule(AlbumField::Year, RuleOp::After, "2015", ""), vec!["BRAT"]),
            (rule(AlbumField::Year, RuleOp::Between, "2014", "2024"), vec!["BRAT", "Currents"]),
            (rule(AlbumField::Genre, RuleOp::Contains, "pop", ""), vec!["BRAT", "Currents"]),
            (rule(AlbumField::Genre, RuleOp::IsAnyOf, "House, Dance Pop", ""), vec!["BRAT", "Settle"]),
            (rule(AlbumField::Genre, RuleOp::NotContains, "pop", ""), vec!["Settle"]),
        ];
        for (r, want) in cases {
            assert_eq!(titles(&smart(vec![r.clone()]), now), want, "{r:?}");
        }
    }

    #[test]
    fn rules_and_groups_negate_and_combine() {
        let now = at("2025-08-01");
        let mut not_pop = AlbumRule::new(AlbumField::Genre, RuleOp::Contains, "pop", "");
        not_pop.negate = true;
        assert_eq!(titles(&smart(vec![AlbumNode::Rule(not_pop)]), now), ["Settle"]);
        let any = AlbumGroup {
            match_all: false,
            negate: true,
            rules: vec![rule(AlbumField::Stars, RuleOp::Equals, "5", ""), rule(AlbumField::Year, RuleOp::Before, "2014", "")],
        };
        assert_eq!(titles(&smart(vec![AlbumNode::Group(any)]), now), ["Currents"]);
        let mut list = smart(vec![rule(AlbumField::Year, RuleOp::Equals, "2015", ""), rule(AlbumField::Stars, RuleOp::Equals, "5", "")]);
        assert!(titles(&list, now).is_empty());
        list.match_all = false;
        assert_eq!(titles(&list, now), ["BRAT", "Currents"]);
    }

    #[test]
    fn smart_lists_take_only_saved_albums_in_their_order_and_limit() {
        let now = at("2025-08-01");
        let mut list = smart(vec![rule(AlbumField::Genre, RuleOp::Contains, "house", "")]);
        assert_eq!(titles(&list, now), ["Settle"], "the known-only album isn't saved");
        list.rules.clear();
        list.sort_by = AlbumSort::SavedDate;
        list.sort_desc = true;
        assert_eq!(titles(&list, now), ["Settle", "Currents", "BRAT"]);
        list.sort_by = AlbumSort::Stars;
        assert_eq!(titles(&list, now), ["BRAT", "Currents", "Settle"], "unrated last, then by title");
        list.sort_desc = false;
        assert_eq!(titles(&list, now), ["BRAT", "Currents", "Settle"], "unrated last either way");
        list.limit = Some(1);
        assert_eq!(titles(&list, now), ["BRAT"]);
    }

    #[test]
    fn a_repeating_list_has_a_section_a_season_back_to_the_first_save() {
        let now = at("2025-08-01");
        let list = AlbumList { series: Some(AlbumSeries { anchor: "2024-12-01".into(), ..AlbumSeries::seasons(now) }), ..smart(Vec::new()) };
        let sections = evaluate(&list, &library(), now).unwrap();
        let named: Vec<(&str, Vec<&str>)> = sections.iter().map(|s| (s.name.as_str(), s.albums.iter().map(|m| m.album.title.as_str()).collect())).collect();
        assert_eq!(named, [("Summer 2025", vec!["Settle"]), ("Spring 2025", vec!["Currents"]), ("Winter 2025", vec!["BRAT"])]);
        assert_eq!(sections[0].start.as_deref(), Some("2025-06-01"));
        // By when the first song was liked instead: Winter and Spring.
        let by_like = AlbumList { series: Some(AlbumSeries { field: AlbumField::FirstLiked, anchor: "2024-12-01".into(), ..AlbumSeries::seasons(now) }), ..list.clone() };
        let sections = evaluate(&by_like, &library(), now).unwrap();
        let counts: Vec<usize> = sections.iter().map(|s| s.albums.len()).collect();
        assert_eq!(counts, [0, 1, 1]);
        // A window that can't expand says so.
        let broken = AlbumList { series: Some(AlbumSeries { anchor: "soon".into(), ..AlbumSeries::seasons(now) }), ..list };
        assert_eq!(evaluate(&broken, &library(), now), Err(ExpansionError::InvalidAnchor));
        assert!(!list_valid(&broken, now));
    }

    #[test]
    fn a_manual_list_keeps_its_order_and_each_album_once() {
        let mut list = AlbumList::manual("al-m", "Road trip", 0);
        assert!(list.add(&["MPREb_disc".into(), "MPREb_known".into(), "MPREb_brat".into()], 5));
        assert!(!list.add(&["MPREb_disc".into()], 6), "already in it");
        list.move_item(2, 0, 7);
        let order: Vec<&str> = list.items.iter().map(|i| i.album_id.as_str()).collect();
        assert_eq!(order, ["MPREb_brat", "MPREb_disc", "MPREb_known"]);
        assert!(list.remove("MPREb_disc", 8) && !list.remove("MPREb_disc", 9));
        assert_eq!(titles(&list, 0), ["BRAT", "Known Only"], "unsaved albums can be in a manual list");
        assert_eq!(list.updated_at, 8, "changed last when it was taken out");
    }

    #[test]
    fn genres_merge_across_sources_once_each() {
        let g = AlbumGenres { musicbrainz: vec!["Hip-Hop".into(), "Trap".into()], spotify: vec!["hip hop".into(), "uk_drill".into(), " ".into()] };
        assert_eq!(g.all(), ["hip-hop", "trap", "uk drill"]);
        let other = AlbumGenres { musicbrainz: vec!["trap".into(), "grime".into()], spotify: Vec::new() };
        assert_eq!(g.union(&other).musicbrainz, ["hip-hop", "trap", "grime"]);
        let albums = vec![
            album("1", "a", "x", None, Some(1), &["House", "techno"]),
            album("2", "b", "x", None, Some(1), &["house"]),
            album("3", "c", "x", None, None, &["polka"]),
        ];
        assert_eq!(known_genres(&albums), ["house", "techno"], "most common first, saved albums only");
    }

    #[test]
    fn rules_that_dont_read_cant_be_saved() {
        let now = at("2025-08-01");
        assert!(list_valid(&AlbumList::smart("al-1", "Fine", now), now));
        assert!(!list_valid(&AlbumList::smart("sp-1", "Wrong id", now), now));
        assert!(!list_valid(&AlbumList::smart("al-1", " ", now), now));
        let bad = |r: AlbumNode| smart(vec![r]);
        assert!(!list_valid(&bad(rule(AlbumField::Stars, RuleOp::Contains, "4", "")), now), "not an operator stars take");
        assert!(!list_valid(&bad(rule(AlbumField::Year, RuleOp::Between, "2001", "")), now));
        assert!(!list_valid(&bad(rule(AlbumField::SavedDate, RuleOp::InLastDays, "soon", "")), now));
        assert!(list_valid(&bad(rule(AlbumField::SavedDate, RuleOp::InThis, "Season", "")), now));
        assert!(list_valid(&bad(rule(AlbumField::Genre, RuleOp::IsAnyOf, "jazz, soul", "")), now));
    }

    #[test]
    fn a_number_rule_saves_only_when_it_matches_as_a_whole_number() {
        let now = at("2025-08-01");
        let m = library().matches();
        for field in [AlbumField::Stars, AlbumField::LikedSongs, AlbumField::Year] {
            for op in field.allowed_ops().iter().copied().filter(|op| !matches!(op, RuleOp::IsSet | RuleOp::IsNotSet)) {
                for value in ["2020.5", "NaN", "nan", "inf", "-inf", "1e3", "", "four"] {
                    let AlbumNode::Rule(r) = rule(field, op, value, "2030") else { unreachable!() };
                    assert!(!rule_valid(&r), "{field:?} {op:?} {value:?}");
                    assert!(m.iter().all(|m| !matches_rule(&r, m, now)), "{field:?} {op:?} {value:?} matches nothing either");
                    let AlbumNode::Rule(r) = rule(field, op, "0", value) else { unreachable!() };
                    assert_eq!(rule_valid(&r), op != RuleOp::Between, "{field:?} {op:?} to {value:?}");
                }
                // Whole numbers save, and those that do read when matching.
                let AlbumNode::Rule(r) = rule(field, op, " 0 ", "3000") else { unreachable!() };
                assert!(rule_valid(&r), "{field:?} {op:?}");
            }
        }
        // 2 stars or more, not 2.5: BRAT's 5 stars match either way, but Settle's none.
        assert_eq!(titles(&smart(vec![rule(AlbumField::Stars, RuleOp::GreaterOrEqual, "2", "")]), now), ["BRAT"]);
        assert_eq!(titles(&smart(vec![rule(AlbumField::LikedSongs, RuleOp::Between, "1", "2")]), now), ["BRAT", "Currents"]);
    }

    #[test]
    fn lists_round_trip_as_json_with_defaults_for_what_older_ones_lack() {
        let list = AlbumList { series: Some(AlbumSeries::seasons(0)), ..smart(vec![rule(AlbumField::Genre, RuleOp::Contains, "jazz", "")]) };
        let json = serde_json::to_string(&list).unwrap();
        assert_eq!(serde_json::from_str::<AlbumList>(&json).unwrap(), list);
        let old: AlbumList = serde_json::from_str(r#"{"id":"al-o","name":"Old","created_at":1,"updated_at":2}"#).unwrap();
        assert_eq!((old.kind, old.match_all, old.sort_desc, old.items.len()), (AlbumListKind::Manual, true, true, 0));
    }
}
