//! Apple Music-style Smart Playlists rule engine.
//!
//! Pure, UI-free logic so both desktop ytm-rs and the iOS core evaluate the exact
//! same smart playlist definitions against the local SQLite library index.
//!
//! Rules nest: a playlist's rules are a group (all or any of them), and a group can hold
//! groups, to any depth; any rule or group can be negated. The JSON of a playlist whose
//! rules are all plain rules is the same as before groups existed.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Datelike, Local, Months, NaiveDate, TimeZone, Utc};
use serde::{Deserialize, Serialize};

use crate::library_db::{AlbumRating, TrackRecord};
use crate::series::WindowUnit;

/// A saved Smart Playlist definition.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SmartPlaylist {
    pub id: String,
    pub name: String,
    /// The top group: true = match ALL of `rules` (AND); false = match ANY (OR).
    pub match_all: bool,
    pub rules: Vec<Node>,
    pub sort_by: SortBy,
    pub sort_desc: bool,
    /// Optional cap on how many matching tracks are returned.
    pub limit: Option<usize>,
    /// The rest of what's done with the matching songs: a length cap, a per-artist cap,
    /// DJ Mix order, and whether the list is refreshed live or once a day.
    #[serde(default)]
    pub output: Output,
    /// Optional YouTube Music playlist ID this Smart Playlist mirrors to.
    #[serde(default)]
    pub ytm_mirror_playlist_id: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl SmartPlaylist {
    pub fn rotates_daily(&self) -> bool {
        self.output.refresh == Refresh::Daily
            || self.sort_by == SortBy::Shuffle
                && (self.limit.is_some() || self.output.max_minutes.is_some() || self.output.per_artist.is_some())
    }
}

/// One entry of a group: a rule, or a group of its own.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Node {
    Rule(Rule),
    Group(Group),
}

/// Rules matched together: all of them, or any.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Group {
    pub match_all: bool,
    /// Match what the group doesn't.
    #[serde(default, skip_serializing_if = "is_false")]
    pub negate: bool,
    pub rules: Vec<Node>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rule {
    pub field: RuleField,
    pub op: RuleOp,
    /// Primary operand (e.g., text, number, days, or start date YYYY-MM-DD).
    pub value: String,
    /// Secondary operand for range operators (e.g., end date YYYY-MM-DD or max BPM).
    #[serde(default)]
    pub value2: String,
    /// Match what the rule doesn't.
    #[serde(default, skip_serializing_if = "is_false")]
    pub negate: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl Rule {
    pub fn new(field: RuleField, op: RuleOp, value: impl Into<String>, value2: impl Into<String>) -> Self {
        Rule { field, op, value: value.into(), value2: value2.into(), negate: false }
    }
}

/// What's done with the matching songs after sorting, besides the song-count cap
/// ([`SmartPlaylist::limit`]).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Output {
    /// Cap by total length, in minutes: songs are kept in order while they fit.
    pub max_minutes: Option<u32>,
    /// At most this many songs by one artist (the first one credited).
    pub per_artist: Option<usize>,
    /// Put the songs in DJ Mix order (harmonic key and tempo) after the caps.
    pub dj_order: bool,
    pub refresh: Refresh,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Refresh {
    /// Changes as the library does.
    #[default]
    Live,
    /// Made once a day, then left as it is until the next day.
    Daily,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RuleField {
    LikedDate,
    /// When the song was loved (the heart's second click).
    LovedDate,
    /// Not liked, liked (but not loved) or loved: `value` is a comma-separated set of
    /// [`LikeLevel::key`]s, so one rule can say "liked or loved".
    LikeLevel,
    PlayCount,
    SkipCount,
    LastPlayed,
    /// When the song was first played here.
    FirstPlayed,
    /// Plays within a stretch of time back from now: `value` the count, `value2` the
    /// stretch as a [`Span`].
    RecentPlays,
    /// How often the song is skipped: skips as a percentage of plays.
    SkipRate,
    /// The stars (1-5) of the song's album.
    AlbumRating,
    /// In a playlist: `value` its id (a smart playlist's too), or [`ANY_PLAYLIST`];
    /// `value2` its name, for showing.
    Playlist,
    /// Where the song came from: `value` a [`Source`] key, `value2` which Spotify
    /// playlist or radio station (empty: any).
    Source,
    Title,
    Artist,
    Album,
    DurationSecs,
    ReleaseYear,
    Bpm,
    MusicalKey,
    /// How energetic the song sounds: `value` a comma-separated set of [`SoundLevel::key`]s.
    Energy,
    /// How bass-heavy it sounds, the same way.
    Bass,
    /// Superseded by [`RuleField::Source`]'s "upload"; still read in saved rules.
    IsUpload,
}

/// A Playlist rule's value for "any of my playlists": any YouTube Music playlist the app
/// has seen whole, other than Liked Music.
pub const ANY_PLAYLIST: &str = "*";

/// Liked Music's id, which isn't one of "my playlists".
const LIKED_MUSIC: &str = "LM";

impl RuleField {
    pub const ALL: &'static [RuleField] = &[
        RuleField::LikedDate,
        RuleField::LovedDate,
        RuleField::LikeLevel,
        RuleField::PlayCount,
        RuleField::RecentPlays,
        RuleField::SkipCount,
        RuleField::SkipRate,
        RuleField::LastPlayed,
        RuleField::FirstPlayed,
        RuleField::Playlist,
        RuleField::Source,
        RuleField::AlbumRating,
        RuleField::Artist,
        RuleField::Album,
        RuleField::Title,
        RuleField::Bpm,
        RuleField::MusicalKey,
        RuleField::Energy,
        RuleField::Bass,
        RuleField::ReleaseYear,
        RuleField::DurationSecs,
    ];

    pub fn allowed_ops(self) -> &'static [RuleOp] {
        match self {
            Self::LikedDate | Self::LovedDate => &[
                RuleOp::InLastDays,
                RuleOp::NotInLastDays,
                RuleOp::InThis,
                RuleOp::Between,
                RuleOp::After,
                RuleOp::Before,
                RuleOp::IsSet,
                RuleOp::IsNotSet,
            ],
            Self::LastPlayed | Self::FirstPlayed => &[
                RuleOp::InLastDays,
                RuleOp::NotInLastDays,
                RuleOp::InThis,
                RuleOp::Between,
                RuleOp::After,
                RuleOp::Before,
                RuleOp::IsNotSet,
            ],
            Self::PlayCount | Self::SkipCount | Self::DurationSecs | Self::ReleaseYear | Self::Bpm => &[
                RuleOp::GreaterOrEqual,
                RuleOp::LessOrEqual,
                RuleOp::Between,
                RuleOp::Equals,
            ],
            Self::RecentPlays => &[RuleOp::GreaterOrEqual, RuleOp::LessOrEqual, RuleOp::Equals],
            Self::SkipRate => &[RuleOp::GreaterOrEqual, RuleOp::LessOrEqual, RuleOp::Between],
            Self::AlbumRating => &[RuleOp::GreaterOrEqual, RuleOp::LessOrEqual, RuleOp::Equals, RuleOp::IsNotSet, RuleOp::IsSet],
            Self::Playlist | Self::Source => &[RuleOp::IsIn, RuleOp::IsNotIn],
            Self::Title | Self::Artist | Self::Album => &[
                RuleOp::Contains,
                RuleOp::NotContains,
                RuleOp::Equals,
            ],
            Self::MusicalKey => &[
                RuleOp::Equals,
                RuleOp::HarmonicCompatible,
            ],
            Self::IsUpload => &[RuleOp::IsTrue, RuleOp::IsFalse],
            Self::LikeLevel | Self::Energy | Self::Bass => &[RuleOp::IsAnyOf],
        }
    }

    /// The fields that hold a date: the ones a date window (and a series) can go by.
    pub const DATES: &'static [RuleField] = &[RuleField::LikedDate, RuleField::LovedDate, RuleField::LastPlayed, RuleField::FirstPlayed];

    pub fn is_date(self) -> bool {
        Self::DATES.contains(&self)
    }

    /// A date field's value for a track (UTC seconds); `None` for other fields too.
    pub fn timestamp(self, track: &TrackRecord) -> Option<i64> {
        match self {
            Self::LikedDate => track.liked_at,
            Self::LovedDate => track.loved_at,
            Self::LastPlayed => track.last_played_at,
            Self::FirstPlayed => track.first_played_at,
            _ => None,
        }
    }

    pub fn default_rule(self) -> Rule {
        let op = self.allowed_ops()[0];
        let (value, value2) = match self {
            Self::LikedDate | Self::LovedDate | Self::LastPlayed | Self::FirstPlayed => ("30", ""),
            Self::LikeLevel => (LikeLevel::LIKED_OR_LOVED, ""),
            Self::PlayCount => ("3", ""),
            Self::RecentPlays => ("3", "30 days"),
            Self::SkipCount => ("0", ""),
            Self::SkipRate => ("50", ""),
            Self::AlbumRating => ("4", ""),
            Self::Playlist => (ANY_PLAYLIST, ""),
            Self::Source => ("spotify", ""),
            Self::DurationSecs => ("180", ""),
            Self::ReleaseYear => ("2020", ""),
            Self::Bpm => ("120", "135"),
            Self::MusicalKey => ("8A", ""),
            Self::Energy | Self::Bass => ("high", ""),
            Self::IsUpload | Self::Title | Self::Artist | Self::Album => ("", ""),
        };
        Rule::new(self, op, value, value2)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RuleOp {
    /// Within a [`Span`] back from now ("30" days, "6 months").
    InLastDays,
    NotInLastDays,
    /// In the current calendar day, week, month or year (`value`: a [`WindowUnit`] key).
    InThis,
    Between,
    After,
    Before,
    IsSet,
    IsNotSet,
    GreaterOrEqual,
    LessOrEqual,
    Equals,
    Contains,
    NotContains,
    HarmonicCompatible,
    IsTrue,
    IsFalse,
    /// The value is one of a comma-separated set (Like Level, Energy, Bass).
    IsAnyOf,
    /// In a playlist, or from a source.
    IsIn,
    IsNotIn,
}

impl RuleOp {
    pub fn needs_value(self) -> bool {
        !matches!(self, Self::IsSet | Self::IsNotSet | Self::IsTrue | Self::IsFalse)
    }

    pub fn needs_value2(self) -> bool {
        matches!(self, Self::Between)
    }
}

/// A stretch of time back from now: a count of days, weeks, months or years, written
/// "30" (days), "2 weeks" or "6 months".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub count: u32,
    pub unit: WindowUnit,
}

impl Span {
    pub fn parse(s: &str) -> Option<Span> {
        let mut words = s.split_whitespace();
        let count = words.next()?.parse().ok()?;
        let unit = match words.next() {
            None => WindowUnit::Days,
            Some(u) => WindowUnit::from_key(u)?,
        };
        words.next().is_none().then_some(Span { count, unit })
    }

    pub fn value(self) -> String {
        format!("{} {}", self.count, self.unit.key())
    }

    /// The moment this long before `now`: months and years by the calendar.
    pub fn before(self, now: i64) -> i64 {
        let n = i64::from(self.count);
        let months = match self.unit {
            WindowUnit::Days => return now.saturating_sub(n.saturating_mul(86_400)),
            WindowUnit::Weeks => return now.saturating_sub(n.saturating_mul(7 * 86_400)),
            WindowUnit::Months => self.count,
            WindowUnit::Years => self.count.saturating_mul(12),
        };
        DateTime::<Utc>::from_timestamp(now, 0).and_then(|d| d.checked_sub_months(Months::new(months))).map_or(i64::MIN, |d| d.timestamp())
    }
}

/// Where a song came to the library from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Source {
    /// Imported from Spotify.
    Spotify,
    /// Uploaded to YouTube Music.
    Upload,
    /// Captured from a radio station.
    Radio,
}

