//! Smart playlist series: one smart playlist per repeating date window ("liked per
//! season", "played per month"), over any date field.
//!
//! A window is generic: N days, weeks, months or years, counted from an anchor date.
//! Labels (an optional cycle, such as four season names) and the year come from the
//! window itself, so no calendar of seasons or months is built in. A series fills in
//! from the window holding "now" back to the window holding the field's earliest date,
//! and gains the next window once it starts.

use chrono::{Datelike, Days, Local, Months, NaiveDate, TimeZone};
use serde::{Deserialize, Serialize};

use crate::library_db::TrackRecord;
use crate::smart_playlist::{Group, Node, Output, Rule, RuleField, RuleOp, SmartPlaylist, SortBy};

/// The most windows a series fills in, however far back its dates go (daily windows
/// over many years would otherwise make thousands of playlists).
pub const MAX_WINDOWS: usize = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExpansionError {
    InvalidAnchor,
    OutOfRange,
    TooMany(usize),
}

impl std::fmt::Display for ExpansionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for ExpansionError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowUnit {
    Days,
    Weeks,
    Months,
    Years,
}

impl WindowUnit {
    pub const ALL: [WindowUnit; 4] = [WindowUnit::Days, WindowUnit::Weeks, WindowUnit::Months, WindowUnit::Years];

    pub fn key(self) -> &'static str {
        match self {
            Self::Days => "days",
            Self::Weeks => "weeks",
            Self::Months => "months",
            Self::Years => "years",
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|u| u.key().eq_ignore_ascii_case(s.trim()) || u.key().trim_end_matches('s').eq_ignore_ascii_case(s.trim()))
    }
}

/// Which year a window is named after (`{year}`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum YearRule {
    /// The year of the window's middle day: December to February is the next year's.
    #[default]
    Midpoint,
    Start,
    End,
}

impl YearRule {
    pub const ALL: [YearRule; 3] = [YearRule::Midpoint, YearRule::Start, YearRule::End];

    pub fn key(self) -> &'static str {
        match self {
            Self::Midpoint => "midpoint",
            Self::Start => "start",
            Self::End => "end",
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.key().eq_ignore_ascii_case(s.trim()))
    }
}

/// A repeating date window over one date field, and the playlist each window makes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SmartSeries {
    pub id: String,
    /// The series' own name, which groups its playlists ("Liked by season").
    pub name: String,
    /// The date field each window is over (liked, loved or last played).
    pub field: RuleField,
    /// Each window is `length` `unit`s long.
    pub length: u32,
    pub unit: WindowUnit,
    /// Where windows start, YYYY-MM-DD: windows run on from it and back before it.
    pub anchor: String,
    /// Names for successive windows from the anchor, cycling (empty: none).
    #[serde(default)]
    pub labels: Vec<String>,
    /// Each playlist's name: `{label}`, `{year}`, `{month}` (the start's month name),
    /// `{start}` and `{end}` (YYYY-MM-DD) are filled in.
    pub name_template: String,
    #[serde(default)]
    pub year_rule: YearRule,
    /// Rules every window's playlist has besides its window: a group, ANDed with it.
    #[serde(default)]
    pub match_all: bool,
    #[serde(default)]
    pub rules: Vec<Node>,
    pub sort_by: SortBy,
    pub sort_desc: bool,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub output: Output,
    pub created_at: i64,
    pub updated_at: i64,
}

/// One window of a series: its index from the anchor (negative before it), and its
/// first and last days.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Window {
    pub index: i64,
    pub start: NaiveDate,
    pub end: NaiveDate,
}

impl SmartSeries {
    fn anchor_date(&self) -> Option<NaiveDate> {
        NaiveDate::parse_from_str(self.anchor.trim(), "%Y-%m-%d").ok()
    }

