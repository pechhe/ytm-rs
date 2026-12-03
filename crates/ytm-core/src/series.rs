//! Smart playlist series: one smart playlist per repeating date window ("liked per
//! season", "played per month"), over any date field.
//!
//! A window is generic: N days, weeks, months or years, counted from an anchor date.
//! Labels (an optional cycle, such as four season names) and the year come from the
//! window itself, so no calendar of seasons or months is built in. A series fills in
//! from the window holding "now" back to the window holding the field's earliest date,
//! and gains the next window once it starts.

use chrono::{Datelike, Days, Months, NaiveDate, TimeZone, Utc};
use serde::{Deserialize, Serialize};

use crate::library_db::TrackRecord;
use crate::smart_playlist::{Rule, RuleField, RuleOp, SmartPlaylist, SortBy};

/// The most windows a series fills in, however far back its dates go (daily windows
/// over many years would otherwise make thousands of playlists).
pub const MAX_WINDOWS: usize = 400;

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
    /// Rules every window's playlist has besides its window.
    #[serde(default)]
    pub match_all: bool,
    #[serde(default)]
    pub rules: Vec<Rule>,
    pub sort_by: SortBy,
    pub sort_desc: bool,
    #[serde(default)]
    pub limit: Option<usize>,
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
            WindowUnit::Days => anchor.checked_add_signed(chrono::Duration::days(n)),
            WindowUnit::Weeks => anchor.checked_add_signed(chrono::Duration::weeks(n)),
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
        let end = self.start_of(anchor, index + 1)?.checked_sub_days(Days::new(1))?;
        Some(Window { index, start, end })
    }

    /// The window holding `date`.
    pub fn window_at(&self, date: NaiveDate) -> Option<Window> {
        let anchor = self.anchor_date()?;
        let length = i64::from(self.length.max(1));
        // A first guess from the window's rough length in days, then stepped to the one.
        let rough_days = match self.unit {
            WindowUnit::Days => 1.0,
            WindowUnit::Weeks => 7.0,
            WindowUnit::Months => 30.436_875,
            WindowUnit::Years => 365.242_5,
        } * length as f64;
        let mut index = ((date - anchor).num_days() as f64 / rough_days).floor() as i64;
        for _ in 0..8 {
            let w = self.window(index)?;
            if date < w.start {
                index -= 1;
            } else if date > w.end {
                index += 1;
            } else {
                return Some(w);
            }
        }
        None
    }

    /// The windows from the one holding `now` back to the one holding `earliest` (just
    /// the current one without it), newest first, at most [`MAX_WINDOWS`].
    pub fn windows_back(&self, now: i64, earliest: Option<i64>) -> Vec<Window> {
        let Some(current) = self.window_at(utc_date(now)) else { return Vec::new() };
        let first = earliest.map(utc_date).filter(|d| *d < current.start).and_then(|d| self.window_at(d)).map_or(current.index, |w| w.index);
        let count = (current.index - first + 1).clamp(1, MAX_WINDOWS as i64);
        (0..count).filter_map(|i| self.window(current.index - i)).collect()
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

    /// The smart playlist for window `w`: the series' rules and the window on its field.
    pub fn playlist(&self, w: &Window, now: i64) -> SmartPlaylist {
        let mut rules = vec![Rule {
            field: self.field,
            op: RuleOp::Between,
            value: w.start.format("%Y-%m-%d").to_string(),
            value2: w.end.format("%Y-%m-%d").to_string(),
        }];
        rules.extend(self.rules.iter().cloned());
        SmartPlaylist {
            id: self.member_id(w),
            name: self.window_name(w),
            // The window always applies: the series' other rules go with it.
            match_all: true,
            rules,
            sort_by: self.sort_by,
            sort_desc: self.sort_desc,
            limit: self.limit,
            ytm_mirror_playlist_id: None,
            created_at: now,
            updated_at: now,
        }
    }

    /// Every playlist the series should have now: from the current window back to the
    /// one holding the earliest date of its field among `tracks`.
    pub fn expand(&self, tracks: &[TrackRecord], now: i64) -> Vec<SmartPlaylist> {
        let earliest = tracks.iter().filter_map(|t| self.field.timestamp(t)).min();
        self.windows_back(now, earliest).iter().map(|w| self.playlist(w, now)).collect()
    }

    /// Whether the rules a series member was made with still match the series.
    pub fn same_rules(&self, member: &SmartPlaylist, now: i64) -> bool {
        let Some(w) = member_start(&member.id).and_then(|d| self.window_at(d)) else { return false };
        let want = self.playlist(&w, now);
        want.name == member.name && want.rules == member.rules && want.sort_by == member.sort_by && want.sort_desc == member.sort_desc && want.limit == member.limit
    }
}

/// The series a smart playlist belongs to, from its id.
pub fn series_of(playlist_id: &str) -> Option<&str> {
    playlist_id.split_once('@').map(|(s, _)| s)
}