impl Source {
    pub const ALL: [Source; 3] = [Source::Spotify, Source::Upload, Source::Radio];

    pub fn key(self) -> &'static str {
        match self {
            Self::Spotify => "spotify",
            Self::Upload => "upload",
            Self::Radio => "radio",
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        let s = s.trim().to_lowercase();
        let s = s.trim_start_matches("my ").trim_end_matches('s');
        Self::ALL.into_iter().find(|k| k.key() == s)
    }
}

/// A Spotify playlist a song was imported from, or a station it was captured from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    pub source: Source,
    pub name: String,
}

/// A YouTube Music playlist the app has seen all of: its songs, as last seen.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SeenPlaylist {
    pub id: String,
    pub title: String,
    pub songs: HashSet<String>,
}

/// A once-a-day playlist's songs for one day, made from its rules as they were then.
#[derive(Clone, Debug, PartialEq)]
pub struct Frozen {
    /// The local day, YYYY-MM-DD.
    pub day: String,
    /// The playlist's `updated_at` when made: an edit makes it again.
    pub revision: String,
    pub ids: Vec<String>,
}

/// What rules are matched against: the library index, and what's known besides each
/// song's own record.
#[derive(Clone, Debug, Default)]
pub struct Library {
    pub tracks: Vec<TrackRecord>,
    /// Each song's plays here (UTC seconds), by id.
    pub plays: HashMap<String, Vec<i64>>,
    /// Where each song came from, by id.
    pub origins: HashMap<String, Vec<Origin>>,
    pub playlists: Vec<SeenPlaylist>,
    pub album_ratings: Vec<AlbumRating>,
    /// Every smart playlist, for rules naming one.
    pub smart: Vec<SmartPlaylist>,
    /// Once-a-day playlists' lists, by playlist id.
    pub frozen: HashMap<String, Frozen>,
}

impl Library {
    /// Just the songs, knowing nothing else about them.
    pub fn of_tracks(tracks: Vec<TrackRecord>) -> Self {
        Library { tracks, ..Default::default() }
    }
}

/// Whether a playlist id is a smart playlist's (or a series', or one of its windows'),
/// kept here rather than on YouTube Music: `sp-…` and `ss-…` (YouTube Music's own ids
/// never start so).
pub fn is_smart_id(id: &str) -> bool {
    id.starts_with("sp-") || id.starts_with("ss-") || id.starts_with("smart-")
}

/// How much a song is liked. Loved implies liked: "Liked" alone is liked but not loved.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LikeLevel {
    NotLiked,
    Liked,
    Loved,
}

impl LikeLevel {
    pub const ALL: [LikeLevel; 3] = [LikeLevel::NotLiked, LikeLevel::Liked, LikeLevel::Loved];
    /// The common choice, and Like Level's default.
    pub const LIKED_OR_LOVED: &'static str = "liked,loved";

    pub fn of(track: &TrackRecord) -> Self {
        if track.loved_at.is_some() {
            Self::Loved
        } else if track.liked_at.is_some() {
            Self::Liked
        } else {
            Self::NotLiked
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::NotLiked => "not_liked",
            Self::Liked => "liked",
            Self::Loved => "loved",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|l| l.key().eq_ignore_ascii_case(key.trim()))
    }

    /// The levels a Like Level rule's value names.
    pub fn set(value: &str) -> Vec<Self> {
        value.split(',').filter_map(Self::from_key).collect()
    }

    /// A rule value naming exactly `levels`, in their usual order.
    pub fn value(levels: &[Self]) -> String {
        Self::ALL.into_iter().filter(|l| levels.contains(l)).map(Self::key).collect::<Vec<_>>().join(",")
    }
}

/// How much of something a song's sound has (its energy, its bass), from its mixing
/// analysis' 0..1 score: low under 0.35, high from 0.65, medium between. A song not yet
/// analysed has none, so matches no level.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SoundLevel {
    Low,
    Medium,
    High,
}

impl SoundLevel {
    pub const ALL: [SoundLevel; 3] = [SoundLevel::Low, SoundLevel::Medium, SoundLevel::High];
    /// Where medium and high start.
    pub const MEDIUM_FROM: f32 = 0.35;
    pub const HIGH_FROM: f32 = 0.65;

    pub fn of(score: Option<f32>) -> Option<Self> {
        match score? {
            s if s.is_nan() => None,
            s if s >= Self::HIGH_FROM => Some(Self::High),
            s if s >= Self::MEDIUM_FROM => Some(Self::Medium),
            _ => Some(Self::Low),
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|l| l.key().eq_ignore_ascii_case(key.trim()))
    }

    /// The levels a rule's value names.
    pub fn set(value: &str) -> Vec<Self> {
        value.split(',').filter_map(Self::from_key).collect()
    }

    /// A rule value naming exactly `levels`, low to high.
    pub fn value(levels: &[Self]) -> String {
        Self::ALL.into_iter().filter(|l| levels.contains(l)).map(Self::key).collect::<Vec<_>>().join(",")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortBy {
    LikedDate,
    LovedDate,
    PlayCount,
    /// Plays within the window of the playlist's first Recent Plays rule (else 30 days).
    RecentPlays,
    SkipCount,
    SkipRate,
    LastPlayed,
    FirstPlayed,
    Title,
    Artist,
    Album,
    AlbumRating,
    Bpm,
    Energy,
    Bass,
    DurationSecs,
    ReleaseYear,
    /// A random order that stays the same all day.
    Shuffle,
}

impl SortBy {
    pub const ALL: &'static [SortBy] = &[
        SortBy::LikedDate,
        SortBy::LovedDate,
        SortBy::PlayCount,
        SortBy::RecentPlays,
        SortBy::SkipCount,
        SortBy::SkipRate,
        SortBy::LastPlayed,
        SortBy::FirstPlayed,
        SortBy::Title,
        SortBy::Artist,
        SortBy::Album,
        SortBy::AlbumRating,
        SortBy::Bpm,
        SortBy::Energy,
        SortBy::Bass,
        SortBy::DurationSecs,
        SortBy::ReleaseYear,
        SortBy::Shuffle,
    ];
}

/// Starter Apple Music-style Smart Playlists seeded on first run.
pub fn starter_presets(now: i64) -> Vec<SmartPlaylist> {
    let preset = |id: &str, name: &str, rules: Vec<Rule>, sort_by, sort_desc, limit| SmartPlaylist {
        id: id.to_owned(),
        name: name.to_owned(),
        match_all: true,
        rules: rules.into_iter().map(Node::Rule).collect(),
        sort_by,
        sort_desc,
        limit,
        output: Output::default(),
        ytm_mirror_playlist_id: None,
        created_at: now,
        updated_at: now,
    };
    vec![
        preset("smart-recently-liked", "Recently Liked (30 Days)", vec![Rule::new(RuleField::LikedDate, RuleOp::InLastDays, "30", "")], SortBy::LikedDate, true, None),
        preset("smart-most-played", "Most Played", vec![Rule::new(RuleField::PlayCount, RuleOp::GreaterOrEqual, "3", "")], SortBy::PlayCount, true, Some(100)),
        preset(
            "smart-forgotten-favorites",
            "Forgotten Favorites",
            vec![Rule::new(RuleField::LikedDate, RuleOp::NotInLastDays, "90", ""), Rule::new(RuleField::LastPlayed, RuleOp::NotInLastDays, "60", "")],
            SortBy::LikedDate,
            false,
            Some(75),
        ),
        preset("smart-uploads", "My Uploads", vec![Rule::new(RuleField::Source, RuleOp::IsIn, "upload", "")], SortBy::LikedDate, true, None),
    ]
}

/// Evaluate a Smart Playlist against the library: a once-a-day one as made today.
pub fn evaluate(playlist: &SmartPlaylist, library: &Library, now_unix: i64) -> Vec<TrackRecord> {
    Evaluator::new(library, now_unix).playlist(playlist).unwrap_or_default()
}

/// Evaluate a Smart Playlist as its rules stand now, even if it's once a day (to make
/// today's list, or to show an edit).
pub fn evaluate_live(playlist: &SmartPlaylist, library: &Library, now_unix: i64) -> Vec<TrackRecord> {
    Evaluator::new(library, now_unix).live(playlist).unwrap_or_default()
}

/// Stable across processes and independent of timestamp precision. Only fields affecting
/// the result are included, so renaming a list doesn't refresh its songs.
pub fn definition_revision(p: &SmartPlaylist) -> String {
    serde_json::to_string(&(p.match_all, &p.rules, p.sort_by, p.sort_desc, p.limit, &p.output)).expect("serializable playlist definition")
}

/// Whether `frozen` is `playlist`'s list for the day `now` is in.
pub fn frozen_today(playlist: &SmartPlaylist, frozen: &Frozen, now: i64) -> bool {
    frozen.revision == definition_revision(playlist) && crate::series::local_date(now).is_some_and(|d| d.format("%Y-%m-%d").to_string() == frozen.day)
}

/// Evaluates a batch against one immutable view of the library and time.
pub struct Evaluator<'a> {
    lib: &'a Library,
    now: i64,
    stack: Vec<String>,
    results: HashMap<String, Vec<TrackRecord>>,
    smart: HashMap<String, HashSet<String>>,
}