    /// The first day of window `index`, counted from the anchor (not stepped, so a
    /// month-long window anchored on the 31st doesn't drift).
    fn start_of(&self, anchor: NaiveDate, index: i64) -> Option<NaiveDate> {
        let n = i64::from(self.length.max(1)).checked_mul(index)?;
        match self.unit {
            WindowUnit::Days => anchor.checked_add_signed(chrono::Duration::try_days(n)?),
            WindowUnit::Weeks => anchor.checked_add_signed(chrono::Duration::try_weeks(n)?),
            WindowUnit::Months | WindowUnit::Years => {
                let months = if self.unit == WindowUnit::Years { n.checked_mul(12)? } else { n };
                let m = Months::new(u32::try_from(months.unsigned_abs()).ok()?);
                if months >= 0 { anchor.checked_add_months(m) } else { anchor.checked_sub_months(m) }
            }
        }
    }

    pub fn window(&self, index: i64) -> Option<Window> {
        let anchor = self.anchor_date()?;
        let start = self.start_of(anchor, index)?;
        let end = self.start_of(anchor, index.checked_add(1)?)?.checked_sub_days(Days::new(1))?;
        Some(Window { index, start, end })
    }

    /// The window holding `date`.
    pub fn window_at(&self, date: NaiveDate) -> Option<Window> {
        let anchor = self.anchor_date()?;
        let length = i64::from(self.length.max(1));
        let days = (date - anchor).num_days();
        let months = i64::from(date.year() - anchor.year()) * 12 + i64::from(date.month()) - i64::from(anchor.month());
        let mut index = match self.unit {
            WindowUnit::Days => days.div_euclid(length),
            WindowUnit::Weeks => days.div_euclid(length * 7),
            WindowUnit::Months => months.div_euclid(length),
            WindowUnit::Years => months.div_euclid(length * 12),
        };
        if date < self.start_of(anchor, index)? {
            index -= 1;
        }
        self.window(index)
    }

    /// The windows from the one holding `now` back to the one holding `earliest` (just
    /// the current one without it), newest first. Rejects an invalid or oversized expansion.
    pub fn windows_back(&self, now: i64, earliest: Option<i64>) -> Result<Vec<Window>, ExpansionError> {
        self.anchor_date().ok_or(ExpansionError::InvalidAnchor)?;
        let at = |t| local_date(t).and_then(|d| self.window_at(d)).ok_or(ExpansionError::OutOfRange);
        let current = at(now)?;
        let first = earliest.map(at).transpose()?.map_or(current.index, |w| w.index.min(current.index));
        let count = (current.index - first + 1) as usize;
        if count > MAX_WINDOWS {
            return Err(ExpansionError::TooMany(count));
        }
        (first..=current.index).rev().map(|i| self.window(i).ok_or(ExpansionError::OutOfRange)).collect()
    }

    /// The label of window `index`, cycling from the anchor's.
    pub fn label(&self, index: i64) -> &str {
        if self.labels.is_empty() {
            return "";
        }
        &self.labels[index.rem_euclid(self.labels.len() as i64) as usize]
    }

    pub fn year(&self, w: &Window) -> i32 {
        match self.year_rule {
            YearRule::Start => w.start.year(),
            YearRule::End => w.end.year(),
            YearRule::Midpoint => {
                let half = (w.end - w.start).num_days() / 2;
                (w.start + chrono::Duration::days(half)).year()
            }
        }
    }

    pub fn window_name(&self, w: &Window) -> String {
        let name = self
            .name_template
            .replace("{label}", self.label(w.index))
            .replace("{year}", &self.year(w).to_string())
            .replace("{month}", MONTHS[w.start.month0() as usize])
            .replace("{start}", &w.start.format("%Y-%m-%d").to_string())
            .replace("{end}", &w.end.format("%Y-%m-%d").to_string());
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        if name.is_empty() { format!("{} {}", self.name, w.start.format("%Y-%m-%d")) } else { name }
    }

    /// The id of the playlist a window makes: the series' id, `@`, the window's first day.
    pub fn member_id(&self, w: &Window) -> String {
        format!("{}@{}", self.id, w.start.format("%Y-%m-%d"))
    }

