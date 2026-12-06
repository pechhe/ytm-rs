//! Describing a smart playlist in plain words: what the on-device language model is told,
//! the library questions it can ask while it works (its tools), and the recipe it answers
//! with, turned into a smart playlist or a series here.
//!
//! The model only chooses: fields, operators, values and, for a series, the window. Every
//! date calculation is done by the rule engine and [`crate::series`], since the model
//! is unreliable at date arithmetic: it says "6" and "months", or "this month", and the
//! engine works out when that is.
//!
//! Its structured output can't nest, so groups come as a flat list, each naming the group
//! it's in (0 the top, else an earlier group's number), and each rule naming its group;
//! [`Recipe::tree`] builds the nested rules from them.

use std::collections::HashMap;

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::library_db::TrackRecord;
use crate::series::{SmartSeries, WindowUnit, YearRule};
use crate::smart_playlist::{ANY_PLAYLIST, Evaluator, Group, Library, LikeLevel, Node, Output, Refresh, Rule, RuleField, RuleOp, SmartPlaylist, SortBy, SoundLevel, Source, Span};
#[cfg(test)]
use crate::smart_playlist::evaluate;

/// What the model answers with (its generated structure, as JSON).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Recipe {
    pub name: String,
    /// The top group: all of its rules and groups, or any.
    pub match_all: bool,
    pub rules: Vec<RecipeRule>,
    /// Groups of rules, numbered from 1 in order.
    pub groups: Vec<RecipeGroup>,
    pub sort_by: String,
    pub sort_descending: bool,
    /// 0: no limit.
    pub limit: i64,
    /// Total length cap in minutes; 0: none.
    pub max_minutes: i64,
    /// At most this many songs per artist; 0: no cap.
    pub per_artist: i64,
    pub dj_order: bool,
    /// Made once a day and kept until the next.
    pub refresh_daily: bool,
    pub series: Option<RecipeSeries>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RecipeRule {
    pub field: String,
    pub op: String,
    pub value: String,
    pub value2: String,
    /// The unit of a stretch of time (days, weeks, months, years): of `value` for
    /// InLastDays and NotInLastDays, of `value2` for RecentPlays; InThis's period.
    pub unit: String,
    pub negate: bool,
    /// The group it's in: 0 the top, else a group's number.
    pub group: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RecipeGroup {
    pub match_all: bool,
    pub negate: bool,
    /// The group it's in: 0 the top, else an earlier group's number.
    pub parent: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RecipeSeries {
    pub group_name: String,
    pub field: String,
    pub length: i64,
    pub unit: String,
    /// The month (its name, or 1-12) the first label's window starts in: windows of
    /// months or years start on its 1st. The model names a month far more reliably than
    /// it works out a date.
    pub start_month: String,
    /// A date a window starts on, when no month is given (or windows of days and weeks).
    pub anchor: String,
    pub labels: Vec<String>,
    pub name_template: String,
    pub year_rule: String,
}

/// A recipe made into what the app keeps: a smart playlist, or a series of them.
#[derive(Clone, Debug, PartialEq)]
pub enum Built {
    Playlist(SmartPlaylist),
    Series(SmartSeries),
}

fn parse_enum<T: serde::de::DeserializeOwned>(s: &str) -> Option<T> {
    serde_json::from_value(serde_json::Value::String(s.trim().to_owned())).ok()
}

/// A sound level as the model might put it.
fn sound_level(word: &str) -> Option<SoundLevel> {
    let w = word.trim().to_lowercase().replace([' ', '_'], "-");
    let w = w.trim_end_matches("-energy").trim_start_matches("bass-");
    SoundLevel::from_key(w).or(match w {
        "light" | "calm" | "chill" | "soft" | "quiet" => Some(SoundLevel::Low),
        "mid" | "moderate" => Some(SoundLevel::Medium),
        "heavy" | "strong" | "intense" | "driving" => Some(SoundLevel::High),
        _ => None,
    })
}

/// Words for "any of my playlists" as the model might put them.
fn means_any_playlist(value: &str) -> bool {
    let v = value.trim().to_lowercase();
    v.is_empty() || v == ANY_PLAYLIST || v.starts_with("any") || v == "my playlists" || v == "all"
}

impl RecipeRule {
    /// The rule, if it names a field and an operator that field takes. Values are kept
    /// as written, except: a like level's and a sound level's are cleaned to the keys the
    /// engine reads ("bass-heavy" is high); a
    /// count with a unit becomes a stretch of time ("6 months"); a period and a source
    /// become their keys; and "any" playlist the engine's.
    pub fn to_rule(&self) -> Option<Rule> {
        let field: RuleField = parse_enum(&self.field)?;
        let op: RuleOp = parse_enum(&self.op)?;
        if !field.allowed_ops().contains(&op) {
            return None;
        }
        let unit = WindowUnit::from_key(&self.unit);
        let span = |v: &str| match (v.trim().parse::<u32>(), unit) {
            (Ok(count), Some(unit)) => Span { count, unit }.value(),
            _ => v.trim().to_owned(),
        };
        let (value, value2) = match (field, op) {
            (RuleField::LikeLevel, _) => {
                let words: Vec<String> = self.value.split(',').map(|p| p.trim().to_lowercase().replace([' ', '-'], "_")).collect();
                let levels = LikeLevel::set(&words.join(","));
                if levels.is_empty() {
                    return None;
                }
                (LikeLevel::value(&levels), String::new())
            }
            (RuleField::Energy | RuleField::Bass, _) => {
                let levels: Vec<SoundLevel> = self.value.split(',').filter_map(sound_level).collect();
                if levels.is_empty() {
                    return None;
                }
                (SoundLevel::value(&levels), String::new())
            }
            (_, RuleOp::InLastDays | RuleOp::NotInLastDays) => (span(&self.value), String::new()),
            (_, RuleOp::InThis) => (WindowUnit::from_key(&self.value).or(unit)?.key().to_owned(), String::new()),
            (RuleField::RecentPlays, _) => (self.value.trim().to_owned(), if self.value2.trim().is_empty() { "30 days".to_owned() } else { span(&self.value2) }),
            (RuleField::Playlist, _) if means_any_playlist(&self.value) => (ANY_PLAYLIST.to_owned(), String::new()),
            (RuleField::Source, _) => (Source::from_key(&self.value)?.key().to_owned(), self.value2.trim().to_owned()),
            _ => (self.value.trim().to_owned(), self.value2.trim().to_owned()),
        };
        Some(Rule { field, op, value, value2, negate: self.negate })
    }
}

impl Recipe {
    /// The recipe without rules the model made up or got wrong: values that don't read
    /// for their operator, a series' own date field (its window stands for it), and
    /// text to look for that's neither in the description nor anywhere in the library.
    pub fn grounded(&self, prompt: &str, lib: &Library) -> Recipe {
        let tracks = &lib.tracks;
        let prompt = prompt.to_lowercase();
        let series = self.series.clone().filter(|_| requests_series(&prompt));
        let series_field = series.as_ref().and_then(|s| parse_enum::<RuleField>(&s.field)).filter(|f| f.is_date()).unwrap_or(RuleField::LikedDate);
        let rules = self
            .rules
            .iter()
            .filter_map(|r| resolve_playlist(r, lib))
            .filter(|r| {
                let Some(rule) = r.to_rule() else { return false };
                if series.is_some() && rule.field == series_field {
                    return false;
                }
                if !value_reads(&rule) {
                    return false;
                }
                match rule.field {
                    RuleField::Artist | RuleField::Album | RuleField::Title => {
                        let term = rule.value.to_lowercase();
                        let text = |t: &TrackRecord| match rule.field {
                            RuleField::Artist => t.artist.to_lowercase(),
                            RuleField::Album => t.album.as_deref().unwrap_or("").to_lowercase(),
                            _ => t.title.to_lowercase(),
                        };
                        !term.is_empty() && (prompt.contains(&term) || tracks.iter().any(|t| text(t).contains(&term)))
                    }
                    _ => true,
                }
            })
            .collect();
        // Validate the original references even if grounding drops a rule.
        Recipe { rules: if self.validate_groups().is_ok() { rules } else { self.rules.clone() }, series, ..self.clone() }
    }

    fn validate_groups(&self) -> Result<(), String> {
        for (i, group) in self.groups.iter().enumerate() {
            if !(0..=i as i64).contains(&group.parent) {
                return Err(format!("group {} has invalid parent {}", i + 1, group.parent));
            }
        }
        for rule in &self.rules {
            if !(0..=self.groups.len() as i64).contains(&rule.group) {
                return Err(format!("rule has invalid group {}", rule.group));
            }
        }
        Ok(())
    }

    /// The rules, nested in their groups. Empty groups are omitted.
    fn tree(&self) -> Result<Vec<Node>, String> {
        self.validate_groups()?;
        fn build(recipe: &Recipe, rules: &[(i64, Rule)], group: i64) -> Vec<Node> {
            let mut out: Vec<Node> = rules.iter().filter(|(g, _)| *g == group).map(|(_, r)| Node::Rule(r.clone())).collect();
            for (i, g) in recipe.groups.iter().enumerate() {
                let number = i as i64 + 1;
                if g.parent == group {
                    let inner = build(recipe, rules, number);
                    if !inner.is_empty() {
                        out.push(Node::Group(Group { match_all: g.match_all, negate: g.negate, rules: inner }));
                    }
                }
            }
            out
        }
        let rules: Vec<(i64, Rule)> = self.rules.iter().filter_map(|r| Some((r.group, r.to_rule()?))).collect();
        Ok(build(self, &rules, 0))
    }

    fn output(&self) -> Output {
        Output {
            max_minutes: (self.max_minutes > 0).then(|| self.max_minutes.min(100_000) as u32),
            per_artist: (self.per_artist > 0).then_some(self.per_artist as usize),
            dj_order: self.dj_order,
            refresh: if self.refresh_daily { Refresh::Daily } else { Refresh::Live },
        }
    }

    /// What's wrong with the recipe, if it can't be used as it stands: a series whose
    /// windows (a year's worth, at least a label cycle) don't all have names of their own,
    /// say its labels left out of its names, or none named as the description names one
    /// ("winter 2026"). Worth asking the model again.
    pub fn problem(&self, prompt: &str, now: i64) -> Option<String> {
        let s = match self.build("check", now) {
            Err(e) => return Some(e),
            Ok(Built::Playlist(_)) => return None,
            Ok(Built::Series(s)) => s,
        };
        let per_year = match s.unit {
            WindowUnit::Days => 365,
            WindowUnit::Weeks => 52,
            WindowUnit::Months => 12,
            WindowUnit::Years => 1,
        } / s.length.max(1) as usize;
        let n = per_year.max(s.labels.len()).clamp(2, 60) as i64;
        let names: Vec<String> = (-n + 1..=0).filter_map(|i| s.window(i)).map(|w| s.window_name(&w)).collect();
        let distinct: std::collections::HashSet<&String> = names.iter().collect();
        if distinct.len() < names.len() {
            return Some(format!("windows share names: {names:?}"));
        }
        let all: Vec<String> = (-600..=24).filter_map(|i| s.window(i)).map(|w| s.window_name(&w).to_lowercase()).collect();
        named_windows(prompt).into_iter().find(|n| !all.iter().any(|name| name.contains(n.as_str()))).map(|n| format!("no window is named {n:?}"))
    }

    /// Make the recipe into a smart playlist or a series, `id` being the new one's.
    pub fn build(&self, id: &str, now: i64) -> Result<Built, String> {
        let rules = self.tree()?;
        let sort_by: SortBy = parse_enum(&self.sort_by).unwrap_or(SortBy::LikedDate);
        let limit = (self.limit > 0).then_some(self.limit as usize);
        let name = self.name.trim();
        let Some(s) = &self.series else {
            if rules.is_empty() && !self.rules.is_empty() {
                return Err("none of the rules could be used".into());
            }
            return Ok(Built::Playlist(SmartPlaylist {
                id: id.to_owned(),
                name: if name.is_empty() { "Smart playlist".to_owned() } else { name.to_owned() },
                match_all: self.match_all || rules.len() <= 1,
                rules,
                sort_by,
                sort_desc: self.sort_descending,
                limit,
                output: self.output(),
                ytm_mirror_playlist_id: None,
                created_at: now,
                updated_at: now,
            }));
        };
        let field = parse_enum::<RuleField>(&s.field).filter(|f| f.is_date()).unwrap_or(RuleField::LikedDate);
        let unit = WindowUnit::from_key(&s.unit).ok_or_else(|| format!("unknown window unit {:?}", s.unit))?;
        let anchor = anchor(s, unit, now).ok_or_else(|| format!("the anchor {:?} isn't a date", s.anchor))?;
        let template = if s.name_template.trim().is_empty() {
            if s.labels.is_empty() { "{start}".to_owned() } else { "{label} {year}".to_owned() }
        } else {
            s.name_template.trim().to_owned()
        };
        let group = s.group_name.trim();
        Ok(Built::Series(SmartSeries {
            id: id.to_owned(),
            name: if group.is_empty() { name.to_owned() } else { group.to_owned() },
            field,
            length: s.length.clamp(1, 1000) as u32,
            unit,
            anchor: anchor.format("%Y-%m-%d").to_string(),
            labels: s.labels.iter().map(|l| l.trim().to_owned()).filter(|l| !l.is_empty()).collect(),
            name_template: template,
            year_rule: YearRule::from_key(&s.year_rule).unwrap_or_default(),
            match_all: self.match_all,
            // The window replaces any range the model put on the same field.
            rules: rules.into_iter().filter(|n| !matches!(n, Node::Rule(r) if r.field == field && matches!(r.op, RuleOp::Between | RuleOp::After | RuleOp::Before | RuleOp::InThis))).collect(),
            sort_by,
            sort_desc: self.sort_descending,
            limit,
            output: self.output(),
            created_at: now,
            updated_at: now,
        }))
    }
}

/// A distinct playlist per period, not just a date filter on one playlist.
fn requests_series(prompt: &str) -> bool {
    let words: Vec<_> = prompt.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    // A qualified “one playlist per month” is a series; “one playlist of songs
    // I liked each month” is not. An explicit rejection overrides either signal.
    if words.contains(&"single")
        || words.windows(2).any(|p| matches!(p[0], "not" | "no" | "without") && (matches!(p[1], "separate" | "multiple") || cadence(p[1])))
        || words.windows(3).any(|p| matches!(p, ["not" | "never" | "t", "make" | "create" | "want", "separate" | "multiple"]))
    {
        return false;
    }
    prompt.split(['.', ';', '!', '?', '\n']).any(|sentence| {
        let mut affirmative = Vec::new();
        for clause in sentence.split(',') {
            let words: Vec<_> = clause.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
            for (i, words) in words.split(|w| *w == "but").enumerate() {
                if i > 0 { affirmative.clear(); }
                // An alternative introduced by “instead of” is also being rejected.
                let end = words.iter().position(|w| matches!(*w, "not" | "never" | "no" | "without" | "avoid" | "t"))
                    .into_iter().chain(words.windows(2).position(|w| w == ["instead", "of"]))
                    .min().unwrap_or(words.len());
                if requests_cadence(&words[..end]) { return true; }
                // A named second playlist can continue the same request after a comma.
                affirmative.extend_from_slice(&words[..end]);
                if requests_named_windows(&affirmative) { return true; }
                if end != words.len() { affirmative.clear(); }
            }
        }
        false
    })
}

fn cadence(word: &str) -> bool {
    matches!(word, "daily" | "weekly" | "monthly" | "quarterly" | "seasonal" | "yearly" | "annual")
}

fn requests_cadence(words: &[&str]) -> bool {
    let playlist = |w| matches!(w, "playlist" | "playlists");
    let period = |w: &str| WindowUnit::from_key(w).is_some() || matches!(w.trim_end_matches('s'), "season" | "quarter" | "decade" | "period" | "spring" | "summer" | "fall" | "autumn" | "winter");
    let per_period = |tail: &[&str]| {
        let tail = if tail.first() == Some(&"for") { &tail[1..] } else { tail };
        matches!(tail.first(), Some(&("each" | "every" | "per")))
            && tail[1..].iter().copied().find(|w| *w != "calendar" && w.parse::<u32>().is_err()).is_some_and(period)
    };
    if words.iter().enumerate().any(|(i, w)| {
        let tail = &words[i + 1..];
        let prefix = &words[i.saturating_sub(3)..i];
        let definite = prefix.last().is_some_and(|w| matches!(*w, "my" | "this" | "the" | "existing"));
        let explicit_cadence = matches!(tail.first(), Some(&("for" | "per")))
            || prefix.iter().any(|w| matches!(*w, "one" | "new" | "separate" | "make" | "create" | "generate"));
        playlist(*w) && !definite && explicit_cadence && per_period(tail)
    }) {
        return true;
    }
    if words.windows(2).any(|p| (p[0] == "separate" && playlist(p[1])) || (cadence(p[0]) && p[1] == "playlists"))
        || words.windows(3).any(|p| p[0] == "separate" && cadence(p[1]) && playlist(p[2]))
    {
        return !words.windows(2).any(|p| matches!(p, ["one" | "only", "playlist"]));
    }
    false
}

/// Two named dates can filter one playlist unless the request asks for more than one.
fn requests_named_windows(words: &[&str]) -> bool {
    let Some(first) = words.iter().position(|w| matches!(*w, "playlist" | "playlists")) else { return false };
    let rest = &words[first + 1..];
    if rest.windows(2).any(|pair| matches!(pair, ["new" | "another", "playlist"]))
        || rest.windows(3).any(|phrase| matches!(phrase, ["new", "one", "for" | "when"]))
    {
        return named_windows(&words.join(" ")).len() > 1;
    }
    words.windows(2).enumerate().any(|(i, pair)| {
        pair == ["playlists", "for"] && named_windows(&words[i + 2..].join(" ")).len() > 1
    })
}

/// The windows a description names, a word and a year ("winter 2026"), lowercase; not
/// "from 2025" and the like, which only say when.
fn named_windows(prompt: &str) -> Vec<String> {
    const NOT_NAMES: [&str; 16] = ["from", "since", "in", "of", "until", "till", "to", "before", "after", "during", "year", "and", "or", "the", "for", "back"];
    let words: Vec<String> = prompt.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect();
    words
        .windows(2)
        .filter(|p| p[0].len() >= 3 && p[0].chars().all(char::is_alphabetic) && !NOT_NAMES.contains(&p[0].as_str()))
        .filter(|p| p[1].len() == 4 && p[1].parse::<u32>().is_ok_and(|y| (1900..=2200).contains(&y)))
        .map(|p| format!("{} {}", p[0], p[1]))
        .collect()
}

/// Where a series' windows start: the 1st of its start month (the last one by `now`) for
/// windows of months or years; else its anchor date; else today (this week's Monday).
fn anchor(s: &RecipeSeries, unit: WindowUnit, now: i64) -> Option<NaiveDate> {
    use chrono::Datelike;
    let today = crate::series::local_date(now)?;
    let month = month_number(&s.start_month);
    match (unit, month) {
        (WindowUnit::Months | WindowUnit::Years, Some(m)) => {
            let this_year = NaiveDate::from_ymd_opt(today.year(), m, 1)?;
            if this_year <= today { Some(this_year) } else { NaiveDate::from_ymd_opt(today.year() - 1, m, 1) }
        }
        _ if !s.anchor.trim().is_empty() => NaiveDate::parse_from_str(s.anchor.trim(), "%Y-%m-%d").ok(),
        (WindowUnit::Weeks, _) => Some(today - chrono::Duration::days(i64::from(today.weekday().num_days_from_monday()))),
        (WindowUnit::Days, _) => Some(today),
        (WindowUnit::Months, None) => today.with_day(1),
        (WindowUnit::Years, None) => NaiveDate::from_ymd_opt(today.year(), 1, 1),
    }
}

/// A month's number from its English name (or its first three letters) or 1-12.
fn month_number(s: &str) -> Option<u32> {
    const MONTHS: [&str; 12] = ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"];
    let s = s.trim().to_lowercase();
    if let Ok(n) = s.parse::<u32>() {
        return (1..=12).contains(&n).then_some(n);
    }
    (s.len() >= 3).then(|| MONTHS.iter().position(|m| m.starts_with(&s)).map(|i| i as u32 + 1)).flatten()
}

/// A Playlist rule naming a playlist by its name made to name it by its id (a smart
/// playlist's, or a YouTube Music one's the app has seen), its name kept to show; none
/// when no playlist has that name or id.
fn resolve_playlist(r: &RecipeRule, lib: &Library) -> Option<RecipeRule> {
    if parse_enum::<RuleField>(&r.field) != Some(RuleField::Playlist) || means_any_playlist(&r.value) {
        return Some(r.clone());
    }
    let v = r.value.trim();
    let smart = lib.smart.iter().map(|p| (p.id.as_str(), p.name.as_str()));
    let seen = lib.playlists.iter().map(|p| (p.id.as_str(), p.title.as_str()));
    let all: Vec<(&str, &str)> = smart.chain(seen).collect();
    let (id, name) = all.iter().find(|(id, _)| *id == v).or_else(|| all.iter().find(|(_, name)| name.trim().eq_ignore_ascii_case(v)))?;
    Some(RecipeRule { value: (*id).to_owned(), value2: (*name).to_owned(), ..r.clone() })
}

/// Whether a rule's values read as its operator needs them (days, dates, numbers).
fn value_reads(rule: &Rule) -> bool {
    use crate::smart_playlist::{parse_date_end, parse_date_start};
    let number = |v: &str| v.trim().parse::<f64>().is_ok();
    match rule.op {
        RuleOp::InLastDays | RuleOp::NotInLastDays => Span::parse(&rule.value).is_some(),
        RuleOp::InThis => WindowUnit::from_key(&rule.value).is_some(),
        _ if rule.field == RuleField::RecentPlays => number(&rule.value) && Span::parse(&rule.value2).is_some(),
        RuleOp::After if rule.field.is_date() => parse_date_start(&rule.value).is_some(),
        RuleOp::Before if rule.field.is_date() => parse_date_end(&rule.value).is_some(),
        RuleOp::Between if rule.field.is_date() => parse_date_start(&rule.value).is_some() && parse_date_end(&rule.value2).is_some(),
        RuleOp::Between => number(&rule.value) && number(&rule.value2),
        RuleOp::GreaterOrEqual | RuleOp::LessOrEqual => number(&rule.value),
        RuleOp::Equals if !matches!(rule.field, RuleField::Artist | RuleField::Album | RuleField::Title | RuleField::MusicalKey) => number(&rule.value),
        RuleOp::IsIn | RuleOp::IsNotIn => !rule.value.trim().is_empty(),
        _ => true,
    }
}

/// What the model is told before the listener's words: what it may use and how. Kept
/// short: the model's whole context (this, the schemas, tool answers) is 4096 tokens.
pub fn instructions(now: i64) -> String {
    let today = date(now);
    format!(
        "Turn the listener's description into a smart playlist recipe for their music library. Today is {today}.\n\
Rule operators by field: LikedDate, LovedDate, LastPlayed, FirstPlayed take InLastDays or NotInLastDays (value a count, unit days, weeks, months or years), \
InThis (unit: this week, month or year), Between (value, value2: YYYY-MM-DD), After, Before, IsSet, IsNotSet. \
PlayCount, SkipCount, ReleaseYear, Bpm, DurationSecs take GreaterOrEqual, LessOrEqual, Equals, Between. SkipRate (percent of plays skipped) and AlbumRating (stars 1-5) the same. \
RecentPlays is plays in the last value2 units: value the count to compare. Artist, Album, Title take Contains, NotContains, Equals. \
LikeLevel takes IsAnyOf, value a comma list of not_liked, liked, loved (liked songs: \"liked,loved\"). MusicalKey takes Equals or HarmonicCompatible. \
Energy and Bass (from the songs' sound) take IsAnyOf, value a comma list of low, medium, high: \"high energy\" is Energy high, \"bass-heavy\" Bass high. \
Playlist takes IsIn or IsNotIn, value a playlist's name, or \"any\" for any of mine. Source takes IsIn or IsNotIn, value spotify, upload or radio, value2 the Spotify playlist or station, else empty.\n\
Any rule can be negated. Rules sit in group 0 (the top, its matchAll) or a numbered group. Example: \"liked in the last 3 months and either loved or played 5+ times\" is \
top matchAll true; LikedDate InLastDays 3 months group 0; LikeLevel IsAnyOf loved group 1; PlayCount GreaterOrEqual 5 group 1; groups [matchAll false, parent 0]. \
\"not in my Gym playlist\" is Playlist IsNotIn Gym. Only use limit, maxMinutes, perArtist, djOrder (a DJ mix order), refreshDaily (a new list each day) and Shuffle when asked.\n\
A series makes one playlist per repeating date window (per season, month, week, year), from now back to the earliest date, \
and a new one as each window starts. Use it only when the listener asks for one playlist per period, else no series. Its startMonth is the month the first label's window starts in; \
labels cycle over windows from there; nameTemplate uses {{label}} {{year}} {{month}} {{start}} {{end}}. Never compute windows' dates. \
Example: \"one playlist per season for liked songs, winter being December to February\" is series field LikedDate, length 3, unit months, startMonth December, \
labels Winter, Spring, Summer, Autumn, nameTemplate \"{{label}} {{year}} · Liked\", and no rules. {{year}} is the year a window's middle falls in. \"One playlist of songs I liked this month\" has no series and uses a LikedDate InThis month rule.\n\
Use the tools at most twice, only to check an artist or album name or the library's dates; never to work out windows. Keep the name short."
    )
}

/// The library in a line, for the model when it may no longer ask: totals, and the
/// span of each date field.
pub fn library_facts(lib: &Library, now: i64) -> String {
    let mut facts = vec![answer_tool("libraryTotals", "{}", lib, now)];
    for field in ["LikedDate", "LovedDate", "LastPlayed"] {
        facts.push(answer_tool("dateRange", &json!({ "field": field }).to_string(), lib, now));
    }
    facts.join(" ")
}

/// The library questions the model can ask (its tools), answered from `lib`.
pub fn answer_tool(name: &str, args: &str, lib: &Library, now: i64) -> String {
    let tracks = &lib.tracks;
    let args: serde_json::Value = serde_json::from_str(args).unwrap_or(json!({}));
    let out = match name {
        "countSongs" => {
            let rules: Vec<RecipeRule> = serde_json::from_value(args["rules"].clone()).unwrap_or_default();
            let usable: Vec<Node> = rules.iter().filter_map(|r| resolve_playlist(r, lib)?.to_rule()).map(Node::Rule).collect();
            let sp = SmartPlaylist {
                id: String::new(),
                name: String::new(),
                match_all: args["matchAll"].as_bool().unwrap_or(true),
                rules: usable.clone(),
                sort_by: SortBy::LikedDate,
                sort_desc: true,
                limit: None,
                output: Output::default(),
                ytm_mirror_playlist_id: None,
                created_at: now,
                updated_at: now,
            };
            match Evaluator::new(lib, now).playlist(&sp) {
                Ok(hits) => {
                    let examples: Vec<String> = hits.iter().take(3).map(|t| format!("{} - {}", t.title, t.artist)).collect();
                    json!({ "count": hits.len(), "rulesIgnored": rules.len() - usable.len(), "examples": examples })
                }
                Err(error) => json!({ "count": 0, "examples": [], "error": error.to_string() }),
            }
        }
        "topMatches" if args["kind"] == "playlist" => {
            let term = args["term"].as_str().unwrap_or("").trim().to_lowercase();
            let smart = lib.smart.iter().map(|p| (p.name.as_str(), "smart"));
            let seen = lib.playlists.iter().map(|p| (p.title.as_str(), "playlist"));
            let rows: Vec<_> = seen.chain(smart).filter(|(name, _)| name.to_lowercase().contains(&term)).take(8).map(|(name, kind)| json!({ "name": name, "kind": kind })).collect();
            json!({ "matches": rows })
        }
        "topMatches" => {
            let kind = args["kind"].as_str().unwrap_or("artist");
            let term = args["term"].as_str().unwrap_or("").trim().to_lowercase();
            let mut counts: HashMap<String, (usize, usize)> = HashMap::new();
            for t in tracks {
                let key = match kind {
                    "album" => t.album.clone().unwrap_or_default(),
                    _ => t.artist.clone(),
                };
                if key.is_empty() || !key.to_lowercase().contains(&term) {
                    continue;
                }
                let e = counts.entry(key).or_default();
                e.0 += 1;
                e.1 += usize::from(t.liked_at.is_some());
            }
            let mut top: Vec<_> = counts.into_iter().collect();
            top.sort_by(|a, b| b.1.1.cmp(&a.1.1).then(b.1.0.cmp(&a.1.0)).then(a.0.cmp(&b.0)));
            let rows: Vec<_> = top.into_iter().take(5).map(|(name, (songs, liked))| json!({ "name": name, "songs": songs, "liked": liked })).collect();
            // There's no genre in the library: say so rather than answer nothing.
            if kind == "genre" { json!({ "error": "the library has no genres; try artists or albums" }) } else { json!({ "matches": rows }) }
        }
        "dateRange" => {
            let field = parse_enum::<RuleField>(args["field"].as_str().unwrap_or("LikedDate")).filter(|f| f.is_date()).unwrap_or(RuleField::LikedDate);
            let dates: Vec<i64> = tracks.iter().filter_map(|t| field.timestamp(t)).collect();
            match (dates.iter().min(), dates.iter().max()) {
                (Some(a), Some(b)) => json!({ "field": format!("{field:?}"), "earliest": date(*a), "latest": date(*b), "songs": dates.len() }),
                _ => json!({ "field": format!("{field:?}"), "songs": 0 }),
            }
        }
        "libraryTotals" => json!({
            "today": date(now),
            "songs": tracks.len(),
            "liked": tracks.iter().filter(|t| t.liked_at.is_some()).count(),
            "loved": tracks.iter().filter(|t| t.loved_at.is_some()).count(),
            "played": tracks.iter().filter(|t| t.play_count > 0).count(),
            "uploads": tracks.iter().filter(|t| t.is_upload).count(),
            "playlists": lib.playlists.len() + lib.smart.len(),
        }),
        other => json!({ "error": format!("no tool called {other}") }),
    };
    out.to_string()
}

fn date(ts: i64) -> String {
    DateTime::<Utc>::from_timestamp(ts, 0).map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smart_playlist::parse_date_start;

    fn track(id: &str, artist: &str, liked: Option<&str>) -> TrackRecord {
        TrackRecord {
            video_id: id.into(),
            title: id.into(),
            artist: artist.into(),
            album: Some("Album".into()),
            duration_secs: None,
            art_url: None,
            is_upload: false,
            liked_at: liked.and_then(parse_date_start),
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

    #[test]
    fn a_seasons_recipe_becomes_a_series() {
        let json = r#"{"name":"Seasons","matchAll":true,"rules":[{"field":"LikedDate","op":"Between","value":"2025-12-01","value2":"2026-02-28"},{"field":"LikeLevel","op":"IsAnyOf","value":"liked, loved","value2":""}],
            "sortBy":"LikedDate","sortDescending":true,"limit":0,
            "series":{"groupName":"Liked by season","field":"LikedDate","length":3,"unit":"months","anchor":"2025-12-01","labels":["Winter","Spring","Summer","Autumn"],"nameTemplate":"{label} {year} · Liked","yearRule":"midpoint"}}"#;
        let r: Recipe = serde_json::from_str(json).unwrap();
        let now = parse_date_start("2026-02-10").unwrap();
        let Ok(Built::Series(s)) = r.build("series-1", now) else { panic!() };
        assert_eq!((s.length, s.unit, s.anchor.as_str(), s.name.as_str()), (3, WindowUnit::Months, "2025-12-01", "Liked by season"));
        // The model's own window is dropped; the like level stays.
        assert_eq!(s.rules, [Node::Rule(Rule::new(RuleField::LikeLevel, RuleOp::IsAnyOf, "liked,loved", ""))]);
        let tracks = vec![track("a", "X", Some("2025-04-01"))];
        let names: Vec<String> = s.expand(&tracks, now).unwrap().into_iter().map(|p| p.name).collect();
        assert_eq!(names, ["Winter 2026 · Liked", "Autumn 2025 · Liked", "Summer 2025 · Liked", "Spring 2025 · Liked"]);
    }

    #[test]
    fn a_start_month_anchors_windows_on_its_last_first() {
        let series = |month: &str, unit: &str, length: i64| Recipe {
            series: Some(RecipeSeries { start_month: month.into(), unit: unit.into(), length, labels: vec!["Winter".into(), "Spring".into(), "Summer".into(), "Autumn".into()], ..Default::default() }),
            ..Default::default()
        };
        let anchor = |r: Recipe, today: &str| {
            let noon = NaiveDate::parse_from_str(today, "%Y-%m-%d").unwrap().and_hms_opt(12, 0, 0).unwrap();
            let now = chrono::TimeZone::from_local_datetime(&chrono::Local, &noon).single().unwrap().timestamp();
            match r.build("s", now) {
                Ok(Built::Series(s)) => s.anchor,
                other => panic!("{other:?}"),
            }
        };
        // Winter from December: this December once it's come, else last year's.
        assert_eq!(anchor(series("December", "months", 3), "2026-02-10"), "2025-12-01");
        assert_eq!(anchor(series("December", "months", 3), "2026-12-03"), "2026-12-01");
        assert_eq!(anchor(series("dec", "months", 3), "2026-12-01"), "2026-12-01");
        // Weeks start on this week's Monday whatever month is named.
        assert_eq!(anchor(series("December", "weeks", 1), "2026-12-03"), "2026-11-30");
        // A name the model made up, with no date either: this month.
        assert_eq!(anchor(series("Winterish", "months", 1), "2026-12-03"), "2026-12-01");
    }

    #[test]
    fn a_series_whose_windows_share_names_is_a_problem() {
        let now = parse_date_start("2026-02-10").unwrap();
        let seasons = |labels: Vec<String>| Recipe {
            series: Some(RecipeSeries { start_month: "December".into(), unit: "months".into(), length: 3, labels, name_template: "{label} {year} · Liked".into(), ..Default::default() }),
            ..Default::default()
        };
        let prompt = "liked songs for winter 2026, and a new one when spring 2026 comes, from 2025 on";
        let labelled = seasons(vec!["Winter".into(), "Spring".into(), "Summer".into(), "Autumn".into()]);
        assert_eq!(labelled.problem(prompt, now), None);
        // No labels: four windows a year named by the year alone.
        assert!(seasons(Vec::new()).problem("", now).unwrap().contains("share names"));
        // Named by month: distinct, but none is "winter 2026".
        let mut by_month = seasons(Vec::new());
        by_month.series.as_mut().unwrap().name_template = "{month} {year}".into();
        assert_eq!(by_month.problem("", now), None);
        assert!(by_month.problem(prompt, now).unwrap().contains("winter 2026"));
        assert_eq!(Recipe::default().problem(prompt, now), None);
    }

    #[test]
    fn a_plain_recipe_keeps_usable_rules_only() {
        let r = Recipe {
            name: "Recent".into(),
            match_all: true,
            rules: vec![
                RecipeRule { field: "LikedDate".into(), op: "InLastDays".into(), value: "90".into(), ..Default::default() },
                RecipeRule { field: "Genre".into(), op: "Contains".into(), value: "jazz".into(), ..Default::default() },
                RecipeRule { field: "Artist".into(), op: "InLastDays".into(), value: "3".into(), ..Default::default() },
            ],
            sort_by: "Nope".into(),
            ..Default::default()
        };
        let Ok(Built::Playlist(p)) = r.build("sp-1", 0) else { panic!() };
        assert_eq!(p.rules.len(), 1);
        assert_eq!(p.sort_by, SortBy::LikedDate);
        assert_eq!(p.limit, None);
    }

    #[test]
    fn made_up_and_unreadable_rules_are_dropped() {
        let tracks = vec![track("a", "Burial", Some("2025-03-02"))];
        let rule = |field: &str, op: &str, value: &str| RecipeRule { field: field.into(), op: op.into(), value: value.into(), ..Default::default() };
        let r = Recipe {
            rules: vec![
                rule("LikedDate", "InLastDays", "2026-02-10"),
                rule("Artist", "Contains", "Taylor Swift"),
                rule("Artist", "Contains", "burial"),
                rule("Album", "Contains", "night drive"),
                rule("PlayCount", "GreaterOrEqual", "3"),
            ],
            ..Default::default()
        };
        let kept: Vec<String> = r.grounded("songs for a night drive", &Library::of_tracks(tracks.clone())).rules.into_iter().map(|r| r.value).collect();
        assert_eq!(kept, ["burial", "night drive", "3"]);
        let series = Recipe { series: Some(RecipeSeries { field: "LikedDate".into(), ..Default::default() }), rules: vec![rule("LikedDate", "InLastDays", "30")], ..Default::default() };
        assert!(series.grounded("one playlist per month", &Library::of_tracks(tracks)).rules.is_empty());
    }

    #[test]
    fn one_playlist_with_a_recurring_filter_is_not_a_series() {
        let recipe = Recipe { series: Some(RecipeSeries::default()), ..Default::default() };
        let lib = Library::default();
        for prompt in [
            "Make one playlist of songs I liked each month, not separate playlists",
            "Make a single playlist of tracks I liked each month",
            "Include tracks from each month in my playlist",
            "Refresh my playlist every month",
            "Refresh a playlist every month",
            "Do not create separate playlists per month",
            "Don't make separate monthly playlists",
            "Do not create playlists for each month; I only want one playlist",
            "Instead of creating playlists for each month, I only want one playlist",
            "Make a playlist for winter 2026, but not a new one for spring 2026",
            "Don't make one playlist per week. Put the songs in one list.",
            "Please avoid generating yearly playlists; use one playlist instead.",
        ] {
            assert!(recipe.grounded(prompt, &lib).series.is_none(), "{prompt}");
        }
        assert!(recipe.grounded("Make separate monthly playlists for my liked songs", &lib).series.is_some());
    }

    #[test]
    fn named_windows_alone_do_not_request_a_series() {
        let recipe = Recipe { series: Some(RecipeSeries::default()), ..Default::default() };
        let lib = Library::default();
        let unexpected_series: Vec<_> = [
            "Make one new playlist for winter 2026, and include tracks from spring 2026",
            "Create a new playlist for winter 2026, then add songs from spring 2026",
            "Make a new playlist for winter 2026 and spring 2026",
        ].into_iter().filter(|prompt| recipe.grounded(prompt, &lib).series.is_some()).collect();
        assert!(unexpected_series.is_empty(), "unexpected series: {unexpected_series:?}");
    }

    #[test]
    fn series_requires_an_explicit_period_and_invalid_group_links_are_rejected() {
        let mut recipe = Recipe {
            series: Some(RecipeSeries { field: "LikedDate".into(), unit: "months".into(), ..Default::default() }),
            rules: vec![RecipeRule { field: "LikedDate".into(), op: "InThis".into(), value: "month".into(), ..Default::default() }],
            ..Default::default()
        };
        let lib = Library::default();
        let now = parse_date_start("2026-02-10").unwrap();
        let grounded = recipe.grounded("one playlist of songs I liked this month", &lib);
        let Built::Playlist(playlist) = grounded.build("sp-1", now).unwrap() else { panic!("not a playlist") };
        assert!(matches!(&playlist.rules[..], [Node::Rule(rule)] if rule.op == RuleOp::InThis));
        assert!(recipe.grounded("songs I liked: a playlist for each month", &lib).series.is_some());
        assert!(recipe.grounded("create one playlist per 3 months", &lib).series.is_some());
        assert!(recipe.grounded("make a playlist for every calendar month", &lib).series.is_some());
        assert!(recipe.grounded("a playlist for winter 2026 and a new one for spring 2026", &lib).series.is_some());
        assert!(recipe.grounded("Make a playlist for winter 2026, and a new one for spring 2026", &lib).series.is_some());
        assert!(recipe.grounded("Make a playlist for winter 2026, and another playlist for spring 2026", &lib).series.is_some());
        assert!(recipe.grounded("Make playlists for winter 2026 and spring 2026", &lib).series.is_some());
        assert!(recipe.grounded("Instead of making one playlist, make a new playlist for each month", &lib).series.is_some());
        recipe.rules[0].group = 2;
        assert!(recipe.grounded("a playlist for every month", &lib).build("sp-1", now).is_err());
        recipe.rules[0].group = 1;
        recipe.groups.push(RecipeGroup { parent: 1, ..Default::default() });
        assert!(recipe.build("sp-1", now).is_err());
    }

    #[test]
    fn tools_answer_from_the_library() {
        let now = parse_date_start("2026-02-10").unwrap();
        let tracks = Library::of_tracks(vec![track("a", "Burial", Some("2025-03-02")), track("b", "Burial", Some("2026-01-05")), track("c", "Four Tet", None)]);
        let v: serde_json::Value = serde_json::from_str(&answer_tool("dateRange", "{}", &tracks, now)).unwrap();
        assert_eq!((v["earliest"].as_str(), v["latest"].as_str()), (Some("2025-03-02"), Some("2026-01-05")));
        let v: serde_json::Value = serde_json::from_str(&answer_tool("countSongs", r#"{"matchAll":true,"rules":[{"field":"Artist","op":"Contains","value":"burial","value2":""}]}"#, &tracks, now)).unwrap();
        assert_eq!(v["count"], 2);
        let v: serde_json::Value = serde_json::from_str(&answer_tool("topMatches", r#"{"kind":"artist","term":""}"#, &tracks, now)).unwrap();
        assert_eq!(v["matches"][0]["name"], "Burial");
        let v: serde_json::Value = serde_json::from_str(&answer_tool("libraryTotals", "{}", &tracks, now)).unwrap();
        assert_eq!((v["songs"].as_u64(), v["liked"].as_u64(), v["today"].as_str()), (Some(3), Some(2), Some("2026-02-10")));
    }

    #[test]
    fn groups_come_flat_and_are_nested() {
        let json = r#"{"name":"Winter faves","matchAll":true,"rules":[
            {"field":"LikedDate","op":"Between","value":"2025-12-01","value2":"2026-02-28"},
            {"field":"LikeLevel","op":"IsAnyOf","value":"loved","group":1},
            {"field":"PlayCount","op":"GreaterOrEqual","value":"5","group":1},
            {"field":"Artist","op":"Contains","value":"burial","negate":true,"group":2},
            {"field":"Title","op":"Contains","value":"x","group":0}],
            "groups":[{"matchAll":false},{"matchAll":true,"negate":true,"parent":1},{"matchAll":true,"parent":2}],
            "sortBy":"Shuffle","maxMinutes":60,"perArtist":2,"djOrder":true,"refreshDaily":true}"#;
        let r: Recipe = serde_json::from_str(json).unwrap();
        let Ok(Built::Playlist(p)) = r.build("sp-1", 0) else { panic!() };
        let rule = |f, op, v: &str| Node::Rule(Rule::new(f, op, v, ""));
        let burial = Node::Rule(Rule { negate: true, ..Rule::new(RuleField::Artist, RuleOp::Contains, "burial", "") });
        assert_eq!(
            p.rules,
            [
                Node::Rule(Rule::new(RuleField::LikedDate, RuleOp::Between, "2025-12-01", "2026-02-28")),
                rule(RuleField::Title, RuleOp::Contains, "x"),
                Node::Group(Group {
                    match_all: false,
                    negate: false,
                    rules: vec![rule(RuleField::LikeLevel, RuleOp::IsAnyOf, "loved"), rule(RuleField::PlayCount, RuleOp::GreaterOrEqual, "5"), Node::Group(Group { match_all: true, negate: true, rules: vec![burial] })],
                }),
                // Group 3 names itself as parent: it's put at the top, and, empty, dropped.
            ]
        );
        assert_eq!(p.sort_by, SortBy::Shuffle);
        assert_eq!(p.output, Output { max_minutes: Some(60), per_artist: Some(2), dj_order: true, refresh: Refresh::Daily });
    }

    #[test]
    fn spans_periods_sources_and_playlists_are_read() {
        let rr = |field: &str, op: &str, value: &str, value2: &str, unit: &str| RecipeRule { field: field.into(), op: op.into(), value: value.into(), value2: value2.into(), unit: unit.into(), ..Default::default() };
        let rule = |r: RecipeRule| r.to_rule().unwrap();
        assert_eq!(rule(rr("LastPlayed", "NotInLastDays", "6", "", "months")).value, "6 months");
        assert_eq!(rule(rr("LastPlayed", "NotInLastDays", "30", "", "")).value, "30");
        assert_eq!(rule(rr("LikedDate", "InThis", "", "", "month")).value, "months");
        assert_eq!(rule(rr("LikedDate", "InThis", "year", "", "")).value, "years");
        assert_eq!(rule(rr("RecentPlays", "GreaterOrEqual", "5", "", "")).value2, "30 days");
        assert_eq!(rule(rr("RecentPlays", "GreaterOrEqual", "5", "2", "weeks")).value2, "2 weeks");
        assert_eq!(rule(rr("Source", "IsIn", "Spotify", "Night Drive", "")), Rule::new(RuleField::Source, RuleOp::IsIn, "spotify", "Night Drive"));
        assert!(rr("Source", "IsIn", "soundcloud", "", "").to_rule().is_none());
        assert_eq!(rule(rr("Playlist", "IsIn", "any of my playlists", "", "")).value, ANY_PLAYLIST);
        let lib = Library {
            playlists: vec![crate::smart_playlist::SeenPlaylist { id: "PLgym".into(), title: "Gym".into(), songs: Default::default() }],
            smart: vec![SmartPlaylist { id: "sp-loved".into(), name: "Loved".into(), ..crate::smart_playlist::starter_presets(0).remove(0) }],
            ..Default::default()
        };
        let r = Recipe { rules: vec![rr("Playlist", "IsNotIn", "gym", "", ""), rr("Playlist", "IsIn", "Loved", "", ""), rr("Playlist", "IsIn", "Made Up", "", "")], ..Default::default() };
        let kept: Vec<(String, String)> = r.grounded("", &lib).rules.into_iter().map(|r| (r.value, r.value2)).collect();
        assert_eq!(kept, [("PLgym".to_owned(), "Gym".to_owned()), ("sp-loved".to_owned(), "Loved".to_owned())]);
        let v: serde_json::Value = serde_json::from_str(&answer_tool("topMatches", r#"{"kind":"playlist","term":"g"}"#, &lib, 0)).unwrap();
        assert_eq!(v["matches"][0]["name"], "Gym");
    }

    #[test]
    fn a_high_energy_bass_heavy_warm_up_set() {
        // As the model might answer "liked, 122-128 BPM, high energy, bass-heavy, most energetic last".
        let json = r#"{"name":"Warm-up","matchAll":true,"rules":[
            {"field":"LikeLevel","op":"IsAnyOf","value":"liked, loved"},
            {"field":"Bpm","op":"Between","value":"122","value2":"128"},
            {"field":"Energy","op":"IsAnyOf","value":"High"},
            {"field":"Bass","op":"IsAnyOf","value":"bass-heavy"},
            {"field":"Energy","op":"GreaterOrEqual","value":"80"},
            {"field":"Bass","op":"IsAnyOf","value":"booming"}],
            "sortBy":"Energy","sortDescending":false}"#;
        let r: Recipe = serde_json::from_str(json).unwrap();
        let Ok(Built::Playlist(p)) = r.grounded("liked, 122-128 BPM, high energy, bass-heavy", &Library::default()).build("sp-1", 0) else { panic!() };
        // An operator the field doesn't take, or a level that isn't one, is dropped.
        assert_eq!(p.rules, [
            Node::Rule(Rule::new(RuleField::LikeLevel, RuleOp::IsAnyOf, "liked,loved", "")),
            Node::Rule(Rule::new(RuleField::Bpm, RuleOp::Between, "122", "128")),
            Node::Rule(Rule::new(RuleField::Energy, RuleOp::IsAnyOf, "high", "")),
            Node::Rule(Rule::new(RuleField::Bass, RuleOp::IsAnyOf, "high", "")),
        ]);
        assert_eq!(p.sort_by, SortBy::Energy);
        let level = |field: &str, value: &str| RecipeRule { field: field.into(), op: "IsAnyOf".into(), value: value.into(), ..Default::default() }.to_rule().map(|r| r.value);
        assert_eq!(level("Energy", "medium, high energy").as_deref(), Some("medium,high"));
        assert_eq!(level("Energy", "chill").as_deref(), Some("low"));
        assert_eq!(level("Bass", ""), None);
        assert!(instructions(0).contains("Energy and Bass"));
    }

    #[test]
    fn loved_but_unheard_for_six_months_two_per_artist_two_hours() {
        // As the model answers "loved songs I haven't heard in 6 months, max 2 per artist, 2 hours".
        let json = r#"{"name":"Loved, Unheard","matchAll":true,"rules":[
            {"field":"LikeLevel","op":"IsAnyOf","value":"loved","value2":"","unit":"","negate":false,"group":0},
            {"field":"LastPlayed","op":"NotInLastDays","value":"6","value2":"","unit":"months","negate":false,"group":0}],
            "groups":[],"sortBy":"Shuffle","sortDescending":false,"limit":0,"maxMinutes":120,"perArtist":2,"djOrder":false,"refreshDaily":false}"#;
        let r: Recipe = serde_json::from_str(json).unwrap();
        let now = parse_date_start("2026-03-01").unwrap();
        let Ok(Built::Playlist(p)) = r.grounded("loved songs I haven't heard in 6 months, max 2 per artist, 2 hours", &Library::default()).build("sp-1", now) else { panic!() };
        assert_eq!(p.rules[1], Node::Rule(Rule::new(RuleField::LastPlayed, RuleOp::NotInLastDays, "6 months", "")));
        assert_eq!((p.output.max_minutes, p.output.per_artist), (Some(120), Some(2)));
        let song = |id: &str, artist: &str, last: Option<&str>| {
            let mut t = track(id, artist, Some("2024-01-01"));
            t.loved_at = t.liked_at;
            t.last_played_at = last.and_then(parse_date_start);
            t.duration_secs = Some(40 * 60);
            t
        };
        let lib = Library::of_tracks(vec![
            song("a1", "A", Some("2025-08-01")),
            song("a2", "A", None),
            song("a3", "A", Some("2025-01-01")),
            song("b1", "B", Some("2025-12-01")),
            song("c1", "C", Some("2024-05-01")),
            track("d1", "D", None),
        ]);
        let picks = evaluate(&p, &lib, now);
        // Not b1 (heard in December), nor d1 (not loved); two of A's three; three 40-minute songs fit in 2 hours.
        assert_eq!(picks.len(), 3);
        assert_eq!(picks.iter().filter(|t| t.artist == "A").count(), 2);
        assert!(picks.iter().all(|t| t.video_id != "b1" && t.video_id != "d1"));
    }

    #[test]
    fn liked_this_month_but_in_none_of_my_playlists() {
        let json = r#"{"name":"New, Unsorted","matchAll":true,"rules":[
            {"field":"LikedDate","op":"InThis","value":"","unit":"month"},
            {"field":"Playlist","op":"IsNotIn","value":"any"}],"sortBy":"LikedDate","sortDescending":true}"#;
        let r: Recipe = serde_json::from_str(json).unwrap();
        let noon = |d: &str| parse_date_start(d).unwrap() + 12 * 3600;
        let now = noon("2026-03-20");
        let lib = Library {
            tracks: vec![track("filed", "X", Some("2026-03-05")), track("new", "X", Some("2026-03-10")), track("old", "X", Some("2026-02-20"))]
                .into_iter()
                .map(|mut t| {
                    t.liked_at = t.liked_at.map(|l| l + 12 * 3600);
                    t
                })
                .collect(),
            playlists: vec![crate::smart_playlist::SeenPlaylist { id: "PLa".into(), title: "Mine".into(), songs: ["filed".to_owned()].into() }],
            ..Default::default()
        };
        let Ok(Built::Playlist(p)) = r.grounded("liked this month but not in any of my playlists", &lib).build("sp-2", now) else { panic!() };
        assert_eq!(p.rules, [
            Node::Rule(Rule::new(RuleField::LikedDate, RuleOp::InThis, "months", "")),
            Node::Rule(Rule::new(RuleField::Playlist, RuleOp::IsNotIn, ANY_PLAYLIST, "")),
        ]);
        assert_eq!(evaluate(&p, &lib, now).into_iter().map(|t| t.video_id).collect::<Vec<_>>(), ["new"]);
    }

    #[test]
    fn liked_this_winter_and_loved_or_played_often() {
        // "liked this winter and (loved or played 5+ times)": a group the model numbers 1.
        let json = r#"{"name":"Winter Keepers","matchAll":true,"rules":[
            {"field":"LikedDate","op":"Between","value":"2025-12-01","value2":"2026-02-28"},
            {"field":"LikeLevel","op":"IsAnyOf","value":"loved","group":1},
            {"field":"PlayCount","op":"GreaterOrEqual","value":"5","group":1}],
            "groups":[{"matchAll":false,"negate":false,"parent":0}]}"#;
        let r: Recipe = serde_json::from_str(json).unwrap();
        let now = parse_date_start("2026-02-20").unwrap();
        let Ok(Built::Playlist(p)) = r.build("sp-3", now) else { panic!() };
        let mut loved = track("loved", "X", Some("2026-01-02"));
        loved.loved_at = loved.liked_at;
        let mut played = track("played", "X", Some("2026-01-03"));
        played.play_count = 6;
        let lib = Library::of_tracks(vec![loved, played, track("neither", "X", Some("2026-01-04")), track("autumn", "X", Some("2025-10-01"))]);
        assert_eq!(evaluate(&p, &lib, now).into_iter().map(|t| t.video_id).collect::<Vec<_>>(), ["loved", "played"]);
    }
}