impl<'a> Evaluator<'a> {
    pub fn new(lib: &'a Library, now: i64) -> Self {
        Self { lib, now, stack: Vec::new(), results: HashMap::new(), smart: HashMap::new() }
    }

    pub fn playlist(&mut self, p: &SmartPlaylist) -> anyhow::Result<Vec<TrackRecord>> {
        if let Some(found) = self.results.get(&p.id) {
            return Ok(found.clone());
        }
        let tracks = self.run(p, false)?;
        self.results.insert(p.id.clone(), tracks.clone());
        Ok(tracks)
    }

    pub fn live(&mut self, p: &SmartPlaylist) -> anyhow::Result<Vec<TrackRecord>> {
        self.run(p, true)
    }

    fn run(&mut self, p: &SmartPlaylist, live: bool) -> anyhow::Result<Vec<TrackRecord>> {
        anyhow::ensure!(!self.stack.contains(&p.id), "smart playlist dependency cycle: {} → {}", self.stack.join(" → "), p.id);
        self.stack.push(p.id.clone());
        let result = self.resolve(p, live);
        self.stack.pop();
        result
    }

    fn resolve(&mut self, p: &SmartPlaylist, live: bool) -> anyhow::Result<Vec<TrackRecord>> {
        let mut named = Vec::new();
        playlist_refs(&p.rules, &mut named);
        for id in named {
            anyhow::ensure!(!self.stack.iter().any(|s| s == id), "smart playlist dependency cycle: {} → {id}", self.stack.join(" → "));
            if self.smart.contains_key(id) {
                continue;
            }
            let songs = match self.lib.smart.iter().find(|q| q.id == id) {
                Some(q) => self.playlist(q)?.into_iter().map(|t| t.video_id).collect(),
                None if is_smart_id(id) => HashSet::new(),
                None => continue,
            };
            self.smart.insert(id.to_owned(), songs);
        }
        if !live && p.output.refresh == Refresh::Daily
            && let Some(f) = self.lib.frozen.get(&p.id).filter(|f| frozen_today(p, f, self.now))
        {
            let by_id: HashMap<&str, &TrackRecord> = self.lib.tracks.iter().map(|t| (t.video_id.as_str(), t)).collect();
            return Ok(f.ids.iter().filter_map(|id| by_id.get(id.as_str()).map(|t| (*t).clone())).collect());
        }
        let ctx = Ctx::new(self.lib, self.now, &self.smart);
        let (window, rules) = series_window(p);
        let matched = self.lib.tracks.iter().filter(|t| window.as_ref().is_none_or(|w| w(t)) && ctx.all_or_any(p.match_all, rules, t)).cloned().collect();
        Ok(arrange(p, matched, &ctx))
    }
}

/// Validate the graph after a batch of definition changes, including series without windows yet.
pub(crate) fn validate_graph(smart: &[SmartPlaylist], series: &[crate::series::SmartSeries]) -> anyhow::Result<()> {
    fn key(id: &str) -> &str { crate::series::series_of(id).unwrap_or(id) }
    fn visit<'a>(id: &'a str, graph: &HashMap<&'a str, Vec<&'a str>>, visiting: &mut HashSet<&'a str>, done: &mut HashSet<&'a str>) -> anyhow::Result<()> {
        if done.contains(id) { return Ok(()); }
        anyhow::ensure!(visiting.insert(id), "smart playlist dependency cycle through {id}");
        for dep in graph.get(id).into_iter().flatten() {
            if graph.contains_key(dep) { visit(dep, graph, visiting, done)?; }
        }
        visiting.remove(id);
        done.insert(id);
        Ok(())
    }
    let mut graph = HashMap::<_, Vec<_>>::new();
    for (id, rules) in smart.iter().map(|p| (key(&p.id), &p.rules)).chain(series.iter().map(|s| (s.id.as_str(), &s.rules))) {
        let mut refs = Vec::new();
        playlist_refs(rules, &mut refs);
        graph.entry(id).or_default().extend(refs.into_iter().map(key));
    }
    let mut visiting = HashSet::new();
    let mut done = HashSet::new();
    for id in graph.keys() { visit(id, &graph, &mut visiting, &mut done)?; }
    Ok(())
}

/// A series window's playlist's window, matched by the local date (so a window's days
/// are the listener's), and the rest of its rules; else none, and all of them.
fn series_window(p: &SmartPlaylist) -> (Option<impl Fn(&TrackRecord) -> bool + '_>, &[Node]) {
    let Some(start) = crate::series::member_start(&p.id) else { return (None, &p.rules) };
    match p.rules.split_first() {
        Some((Node::Rule(w), rest)) if w.field.is_date() && w.op == RuleOp::Between && !w.negate && NaiveDate::parse_from_str(&w.value, "%Y-%m-%d").ok() == Some(start) => {
            let end = NaiveDate::parse_from_str(&w.value2, "%Y-%m-%d").ok();
            let field = w.field;
            let within = move |t: &TrackRecord| field.timestamp(t).and_then(crate::series::local_date).zip(end).is_some_and(|(d, e)| (start..=e).contains(&d));
            (Some(within), rest)
        }
        _ => (None, &p.rules),
    }
}

/// The playlist ids Playlist rules name, anywhere in `rules`.
pub fn playlist_refs<'a>(rules: &'a [Node], out: &mut Vec<&'a str>) {
    for node in rules {
        match node {
            Node::Rule(r) if r.field == RuleField::Playlist => out.push(r.value.trim()),
            Node::Rule(_) => {}
            Node::Group(g) => playlist_refs(&g.rules, out),
        }
    }
}

/// Every rule in `rules`, nested ones too.
pub fn each_rule<'a>(rules: &'a [Node], f: &mut impl FnMut(&'a Rule)) {
    for node in rules {
        match node {
            Node::Rule(r) => f(r),
            Node::Group(g) => each_rule(&g.rules, f),
        }
    }
}

/// The loop saving `rules` as smart playlist `id` would make: the ids from `id` through
/// the smart playlists its Playlist rules name (and theirs, and so on) back to `id`. A
/// series' windows count as their series, all having its rules. `None`: no loop.
pub fn dependency_cycle(id: &str, rules: &[Node], smart: &[SmartPlaylist]) -> Option<Vec<String>> {
    fn key(id: &str) -> &str {
        crate::series::series_of(id).unwrap_or(id)
    }
    fn deps<'a>(k: &str, start: &str, rules: &'a [Node], smart: &'a [SmartPlaylist]) -> Vec<&'a str> {
        let mut out = Vec::new();
        if k == start {
            playlist_refs(rules, &mut out);
        } else {
            for p in smart.iter().filter(|p| key(&p.id) == k) {
                playlist_refs(&p.rules, &mut out);
            }
        }
        let mut seen = HashSet::new();
        let smart_id = |r: &str| is_smart_id(r) || key(r) == start || smart.iter().any(|p| p.id == r);
        out.into_iter().filter(|r| smart_id(r)).map(key).filter(|k| seen.insert(*k)).collect()
    }
    fn walk<'a>(k: &'a str, start: &'a str, rules: &'a [Node], smart: &'a [SmartPlaylist], path: &mut Vec<&'a str>, done: &mut HashSet<&'a str>) -> bool {
        for d in deps(k, start, rules, smart) {
            if d == start {
                path.push(d);
                return true;
            }
            if done.insert(d) {
                path.push(d);
                if walk(d, start, rules, smart, path, done) {
                    return true;
                }
                path.pop();
            }
        }
        false
    }
    let start = key(id);
    let mut path = vec![start];
    walk(start, start, rules, smart, &mut path, &mut HashSet::new()).then(|| path.into_iter().map(str::to_owned).collect())
}