    /// The smart playlist for window `w`: the window on its field, and the group of the
    /// series' rules (so "any" applies within the window, not instead of it).
    pub fn playlist(&self, w: &Window, now: i64) -> SmartPlaylist {
        let window = Rule::new(self.field, RuleOp::Between, w.start.format("%Y-%m-%d").to_string(), w.end.format("%Y-%m-%d").to_string());
        SmartPlaylist {
            id: self.member_id(w),
            name: self.window_name(w),
            match_all: true,
            rules: vec![Node::Rule(window), Node::Group(Group { match_all: self.match_all, negate: false, rules: self.rules.clone() })],
            sort_by: self.sort_by,
            sort_desc: self.sort_desc,
            limit: self.limit,
            output: self.output.clone(),
            ytm_mirror_playlist_id: None,
            created_at: now,
            updated_at: now,
        }
    }

    /// Every playlist the series should have now: from the current window back to the
    /// one holding the earliest date of its field among `tracks`.
    pub fn expand(&self, tracks: &[TrackRecord], now: i64) -> Result<Vec<SmartPlaylist>, ExpansionError> {
        let earliest = tracks.iter().filter_map(|t| self.field.timestamp(t)).min();
        Ok(self.windows_back(now, earliest)?.iter().map(|w| self.playlist(w, now)).collect())
    }
}

/// The series a smart playlist belongs to, from its id.
pub fn series_of(playlist_id: &str) -> Option<&str> {
    playlist_id.split_once('@').map(|(s, _)| s)
}

pub(crate) fn member_start(playlist_id: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(playlist_id.split_once('@')?.1, "%Y-%m-%d").ok()
}

/// What bringing a series up to date does: playlists to add (new windows), to replace
/// (the series was edited), and ids to remove (windows it no longer has).
#[derive(Debug, Default, PartialEq)]
pub struct SeriesUpdate {
    pub add: Vec<SmartPlaylist>,
    pub replace: Vec<SmartPlaylist>,
    pub remove: Vec<String>,
}

