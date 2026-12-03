//! Apple Music-style Smart Playlists rule engine.
//!
//! Pure, UI-free logic so both desktop ytm-rs and the iOS core evaluate the exact
//! same smart playlist definitions against the local SQLite library index.

use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use serde::{Deserialize, Serialize};

use crate::library_db::TrackRecord;

/// A saved Smart Playlist definition.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SmartPlaylist {
    pub id: String,
    pub name: String,
    /// true = match ALL rules (AND); false = match ANY rule (OR).
    pub match_all: bool,
    pub rules: Vec<Rule>,
    pub sort_by: SortBy,
    pub sort_desc: bool,
    /// Optional cap on how many matching tracks are returned.
    pub limit: Option<usize>,
    /// Optional YouTube Music playlist ID this Smart Playlist mirrors to.
    #[serde(default)]
    pub ytm_mirror_playlist_id: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RuleField {
    LikedDate,
    PlayCount,
    SkipCount,
    LastPlayed,
    Title,
    Artist,
    Album,
    DurationSecs,
    ReleaseYear,
    Bpm,
    MusicalKey,
    IsUpload,
}

impl RuleField {
    pub const ALL: &'static [RuleField] = &[
        RuleField::LikedDate,
        RuleField::PlayCount,
        RuleField::SkipCount,
        RuleField::LastPlayed,
        RuleField::Artist,
        RuleField::Album,
        RuleField::Title,
        RuleField::Bpm,
        RuleField::MusicalKey,
        RuleField::ReleaseYear,
        RuleField::DurationSecs,
        RuleField::IsUpload,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::LikedDate => "Date Liked",
            Self::PlayCount => "Play Count",
            Self::SkipCount => "Skip Count",
            Self::LastPlayed => "Last Played",
            Self::Title => "Title",
            Self::Artist => "Artist",
            Self::Album => "Album",
            Self::DurationSecs => "Duration (sec)",
            Self::ReleaseYear => "Release Year",
            Self::Bpm => "BPM",
            Self::MusicalKey => "Musical Key",
            Self::IsUpload => "Uploaded Track",
        }
    }

    pub fn allowed_ops(self) -> &'static [RuleOp] {
        match self {
            Self::LikedDate => &[
                RuleOp::InLastDays,
                RuleOp::NotInLastDays,
                RuleOp::Between,
                RuleOp::After,
                RuleOp::Before,
                RuleOp::IsSet,
                RuleOp::IsNotSet,
            ],
            Self::LastPlayed => &[
                RuleOp::InLastDays,
                RuleOp::NotInLastDays,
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
        }
    }

    pub fn default_rule(self) -> Rule {
        let op = self.allowed_ops()[0];
        let (value, value2) = match self {
            Self::LikedDate => ("30".to_owned(), String::new()),
            Self::LastPlayed => ("30".to_owned(), String::new()),
            Self::PlayCount => ("3".to_owned(), String::new()),
            Self::SkipCount => ("0".to_owned(), String::new()),
            Self::DurationSecs => ("180".to_owned(), String::new()),
            Self::ReleaseYear => ("2020".to_owned(), String::new()),
            Self::Bpm => ("120".to_owned(), "135".to_owned()),
            Self::MusicalKey => ("8A".to_owned(), String::new()),
            Self::IsUpload => (String::new(), String::new()),
            Self::Title | Self::Artist | Self::Album => (String::new(), String::new()),
        };
        Rule { field: self, op, value, value2 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RuleOp {
    InLastDays,
    NotInLastDays,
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
}

impl RuleOp {
    pub fn label(self) -> &'static str {
        match self {
            Self::InLastDays => "in the last (days)",
            Self::NotInLastDays => "not in the last (days)",
            Self::Between => "between",
            Self::After => "after",
            Self::Before => "before",
            Self::IsSet => "is liked",
            Self::IsNotSet => "is empty / never",
            Self::GreaterOrEqual => "is at least",
            Self::LessOrEqual => "is at most",
            Self::Equals => "equals",
            Self::Contains => "contains",
            Self::NotContains => "does not contain",
            Self::HarmonicCompatible => "compatible with key",
            Self::IsTrue => "is yes",
            Self::IsFalse => "is no",
        }
    }

    pub fn needs_value(self) -> bool {
        !matches!(self, Self::IsSet | Self::IsNotSet | Self::IsTrue | Self::IsFalse)
    }

    pub fn needs_value2(self) -> bool {
        matches!(self, Self::Between)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortBy {
    LikedDate,
    PlayCount,
    LastPlayed,
    Title,
    Artist,
    Bpm,
    DurationSecs,
    ReleaseYear,
}

impl SortBy {
    pub const ALL: &'static [SortBy] = &[
        SortBy::LikedDate,
        SortBy::PlayCount,
        SortBy::LastPlayed,
        SortBy::Title,
        SortBy::Artist,
        SortBy::Bpm,
        SortBy::DurationSecs,
        SortBy::ReleaseYear,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::LikedDate => "Date Liked",
            Self::PlayCount => "Play Count",
            Self::LastPlayed => "Last Played",
            Self::Title => "Title",
            Self::Artist => "Artist",
            Self::Bpm => "BPM",
            Self::DurationSecs => "Duration",
            Self::ReleaseYear => "Release Year",
        }
    }
}

/// Starter Apple Music-style Smart Playlists seeded on first run.
pub fn starter_presets(now: i64) -> Vec<SmartPlaylist> {
    vec![
        SmartPlaylist {
            id: "smart-recently-liked".to_owned(),
            name: "Recently Liked (30 Days)".to_owned(),
            match_all: true,
            rules: vec![Rule {
                field: RuleField::LikedDate,
                op: RuleOp::InLastDays,
                value: "30".to_owned(),
                value2: String::new(),
            }],
            sort_by: SortBy::LikedDate,
            sort_desc: true,
            limit: None,
            ytm_mirror_playlist_id: None,
            created_at: now,
            updated_at: now,
        },
        SmartPlaylist {
            id: "smart-most-played".to_owned(),
            name: "Most Played".to_owned(),
            match_all: true,
            rules: vec![Rule {
                field: RuleField::PlayCount,
                op: RuleOp::GreaterOrEqual,
                value: "3".to_owned(),
                value2: String::new(),
            }],
            sort_by: SortBy::PlayCount,
            sort_desc: true,
            limit: Some(100),
            ytm_mirror_playlist_id: None,
            created_at: now,
            updated_at: now,
        },
        SmartPlaylist {
            id: "smart-forgotten-favorites".to_owned(),
            name: "Forgotten Favorites".to_owned(),
            match_all: true,
            rules: vec![
                Rule {
                    field: RuleField::LikedDate,
                    op: RuleOp::NotInLastDays,
                    value: "90".to_owned(),
                    value2: String::new(),
                },
                Rule {
                    field: RuleField::LastPlayed,
                    op: RuleOp::NotInLastDays,
                    value: "60".to_owned(),
                    value2: String::new(),
                },
            ],
            sort_by: SortBy::LikedDate,
            sort_desc: false,
            limit: Some(75),
            ytm_mirror_playlist_id: None,
            created_at: now,
            updated_at: now,
        },
        SmartPlaylist {
            id: "smart-uploads".to_owned(),
            name: "My Uploads".to_owned(),
            match_all: true,
            rules: vec![Rule {
                field: RuleField::IsUpload,
                op: RuleOp::IsTrue,
                value: String::new(),
                value2: String::new(),
            }],
            sort_by: SortBy::LikedDate,
            sort_desc: true,
            limit: None,
            ytm_mirror_playlist_id: None,
            created_at: now,
            updated_at: now,
        },
    ]
}

/// Evaluate a Smart Playlist against the full local library index.
pub fn evaluate(playlist: &SmartPlaylist, tracks: &[TrackRecord], now_unix: i64) -> Vec<TrackRecord> {
    let mut matched: Vec<TrackRecord> = tracks
        .iter()
        .filter(|t| matches_playlist(playlist, t, now_unix))
        .cloned()
        .collect();

    matched.sort_by(|a, b| {
        let ord = match playlist.sort_by {
            SortBy::LikedDate => a.liked_at.cmp(&b.liked_at),
            SortBy::PlayCount => a.play_count.cmp(&b.play_count),
            SortBy::LastPlayed => a.last_played_at.cmp(&b.last_played_at),
            SortBy::Title => a.title.to_lowercase().cmp(&b.title.to_lowercase()),
            SortBy::Artist => a.artist.to_lowercase().cmp(&b.artist.to_lowercase()),
            SortBy::Bpm => a
                .bpm
                .unwrap_or(0.0)
                .partial_cmp(&b.bpm.unwrap_or(0.0))
                .unwrap_or(std::cmp::Ordering::Equal),
            SortBy::DurationSecs => a.duration_secs.cmp(&b.duration_secs),
            SortBy::ReleaseYear => a.release_year.cmp(&b.release_year),
        };
        if playlist.sort_desc { ord.reverse() } else { ord }
    });

    if let Some(lim) = playlist.limit {
        matched.truncate(lim);
    }
    matched
}

fn matches_playlist(playlist: &SmartPlaylist, track: &TrackRecord, now_unix: i64) -> bool {
    if playlist.rules.is_empty() {
        return true;
    }
    if playlist.match_all {
        playlist.rules.iter().all(|r| matches_rule(r, track, now_unix))
    } else {
        playlist.rules.iter().any(|r| matches_rule(r, track, now_unix))
    }
}

fn matches_rule(rule: &Rule, track: &TrackRecord, now_unix: i64) -> bool {
    match rule.field {
        RuleField::LikedDate => matches_timestamp(track.liked_at, rule, now_unix, false),
        RuleField::LastPlayed => matches_timestamp(track.last_played_at, rule, now_unix, true),
        RuleField::PlayCount => matches_number(Some(track.play_count as f64), rule),
        RuleField::SkipCount => matches_number(Some(track.skip_count as f64), rule),
        RuleField::DurationSecs => matches_number(track.duration_secs.map(|d| d as f64), rule),
        RuleField::ReleaseYear => matches_number(track.release_year.map(|y| y as f64), rule),
        RuleField::Bpm => matches_number(track.bpm.map(|b| b as f64), rule),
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

fn matches_timestamp(ts: Option<i64>, rule: &Rule, now_unix: i64, treat_missing_as_not_recent: bool) -> bool {
    match rule.op {
        RuleOp::IsSet => ts.is_some(),
        RuleOp::IsNotSet => ts.is_none(),
        RuleOp::InLastDays => {
            let Some(days) = rule.value.trim().parse::<i64>().ok() else { return false };
            let cutoff = now_unix - days * 86_400;
            ts.is_some_and(|t| t >= cutoff && t <= now_unix + 86_400)
        }
        RuleOp::NotInLastDays => {
            let Some(days) = rule.value.trim().parse::<i64>().ok() else { return false };
            let cutoff = now_unix - days * 86_400;
            match ts {
                Some(t) => t < cutoff,
                None => treat_missing_as_not_recent,
            }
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

fn matches_number(val: Option<f64>, rule: &Rule) -> bool {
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

fn matches_text(haystack: &str, rule: &Rule) -> bool {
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
        }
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
        let sp = SmartPlaylist {
            id: "test".into(),
            name: "Summer 8A".into(),
            match_all: true,
            rules: vec![
                Rule { field: RuleField::LikedDate, op: RuleOp::Between, value: "2025-06-01".into(), value2: "2025-08-31".into() },
                Rule { field: RuleField::MusicalKey, op: RuleOp::HarmonicCompatible, value: "8A".into(), value2: String::new() },
            ],
            sort_by: SortBy::LikedDate,
            sort_desc: true,
            limit: None,
            ytm_mirror_playlist_id: None,
            created_at: now,
            updated_at: now,
        };
        let out = evaluate(&sp, &tracks, now);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].video_id, "a");
        assert!(camelot_compatible("8A", "9A"));
        assert!(camelot_compatible("8A", "8B"));
        assert!(!camelot_compatible("8A", "2B"));
    }
}