/// A series window saved before groups: its window first, then the series' rules in the
/// same flat list, "any" applying to those rules only. Made the window ANDed with a
/// group of the series' rules, which is how a series makes its windows now.
pub fn migrate_series_member(p: &mut SmartPlaylist) {
    let Some(start) = crate::series::member_start(&p.id) else { return };
    let is_window = |n: &Node| matches!(n, Node::Rule(w) if w.field.is_date() && w.op == RuleOp::Between && !w.negate && NaiveDate::parse_from_str(&w.value, "%Y-%m-%d").ok() == Some(start));
    let current = p.match_all && p.rules.len() == 2 && matches!(p.rules[1], Node::Group(_));
    if current || !p.rules.first().is_some_and(is_window) {
        return;
    }
    let rest = p.rules.split_off(1);
    p.rules.push(Node::Group(Group { match_all: p.match_all, negate: false, rules: rest }));
    p.match_all = true;
}

/// What rules need besides the song's own record, worked out once per evaluation.
struct Ctx<'a> {
    lib: &'a Library,
    now: i64,
    smart: &'a HashMap<String, HashSet<String>>,
    stars_by_id: HashMap<&'a str, u8>,
    /// Ratings by album title (lowercase): the album's artist (lowercase) and stars.
    stars_by_title: HashMap<String, Vec<(String, u8)>>,
}

impl<'a> Ctx<'a> {
    fn new(lib: &'a Library, now: i64, smart: &'a HashMap<String, HashSet<String>>) -> Self {
        let mut stars_by_title: HashMap<String, Vec<(String, u8)>> = HashMap::new();
        for r in &lib.album_ratings {
            stars_by_title.entry(r.title.trim().to_lowercase()).or_default().push((r.artist.trim().to_lowercase(), r.stars));
        }
        Ctx { lib, now, smart, stars_by_id: lib.album_ratings.iter().map(|r| (r.browse_id.as_str(), r.stars)).collect(), stars_by_title }
    }

    /// The song's album's stars: by the album's id, else by its title and artist (songs
    /// indexed before album ids were kept).
    fn album_stars(&self, t: &TrackRecord) -> Option<u8> {
        if let Some(id) = t.album_id.as_deref() {
            return self.stars_by_id.get(id).copied();
        }
        let title = t.album.as_deref()?.trim().to_lowercase();
        let artist = t.artist.trim().to_lowercase();
        self.stars_by_title.get(&title)?.iter().find(|(a, _)| a == &artist).map(|(_, s)| *s)
    }

    fn recent_plays(&self, t: &TrackRecord, since: i64) -> usize {
        self.lib.plays.get(&t.video_id).map_or(0, |p| p.iter().filter(|at| **at >= since).count())
    }

    fn in_playlist(&self, t: &TrackRecord, id: &str) -> bool {
        let id = id.trim();
        if id == ANY_PLAYLIST {
            return self.lib.playlists.iter().any(|p| p.id != LIKED_MUSIC && p.songs.contains(&t.video_id));
        }
        if let Some(songs) = self.smart.get(id) {
            return songs.contains(&t.video_id);
        }
        self.lib.playlists.iter().any(|p| p.id == id && p.songs.contains(&t.video_id))
    }

    fn is_from_source(&self, t: &TrackRecord, rule: &Rule) -> bool {
        let name = rule.value2.trim();
        let named = |source| self.lib.origins.get(&t.video_id).is_some_and(|o| o.iter().any(|o| o.source == source && (name.is_empty() || o.name.eq_ignore_ascii_case(name))));
        match Source::from_key(&rule.value) {
            Some(Source::Upload) => t.is_upload,
            // Songs imported before the playlist was kept are still known to be from Spotify.
            Some(Source::Spotify) => named(Source::Spotify) || (name.is_empty() && (t.spotify_uri.is_some() || t.source == "spotify_import")),
            Some(Source::Radio) => named(Source::Radio),
            None => false,
        }
    }

    fn all_or_any(&self, all: bool, rules: &[Node], t: &TrackRecord) -> bool {
        if all {
            rules.iter().all(|n| self.node(n, t))
        } else {
            rules.is_empty() || rules.iter().any(|n| self.node(n, t))
        }
    }

    fn node(&self, node: &Node, t: &TrackRecord) -> bool {
        match node {
            Node::Rule(r) => self.rule(r, t) != r.negate,
            Node::Group(g) => self.all_or_any(g.match_all, &g.rules, t) != g.negate,
        }
    }

    fn rule(&self, rule: &Rule, track: &TrackRecord) -> bool {
        let now_unix = self.now;
        match rule.field {
            RuleField::LikedDate | RuleField::LovedDate => matches_timestamp(rule.field.timestamp(track), rule, now_unix, false),
            RuleField::LastPlayed | RuleField::FirstPlayed => matches_timestamp(rule.field.timestamp(track), rule, now_unix, true),
            RuleField::LikeLevel => LikeLevel::set(&rule.value).contains(&LikeLevel::of(track)),
            RuleField::PlayCount => matches_number(Some(track.play_count as f64), rule),
            RuleField::SkipCount => matches_number(Some(track.skip_count as f64), rule),
            RuleField::RecentPlays => {
                let since = Span::parse(&rule.value2).unwrap_or(Span { count: 30, unit: WindowUnit::Days }).before(now_unix);
                matches_number(Some(self.recent_plays(track, since) as f64), rule)
            }
            RuleField::SkipRate => matches_number(skip_rate(track), rule),
            RuleField::AlbumRating => match rule.op {
                RuleOp::IsSet => self.album_stars(track).is_some(),
                RuleOp::IsNotSet => self.album_stars(track).is_none(),
                _ => matches_number(self.album_stars(track).map(f64::from), rule),
            },
            RuleField::Playlist => self.in_playlist(track, &rule.value) == (rule.op == RuleOp::IsIn),
            RuleField::Source => self.is_from_source(track, rule) == (rule.op == RuleOp::IsIn),
            RuleField::DurationSecs => matches_number(track.duration_secs.map(|d| d as f64), rule),
            RuleField::ReleaseYear => matches_number(track.release_year.map(|y| y as f64), rule),
            RuleField::Bpm => matches_number(track.bpm.map(|b| b as f64), rule),
            RuleField::Energy => SoundLevel::of(track.energy).is_some_and(|l| SoundLevel::set(&rule.value).contains(&l)),
            RuleField::Bass => SoundLevel::of(track.bass).is_some_and(|l| SoundLevel::set(&rule.value).contains(&l)),
            RuleField::Title => matches_text(&track.title, rule),
            RuleField::Artist => matches_text(&track.artist, rule),
            RuleField::Album => matches_text(track.album.as_deref().unwrap_or(""), rule),
            RuleField::MusicalKey => match (&track.musical_key, rule.op) {
                (Some(k), RuleOp::Equals) => k.eq_ignore_ascii_case(rule.value.trim()),
                (Some(k), RuleOp::HarmonicCompatible) => camelot_compatible(k, rule.value.trim()),
                _ => false,
            },
            RuleField::IsUpload => match rule.op {
                RuleOp::IsTrue => track.is_upload,
                RuleOp::IsFalse => !track.is_upload,
                _ => false,
            },
        }
    }
}

/// Skips as a percentage of plays (a skip is of a song that started playing); none for
/// a song never played.
pub fn skip_rate(t: &TrackRecord) -> Option<f64> {
    let plays = t.play_count.max(t.skip_count);
    (plays > 0).then(|| 100.0 * f64::from(t.skip_count) / f64::from(plays))
}

/// The first artist credited, lowercase: what the per-artist cap counts by.
fn lead_artist(t: &TrackRecord) -> String {
    t.artist.split(", ").next().unwrap_or("").trim().to_lowercase()
}

/// Sort the matching songs, then apply the per-artist cap, the count and length caps,
/// and DJ Mix order.
fn arrange(p: &SmartPlaylist, mut list: Vec<TrackRecord>, ctx: &Ctx) -> Vec<TrackRecord> {
    sort(p, &mut list, ctx);
    if let Some(n) = p.output.per_artist {
        let mut seen: HashMap<String, usize> = HashMap::new();
        list.retain(|t| {
            let c = seen.entry(lead_artist(t)).or_default();
            *c += 1;
            *c <= n
        });
    }
    if let Some(n) = p.limit {
        list.truncate(n);
    }
    if let Some(minutes) = p.output.max_minutes {
        // A song of unknown length counts as none: it can't be told whether it fits.
        let cap = u64::from(minutes) * 60;
        let mut total = 0u64;
        let fit = list.iter().take_while(|t| {
            total += u64::from(t.duration_secs.unwrap_or(0));
            total <= cap
        }).count();
        list.truncate(fit);
    }
    if p.output.dj_order {
        list = crate::dj::order_for_dj_mix(&list);
    }
    list
}