fn member_start(playlist_id: &str) -> Option<NaiveDate> {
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
pub fn update(series: &SmartSeries, existing: &[SmartPlaylist], tracks: &[TrackRecord], now: i64, prune: bool) -> SeriesUpdate {
    let want = series.expand(tracks, now);
    let wanted: Vec<String> = want.iter().map(|p| p.id.clone()).collect();
    let mine: Vec<&SmartPlaylist> = existing.iter().filter(|p| series_of(&p.id) == Some(series.id.as_str())).collect();
    let mut out = SeriesUpdate::default();
    for p in want {
        match mine.iter().find(|m| m.id == p.id) {
            None => out.add.push(p),
            Some(m) if !series.same_rules(m, now) => {
                out.replace.push(SmartPlaylist { ytm_mirror_playlist_id: m.ytm_mirror_playlist_id.clone(), created_at: m.created_at, ..p })
            }
            Some(_) => {}
        }
    }
    if prune {
        out.remove = mine.iter().filter(|m| !wanted.contains(&m.id)).map(|m| m.id.clone()).collect();
    }
    out
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

fn utc_date(ts: i64) -> NaiveDate {
    Utc.timestamp_opt(ts, 0).single().map_or(NaiveDate::MIN, |d| d.date_naive())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smart_playlist::{evaluate, parse_date_start};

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
            created_at: 0,
            updated_at: 0,
        }
    }

    fn ts(date: &str) -> i64 {
        parse_date_start(date).unwrap()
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
        let names: Vec<String> = s.expand(&tracks, ts("2026-02-10")).into_iter().map(|p| p.name).collect();
        assert_eq!(names, ["Winter 2026 · Liked", "Autumn 2025 · Liked", "Summer 2025 · Liked", "Spring 2025 · Liked"]);
        // Each one's songs are the ones liked in its window.
        let all = s.expand(&tracks, ts("2026-02-10"));
        let winter: Vec<String> = evaluate(&all[0], &tracks, ts("2026-02-10")).into_iter().map(|t| t.video_id).collect();
        assert_eq!(winter, ["b", "c"]);
        assert!(evaluate(&all[1], &tracks, ts("2026-02-10")).is_empty());
        // Nothing liked yet: just the current window.
        assert_eq!(s.expand(&[], ts("2026-02-10")).len(), 1);
    }

    #[test]
    fn the_next_window_is_added_when_it_starts_and_old_ones_stay() {
        let s = seasons();
        let tracks = vec![track("a", "2025-12-10")];
        let first = update(&s, &[], &tracks, ts("2026-02-27"), false);
        assert_eq!(first.add.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Winter 2026 · Liked"]);
        let existing = first.add;
        assert_eq!(update(&s, &existing, &tracks, ts("2026-02-28"), false), SeriesUpdate::default());
        let spring = update(&s, &existing, &tracks, ts("2026-03-01"), false);
        assert_eq!(spring.add.len(), 1);
        assert_eq!(spring.add[0].name, "Spring 2026 · Liked");
        assert_eq!(spring.add[0].id, "series-x@2026-03-01");
        assert_eq!(spring.add[0].rules[0], Rule { field: RuleField::LikedDate, op: RuleOp::Between, value: "2026-03-01".into(), value2: "2026-05-31".into() });
        assert!(spring.replace.is_empty() && spring.remove.is_empty());
    }

    #[test]
    fn an_edited_series_replaces_its_playlists_and_keeps_their_mirrors() {
        let s = seasons();
        let tracks = vec![track("a", "2025-12-10")];
        let mut existing = update(&s, &[], &tracks, ts("2026-01-10"), false).add;
        existing[0].ytm_mirror_playlist_id = Some("PLmirror".into());
        let renamed = SmartSeries { name_template: "{label} {year}".into(), ..s.clone() };
        let up = update(&renamed, &existing, &tracks, ts("2026-01-10"), true);
        assert_eq!(up.replace.len(), 1);
        assert_eq!(up.replace[0].name, "Winter 2026");
        assert_eq!(up.replace[0].ytm_mirror_playlist_id.as_deref(), Some("PLmirror"));
        // Made weekly, the winter's window is no longer one of its own: it goes.
        let weekly = SmartSeries { length: 1, unit: WindowUnit::Weeks, labels: Vec::new(), name_template: "{start}".into(), anchor: "2026-01-05".into(), ..s };
        let up = update(&weekly, &existing, &tracks, ts("2026-01-10"), true);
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
        let names: Vec<String> = s.expand(&[t], ts("2025-05-01")).into_iter().map(|p| p.name).collect();
        assert_eq!(names, ["Played in 2025", "Played in 2024", "Played in 2023"]);
        assert_eq!(series_of("series-x@2023-01-01"), Some("series-x"));
        assert_eq!(series_of("sp-123"), None);
    }

    #[test]
    fn daily_windows_stop_at_the_cap() {
        let s = series(1, WindowUnit::Days, "2026-01-01", &[], "{start}");
        let tracks = vec![track("a", "2020-01-01")];
        assert_eq!(s.expand(&tracks, ts("2026-01-01")).len(), MAX_WINDOWS);
    }
}