/// Bring `series`' playlists (`existing`, all smart playlists) up to date: a window that
/// has started since gets its playlist. `prune`: windows the series no longer has go
/// (after an edit); otherwise old ones stay as they are.
pub fn update(series: &SmartSeries, existing: &[SmartPlaylist], tracks: &[TrackRecord], now: i64, prune: bool) -> Result<SeriesUpdate, ExpansionError> {
    let want = series.expand(tracks, now)?;
    let wanted: Vec<String> = want.iter().map(|p| p.id.clone()).collect();
    let mine: Vec<&SmartPlaylist> = existing.iter().filter(|p| series_of(&p.id) == Some(series.id.as_str())).collect();
    let mut out = SeriesUpdate::default();
    for p in want {
        match mine.iter().find(|m| m.id == p.id) {
            None => out.add.push(p),
            Some(m) if p.name != m.name || p.rules != m.rules || p.match_all != m.match_all || p.sort_by != m.sort_by || p.sort_desc != m.sort_desc || p.limit != m.limit || p.output != m.output => {
                out.replace.push(SmartPlaylist { ytm_mirror_playlist_id: m.ytm_mirror_playlist_id.clone(), created_at: m.created_at, ..p })
            }
            Some(_) => {}
        }
    }
    if prune {
        out.remove = mine.iter().filter(|m| !wanted.contains(&m.id)).map(|m| m.id.clone()).collect();
    }
    Ok(out)
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

pub fn local_date(ts: i64) -> Option<NaiveDate> {
    Local.timestamp_opt(ts, 0).single().map(|d| d.date_naive())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smart_playlist::{Library, evaluate};
    #[cfg(unix)]
    use crate::smart_playlist::parse_date_start;

    fn series(length: u32, unit: WindowUnit, anchor: &str, labels: &[&str], template: &str) -> SmartSeries {
        SmartSeries {
            id: "series-x".into(),
            name: "Test".into(),
            field: RuleField::LikedDate,
            length,
            unit,
            anchor: anchor.into(),
            labels: labels.iter().map(|s| s.to_string()).collect(),
            name_template: template.into(),
            year_rule: YearRule::Midpoint,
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

    fn ts(date: &str) -> i64 {
        Local.from_local_datetime(&d(date).and_hms_opt(12, 0, 0).unwrap()).single().unwrap().timestamp()
    }

    fn d(date: &str) -> NaiveDate {
        NaiveDate::parse_from_str(date, "%Y-%m-%d").unwrap()
    }

    fn track(id: &str, liked: &str) -> TrackRecord {
        TrackRecord {
            video_id: id.into(),
            title: id.into(),
            artist: "A".into(),
            album: None,
            duration_secs: None,
            art_url: None,
            is_upload: false,
            liked_at: Some(ts(liked)),
            loved_at: None,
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
            album_id: None,
            artist_id: None,
            first_artist: None,
            energy: None,
            bass: None,
        }
    }

    fn seasons() -> SmartSeries {
        series(3, WindowUnit::Months, "2025-12-01", &["Winter", "Spring", "Summer", "Autumn"], "{label} {year} · Liked")
    }

    #[test]
    fn month_windows_are_named_by_month_and_cover_whole_months() {
        let s = series(1, WindowUnit::Months, "2025-01-01", &[], "{month} {year}");
        let w = s.window_at(d("2026-02-14")).unwrap();
        assert_eq!((w.start, w.end), (d("2026-02-01"), d("2026-02-28")));
        assert_eq!(s.window_name(&w), "February 2026");
        let leap = s.window_at(d("2024-02-29")).unwrap();
        assert_eq!((leap.start, leap.end), (d("2024-02-01"), d("2024-02-29")));
        let dec = s.window_at(d("2025-12-31")).unwrap();
        assert_eq!((dec.start, dec.end, s.window_name(&dec).as_str()), (d("2025-12-01"), d("2025-12-31"), "December 2025"));
    }

    #[test]
    fn three_month_windows_from_december_take_labels_and_the_middle_year() {
        let s = seasons();
        let winter = s.window_at(d("2026-01-20")).unwrap();
        assert_eq!((winter.start, winter.end), (d("2025-12-01"), d("2026-02-28")));
        assert_eq!(s.window_name(&winter), "Winter 2026 · Liked");
        // December belongs to the winter named after the January that follows it.
        assert_eq!(s.window_name(&s.window_at(d("2025-12-05")).unwrap()), "Winter 2026 · Liked");
        assert_eq!(s.window_name(&s.window_at(d("2026-03-01")).unwrap()), "Spring 2026 · Liked");
        assert_eq!(s.window_name(&s.window_at(d("2026-08-31")).unwrap()), "Summer 2026 · Liked");
        assert_eq!(s.window_name(&s.window_at(d("2026-11-30")).unwrap()), "Autumn 2026 · Liked");
        assert_eq!(s.window_name(&s.window_at(d("2026-12-01")).unwrap()), "Winter 2027 · Liked");
        // Before the anchor the labels cycle back the other way.
        assert_eq!(s.window_name(&s.window_at(d("2025-11-30")).unwrap()), "Autumn 2025 · Liked");
        let w = s.window_at(d("2024-12-25")).unwrap();
        assert_eq!((w.start, w.end, s.window_name(&w).as_str()), (d("2024-12-01"), d("2025-02-28"), "Winter 2025 · Liked"));
        // Year by the start instead.
        let by_start = SmartSeries { year_rule: YearRule::Start, ..s.clone() };
        assert_eq!(by_start.window_name(&winter), "Winter 2025 · Liked");
    }

    #[test]
    fn week_windows_run_from_the_anchor_day() {
        let s = series(1, WindowUnit::Weeks, "2026-01-05", &[], "Week of {start}");
        let w = s.window_at(d("2026-01-14")).unwrap();
        assert_eq!((w.index, w.start, w.end), (1, d("2026-01-12"), d("2026-01-18")));
        assert_eq!(s.window_name(&w), "Week of 2026-01-12");
        let before = s.window_at(d("2026-01-04")).unwrap();
        assert_eq!((before.index, before.start, before.end), (-1, d("2025-12-29"), d("2026-01-04")));
        let fortnights = series(2, WindowUnit::Weeks, "2026-01-05", &["A", "B"], "{label} {start}");
        assert_eq!(fortnights.window_name(&fortnights.window_at(d("2026-01-20")).unwrap()), "B 2026-01-19");
    }

    #[test]
    fn a_series_goes_back_to_the_earliest_like_with_no_gaps() {
        let s = seasons();
        let tracks = vec![track("a", "2025-04-10"), track("b", "2026-01-15"), track("c", "2025-12-20")];
        let names: Vec<String> = s.expand(&tracks, ts("2026-02-10")).unwrap().into_iter().map(|p| p.name).collect();
        assert_eq!(names, ["Winter 2026 · Liked", "Autumn 2025 · Liked", "Summer 2025 · Liked", "Spring 2025 · Liked"]);
        // Each one's songs are the ones liked in its window.
        let all = s.expand(&tracks, ts("2026-02-10")).unwrap();
        let winter: Vec<String> = evaluate(&all[0], &Library::of_tracks(tracks.to_vec()), ts("2026-02-10")).into_iter().map(|t| t.video_id).collect();
        assert_eq!(winter, ["b", "c"]);
        assert!(evaluate(&all[1], &Library::of_tracks(tracks.to_vec()), ts("2026-02-10")).is_empty());
        // Nothing liked yet: just the current window.
        assert_eq!(s.expand(&[], ts("2026-02-10")).unwrap().len(), 1);
    }

    #[test]
    fn the_next_window_is_added_when_it_starts_and_old_ones_stay() {
        let s = seasons();
        let tracks = vec![track("a", "2025-12-10")];
        let first = update(&s, &[], &tracks, ts("2026-02-27"), false).unwrap();
        assert_eq!(first.add.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Winter 2026 · Liked"]);
        let existing = first.add;
        assert_eq!(update(&s, &existing, &tracks, ts("2026-02-28"), false).unwrap(), SeriesUpdate::default());
        let spring = update(&s, &existing, &tracks, ts("2026-03-01"), false).unwrap();
        assert_eq!(spring.add.len(), 1);
        assert_eq!(spring.add[0].name, "Spring 2026 · Liked");
        assert_eq!(spring.add[0].id, "series-x@2026-03-01");
        assert_eq!(spring.add[0].rules[0], Node::Rule(Rule::new(RuleField::LikedDate, RuleOp::Between, "2026-03-01", "2026-05-31")));
        assert!(spring.replace.is_empty() && spring.remove.is_empty());
    }

    #[test]
    fn an_edited_series_replaces_its_playlists_and_keeps_their_mirrors() {
        let s = seasons();
        let tracks = vec![track("a", "2025-12-10")];
        let mut existing = update(&s, &[], &tracks, ts("2026-01-10"), false).unwrap().add;
        existing[0].ytm_mirror_playlist_id = Some("PLmirror".into());
        let renamed = SmartSeries { name_template: "{label} {year}".into(), ..s.clone() };
        let up = update(&renamed, &existing, &tracks, ts("2026-01-10"), true).unwrap();
        assert_eq!(up.replace.len(), 1);
        assert_eq!(up.replace[0].name, "Winter 2026");
        assert_eq!(up.replace[0].ytm_mirror_playlist_id.as_deref(), Some("PLmirror"));
        // Made weekly, the winter's window is no longer one of its own: it goes.
        let weekly = SmartSeries { length: 1, unit: WindowUnit::Weeks, labels: Vec::new(), name_template: "{start}".into(), anchor: "2026-01-05".into(), ..s };
        let up = update(&weekly, &existing, &tracks, ts("2026-01-10"), true).unwrap();
        assert_eq!(up.remove, ["series-x@2025-12-01"]);
        assert_eq!(up.add.first().map(|p| p.name.as_str()), Some("2026-01-05"));
        assert_eq!(up.add.last().map(|p| p.name.as_str()), Some("2025-12-08"));
    }

    #[test]
    fn any_date_field_works() {
        let mut s = series(1, WindowUnit::Years, "2020-01-01", &[], "Played in {year}");
        s.field = RuleField::LastPlayed;
        let mut t = track("a", "2026-01-01");
        t.last_played_at = Some(ts("2023-06-01"));
        let names: Vec<String> = s.expand(&[t], ts("2025-05-01")).unwrap().into_iter().map(|p| p.name).collect();
        assert_eq!(names, ["Played in 2025", "Played in 2024", "Played in 2023"]);
        assert_eq!(series_of("series-x@2023-01-01"), Some("series-x"));
        assert_eq!(series_of("sp-123"), None);
    }

    #[test]
    fn daily_windows_reject_the_exact_count_above_the_cap() {
        let s = series(1, WindowUnit::Days, "2026-01-01", &[], "{start}");
        let now = ts("2026-01-01");
        let tracks = vec![track("a", "2020-01-01")];
        assert_eq!(s.expand(&tracks, now), Err(ExpansionError::TooMany(2193)));
        let at_cap = d("2026-01-01") - Days::new(999);
        assert_eq!(s.windows_back(now, Some(ts(&at_cap.to_string()))).unwrap().len(), MAX_WINDOWS);
    }

    #[test]
    fn invalid_anchor_cannot_produce_a_prune_plan() {
        let s = seasons();
        let now = ts("2026-01-01");
        let existing = s.expand(&[], now).unwrap();
        let invalid = SmartSeries { anchor: "2025-02-30".into(), ..s };
        assert_eq!(update(&invalid, &existing, &[], now, true), Err(ExpansionError::InvalidAnchor));
    }

    #[test]
    fn match_any_applies_inside_the_window_not_instead_of_it() {
        let mut s = seasons();
        s.rules = ["a", "b"].map(|value| Node::Rule(Rule::new(RuleField::Title, RuleOp::Equals, value, ""))).to_vec();
        let now = ts("2026-01-01");
        let w = s.window_at(d("2026-01-01")).unwrap();
        let tracks = [track("a", "2025-12-15"), track("b", "2025-11-15"), track("c", "2025-12-15")];
        s.match_all = false;
        let picks = evaluate(&s.playlist(&w, now), &Library::of_tracks(tracks.to_vec()), now);
        assert_eq!(picks.iter().map(|t| t.video_id.as_str()).collect::<Vec<_>>(), ["a"]);
        s.match_all = true;
        assert!(evaluate(&s.playlist(&w, now), &Library::of_tracks(tracks.to_vec()), now).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn london_windows_follow_both_dst_changes() {
        // Isolate TZ from the parallel test runner and exercise the same Local as production.
        if std::env::var_os("YTM_TEST_LONDON").is_none() {
            let check = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "series::tests::london_windows_follow_both_dst_changes"])
                .env("TZ", "Europe/London").env("YTM_TEST_LONDON", "1").output().unwrap();
            let out = String::from_utf8_lossy(&check.stdout);
            assert!(check.status.success() && out.contains("1 passed"), "{out}");
            return;
        }
        let s = series(1, WindowUnit::Days, "2025-01-01", &[], "{start}");
        for (day, first, last, next) in [
            ("2025-03-30", "2025-03-30T00:00:00Z", "2025-03-30T22:59:59Z", "2025-03-30T23:00:00Z"),
            ("2025-10-26", "2025-10-25T23:00:00Z", "2025-10-26T23:59:59Z", "2025-10-27T00:00:00Z"),
        ] {
            let [first, last, next] = [first, last, next].map(|t| parse_date_start(t).unwrap());
            let w = s.windows_back(last, Some(first)).unwrap().pop().unwrap();
            assert_eq!(w.start, d(day));
            assert_eq!(s.windows_back(next, Some(first)).unwrap().len(), 2);
            let tracks = [("before", first - 1), ("first", first), ("last", last), ("next", next)].map(|(id, liked)| {
                let mut t = track(id, day);
                t.liked_at = Some(liked);
                t
            });
            let picks = evaluate(&s.playlist(&w, last), &Library::of_tracks(tracks.to_vec()), last);
            assert_eq!(picks.iter().map(|t| t.video_id.as_str()).collect::<Vec<_>>(), ["last", "first"]);
        }
    }
}