fn sort(p: &SmartPlaylist, list: &mut [TrackRecord], ctx: &Ctx) {
    if p.sort_by == SortBy::Shuffle {
        let day = crate::series::local_date(ctx.now).map(|d| d.to_string()).unwrap_or_default();
        list.sort_by_cached_key(|t| fnv1a(&[p.id.as_bytes(), day.as_bytes(), t.video_id.as_bytes()]));
        return;
    }
    let mut window = None;
    each_rule(&p.rules, &mut |r| {
        if r.field == RuleField::RecentPlays && window.is_none() {
            window = Span::parse(&r.value2);
        }
    });
    let since = window.unwrap_or(Span { count: 30, unit: WindowUnit::Days }).before(ctx.now);
    let number = |t: &TrackRecord| -> Option<f64> {
        let ts = |v: Option<i64>| v.map(|v| v as f64);
        match p.sort_by {
            SortBy::LikedDate => ts(t.liked_at),
            SortBy::LovedDate => ts(t.loved_at),
            SortBy::PlayCount => Some(f64::from(t.play_count)),
            SortBy::RecentPlays => Some(ctx.recent_plays(t, since) as f64),
            SortBy::SkipCount => Some(f64::from(t.skip_count)),
            SortBy::SkipRate => skip_rate(t),
            SortBy::LastPlayed => ts(t.last_played_at),
            SortBy::FirstPlayed => ts(t.first_played_at),
            SortBy::AlbumRating => ctx.album_stars(t).map(f64::from),
            SortBy::Bpm => Some(f64::from(t.bpm.unwrap_or(0.0))),
            SortBy::Energy => t.energy.map(f64::from),
            SortBy::Bass => t.bass.map(f64::from),
            SortBy::DurationSecs => t.duration_secs.map(f64::from),
            SortBy::ReleaseYear => t.release_year.map(f64::from),
            SortBy::Title | SortBy::Artist | SortBy::Album | SortBy::Shuffle => None,
        }
    };
    let text = |t: &TrackRecord| match p.sort_by {
        SortBy::Title => t.title.to_lowercase(),
        SortBy::Artist => t.artist.to_lowercase(),
        SortBy::Album => t.album.as_deref().unwrap_or("").to_lowercase(),
        _ => String::new(),
    };
    list.sort_by(|a, b| {
        let ord = match p.sort_by {
            SortBy::Title | SortBy::Artist | SortBy::Album => text(a).cmp(&text(b)),
            _ => number(a).partial_cmp(&number(b)).unwrap_or(std::cmp::Ordering::Equal),
        };
        if p.sort_desc { ord.reverse() } else { ord }
    });
}

/// FNV-1a: a hash that's the same in every build, so a day's shuffle stays put.
fn fnv1a(parts: &[&[u8]]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        for b in part.iter().chain(&[0xff]) {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

/// The first moment of the current local day, week (from Monday), month or year.
pub(crate) fn period_start(unit: WindowUnit, now: i64) -> Option<i64> {
    let today = crate::series::local_date(now)?;
    let first = match unit {
        WindowUnit::Days => today,
        WindowUnit::Weeks => today - chrono::Duration::days(i64::from(today.weekday().num_days_from_monday())),
        WindowUnit::Months => today.with_day(1)?,
        WindowUnit::Years => NaiveDate::from_ymd_opt(today.year(), 1, 1)?,
    };
    Local.from_local_datetime(&first.and_hms_opt(0, 0, 0)?).earliest().map(|d| d.timestamp())
}

pub(crate) fn matches_timestamp(ts: Option<i64>, rule: &Rule, now_unix: i64, treat_missing_as_not_recent: bool) -> bool {
    match rule.op {
        RuleOp::IsSet => ts.is_some(),
        RuleOp::IsNotSet => ts.is_none(),
        RuleOp::InLastDays => {
            let Some(span) = Span::parse(&rule.value) else { return false };
            let cutoff = span.before(now_unix);
            ts.is_some_and(|t| t >= cutoff && t <= now_unix + 86_400)
        }
        RuleOp::NotInLastDays => {
            let Some(span) = Span::parse(&rule.value) else { return false };
            let cutoff = span.before(now_unix);
            match ts {
                Some(t) => t < cutoff,
                None => treat_missing_as_not_recent,
            }
        }
        RuleOp::InThis => {
            let Some(start) = WindowUnit::from_key(&rule.value).and_then(|u| period_start(u, now_unix)) else { return false };
            ts.is_some_and(|t| t >= start && t <= now_unix + 86_400)
        }
        RuleOp::After => {
            let Some(start) = parse_date_start(&rule.value) else { return false };
            ts.is_some_and(|t| t >= start)
        }
        RuleOp::Before => {
            let Some(end) = parse_date_end(&rule.value) else { return false };
            ts.is_some_and(|t| t <= end)
        }
        RuleOp::Between => {
            let (Some(start), Some(end)) = (parse_date_start(&rule.value), parse_date_end(&rule.value2)) else {
                return false;
            };
            ts.is_some_and(|t| t >= start && t <= end)
        }
        _ => false,
    }
}

pub(crate) fn matches_number(val: Option<f64>, rule: &Rule) -> bool {
    let Some(v) = val else { return false };
    let Ok(target) = rule.value.trim().parse::<f64>() else { return false };
    match rule.op {
        RuleOp::GreaterOrEqual => v >= target,
        RuleOp::LessOrEqual => v <= target,
        RuleOp::Equals => (v - target).abs() < 0.01,
        RuleOp::Between => {
            let Ok(hi) = rule.value2.trim().parse::<f64>() else { return false };
            v >= target && v <= hi
        }
        _ => false,
    }
}

pub(crate) fn matches_text(haystack: &str, rule: &Rule) -> bool {
    let needle = rule.value.trim().to_lowercase();
    if needle.is_empty() {
        return true;
    }
    let hay = haystack.to_lowercase();
    match rule.op {
        RuleOp::Contains => hay.contains(&needle),
        RuleOp::NotContains => !hay.contains(&needle),
        RuleOp::Equals => hay == needle,
        _ => false,
    }
}

/// Parse YYYY-MM-DD, YYYY-MM, YYYY, or RFC3339 into start-of-period UTC unix timestamp.
pub fn parse_date_start(s: &str) -> Option<i64> {
    let s = s.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(dt.timestamp());
    }
    if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        return d.and_hms_opt(0, 0, 0).map(|dt| Utc.from_utc_datetime(&dt).timestamp());
    }
    if s.len() == 7 && s.as_bytes()[4] == b'-' {
        let y: i32 = s[0..4].parse().ok()?;
        let m: u32 = s[5..7].parse().ok()?;
        return NaiveDate::from_ymd_opt(y, m, 1)?.and_hms_opt(0, 0, 0).map(|dt| Utc.from_utc_datetime(&dt).timestamp());
    }
    if s.len() == 4 {
        let y: i32 = s.parse().ok()?;
        return NaiveDate::from_ymd_opt(y, 1, 1)?.and_hms_opt(0, 0, 0).map(|dt| Utc.from_utc_datetime(&dt).timestamp());
    }
    None
}

/// Parse YYYY-MM-DD, YYYY-MM, YYYY, or RFC3339 into end-of-period UTC unix timestamp.
pub fn parse_date_end(s: &str) -> Option<i64> {
    let s = s.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(dt.timestamp());
    }
    if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        return d.and_hms_opt(23, 59, 59).map(|dt| Utc.from_utc_datetime(&dt).timestamp());
    }
    if s.len() == 7 && s.as_bytes()[4] == b'-' {
        let y: i32 = s[0..4].parse().ok()?;
        let m: u32 = s[5..7].parse().ok()?;
        let next = if m == 12 { NaiveDate::from_ymd_opt(y + 1, 1, 1)? } else { NaiveDate::from_ymd_opt(y, m + 1, 1)? };
        return next.pred_opt()?.and_hms_opt(23, 59, 59).map(|dt| Utc.from_utc_datetime(&dt).timestamp());
    }
    if s.len() == 4 {
        let y: i32 = s.parse().ok()?;
        return NaiveDate::from_ymd_opt(y, 12, 31)?.and_hms_opt(23, 59, 59).map(|dt| Utc.from_utc_datetime(&dt).timestamp());
    }
    None
}

/// Parse a Camelot Wheel code like "8A" or "12B" into (1..=12, 'A' | 'B').
pub fn parse_camelot(code: &str) -> Option<(u8, char)> {
    let code = code.trim().to_ascii_uppercase();
    let mode = code.chars().last()?;
    if mode != 'A' && mode != 'B' {
        return None;
    }
    let num: u8 = code[..code.len() - 1].parse().ok()?;
    (1..=12).contains(&num).then_some((num, mode))
}

/// True when two Camelot Wheel keys mix harmonically (same key, +/-1 step, or relative major/minor).
pub fn camelot_compatible(a: &str, b: &str) -> bool {
    let (Some((na, ma)), Some((nb, mb))) = (parse_camelot(a), parse_camelot(b)) else {
        return false;
    };
    if ma == mb {
        let diff = (na as i16 - nb as i16).rem_euclid(12);
        diff == 0 || diff == 1 || diff == 11
    } else {
        na == nb
    }
}

/// Format a UTC Unix timestamp as YYYY-MM-DD for display in Smart Playlist track rows.
pub fn format_date(ts: i64) -> String {
    DateTime::<Utc>::from_timestamp(ts, 0)
        .map(|dt| dt.format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}



#[cfg(test)]
mod tests {
    use super::*;

    fn sample_track(id: &str, liked_at: Option<i64>, bpm: Option<f32>, key: Option<&str>) -> TrackRecord {
        TrackRecord {
            video_id: id.into(),
            title: format!("Track {id}"),
            artist: "Artist".into(),
            album: None,
            duration_secs: Some(210),
            art_url: None,
            is_upload: false,
            liked_at,
            loved_at: None,
            first_seen_at: 1_700_000_000,
            play_count: 5,
            skip_count: 0,
            last_played_at: None,
            release_year: Some(2025),
            bpm,
            musical_key: key.map(str::to_owned),
            beat_offset_ms: None,
            outro_cue_ms: None,
            intro_cue_ms: None,
            source: "ytm".into(),
            spotify_uri: None,
            first_played_at: None,
            album_id: None,
            artist_id: None,
            first_artist: None,
            energy: None,
            bass: None,
        }
    }

    fn track(id: &str) -> TrackRecord {
        sample_track(id, None, None, None)
    }

    fn playlist(id: &str, match_all: bool, rules: Vec<Node>) -> SmartPlaylist {
        SmartPlaylist {
            id: id.into(),
            name: id.into(),
            match_all,
            rules,
            sort_by: SortBy::Title,
            sort_desc: false,
            limit: None,
            output: Output::default(),
            ytm_mirror_playlist_id: None,
            created_at: 0,
            updated_at: 0,
        }
    }

    fn rule(field: RuleField, op: RuleOp, value: &str) -> Node {
        Node::Rule(Rule::new(field, op, value, ""))
    }

    fn not(node: Node) -> Node {
        match node {
            Node::Rule(r) => Node::Rule(Rule { negate: true, ..r }),
            Node::Group(g) => Node::Group(Group { negate: true, ..g }),
        }
    }

    fn group(match_all: bool, rules: Vec<Node>) -> Node {
        Node::Group(Group { match_all, negate: false, rules })
    }

    fn ids(p: &SmartPlaylist, lib: &Library, now: i64) -> Vec<String> {
        evaluate(p, lib, now).into_iter().map(|t| t.video_id).collect()
    }

    #[test]
    fn evaluates_date_range_and_camelot_rules() {
        let now = parse_date_start("2025-09-15").unwrap();
        let july = parse_date_start("2025-07-10").unwrap();
        let jan = parse_date_start("2025-01-10").unwrap();
        let tracks = vec![
            sample_track("a", Some(july), Some(124.0), Some("8A")),
            sample_track("b", Some(jan), Some(126.0), Some("9A")),
            sample_track("c", Some(july), Some(140.0), Some("2B")),
        ];
        let mut sp = playlist("test", true, vec![
            Node::Rule(Rule::new(RuleField::LikedDate, RuleOp::Between, "2025-06-01", "2025-08-31")),
            rule(RuleField::MusicalKey, RuleOp::HarmonicCompatible, "8A"),
        ]);
        sp.sort_by = SortBy::LikedDate;
        sp.sort_desc = true;
        let out = evaluate(&sp, &Library::of_tracks(tracks), now);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].video_id, "a");
        assert!(camelot_compatible("8A", "9A"));
        assert!(camelot_compatible("8A", "8B"));
        assert!(!camelot_compatible("8A", "2B"));
    }

    #[test]
    fn like_level_treats_loved_as_liked_too() {
        let now = parse_date_start("2026-03-01").unwrap();
        let mut loved = sample_track("loved", Some(now - 100), None, None);
        loved.loved_at = Some(now - 50);
        let lib = Library::of_tracks(vec![sample_track("none", None, None, None), sample_track("liked", Some(now - 100), None, None), loved]);
        let ids = |value: &str| ids(&playlist("t", true, vec![rule(RuleField::LikeLevel, RuleOp::IsAnyOf, value)]), &lib, now);
        assert_eq!(ids("loved"), ["loved"]);
        assert_eq!(ids("liked"), ["liked"]);
        assert_eq!(ids(LikeLevel::LIKED_OR_LOVED), ["liked", "loved"]);
        assert_eq!(ids("not_liked"), ["none"]);
        assert_eq!(LikeLevel::value(&[LikeLevel::Loved, LikeLevel::Liked]), "liked,loved");
    }

    #[test]
    fn sound_rules_pick_levels_and_never_match_unanalysed_songs() {
        let sounding = |id: &str, energy: Option<f32>, bass: Option<f32>| TrackRecord { energy, bass, ..track(id) };
        let lib = Library::of_tracks(vec![
            sounding("ambient", Some(0.1), Some(0.05)),
            sounding("groove", Some(0.5), Some(0.7)),
            sounding("peak", Some(0.92), Some(0.65)),
            sounding("edge", Some(0.35), Some(0.3499)),
            sounding("unanalysed", None, None),
        ]);
        let p = |field, value: &str| playlist("t", true, vec![rule(field, RuleOp::IsAnyOf, value)]);
        assert_eq!(ids(&p(RuleField::Energy, "high"), &lib, 0), ["peak"]);
        assert_eq!(ids(&p(RuleField::Energy, "medium,high"), &lib, 0), ["edge", "groove", "peak"]);
        assert_eq!(ids(&p(RuleField::Energy, "low"), &lib, 0), ["ambient"]);
        // Bass-heavy: from 0.65 on.
        assert_eq!(ids(&p(RuleField::Bass, "high"), &lib, 0), ["groove", "peak"]);
        assert_eq!(ids(&p(RuleField::Bass, "low"), &lib, 0), ["ambient", "edge"]);
        // No level, nor an unknown one, matches anything.
        assert!(ids(&p(RuleField::Energy, ""), &lib, 0).is_empty());
        assert!(ids(&p(RuleField::Energy, "loud"), &lib, 0).is_empty());
        assert_eq!(RuleField::Energy.default_rule(), Rule::new(RuleField::Energy, RuleOp::IsAnyOf, "high", ""));
        assert_eq!(SoundLevel::value(&[SoundLevel::High, SoundLevel::Low]), "low,high");
        assert_eq!(SoundLevel::of(Some(f32::NAN)), None);
        // The most energetic first, or the least bass.
        let mut set = playlist("t", true, vec![rule(RuleField::Energy, RuleOp::IsAnyOf, "medium,high")]);
        set.sort_by = SortBy::Energy;
        set.sort_desc = true;
        assert_eq!(ids(&set, &lib, 0), ["peak", "groove", "edge"]);
        set.sort_by = SortBy::Bass;
        set.sort_desc = false;
        assert_eq!(ids(&set, &lib, 0), ["edge", "peak", "groove"]);
        let saved: SmartPlaylist = serde_json::from_str(&serde_json::to_string(&set).unwrap()).unwrap();
        assert_eq!(saved, set);
    }

    #[test]
    fn groups_nest_and_rules_and_groups_negate() {
        let now = parse_date_start("2026-02-10").unwrap();
        let winter = parse_date_start("2026-01-05").unwrap();
        let summer = parse_date_start("2025-07-05").unwrap();
        let mk = |id: &str, liked: i64, loved: bool, plays: u32| {
            let mut t = sample_track(id, Some(liked), None, None);
            t.loved_at = loved.then_some(liked);
            t.play_count = plays;
            t
        };
        let lib = Library::of_tracks(vec![mk("loved", winter, true, 0), mk("played", winter, false, 7), mk("neither", winter, false, 1), mk("summer", summer, true, 9)]);
        // Liked this winter AND (loved OR played 5+ times).
        let either = group(false, vec![rule(RuleField::LikeLevel, RuleOp::IsAnyOf, "loved"), rule(RuleField::PlayCount, RuleOp::GreaterOrEqual, "5")]);
        let window = Node::Rule(Rule::new(RuleField::LikedDate, RuleOp::Between, "2025-12-01", "2026-02-28"));
        assert_eq!(ids(&playlist("t", true, vec![window.clone(), either.clone()]), &lib, now), ["loved", "played"]);
        // Negating the group: liked this winter, neither loved nor played 5+.
        assert_eq!(ids(&playlist("t", true, vec![window.clone(), not(either.clone())]), &lib, now), ["neither"]);
        // Negating a rule: not liked this winter.
        assert_eq!(ids(&playlist("t", true, vec![not(window.clone())]), &lib, now), ["summer"]);
        // Three deep: any of (summer, all of (winter, not (played 5+))).
        let deep = group(false, vec![
            Node::Rule(Rule::new(RuleField::LikedDate, RuleOp::Between, "2025-06-01", "2025-08-31")),
            group(true, vec![window, group(true, vec![not(rule(RuleField::PlayCount, RuleOp::GreaterOrEqual, "5"))])]),
        ]);
        assert_eq!(ids(&playlist("t", true, vec![deep]), &lib, now), ["loved", "neither", "summer"]);
        // An empty group matches everything; negated, nothing.
        assert_eq!(ids(&playlist("t", true, vec![group(false, vec![])]), &lib, now).len(), 4);
        assert!(ids(&playlist("t", true, vec![not(group(false, vec![]))]), &lib, now).is_empty());
    }

    const LEGACY_FLAT_PLAYLIST: &str = r#"{"id":"sp-1","name":"Old","match_all":false,"rules":[{"field":"PlayCount","op":"GreaterOrEqual","value":"3","value2":""},{"field":"Artist","op":"Contains","value":"burial"}],"sort_by":"PlayCount","sort_desc":true,"limit":50,"ytm_mirror_playlist_id":null,"created_at":1,"updated_at":2}"#;

    #[test]
    fn flat_saved_rules_accept_missing_second_operand() {
        let p: SmartPlaylist = serde_json::from_str(LEGACY_FLAT_PLAYLIST).unwrap();
        assert!(!p.match_all);
        assert_eq!(p.rules, [rule(RuleField::PlayCount, RuleOp::GreaterOrEqual, "3"), rule(RuleField::Artist, RuleOp::Contains, "burial")]);
        assert_eq!((p.limit, &p.output), (Some(50), &Output::default()));
    }

    #[test]
    fn flat_rules_serialize_in_the_canonical_legacy_shape() {
        // The pre-groups serde shape has no output field and ignores unknown keys.
        #[derive(Serialize, Deserialize)]
        struct LegacyPlaylist {
            id: String,
            name: String,
            match_all: bool,
            rules: Vec<LegacyRule>,
            sort_by: SortBy,
            sort_desc: bool,
            limit: Option<usize>,
            ytm_mirror_playlist_id: Option<String>,
            created_at: i64,
            updated_at: i64,
        }
        #[derive(Serialize, Deserialize)]
        struct LegacyRule {
            field: RuleField,
            op: RuleOp,
            value: String,
            value2: String,
        }
        let p: SmartPlaylist = serde_json::from_str(LEGACY_FLAT_PLAYLIST).unwrap();
        let mut canonical: serde_json::Value = serde_json::from_str(LEGACY_FLAT_PLAYLIST).unwrap();
        canonical["rules"][1]["value2"] = serde_json::json!("");
        let new_document = serde_json::to_value(&p).unwrap();
        let mut expected = canonical.clone();
        expected["output"] = serde_json::to_value(Output::default()).unwrap();
        assert_eq!(new_document, expected);
        let as_seen_by_old_build: LegacyPlaylist = serde_json::from_value(new_document).unwrap();
        assert_eq!(serde_json::to_value(as_seen_by_old_build).unwrap(), canonical);
    }

    #[test]
    fn nested_rules_round_trip_as_groups() {
        let nested = playlist("sp-2", true, vec![group(false, vec![not(rule(RuleField::Title, RuleOp::Contains, "x"))])]);
        let back: SmartPlaylist = serde_json::from_str(&serde_json::to_string(&nested).unwrap()).unwrap();
        assert_eq!(back, nested);
    }

    #[test]
    fn a_series_window_saved_flat_keeps_its_meaning() {
        let window = Node::Rule(Rule::new(RuleField::LikedDate, RuleOp::Between, "2025-12-01", "2026-02-28"));
        let a = rule(RuleField::Title, RuleOp::Equals, "a");
        let b = rule(RuleField::Title, RuleOp::Equals, "b");
        let mut p = playlist("ss-x@2025-12-01", false, vec![window.clone(), a.clone(), b.clone()]);
        migrate_series_member(&mut p);
        assert!(p.match_all);
        assert_eq!(p.rules, [window.clone(), group(false, vec![a.clone(), b.clone()])]);
        // Done once: a second pass changes nothing.
        let again = p.clone();
        migrate_series_member(&mut p);
        assert_eq!(p, again);
        // Not a series window: left as it is.
        let mut plain = playlist("sp-1", false, vec![window, a, b]);
        let before = plain.clone();
        migrate_series_member(&mut plain);
        assert_eq!(plain, before);
        // Evaluated, only the window's songs match "a or b".
        let now = parse_date_start("2026-01-10").unwrap();
        let mut tracks = vec![sample_track("a", parse_date_start("2025-12-15"), None, None), sample_track("b", parse_date_start("2025-11-15"), None, None)];
        tracks.iter_mut().for_each(|t| t.title = t.video_id.clone());
        assert_eq!(ids(&p, &Library::of_tracks(tracks), now), ["a"]);
    }

    #[test]
    fn playlist_membership_covers_seen_playlists_any_and_smart_ones() {
        let now = 1_800_000_000;
        let seen = |id: &str, songs: &[&str]| SeenPlaylist { id: id.into(), title: id.into(), songs: songs.iter().map(|s| s.to_string()).collect() };
        let mut loved = track("c");
        loved.loved_at = Some(1);
        let lib = Library {
            tracks: vec![track("a"), track("b"), loved, track("d")],
            playlists: vec![seen("PLx", &["a"]), seen("PLy", &["b"]), seen("LM", &["d"])],
            smart: vec![playlist("sp-loved", true, vec![rule(RuleField::LikeLevel, RuleOp::IsAnyOf, "loved")])],
            ..Default::default()
        };
        let p = |op, value: &str| playlist("t", true, vec![rule(RuleField::Playlist, op, value)]);
        assert_eq!(ids(&p(RuleOp::IsIn, "PLx"), &lib, now), ["a"]);
        assert_eq!(ids(&p(RuleOp::IsNotIn, "PLx"), &lib, now), ["b", "c", "d"]);
        // Liked Music isn't one of "my playlists".
        assert_eq!(ids(&p(RuleOp::IsIn, ANY_PLAYLIST), &lib, now), ["a", "b"]);
        assert_eq!(ids(&p(RuleOp::IsNotIn, ANY_PLAYLIST), &lib, now), ["c", "d"]);
        assert_eq!(ids(&p(RuleOp::IsIn, "sp-loved"), &lib, now), ["c"]);
        // A starter one, whose id isn't `sp-…`.
        let starter = Library { smart: vec![playlist("smart-loved", true, vec![rule(RuleField::LikeLevel, RuleOp::IsAnyOf, "loved")])], ..lib.clone() };
        assert_eq!(ids(&p(RuleOp::IsIn, "smart-loved"), &starter, now), ["c"]);
        assert_eq!(ids(&p(RuleOp::IsNotIn, "sp-loved"), &lib, now), ["a", "b", "d"]);
        // A loop a sync brought in finds nothing rather than recursing.
        let looped = Library { smart: vec![playlist("sp-a", true, vec![rule(RuleField::Playlist, RuleOp::IsIn, "sp-b")]), playlist("sp-b", true, vec![rule(RuleField::Playlist, RuleOp::IsIn, "sp-a")])], ..lib.clone() };
        assert!(ids(&looped.smart[0], &looped, now).is_empty());
    }

    #[test]
    fn a_smart_playlist_cannot_depend_on_itself() {
        let in_ = |id: &str| rule(RuleField::Playlist, RuleOp::IsIn, id);
        let smart = vec![
            playlist("sp-a", true, vec![in_("sp-b")]),
            playlist("sp-b", true, vec![group(false, vec![not(in_("sp-c"))])]),
            playlist("sp-c", true, vec![in_("PLyoutube")]),
            playlist("ss-s@2026-01-01", true, vec![in_("sp-a")]),
            playlist("ss-s@2026-02-01", true, vec![in_("sp-a")]),
        ];
        // Directly.
        assert_eq!(dependency_cycle("sp-x", &[in_("sp-x")], &smart), Some(vec!["sp-x".into(), "sp-x".into()]));
        // Through others, however deep, and inside groups.
        assert_eq!(dependency_cycle("sp-c", &[in_("sp-a")], &smart), Some(vec!["sp-c".into(), "sp-a".into(), "sp-b".into(), "sp-c".into()]));
        // A series' windows stand for the series: a window can't name its siblings.
        assert_eq!(dependency_cycle("ss-s", &[in_("ss-s@2026-01-01")], &smart), Some(vec!["ss-s".into(), "ss-s".into()]));
        assert_eq!(dependency_cycle("sp-c", &[in_("ss-s@2026-02-01")], &smart).map(|p| p.len()), Some(5));
        // Starter playlists' ids aren't `sp-…`, but they're smart playlists all the same.
        let mut starter = smart.clone();
        starter.push(playlist("smart-most-played", true, vec![in_("sp-c")]));
        assert!(dependency_cycle("sp-c", &[in_("smart-most-played")], &starter).is_some());
        // No loop.
        assert_eq!(dependency_cycle("sp-c", &[in_("PLother")], &smart), None);
        assert_eq!(dependency_cycle("sp-new", &[in_("sp-a"), in_("ss-s@2026-01-01")], &smart), None);
    }

    #[test]
    fn songs_inherit_their_albums_stars() {
        let rating = |id: &str, title: &str, artist: &str, stars| AlbumRating { browse_id: id.into(), title: title.into(), artist: artist.into(), stars, rated_at: 0 };
        let mut by_id = track("by-id");
        by_id.album_id = Some("MPREb_1".into());
        let mut by_title = track("by-title");
        by_title.album = Some("Untrue".into());
        by_title.artist = " BURIAL ".into();
        let mut other_id = by_title.clone();
        other_id.video_id = "other-id".into();
        other_id.album_id = Some("MPREb_different".into());
        let mut other_artist = track("other-artist");
        other_artist.album = Some("Untrue".into());
        other_artist.artist = "Burial, Kode9".into();
        let lib = Library {
            tracks: vec![by_id, by_title, other_id, other_artist, track("no-album")],
            album_ratings: vec![rating("MPREb_1", "Low", "X", 5), rating("MPREb_2", "Untrue", "Burial", 4), rating("MPREb_3", "Meh", "Y", 2)],
            ..Default::default()
        };
        let p = |op, value: &str| playlist("t", true, vec![rule(RuleField::AlbumRating, op, value)]);
        assert_eq!(ids(&p(RuleOp::GreaterOrEqual, "4"), &lib, 0), ["by-id", "by-title"]);
        assert_eq!(ids(&p(RuleOp::Equals, "5"), &lib, 0), ["by-id"]);
        assert_eq!(ids(&p(RuleOp::IsNotSet, ""), &lib, 0), ["other-id", "no-album", "other-artist"]);
        let mut sorted = p(RuleOp::IsSet, "");
        sorted.sort_by = SortBy::AlbumRating;
        sorted.sort_desc = true;
        assert_eq!(ids(&sorted, &lib, 0), ["by-id", "by-title"]);
    }

    #[test]
    fn source_rules_know_spotify_playlists_uploads_and_stations() {
        let mut spotify_old = track("spotify-old");
        spotify_old.spotify_uri = Some("spotify:track:1".into());
        let mut upload = track("upload");
        upload.is_upload = true;
        let origin = |source, name: &str| Origin { source, name: name.into() };
        let lib = Library {
            tracks: vec![spotify_old, track("spotify-new"), upload, track("radio"), track("plain")],
            origins: HashMap::from([
                ("spotify-new".to_owned(), vec![origin(Source::Spotify, "Night Drive")]),
                ("radio".to_owned(), vec![origin(Source::Radio, "NTS 1")]),
            ]),
            ..Default::default()
        };
        let p = |op, value: &str, which: &str| playlist("t", true, vec![Node::Rule(Rule::new(RuleField::Source, op, value, which))]);
        assert_eq!(ids(&p(RuleOp::IsIn, "spotify", ""), &lib, 0), ["spotify-new", "spotify-old"]);
        assert_eq!(ids(&p(RuleOp::IsIn, "spotify", "night drive"), &lib, 0), ["spotify-new"]);
        assert_eq!(ids(&p(RuleOp::IsIn, "upload", ""), &lib, 0), ["upload"]);
        assert_eq!(ids(&p(RuleOp::IsIn, "radio", ""), &lib, 0), ["radio"]);
        assert_eq!(ids(&p(RuleOp::IsIn, "radio", "NTS 2"), &lib, 0), Vec::<String>::new());
        assert_eq!(ids(&p(RuleOp::IsNotIn, "radio", "NTS 1"), &lib, 0).len(), 4);
        assert_eq!(Source::from_key("My uploads"), Some(Source::Upload));
    }

    #[test]
    fn listening_habits_rules_read_local_play_history() {
        let now = parse_date_start("2026-03-01").unwrap();
        let day = 86_400;
        let mut often = track("often");
        often.play_count = 10;
        often.skip_count = 6;
        often.first_played_at = Some(now - 5 * day);
        often.last_played_at = Some(now - day);
        let mut forgotten = track("forgotten");
        forgotten.loved_at = Some(1);
        forgotten.liked_at = Some(1);
        forgotten.play_count = 4;
        forgotten.first_played_at = Some(now - 400 * day);
        forgotten.last_played_at = Some(parse_date_start("2025-08-15").unwrap());
        let mut never = track("never");
        never.play_count = 0;
        let lib = Library {
            tracks: vec![often, forgotten, never],
            plays: HashMap::from([
                ("often".to_owned(), vec![now - day, now - 2 * day, now - 40 * day]),
                ("forgotten".to_owned(), vec![now - 200 * day]),
            ]),
            ..Default::default()
        };
        let one = |r: Rule| playlist("t", true, vec![Node::Rule(r)]);
        assert_eq!(ids(&one(Rule::new(RuleField::RecentPlays, RuleOp::GreaterOrEqual, "2", "30 days")), &lib, now), ["often"]);
        assert_eq!(ids(&one(Rule::new(RuleField::RecentPlays, RuleOp::GreaterOrEqual, "3", "2 months")), &lib, now), ["often"]);
        assert_eq!(ids(&one(Rule::new(RuleField::RecentPlays, RuleOp::Equals, "0", "1 week")), &lib, now), ["forgotten", "never"]);
        assert_eq!(ids(&one(Rule::new(RuleField::SkipRate, RuleOp::GreaterOrEqual, "50", "")), &lib, now), ["often"]);
        // Never played: no rate either way.
        assert_eq!(ids(&one(Rule::new(RuleField::SkipRate, RuleOp::LessOrEqual, "50", "")), &lib, now), ["forgotten"]);
        assert_eq!(ids(&one(Rule::new(RuleField::FirstPlayed, RuleOp::InLastDays, "1 month", "")), &lib, now), ["often"]);
        assert_eq!(ids(&one(Rule::new(RuleField::FirstPlayed, RuleOp::IsNotSet, "", "")), &lib, now), ["never"]);
        // Loved but not heard in 6 months: by the calendar, Sept 1 back from Mar 1.
        let loved_unheard = playlist("t", true, vec![rule(RuleField::LikeLevel, RuleOp::IsAnyOf, "loved"), Node::Rule(Rule::new(RuleField::LastPlayed, RuleOp::NotInLastDays, "6 months", ""))]);
        assert_eq!(ids(&loved_unheard, &lib, now), ["forgotten"]);
        assert_eq!(Span::parse("6 months").unwrap().before(now), parse_date_start("2025-09-01").unwrap());
        assert_eq!(Span::parse("30"), Some(Span { count: 30, unit: WindowUnit::Days }));
        assert_eq!(Span::parse("2 week").map(Span::value).as_deref(), Some("2 weeks"));
        assert_eq!(Span::parse("soon"), None);
        // Most played in the last 30 days, by plays in that window.
        let mut most = one(Rule::new(RuleField::RecentPlays, RuleOp::GreaterOrEqual, "0", "30"));
        most.sort_by = SortBy::RecentPlays;
        most.sort_desc = true;
        assert_eq!(ids(&most, &lib, now)[0], "often");
    }

    #[test]
    fn in_this_month_starts_on_the_first() {
        let now = parse_date_start("2026-03-20").unwrap() + 12 * 3600;
        let liked = |id: &str, date: &str| sample_track(id, parse_date_start(date).map(|t| t + 12 * 3600), None, None);
        let lib = Library::of_tracks(vec![liked("march", "2026-03-02"), liked("feb", "2026-02-27"), liked("jan", "2026-01-02")]);
        let p = |unit: &str| playlist("t", true, vec![rule(RuleField::LikedDate, RuleOp::InThis, unit)]);
        assert_eq!(ids(&p("month"), &lib, now), ["march"]);
        assert_eq!(ids(&p("years"), &lib, now), ["feb", "jan", "march"]);
        assert!(ids(&p("fortnight"), &lib, now).is_empty());
    }

    #[test]
    fn caps_by_count_length_and_artist() {
        let mk = |id: &str, artist: &str, secs: u32| {
            let mut t = track(id);
            t.artist = artist.into();
            t.duration_secs = Some(secs);
            t
        };
        let lib = Library::of_tracks(vec![mk("a1", "A", 600), mk("a2", "A, B", 600), mk("a3", "A", 600), mk("b1", "B", 600), mk("b2", "b", 600), mk("c1", "C", 3000)]);
        let mut p = playlist("t", true, vec![]);
        p.output.per_artist = Some(2);
        assert_eq!(ids(&p, &lib, 0), ["a1", "a2", "b1", "b2", "c1"]);
        p.limit = Some(3);
        assert_eq!(ids(&p, &lib, 0), ["a1", "a2", "b1"]);
        p.limit = None;
        // 40 minutes: four ten-minute songs; the fifth (or c1's fifty) would go over.
        p.output.max_minutes = Some(40);
        assert_eq!(ids(&p, &lib, 0), ["a1", "a2", "b1", "b2"]);
        p.output.max_minutes = Some(39);
        assert_eq!(ids(&p, &lib, 0), ["a1", "a2", "b1"]);
        p.output.per_artist = Some(1);
        p.output.max_minutes = Some(120);
        assert_eq!(ids(&p, &lib, 0), ["a1", "b1", "c1"]);
    }

    #[test]
    fn shuffle_is_stable_within_a_day_and_changes_the_next() {
        let lib = Library::of_tracks((0..40).map(|i| track(&format!("t{i:02}"))).collect());
        let mut p = playlist("sp-shuffle", true, vec![]);
        p.sort_by = SortBy::Shuffle;
        let morning = parse_date_start("2026-03-01").unwrap() + 9 * 3600;
        let today = ids(&p, &lib, morning);
        assert_eq!(ids(&p, &lib, morning + 3 * 3600), today);
        let mut sorted = today.clone();
        sorted.sort();
        assert_ne!(today, sorted);
        assert_ne!(ids(&p, &lib, morning + 86_400), today);
        // Another playlist shuffles the same songs differently.
        assert_ne!(ids(&SmartPlaylist { id: "sp-other".into(), ..p }, &lib, morning), today);
    }

    #[test]
    fn a_daily_playlist_keeps_its_list_until_the_next_day() {
        let now = parse_date_start("2026-03-01").unwrap() + 12 * 3600;
        let mut p = playlist("sp-daily", true, vec![rule(RuleField::PlayCount, RuleOp::GreaterOrEqual, "5")]);
        p.output.refresh = Refresh::Daily;
        p.updated_at = 7;
        let mut lib = Library::of_tracks(vec![track("a"), track("b")]);
        let day = crate::series::local_date(now).unwrap().format("%Y-%m-%d").to_string();
        lib.frozen.insert(p.id.clone(), Frozen { day, revision: definition_revision(&p), ids: vec!["b".into(), "gone".into()] });
        // Today: what was made today, less songs no longer in the library.
        assert_eq!(ids(&p, &lib, now), ["b"]);
        assert_eq!(evaluate_live(&p, &lib, now).len(), 2);
        // Tomorrow, or once edited: made again.
        assert_eq!(ids(&p, &lib, now + 86_400), ["a", "b"]);
        assert_eq!(ids(&SmartPlaylist { limit: Some(2), ..p.clone() }, &lib, now), ["a", "b"]);
        // A live playlist never reads a frozen list.
        p.output.refresh = Refresh::Live;
        assert_eq!(ids(&p, &lib, now), ["a", "b"]);
    }
}
