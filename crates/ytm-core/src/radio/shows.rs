//! What's on a station: the show on now, the next, and the day's line-up, read from the
//! station's own public schedule (no keys). Only the reading and the timing live here; the
//! caller fetches [`Source::requests`] and hands the bodies back.
//!
//! What each station offers:
//! - NTS (both channels): `nts.live/api/v2/live` has the show on and the next ones with
//!   their description and picture, and `/api/v2/radio/schedule/<channel>` the week's
//!   titles and times.
//! - BBC (any `bbc_*` service, so 6 Music): the RMS day schedule, with a synopsis and
//!   picture for each programme.
//! - Rinse FM (and its sister channels): the week's schedule as one document, by channel.
//! - Radiocult stations (Worldwide FM): the station's public schedule by date range.
//!   Radiocult has no pictures: Worldwide FM's own schedule page has the coming
//!   episodes' ones, matched to its shows by start time.
//! - Any other stream: none; what its ICY `StreamTitle` says is shown instead, as before.

use chrono::{DateTime, Datelike, Days, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc, Weekday};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How often a line-up is read again when nothing is due to change sooner.
pub const REFRESH_MS: i64 = 10 * 60_000;
/// How many days past today the BBC's schedules go.
const BBC_DAYS_AHEAD: i64 = 7;
/// How far ahead a Radiocult station's schedule is read for alerts.
const RADIOCULT_DAYS_AHEAD: u64 = 14;
/// After a show ends, a moment for the station's schedule to have moved on.
const SETTLE_MS: i64 = 5_000;
/// The soonest a line-up is read again, however soon a show starts.
const SOONEST_MS: i64 = 30_000;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Show {
    pub title: String,
    /// Who presents it, where the station says apart from the title.
    pub hosts: Option<String>,
    pub start_ms: i64,
    pub end_ms: i64,
    /// A line or so about this episode.
    pub about: Option<String>,
    /// The show's picture, about [`IMAGE_PX`] square.
    pub image: Option<String>,
    /// Where to read more about it (its picture) when the listing has less: see
    /// [`Lineup::more_requests`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
    /// The show's own ID at its station, the same for each of its episodes where the
    /// station has one: NTS's show alias, the BBC brand's or series' PID, Rinse's show
    /// slug, Radiocult's recurring slot. See `follow` for how shows are told apart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

/// The size pictures are asked for at, square: the biggest they're shown (the On air hero
/// at 2×) with a little to spare.
pub const IMAGE_PX: u32 = 640;

impl Show {
    pub fn on_at(&self, at_ms: i64) -> bool {
        (self.start_ms..self.end_ms).contains(&at_ms)
    }
}

/// Where a station's shows come from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Nts { channel: u8 },
    Bbc { service: String },
    /// Rinse FM's channels, told apart by their stream's address.
    Rinse { mount: String },
    Radiocult { station: String },
}

/// The source for the station streaming from `url`, if it has one.
pub fn source(url: &str) -> Option<Source> {
    let u = url::Url::parse(url).ok()?;
    let host = u.host_str()?.to_ascii_lowercase();
    let path = u.path();
    if host.ends_with("ntslive.net") {
        let channel = match path.trim_end_matches('/').rsplit('/').next()? {
            "stream" => 1,
            "stream2" => 2,
            _ => return None,
        };
        return Some(Source::Nts { channel });
    }
    if host.ends_with("stream.rinse.fm") && path.starts_with("/proxy/") {
        return Some(Source::Rinse { mount: url.to_owned() });
    }
    if let Some(station) = host.strip_suffix(".radiocult.fm").filter(|s| !s.is_empty() && !s.contains('.') && *s != "api") {
        return Some(Source::Radiocult { station: station.to_owned() });
    }
    // BBC streams name their service in the path: `.../bbc_6music/bbc_6music.isml/...`.
    if host.contains("bbc") || host.contains("akamaized.net") {
        let service = path.split(['/', '.', '-']).find(|s| s.starts_with("bbc_") && s.len() > 4 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))?;
        return Some(Source::Bbc { service: service.to_owned() });
    }
    None
}

impl Source {
    /// What to fetch for the line-up around `now_ms`: the past few hours (for the tape), the
    /// rest of today, and what's next.
    pub fn requests(&self, now_ms: i64) -> Vec<String> {
        match self {
            Source::Nts { channel } => vec!["https://www.nts.live/api/v2/live".into(), format!("https://www.nts.live/api/v2/radio/schedule/{channel}")],
            Source::Bbc { service } => {
                let mut days: Vec<NaiveDate> = [-4, 0, 6].iter().filter_map(|h| utc_date(now_ms + h * 3_600_000)).collect();
                days.dedup();
                days.into_iter().map(|d| format!("https://rms.api.bbc.co.uk/v2/experience/inline/schedules/{service}/{d}")).collect()
            }
            Source::Rinse { .. } => vec!["https://www.rinse.fm/api/query/v1/schedule/".into()],
            Source::Radiocult { station } => {
                let Some(today) = utc_date(now_ms) else { return Vec::new() };
                let (from, to) = (today - Days::new(1), today + Days::new(2));
                let mut out = vec![format!("https://api.radiocult.fm/api/station/{station}/schedule?startDate={from}T00:00:00Z&endDate={to}T00:00:00Z")];
                if station == "worldwide-fm" {
                    out.push(WWFM_PAGE.into());
                }
                out
            }
        }
    }

    /// The stations sharing this one's shows and their IDs: both NTS channels, every BBC
    /// service, Rinse's channels, and each Radiocult station on its own.
    pub fn network(&self) -> String {
        match self {
            Source::Nts { .. } => "nts".into(),
            Source::Bbc { .. } => "bbc".into(),
            Source::Rinse { .. } => "rinse".into(),
            Source::Radiocult { station } => format!("radiocult:{station}"),
        }
    }

    /// What to fetch for the shows from `now_ms` as far ahead as the station lists them,
    /// for alerts: NTS's two weeks, the BBC's week, Rinse's week's document, and two weeks
    /// of a Radiocult station's. Read with [`Lineup::from_responses`].
    pub fn ahead_requests(&self, now_ms: i64) -> Vec<String> {
        match self {
            Source::Nts { channel } => vec![format!("https://www.nts.live/api/v2/radio/schedule/{channel}")],
            Source::Bbc { service } => {
                // RMS has today and the next seven days; later days are an error.
                (0..=BBC_DAYS_AHEAD).filter_map(|d| utc_date(now_ms + d * 86_400_000)).map(|d| format!("https://rms.api.bbc.co.uk/v2/experience/inline/schedules/{service}/{d}")).collect()
            }
            Source::Rinse { .. } => vec!["https://www.rinse.fm/api/query/v1/schedule/".into()],
            Source::Radiocult { station } => {
                let Some(today) = utc_date(now_ms) else { return Vec::new() };
                let (from, to) = (today, today + Days::new(RADIOCULT_DAYS_AHEAD));
                vec![format!("https://api.radiocult.fm/api/station/{station}/schedule?startDate={from}T00:00:00Z&endDate={to}T00:00:00Z")]
            }
        }
    }

    /// The time `request` asks for the shows of, where it names one: a Radiocult station's
    /// dates, from and to; a BBC day, from its midnight in London to the next (23 or 25
    /// hours when the clocks change). Its answer, read, says what's on throughout, shows or
    /// none.
    pub fn window(&self, request: &str) -> Option<(i64, i64)> {
        let (from, to) = match self {
            Source::Radiocult { .. } => {
                let u = url::Url::parse(request).ok()?;
                let at = |name: &str| u.query_pairs().find(|(n, _)| n == name).and_then(|(_, v)| DateTime::parse_from_rfc3339(&v).ok()).map(|t| t.timestamp_millis());
                (at("startDate")?, at("endDate")?)
            }
            Source::Bbc { service } => {
                let day = request.strip_prefix("https://rms.api.bbc.co.uk/v2/experience/inline/schedules/")?.strip_prefix(service.as_str())?.strip_prefix('/')?;
                let day = NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()?;
                (london_to_utc(day.and_time(NaiveTime::MIN))?, london_to_utc(day.succ_opt()?.and_time(NaiveTime::MIN))?)
            }
            _ => return None,
        };
        (from < to).then_some((from, to))
    }

    /// Whether `request`'s shows only fill in what's missing from the others' (their
    /// pictures), rather than being shows of their own.
    fn fills_in(request: &str) -> bool {
        request == WWFM_PAGE || is_nts_episode(request)
    }

    /// Whether `request`'s shows, which only fill in, are a line-up of their own when
    /// there's nothing else: Worldwide FM's page has its shows' names and times too.
    fn stands_in(request: &str) -> bool {
        request == WWFM_PAGE
    }

    /// Whether `request`'s shows have the last word on what's on when they say: NTS's live
    /// listing, ahead of the week's schedule, which can lag behind it.
    fn has_last_word(&self, request: &str) -> bool {
        matches!(self, Source::Nts { .. }) && request.ends_with("/api/v2/live")
    }

    /// The shows in one response to [`Self::requests`]' or [`Lineup::more_requests`]'
    /// `request`.
    pub fn parse(&self, request: &str, body: &str) -> Result<Vec<Show>, String> {
        if request == WWFM_PAGE {
            return wwfm_page(body).ok_or_else(|| "no schedule on the page".to_owned());
        }
        let v: Value = serde_json::from_str(body).map_err(|e| format!("not JSON: {e}"))?;
        let shows = match self {
            Source::Nts { .. } if is_nts_episode(request) => nts_episode(&v).map(|s| vec![s]),
            Source::Nts { channel } if request.contains("/live") => nts_live(&v, *channel),
            Source::Nts { .. } => nts_schedule(&v),
            Source::Bbc { .. } => bbc(&v),
            Source::Rinse { mount } => rinse(&v, mount),
            Source::Radiocult { .. } => radiocult(&v),
        };
        shows.ok_or_else(|| "not a schedule".to_owned())
    }
}

/// A station's shows, earliest first, one per start time.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Lineup {
    pub shows: Vec<Show>,
}

impl Lineup {
    /// From every response's shows, those of the first response filling in what a later
    /// one (the same show from a plainer listing) leaves out, and the other way round.
    pub fn new(shows: impl IntoIterator<Item = Show>) -> Self {
        let mut all: Vec<Show> = shows.into_iter().filter(|s| s.end_ms > s.start_ms && !s.title.trim().is_empty()).collect();
        // Stable: of two at the same start, the earlier response's comes first, and wins.
        all.sort_by_key(|s| s.start_ms);
        let mut out: Vec<Show> = Vec::with_capacity(all.len());
        for s in all {
            match out.last_mut() {
                Some(last) if last.start_ms == s.start_ms => {
                    last.hosts = last.hosts.take().or(s.hosts);
                    last.about = last.about.take().or(s.about);
                    last.image = last.image.take().or(s.image);
                    last.details = last.details.take().or(s.details);
                    last.key = last.key.take().or(s.key);
                }
                _ => out.push(s),
            }
        }
        Self { shows: out }
    }

    /// Every response's shows for `source`; responses that fail to read are left out,
    /// unless all do. Whatever order they came back in, a listing that has the last word
    /// on what's on (NTS's live one, for the show on and the next) wins over a plainer
    /// one for the hours it covers: a plainer show starting in them is out of date, and
    /// one starting before them ends where they begin. A page that only fills in pictures
    /// stands in for the schedule it fills in, if that couldn't be read or had no shows.
    pub fn from_responses<'a>(source: &Source, responses: impl IntoIterator<Item = (&'a str, &'a str)>) -> Result<Self, String> {
        let (mut firm, mut plain, mut extra, mut stand_in) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut why = None;
        let mut any = false;
        for (request, body) in responses {
            match source.parse(request, body) {
                Ok(s) if Source::fills_in(request) => {
                    if Source::stands_in(request) {
                        stand_in.extend(s.iter().cloned());
                    }
                    extra.extend(s);
                }
                Ok(s) if source.has_last_word(request) => {
                    any = true;
                    firm.extend(s);
                }
                Ok(s) => {
                    any = true;
                    plain.extend(s);
                }
                Err(e) => why = Some(e),
            }
        }
        // What a plainer listing has where the firm one has its own shows is out of date;
        // one that began before them was on until they began, as far as the tape goes.
        let plain = plain.into_iter().filter_map(|mut p| {
            let Some(first) = firm.iter().filter(|f| p.start_ms < f.end_ms && f.start_ms < p.end_ms).map(|f| f.start_ms).min() else { return Some(p) };
            (p.start_ms < first).then(|| {
                p.end_ms = first;
                p
            })
        });
        let mut lineup = Self::new(firm.iter().cloned().chain(plain));
        // A schedule read but empty ({"schedules":[]}) is no better than none for the page.
        if lineup.shows.is_empty() && !stand_in.is_empty() {
            lineup = Self::new(stand_in);
        } else if !any {
            return Err(why.unwrap_or_else(|| "nothing fetched".into()));
        }
        lineup.fill_in(extra);
        Ok(lineup)
    }

    /// What's left of today at `now_ms`, its days `tz`'s, ending at its local midnight (see
    /// [`day_end_ms`]): the show on and those after it, at most `most`; and while fewer
    /// than `least` of today's are left, the first of tomorrow's (starting by the midnight
    /// after) to make them up, apart, as they're not today's.
    pub fn rest_of_day<Tz: TimeZone>(&self, tz: &Tz, now_ms: i64, most: usize, least: usize) -> (Vec<&Show>, Vec<&Show>) {
        let Some(today_end) = day_end_ms(tz, now_ms) else { return (Vec::new(), Vec::new()) };
        let tomorrow_end = day_end_ms(tz, today_end).unwrap_or(today_end);
        let today: Vec<&Show> = self.between(now_ms, today_end).take(most).collect();
        let tomorrow = self.shows.iter().filter(|s| s.start_ms >= today_end && s.start_ms < tomorrow_end).take(least.saturating_sub(today.len())).collect();
        (today, tomorrow)
    }

    /// What else to fetch, with what [`Source::requests`] fetched, for the line-up around
    /// `now_ms`: more about the shows on and coming today whose listing had no picture
    /// (NTS lists its later shows bare). Read with the rest by [`Self::from_responses`].
    pub fn more_requests(&self, now_ms: i64) -> Vec<String> {
        const AHEAD_MS: i64 = 12 * 3_600_000;
        const MOST: usize = 8;
        self.between(now_ms, now_ms + AHEAD_MS).filter(|s| s.image.is_none()).filter_map(|s| s.details.clone()).take(MOST).collect()
    }

    /// What these listings say of the shows starting when theirs do, where the line-up
    /// doesn't; their other shows are left out.
    fn fill_in(&mut self, extra: Vec<Show>) {
        for e in extra {
            if let Some(s) = self.shows.iter_mut().find(|s| s.start_ms == e.start_ms) {
                s.hosts = s.hosts.take().or(e.hosts);
                s.about = s.about.take().or(e.about);
                s.image = s.image.take().or(e.image);
                s.key = s.key.take().or(e.key);
            }
        }
    }

    /// The show on at `at_ms`.
    pub fn on_at(&self, at_ms: i64) -> Option<&Show> {
        self.shows.iter().rev().find(|s| s.on_at(at_ms))
    }

    /// The show after the one on at `at_ms` (or the next to start, between shows).
    pub fn next_after(&self, at_ms: i64) -> Option<&Show> {
        let from = self.on_at(at_ms).map_or(at_ms, |s| s.end_ms);
        self.shows.iter().find(|s| s.start_ms >= from && s.start_ms > at_ms)
    }

    /// The shows on at any time from `from_ms` to `to_ms`.
    pub fn between(&self, from_ms: i64, to_ms: i64) -> impl Iterator<Item = &Show> {
        self.shows.iter().filter(move |s| s.end_ms > from_ms && s.start_ms < to_ms)
    }

    /// When to read the line-up again, fetched successfully at `now_ms`: just after the show
    /// on ends or the next starts, if that's sooner than the usual few minutes.
    pub fn refresh_at(&self, now_ms: i64) -> i64 {
        let edge = match self.on_at(now_ms) {
            Some(s) => Some(s.end_ms),
            None => self.next_after(now_ms).map(|s| s.start_ms),
        };
        let at = edge.map_or(now_ms + REFRESH_MS, |e| (e + SETTLE_MS).min(now_ms + REFRESH_MS));
        at.max(now_ms + SOONEST_MS)
    }
}

/// When to try again after `failures` failed fetches in a row: soon at first, then less often.
pub fn retry_in_ms(failures: u32) -> i64 {
    (60_000_i64 << failures.saturating_sub(1).min(4)).min(REFRESH_MS)
}

/// When the day after the one `now_ms` falls on begins in `tz`, the device's own zone in
/// the app: its local midnight, found on the calendar so a day the clocks change on is as
/// long as it is (23 or 25 hours in London), not a fixed 24.
pub fn day_end_ms<Tz: TimeZone>(tz: &Tz, now_ms: i64) -> Option<i64> {
    let tomorrow = tz.timestamp_millis_opt(now_ms).single()?.date_naive().succ_opt()?;
    // Where a clock change skips midnight itself, the day starts at the first hour it has.
    (0..3).find_map(|h| tz.from_local_datetime(&tomorrow.and_hms_opt(h, 0, 0)?).earliest()).map(|t| t.timestamp_millis())
}

/// The most of a schedule response that's read: the biggest (Rinse FM's week) is under
/// half a megabyte.
pub const MAX_BODY_BYTES: usize = 4 << 20;

/// The episode an NTS episode address is about, its alias (the last part): what's read of
/// it doesn't change, so it's read once, whichever channel or refresh asks again.
pub fn episode_alias(url: &str) -> Option<&str> {
    is_nts_episode(url).then(|| url.trim_end_matches('/').rsplit('/').next()).flatten().filter(|a| !a.is_empty())
}

// ---- Reading each source ----------------------------------------------------------------

fn s<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)?.as_str()
}

fn time_ms(v: Option<&str>) -> Option<i64> {
    DateTime::parse_from_rfc3339(v?.trim()).ok().map(|d| d.timestamp_millis())
}

fn utc_date(ms: i64) -> Option<NaiveDate> {
    DateTime::<Utc>::from_timestamp_millis(ms).map(|d| d.date_naive())
}

/// Readable text: entities decoded, tags dropped, on one line.
pub(crate) fn clean_text(text: &str) -> String {
    clean(text)
}

fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut in_tag = false;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        match c {
            '<' if rest.starts_with(|n: char| n.is_ascii_alphabetic() || n == '/') => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                out.push(' ');
            }
            _ if in_tag => {}
            '&' => match rest.split_once(';').filter(|(e, _)| e.len() <= 8) {
                Some((entity, after)) => {
                    let decoded = match entity {
                        "amp" => Some('&'),
                        "lt" => Some('<'),
                        "gt" => Some('>'),
                        "quot" => Some('"'),
                        "apos" => Some('\''),
                        "nbsp" => Some(' '),
                        e => e.strip_prefix("#x").or_else(|| e.strip_prefix("#X")).map_or_else(
                            || e.strip_prefix('#').and_then(|n| n.parse().ok()),
                            |h| u32::from_str_radix(h, 16).ok(),
                        ).and_then(char::from_u32),
                    };
                    match decoded {
                        Some(d) => {
                            out.push(d);
                            rest = after;
                        }
                        None => out.push('&'),
                    }
                }
                None => out.push('&'),
            },
            c => out.push(c),
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn non_empty(text: Option<&str>) -> Option<String> {
    text.map(clean).filter(|t| !t.is_empty())
}

/// "Show w/ Host (R)" as the show ("Show (R)") and who presents it.
pub(crate) fn split_hosts(title: &str) -> (String, Option<String>) {
    let title = clean(title);
    let (body, rerun) = match title.strip_suffix("(R)") {
        Some(b) => (b.trim_end(), " (R)"),
        None => (title.as_str(), ""),
    };
    let lower = body.to_lowercase();
    // `to_lowercase` can change lengths outside ASCII: only split where it hasn't.
    if lower.len() == body.len()
        && let Some(i) = lower.find(" w/ ")
        && i > 0
    {
        let host = body[i + 4..].trim();
        if !host.is_empty() {
            return (format!("{}{rerun}", body[..i].trim()), Some(host.to_owned()));
        }
    }
    (title, None)
}

fn nts_item(v: &Value, details: bool) -> Option<Show> {
    let (title, hosts) = split_hosts(s(v, "broadcast_title")?);
    let mut show = Show { title, hosts, start_ms: time_ms(s(v, "start_timestamp"))?, end_ms: time_ms(s(v, "end_timestamp"))?, ..Default::default() };
    if details && let Some(d) = v.pointer("/embeds/details") {
        show.about = non_empty(s(d, "description"));
        show.image = nts_picture(d);
    }
    show.details = v.get("links").and_then(Value::as_array).and_then(|ls| ls.iter().find(|l| s(l, "rel") == Some("details"))).and_then(|l| s(l, "href")).filter(|h| is_nts_episode(h)).map(str::to_owned);
    show.key = show.details.as_deref().and_then(nts_alias);
    Some(show)
}

/// An NTS episode's own picture (not its show's): 800 square, NTS's nearest to `IMAGE_PX`.
fn nts_picture(episode: &Value) -> Option<String> {
    let m = episode.get("media")?;
    s(m, "picture_medium_large").or_else(|| s(m, "picture_large")).or_else(|| s(m, "picture_medium")).map(str::to_owned)
}

fn is_nts_episode(url: &str) -> bool {
    url.starts_with("https://www.nts.live/api/v2/shows/") && url.contains("/episodes/")
}

/// The show an NTS episode's address is of: `…/shows/<alias>/episodes/…`.
fn nts_alias(url: &str) -> Option<String> {
    let alias = url.strip_prefix("https://www.nts.live/api/v2/shows/")?.split('/').next()?;
    (!alias.is_empty()).then(|| alias.to_owned())
}

/// One episode, as NTS's details of it: what it's about and its picture, at its start.
fn nts_episode(v: &Value) -> Option<Show> {
    let start_ms = time_ms(s(v, "broadcast"))?;
    let (title, hosts) = split_hosts(s(v, "name")?);
    let key = s(v, "show_alias").filter(|a| !a.is_empty()).map(str::to_owned);
    Some(Show { title, hosts, start_ms, end_ms: start_ms, about: non_empty(s(v, "description")), image: nts_picture(v), details: None, key })
}

fn nts_live(v: &Value, channel: u8) -> Option<Vec<Show>> {
    let ch = v.get("results")?.as_array()?.iter().find(|r| s(r, "channel_name") == Some(&channel.to_string()))?;
    let mut out: Vec<Show> = ch.get("now").and_then(|n| nts_item(n, true)).into_iter().collect();
    // `next`, then `next1` … `next17`.
    if let Some(obj) = ch.as_object() {
        out.extend(obj.iter().filter(|(k, _)| k.starts_with("next")).filter_map(|(_, n)| nts_item(n, true)));
    }
    Some(out)
}

fn nts_schedule(v: &Value) -> Option<Vec<Show>> {
    let days = v.get("results")?.as_array()?;
    Some(days.iter().filter_map(|d| d.get("broadcasts")?.as_array()).flatten().filter_map(|b| nts_item(b, false)).collect())
}

fn bbc(v: &Value) -> Option<Vec<Show>> {
    let modules = v.get("data")?.as_array()?;
    let items = modules.iter().filter_map(|m| m.get("data")?.as_array()).flatten().filter(|i| s(i, "type") == Some("broadcast_summary"));
    Some(
        items
            .filter_map(|i| {
                let titles = i.get("titles")?;
                let synopsis = i.get("synopses").and_then(|x| s(x, "short"));
                Some(Show {
                    title: clean(s(titles, "primary")?),
                    hosts: None,
                    start_ms: time_ms(s(i, "start"))?,
                    end_ms: time_ms(s(i, "end"))?,
                    about: non_empty(synopsis).or_else(|| non_empty(s(titles, "secondary"))),
                    image: s(i, "image_url").map(|u| u.replace("{recipe}", &format!("{IMAGE_PX}x{IMAGE_PX}"))),
                    details: None,
                    // The brand's or series' PID: the same for each episode.
                    key: i.get("container").and_then(|c| s(c, "id")).filter(|id| !id.is_empty()).map(str::to_owned),
                })
            })
            .collect(),
    )
}

/// The channel of Rinse's schedule that streams from `mount`.
fn rinse_channel(v: &Value, mount: &str) -> Option<String> {
    let bare = |u: &str| u.split_once("://").map_or(u, |(_, r)| r).trim_end_matches('/').to_ascii_lowercase();
    let want = bare(mount);
    let listed = v.get("channels")?.as_array()?.iter().find(|c| s(c, "streamerMountPoint").is_some_and(|m| bare(m) == want)).and_then(|c| s(c, "slug"));
    listed.map(str::to_owned).or_else(|| {
        let name = mount.split("/proxy/").nth(1)?.split('/').next()?;
        Some(name.strip_prefix("rinse_").unwrap_or(name).to_owned())
    })
}

fn rinse(v: &Value, mount: &str) -> Option<Vec<Show>> {
    let channel = rinse_channel(v, mount)?;
    let episodes = v.get("episodes")?.as_array()?;
    Some(
        episodes
            .iter()
            .filter(|e| e.get("channel").and_then(Value::as_array).is_some_and(|cs| cs.iter().any(|c| s(c, "slug") == Some(&channel))))
            .filter_map(|e| {
                let title = s(e, "title")?;
                let start_ms = rinse_start(title, s(e, "episodeDate"), s(e, "episodeTime"))?;
                let minutes = e.get("episodeLength")?.as_i64().filter(|m| *m > 0)?;
                let parent = e.get("parentShow").and_then(|p| p.get(0));
                let show = parent.and_then(|p| s(p, "title"));
                let key = parent.and_then(|p| s(p, "slug").or_else(|| s(p, "id"))).filter(|k| !k.is_empty()).map(str::to_owned);
                let name = show.map(clean).filter(|t| !t.is_empty()).unwrap_or_else(|| clean(title.split(" - ").next().unwrap_or(title)));
                let about = non_empty(s(e, "extract")).or_else(|| non_empty(s(e, "displayTitle"))).or_else(|| non_empty(s(e, "subtitle")));
                // The episode's own picture, else its show's.
                let image = rinse_image(e).or_else(|| e.get("parentShow").and_then(|p| p.get(0)).and_then(rinse_image));
                Some(Show { title: name, hosts: None, start_ms, end_ms: start_ms + minutes * 60_000, about, image, details: None, key })
            })
            .collect(),
    )
}

/// A Rinse episode's or show's `featuredImage`, through Rinse's resizer, cropped square.
fn rinse_image(v: &Value) -> Option<String> {
    let file = v.get("featuredImage")?.as_array()?.iter().find_map(|f| s(f, "filename")).filter(|f| !f.is_empty())?;
    let mut url = url::Url::parse("https://image.rinse.fm/_/").ok()?;
    url.path_segments_mut().ok()?.pop_if_empty().push(file);
    url.query_pairs_mut().append_pair("w", &IMAGE_PX.to_string()).append_pair("h", &IMAGE_PX.to_string());
    Some(url.into())
}

/// When a Rinse episode starts: its title ends with the London date and time it airs
/// ("Name - 04/12/2026 - 11:00"). Without that, the date it's listed under (London's
/// midnight, as an instant) and the time of day of `episodeTime`.
fn rinse_start(title: &str, date: Option<&str>, time: Option<&str>) -> Option<i64> {
    let mut parts = title.rsplitn(3, " - ");
    let (hm, dmy) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
    let from_title = NaiveDate::parse_from_str(dmy.trim(), "%d/%m/%Y").ok().zip(NaiveTime::parse_from_str(hm.trim(), "%H:%M").ok());
    let wall = match from_title {
        Some((d, t)) => d.and_time(t),
        None => {
            let day = DateTime::parse_from_rfc3339(date?).ok()?.timestamp_millis();
            let day = london_wall(day)?.date();
            let t = NaiveTime::parse_from_str(time?.get(11..16)?, "%H:%M").ok()?;
            day.and_time(t)
        }
    };
    london_to_utc(wall)
}

/// British Summer Time: from 01:00 UTC on the last Sunday of March to 01:00 UTC on the
/// last Sunday of October.
fn is_bst(utc_ms: i64) -> bool {
    let Some(t) = DateTime::<Utc>::from_timestamp_millis(utc_ms) else { return false };
    let last_sunday = |month: u32| {
        let first_next = NaiveDate::from_ymd_opt(t.year(), month + 1, 1)?;
        let back = (first_next.weekday().num_days_from_sunday() + 6) % 7 + 1;
        let day = first_next - Days::new(u64::from(back));
        debug_assert_eq!(day.weekday(), Weekday::Sun);
        Some(Utc.from_utc_datetime(&day.and_hms_opt(1, 0, 0)?).timestamp_millis())
    };
    matches!((last_sunday(3), last_sunday(10)), (Some(from), Some(to)) if (from..to).contains(&utc_ms))
}

fn london_wall(utc_ms: i64) -> Option<NaiveDateTime> {
    let shift = if is_bst(utc_ms) { 3_600_000 } else { 0 };
    DateTime::<Utc>::from_timestamp_millis(utc_ms + shift).map(|d| d.naive_utc())
}

fn london_to_utc(wall: NaiveDateTime) -> Option<i64> {
    let as_utc = Utc.from_utc_datetime(&wall).timestamp_millis();
    let summer = as_utc - 3_600_000;
    Some(if is_bst(summer) { summer } else { as_utc })
}

/// The text of a rich-text document (`{"type":"doc","content":[…]}`), or a plain string.
fn doc_text(v: &Value) -> Option<String> {
    fn walk(v: &Value, out: &mut String) {
        if let Some(t) = s(v, "text") {
            out.push_str(t);
        }
        if let Some(children) = v.get("content").and_then(Value::as_array) {
            for c in children {
                walk(c, out);
            }
            if s(v, "type") == Some("paragraph") {
                out.push(' ');
            }
        }
    }
    let mut out = String::new();
    match v {
        Value::String(t) => out.push_str(t),
        v => walk(v, &mut out),
    }
    non_empty(Some(&out))
}

/// Worldwide FM's schedule page, for its pictures.
const WWFM_PAGE: &str = "https://www.worldwidefm.net/schedule";

/// The episodes on Worldwide FM's schedule page, with their pictures. The page carries
/// them as data for its script (Next.js's `self.__next_f.push([1, "…"])`): a string
/// holding `"scheduleItems":[{"date":"2026-12-04","show_time":"10:00","duration":120,
/// "name":…,"picture":…}, …]`, in London time.
fn wwfm_page(html: &str) -> Option<Vec<Show>> {
    const PUSH: &str = "self.__next_f.push([1,";
    const KEY: &str = "\"scheduleItems\":";
    // Every chunk of the script's data, and in each every list by that name, until one
    // holds episodes: the name can come up elsewhere first (another component's empty
    // list, a script's file name), and shouldn't hide the real one.
    let mut rest = html;
    while let Some(at) = rest.find(PUSH) {
        rest = &rest[at + PUSH.len()..];
        let Some(Ok(text)) = serde_json::Deserializer::from_str(rest).into_iter::<String>().next() else { continue };
        let mut tail = text.as_str();
        while let Some(k) = tail.find(KEY) {
            tail = &tail[k + KEY.len()..];
            if let Some(Ok(items)) = serde_json::Deserializer::from_str(tail).into_iter::<Vec<Value>>().next() {
                let shows = wwfm_items(&items);
                if !shows.is_empty() {
                    return Some(shows);
                }
            }
        }
    }
    None
}

fn wwfm_items(items: &[Value]) -> Vec<Show> {
    items
        .iter()
        .filter_map(|i| {
            let day = NaiveDate::parse_from_str(s(i, "date")?, "%Y-%m-%d").ok()?;
            let time = NaiveTime::parse_from_str(s(i, "show_time")?, "%H:%M").ok()?;
            let start_ms = london_to_utc(day.and_time(time))?;
            let minutes = i.get("duration")?.as_i64().filter(|m| *m > 0)?;
            let image = s(i, "picture").filter(|p| p.starts_with("https://")).map(imgix_square);
            Some(Show { title: clean(s(i, "name")?), hosts: None, start_ms, end_ms: start_ms + minutes * 60_000, about: None, image, details: None, key: None })
        })
        .collect()
}

/// An imgix picture (Worldwide FM's) cropped square at [`IMAGE_PX`].
fn imgix_square(url: &str) -> String {
    let base = url.split(['?', '#']).next().unwrap_or(url);
    format!("{base}?w={IMAGE_PX}&h={IMAGE_PX}&fit=crop")
}

fn radiocult(v: &Value) -> Option<Vec<Show>> {
    let items = v.get("schedules")?.as_array()?;
    Some(
        items
            .iter()
            .filter_map(|i| {
                let (title, hosts) = split_hosts(s(i, "title")?);
                Some(Show {
                    title,
                    hosts,
                    start_ms: time_ms(s(i, "start").or_else(|| s(i, "startDateUtc")))?,
                    end_ms: time_ms(s(i, "end").or_else(|| s(i, "endDateUtc")))?,
                    about: i.get("description").and_then(doc_text),
                    image: None,
                    details: None,
                    // A recurring show's slot, the same each time it airs.
                    key: s(i, "originalId").or_else(|| s(i, "id")).filter(|k| !k.is_empty()).map(str::to_owned),
                })
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const NTS_LIVE: &str = include_str!("testdata/shows-nts-live.json");
    const NTS_SCHEDULE: &str = include_str!("testdata/shows-nts-schedule-1.json");
    const BBC: &str = include_str!("testdata/shows-bbc-6music-2026-12-04.json");
    const RINSE: &str = include_str!("testdata/shows-rinse-schedule.json");
    const RADIOCULT: &str = include_str!("testdata/shows-radiocult-worldwide-fm.json");
    const WWFM: &str = include_str!("testdata/shows-worldwide-fm-schedule.html");
    const NTS_EPISODE: &str = include_str!("testdata/shows-nts-episode.json");

    fn at(s: &str) -> i64 {
        DateTime::parse_from_rfc3339(s).unwrap().timestamp_millis()
    }

    fn presets() -> Vec<(String, Option<Source>)> {
        super::super::presets().into_iter().map(|s| (s.name, source(&s.url))).collect()
    }

    #[test]
    fn each_preset_has_its_source() {
        let got = presets();
        assert_eq!(got[0].1, Some(Source::Rinse { mount: "https://admin.stream.rinse.fm/proxy/rinse_uk/stream".into() }));
        assert_eq!(got[1].1, Some(Source::Nts { channel: 1 }));
        assert_eq!(got[2].1, Some(Source::Nts { channel: 2 }));
        assert_eq!(got[3].1, Some(Source::Bbc { service: "bbc_6music".into() }));
        assert_eq!(got[4].1, Some(Source::Radiocult { station: "worldwide-fm".into() }));
        assert_eq!(source("https://as-hls-ww-live.akamaized.net/pool_904/live/ww/bbc_radio_one/bbc_radio_one.isml/bbc_radio_one-audio%3d96000.norewind.m3u8"), Some(Source::Bbc { service: "bbc_radio_one".into() }));
        assert_eq!(source("https://kioskradio.example/stream"), None);
        assert_eq!(source("https://api.radiocult.fm/stream"), None);
        assert_eq!(source("not a url"), None);
    }

    #[test]
    fn asks_for_the_hours_around_now() {
        let now = at("2026-12-04T10:45:00Z");
        let bbc = Source::Bbc { service: "bbc_6music".into() };
        assert_eq!(bbc.requests(now), ["https://rms.api.bbc.co.uk/v2/experience/inline/schedules/bbc_6music/2026-12-04"]);
        // Just after midnight: yesterday's too, for what the tape holds.
        assert_eq!(bbc.requests(at("2026-12-05T01:00:00Z")).len(), 2);
        // Late: tomorrow's too, for what's next.
        assert!(bbc.requests(at("2026-12-04T22:00:00Z"))[1].ends_with("/2026-12-05"));
        assert_eq!(
            Source::Radiocult { station: "worldwide-fm".into() }.requests(now),
            ["https://api.radiocult.fm/api/station/worldwide-fm/schedule?startDate=2026-12-03T00:00:00Z&endDate=2026-12-06T00:00:00Z", WWFM_PAGE]
        );
        // Another Radiocult station has no page of pictures.
        assert_eq!(Source::Radiocult { station: "other".into() }.requests(now).len(), 1);
        assert_eq!(Source::Nts { channel: 2 }.requests(now)[1], "https://www.nts.live/api/v2/radio/schedule/2");
    }

    #[test]
    fn reads_nts_live_and_schedule() {
        let src = Source::Nts { channel: 1 };
        let reqs = src.requests(0);
        let lineup = Lineup::from_responses(&src, [(reqs[0].as_str(), NTS_LIVE), (reqs[1].as_str(), NTS_SCHEDULE)]).unwrap();
        let now = at("2026-12-04T10:45:00Z");
        let on = lineup.on_at(now).unwrap();
        assert_eq!(on.title, "THE NTS BREAKFAST SHOW");
        assert_eq!(on.hosts.as_deref(), Some("404 Eros"));
        assert_eq!((on.start_ms, on.end_ms), (at("2026-12-04T09:00:00Z"), at("2026-12-04T11:00:00Z")));
        assert!(on.about.as_deref().unwrap().starts_with("Wake up with NTS"));
        assert!(on.image.as_deref().unwrap().starts_with("https://media") && on.image.as_deref().unwrap().contains("/800x800/"));
        let next = lineup.next_after(now).unwrap();
        assert_eq!((next.title.as_str(), next.hosts.as_deref()), ("SOUP TO NUTS", Some("Maï-Linh")));
        // Entities decoded, and a rerun stays one.
        let lucky = lineup.shows.iter().find(|s| s.start_ms == at("2026-12-05T01:00:00Z")).unwrap();
        assert_eq!((lucky.title.as_str(), lucky.hosts.as_deref()), ("I'm Feeling Lucky (R)", Some("umru")));
        // The schedule's earlier shows are there for the tape, one per start.
        assert!(lineup.on_at(at("2026-12-04T08:30:00Z")).is_some());
        let mut starts: Vec<_> = lineup.shows.iter().map(|s| s.start_ms).collect();
        starts.dedup();
        assert_eq!(starts.len(), lineup.shows.len());
        // The other channel reads its own.
        let two = Lineup::from_responses(&Source::Nts { channel: 2 }, [(reqs[0].as_str(), NTS_LIVE)]).unwrap();
        assert_eq!(two.on_at(now).unwrap().title, "Claire Rousay (R)");
    }

    #[test]
    fn nts_later_shows_get_their_pictures_from_their_episodes() {
        let src = Source::Nts { channel: 1 };
        let reqs = src.requests(0);
        let first = [(reqs[0].as_str(), NTS_LIVE), (reqs[1].as_str(), NTS_SCHEDULE)];
        let lineup = Lineup::from_responses(&src, first).unwrap();
        let now = at("2026-12-04T11:30:00Z");
        // The show on and the next have theirs; the ones after are listed bare.
        let more = lineup.more_requests(now);
        assert_eq!(more.len(), 8);
        assert_eq!(more[0], "https://www.nts.live/api/v2/shows/guests/episodes/fierceness-academy-w-dj-miss-parker-4th-december-2026");
        let at_13 = at("2026-12-04T13:00:00Z");
        assert!(lineup.shows.iter().find(|s| s.start_ms == at_13).unwrap().image.is_none());
        let filled = Lineup::from_responses(&src, first.into_iter().chain([(more[0].as_str(), NTS_EPISODE)])).unwrap();
        let s = filled.shows.iter().find(|s| s.start_ms == at_13).unwrap();
        assert_eq!(s.title, "Fierceness Academy");
        assert!(s.image.as_deref().unwrap().contains("/800x800/"));
        assert!(s.about.as_deref().unwrap().starts_with("A lesson in fierceness"));
        assert_eq!(filled.shows.len(), lineup.shows.len());
        assert_eq!(filled.more_requests(now).len(), 8);
        assert!(!filled.more_requests(now).contains(&more[0]));
        // Only NTS's own addresses are followed.
        assert!(!is_nts_episode("https://example.com/api/v2/shows/x/episodes/y"));
    }

    #[test]
    fn reads_bbc_schedules() {
        let src = Source::Bbc { service: "bbc_6music".into() };
        let lineup = Lineup::from_responses(&src, [("x", BBC)]).unwrap();
        assert_eq!(lineup.shows.len(), 16);
        let on = lineup.on_at(at("2026-12-04T10:45:00Z")).unwrap();
        assert_eq!(on.title, "Lauren Laverne");
        assert_eq!(on.end_ms, at("2026-12-04T13:00:00Z"));
        assert!(on.about.as_deref().is_some_and(|a| !a.is_empty()));
        assert_eq!(on.image.as_deref(), Some("https://ichef.bbci.co.uk/images/ic/640x640/p0m53ld7.jpg"));
        let next = lineup.next_after(at("2026-12-04T10:45:00Z")).unwrap();
        assert_eq!(next.title, "Craig Charles");
        // Every show in the day's schedule has its own.
        assert!(next.image.as_deref().is_some_and(|i| i != on.image.as_deref().unwrap()));
        assert!(lineup.shows.iter().all(|s| s.image.is_some()));
    }

    #[test]
    fn reads_rinse_by_channel() {
        let uk = Source::Rinse { mount: "https://admin.stream.rinse.fm/proxy/rinse_uk/stream".into() };
        let lineup = Lineup::from_responses(&uk, [("x", RINSE)]).unwrap();
        let now = at("2026-12-04T11:30:00Z");
        let on = lineup.on_at(now).unwrap();
        assert_eq!(on.title, "Uncle Dugs");
        assert_eq!(on.end_ms, at("2026-12-04T14:00:00Z"));
        assert_eq!(lineup.next_after(now).unwrap().title, "Eliza Rose");
        assert!(lineup.next_after(now).unwrap().about.is_some());
        // No picture of the episode: its show's.
        assert_eq!(on.image.as_deref(), Some("https://image.rinse.fm/_/DSC04866-Uncle-Dugs.jpg?w=640&h=640"));
        // The episode's own, ahead of its show's.
        assert_eq!(lineup.next_after(now).unwrap().image.as_deref(), Some("https://image.rinse.fm/_/Maya-Aska-Eliza-Rose-Press-1-Sasha-Sinkler.jpg?w=640&h=640"));
        assert_eq!(rinse_image(&serde_json::json!({"featuredImage": [{"filename": "a b#c.jpg"}]})).as_deref(), Some("https://image.rinse.fm/_/a%20b%23c.jpg?w=640&h=640"));
        // Kool FM's own shows aren't on the UK channel; the shared one is on both.
        assert!(lineup.shows.iter().all(|s| !s.title.starts_with("Nonstop")));
        let kool = Lineup::from_responses(&Source::Rinse { mount: "https://admin.stream.rinse.fm/proxy/kool/stream".into() }, [("x", RINSE)]).unwrap();
        assert!(kool.shows.iter().any(|s| s.title.starts_with("Nonstop")));
        assert_eq!(kool.on_at(now).unwrap().title, "Uncle Dugs");
    }

    #[test]
    fn rinse_times_are_london_times() {
        // Summer: 23:00 in London is 22:00 UTC.
        assert_eq!(rinse_start("X - 05/07/2026 - 23:00", None, None), Some(at("2026-07-05T22:00:00Z")));
        assert_eq!(rinse_start("X - 05/12/2026 - 23:00", None, None), Some(at("2026-12-05T23:00:00Z")));
        // Without them in the title: the listed day and time.
        assert_eq!(rinse_start("X", Some("2026-07-04T23:00:00+00:00"), Some("2026-12-04T09:30:00+00:00")), Some(at("2026-07-05T08:30:00Z")));
        assert!(is_bst(at("2026-03-29T01:00:00Z")) && !is_bst(at("2026-03-29T00:59:00Z")));
        assert!(is_bst(at("2026-10-25T00:59:00Z")) && !is_bst(at("2026-10-25T01:00:00Z")));
    }

    #[test]
    fn reads_radiocult_schedules() {
        let src = Source::Radiocult { station: "worldwide-fm".into() };
        let lineup = Lineup::from_responses(&src, [("x", RADIOCULT)]).unwrap();
        let on = lineup.on_at(at("2026-12-04T10:45:00Z")).unwrap();
        assert_eq!(on.title, "Miche");
        assert_eq!(on.end_ms, at("2026-12-04T12:00:00Z"));
        let next = lineup.next_after(at("2026-12-04T10:45:00Z")).unwrap();
        assert_eq!((next.title.as_str(), next.hosts.as_deref()), ("Live from Total Refreshment Centre: Lex Blondin (R)", Some("Soweto Kinch")));
        // An empty description is none.
        assert!(lineup.shows.iter().all(|s| s.about.as_deref() != Some("")));
        // No pictures from Radiocult.
        assert!(on.image.is_none());
    }

    #[test]
    fn worldwide_fm_pictures_come_from_its_schedule_page() {
        let src = Source::Radiocult { station: "worldwide-fm".into() };
        let page = wwfm_page(WWFM).unwrap();
        assert_eq!(page.len(), 12);
        let miche = page.iter().find(|s| s.start_ms == at("2026-12-04T10:00:00Z")).unwrap();
        assert_eq!(miche.title, "Miche (Live From DJOON)");
        assert_eq!(miche.image.as_deref(), Some("https://imgix.cosmicjs.com/bb4df7a0-ed7d-11f1-97b9-f5c2b3a34b21-20261204-miche-Live-From-DJOON.jpg?w=640&h=640&fit=crop"));
        let reqs = src.requests(at("2026-12-04T10:45:00Z"));
        let lineup = Lineup::from_responses(&src, [(reqs[0].as_str(), RADIOCULT), (reqs[1].as_str(), WWFM)]).unwrap();
        // Radiocult's show, with the page's picture; the page's own title and its shows
        // Radiocult doesn't have stay out.
        let on = lineup.on_at(at("2026-12-04T10:45:00Z")).unwrap();
        assert_eq!(on.title, "Miche");
        assert_eq!(on.image, miche.image);
        assert_eq!(lineup, {
            let mut alone = Lineup::from_responses(&src, [(reqs[0].as_str(), RADIOCULT)]).unwrap();
            alone.shows.iter_mut().for_each(|s| s.image = lineup.shows.iter().find(|l| l.start_ms == s.start_ms).unwrap().image.clone());
            alone
        });
        // A page without its schedule is none; Radiocult's schedule still is.
        assert!(wwfm_page("<html></html>").is_none());
        assert!(Lineup::from_responses(&src, [(reqs[0].as_str(), RADIOCULT), (reqs[1].as_str(), "<html>")]).is_ok());
        assert_eq!(doc_text(&serde_json::json!({"type":"doc","content":[{"type":"paragraph","content":[{"type":"text","text":"Deep cuts"}]},{"type":"paragraph","content":[{"type":"text","text":"and more"}]}]})).as_deref(), Some("Deep cuts and more"));
    }

    #[test]
    fn each_show_has_its_id_at_the_station() {
        let nts = Source::Nts { channel: 1 };
        let reqs = nts.requests(0);
        let lineup = Lineup::from_responses(&nts, [(reqs[0].as_str(), NTS_LIVE), (reqs[1].as_str(), NTS_SCHEDULE)]).unwrap();
        assert_eq!(lineup.on_at(at("2026-12-04T10:45:00Z")).unwrap().key.as_deref(), Some("breakfast"));
        assert!(lineup.shows.iter().all(|s| s.key.is_some()));
        assert_eq!(nts_episode(&serde_json::from_str(NTS_EPISODE).unwrap()).unwrap().key.as_deref(), Some("guests"));
        let bbc = Lineup::from_responses(&Source::Bbc { service: "bbc_6music".into() }, [("x", BBC)]).unwrap();
        assert_eq!(bbc.shows.iter().find(|s| s.title == "6 Music's Jukebox").unwrap().key.as_deref(), Some("b00rz6v1"));
        let kool = Lineup::from_responses(&Source::Rinse { mount: "https://admin.stream.rinse.fm/proxy/kool/stream".into() }, [("x", RINSE)]).unwrap();
        assert_eq!(kool.shows.iter().find(|s| s.title == "Teej").unwrap().key.as_deref(), Some("teej"));
        let wwfm = Lineup::from_responses(&Source::Radiocult { station: "worldwide-fm".into() }, [("x", RADIOCULT)]).unwrap();
        assert_eq!(wwfm.shows[0].key.as_deref(), Some("0e22e8a6-0120-45ca-9ec7-af1a733648b1"));
        assert_eq!(Source::Nts { channel: 2 }.network(), Source::Nts { channel: 1 }.network());
        assert_ne!(Source::Radiocult { station: "a".into() }.network(), Source::Radiocult { station: "b".into() }.network());
    }

    #[test]
    fn junk_reads_as_nothing() {
        let src = Source::Nts { channel: 1 };
        assert!(src.parse("https://www.nts.live/api/v2/live", "<!doctype html>").is_err());
        assert!(Lineup::from_responses(&src, [("https://www.nts.live/api/v2/live", "{}")]).is_err());
        // One response failing still leaves the other's.
        assert!(Lineup::from_responses(&src, [("https://www.nts.live/api/v2/live", "oops"), ("https://www.nts.live/api/v2/radio/schedule/1", NTS_SCHEDULE)]).is_ok());
    }

    #[test]
    fn cleans_titles() {
        assert_eq!(clean("UP YA ARCHIVES w/ Tim Reaper &amp; Harmony"), "UP YA ARCHIVES w/ Tim Reaper & Harmony");
        assert_eq!(clean("<h3>Let NTS  brighten</h3>\n<p>up</p>"), "Let NTS brighten up");
        assert_eq!(clean("a < b & c"), "a < b & c");
        assert_eq!(split_hosts("PLATOS COMBINADOS W/ JOE COTCH"), ("PLATOS COMBINADOS".into(), Some("JOE COTCH".into())));
        assert_eq!(split_hosts("dj vodka"), ("dj vodka".into(), None));
        assert_eq!(split_hosts("w/ nobody"), ("w/ nobody".into(), None));
    }

    #[test]
    fn worldwide_fm_page_stands_in_when_radiocult_fails() {
        let src = Source::Radiocult { station: "worldwide-fm".into() };
        let reqs = src.requests(at("2026-12-04T10:45:00Z"));
        // Radiocult down (an error page, or nothing at all): the page's own shows, with
        // their pictures, rather than none.
        for radiocult in [Some("<html>502 Bad Gateway</html>"), None] {
            let responses: Vec<(&str, &str)> = radiocult.map(|b| (reqs[0].as_str(), b)).into_iter().chain([(reqs[1].as_str(), WWFM)]).collect();
            let lineup = Lineup::from_responses(&src, responses).unwrap();
            assert_eq!(lineup.shows.len(), 12);
            let on = lineup.on_at(at("2026-12-04T10:45:00Z")).unwrap();
            assert_eq!(on.title, "Miche (Live From DJOON)");
            assert!(on.image.as_deref().unwrap().starts_with("https://imgix.cosmicjs.com/"));
        }
        // Radiocult up but with nothing on: the page's shows still.
        let lineup = Lineup::from_responses(&src, [(reqs[0].as_str(), r#"{"schedules":[]}"#), (reqs[1].as_str(), WWFM)]).unwrap();
        assert_eq!(lineup.shows.len(), 12);
        // An empty schedule and no page is an empty line-up, read.
        assert!(Lineup::from_responses(&src, [(reqs[0].as_str(), r#"{"schedules":[]}"#)]).unwrap().shows.is_empty());
        // Both down is none.
        assert!(Lineup::from_responses(&src, [(reqs[0].as_str(), "oops"), (reqs[1].as_str(), "<html>")]).is_err());
    }

    #[test]
    fn worldwide_fm_page_finds_its_schedule_past_another_mention() {
        let real = wwfm_page(WWFM).unwrap();
        // The name in a script's address before any data, and an earlier chunk of data
        // with an empty list and one that isn't a list: the episodes are still found.
        let decoys = [
            r#"<script src="/_next/static/chunks/scheduleItems-4f2a.js"></script>"#,
            r#"<script>self.__next_f.push([1,"{\"scheduleItems\":[]}"])</script>"#,
            r#"<script>self.__next_f.push([1,"[\"$\",\"$L1\",null,{\"scheduleItems\":\"$undefined\"}]"])</script>"#,
            r#"<script>self.__next_f.push([1,"{\"scheduleItems\":[{\"name\":\"no times\"}]}"])</script>"#,
        ];
        for decoy in decoys {
            let html = WWFM.replacen("<script", &format!("{decoy}<script"), 1);
            assert!(html.find(decoy).unwrap() < html.find("\\\"scheduleItems\\\":[{\\\"show_key").unwrap());
            assert_eq!(wwfm_page(&html).as_ref(), Some(&real), "{decoy}");
        }
    }

    #[test]
    fn nts_live_has_the_last_word_whatever_comes_back_first() {
        let src = Source::Nts { channel: 1 };
        let reqs = src.requests(0);
        let now = at("2026-12-04T10:45:00Z");
        // A schedule that hasn't caught up: another show in the live one's slot, and one
        // straddling the next show's start.
        let mut stale: Value = serde_json::from_str(NTS_SCHEDULE).unwrap();
        let day = stale["results"].as_array_mut().unwrap().iter_mut().find(|d| d.to_string().contains("2026-12-04T09:00:00Z")).unwrap();
        let broadcasts = day["broadcasts"].as_array_mut().unwrap();
        let slot = broadcasts.iter_mut().find(|b| s(b, "start_timestamp").is_some_and(|t| time_ms(Some(t)) == Some(at("2026-12-04T09:00:00Z")))).unwrap();
        slot["broadcast_title"] = "STALE SHOW".into();
        let mut straddle = slot.clone();
        straddle["broadcast_title"] = "STALE STRADDLE".into();
        straddle["start_timestamp"] = "2026-12-04T10:30:00Z".into();
        straddle["end_timestamp"] = "2026-12-04T11:30:00Z".into();
        broadcasts.push(straddle);
        let stale = stale.to_string();
        for order in [[(reqs[1].as_str(), stale.as_str()), (reqs[0].as_str(), NTS_LIVE)], [(reqs[0].as_str(), NTS_LIVE), (reqs[1].as_str(), stale.as_str())]] {
            let lineup = Lineup::from_responses(&src, order).unwrap();
            assert_eq!(lineup.on_at(now).unwrap().title, "THE NTS BREAKFAST SHOW");
            assert_eq!(lineup.next_after(now).unwrap().title, "SOUP TO NUTS");
            assert!(lineup.shows.iter().all(|s| !s.title.starts_with("STALE")));
            // The schedule's earlier hours are still there for the tape.
            assert!(lineup.on_at(at("2026-12-04T08:30:00Z")).is_some());
        }
    }

    #[test]
    fn a_show_before_the_live_one_ends_where_it_begins() {
        let src = Source::Nts { channel: 1 };
        let reqs = src.requests(0);
        // The schedule runs its 08:00 show on to 09:30; the live listing has its own from
        // 09:00. The earlier show stays on the tape, until 09:00.
        let mut stale: Value = serde_json::from_str(NTS_SCHEDULE).unwrap();
        let day = stale["results"].as_array_mut().unwrap().iter_mut().find(|d| d.to_string().contains("2026-12-04T09:00:00Z")).unwrap();
        let broadcasts = day["broadcasts"].as_array_mut().unwrap();
        broadcasts.retain(|b| s(b, "start_timestamp").and_then(|t| time_ms(Some(t))) != Some(at("2026-12-04T09:00:00Z")));
        let early = broadcasts.iter_mut().find(|b| s(b, "end_timestamp").and_then(|t| time_ms(Some(t))) == Some(at("2026-12-04T09:00:00Z"))).unwrap();
        early["broadcast_title"] = "EARLY RUNS ON".into();
        early["end_timestamp"] = "2026-12-04T09:30:00Z".into();
        let early_start = time_ms(s(early, "start_timestamp")).unwrap();
        let stale = stale.to_string();
        for order in [[(reqs[1].as_str(), stale.as_str()), (reqs[0].as_str(), NTS_LIVE)], [(reqs[0].as_str(), NTS_LIVE), (reqs[1].as_str(), stale.as_str())]] {
            let lineup = Lineup::from_responses(&src, order).unwrap();
            let early = lineup.shows.iter().find(|s| s.title == "EARLY RUNS ON").expect("the earlier show is kept");
            assert_eq!((early.start_ms, early.end_ms), (early_start, at("2026-12-04T09:00:00Z")));
            assert_eq!(lineup.on_at(at("2026-12-04T09:15:00Z")).unwrap().title, "THE NTS BREAKFAST SHOW");
            assert_eq!(lineup.on_at(at("2026-12-04T08:45:00Z")).unwrap().title, "EARLY RUNS ON");
        }
    }

    #[test]
    fn episode_details_are_known_by_their_alias() {
        assert_eq!(episode_alias("https://www.nts.live/api/v2/shows/guests/episodes/fierceness-academy-4th-december-2026"), Some("fierceness-academy-4th-december-2026"));
        assert_eq!(episode_alias("https://www.nts.live/api/v2/live"), None);
        assert_eq!(episode_alias("https://example.com/api/v2/shows/x/episodes/y"), None);
    }

    /// London's clock for the tests, without a time zone database: GMT, and BST in summer.
    #[derive(Clone, Copy, Debug)]
    struct London;

    impl TimeZone for London {
        type Offset = chrono::FixedOffset;
        fn from_offset(_: &chrono::FixedOffset) -> Self {
            London
        }
        fn offset_from_local_date(&self, local: &NaiveDate) -> chrono::MappedLocalTime<chrono::FixedOffset> {
            self.offset_from_local_datetime(&local.and_hms_opt(0, 0, 0).unwrap())
        }
        fn offset_from_local_datetime(&self, local: &NaiveDateTime) -> chrono::MappedLocalTime<chrono::FixedOffset> {
            let fits: Vec<chrono::FixedOffset> = [0, 3_600]
                .into_iter()
                .filter_map(chrono::FixedOffset::east_opt)
                .filter(|o| self.offset_from_utc_datetime(&(*local - chrono::TimeDelta::seconds(i64::from(o.local_minus_utc())))) == *o)
                .collect();
            match fits[..] {
                [one] => chrono::MappedLocalTime::Single(one),
                [a, b] => chrono::MappedLocalTime::Ambiguous(b, a),
                _ => chrono::MappedLocalTime::None,
            }
        }
        fn offset_from_utc_date(&self, utc: &NaiveDate) -> chrono::FixedOffset {
            self.offset_from_utc_datetime(&utc.and_hms_opt(0, 0, 0).unwrap())
        }
        fn offset_from_utc_datetime(&self, utc: &NaiveDateTime) -> chrono::FixedOffset {
            chrono::FixedOffset::east_opt(if is_bst(utc.and_utc().timestamp_millis()) { 3_600 } else { 0 }).unwrap()
        }
    }

    #[test]
    fn today_ends_at_local_midnight_on_the_days_the_clocks_change() {
        let end = |now: &str| day_end_ms(&London, at(now)).unwrap();
        // An ordinary winter day, and summer's: midnight in London.
        assert_eq!(end("2026-12-04T10:45:00Z"), at("2026-12-05T00:00:00Z"));
        assert_eq!(end("2026-07-04T10:45:00Z"), at("2026-07-04T23:00:00Z"));
        // Just after midnight in summer is already the next day.
        assert_eq!(end("2026-07-04T23:30:00Z"), at("2026-07-05T23:00:00Z"));
        // The clocks go forward: a 23-hour day, ending at midnight BST, 23:00 UTC (a
        // fixed 24 hours from its start would run on to 01:00).
        assert_eq!(end("2026-03-29T00:30:00Z"), at("2026-03-29T23:00:00Z"));
        assert_eq!(end("2026-03-29T20:00:00Z"), at("2026-03-29T23:00:00Z"));
        // The clocks go back: a 25-hour day, ending at midnight GMT (a fixed 24 hours
        // would end it at 23:00).
        assert_eq!(end("2026-10-24T23:30:00Z"), at("2026-10-26T00:00:00Z"));
        assert_eq!(end("2026-10-25T22:30:00Z"), at("2026-10-26T00:00:00Z"));
    }

    #[test]
    fn the_rest_of_today_then_tomorrows_apart() {
        let h = 3_600_000;
        let day = |d: &str| at(&format!("{d}T00:00:00Z"));
        // The 25-hour day the clocks go back: shows every two hours from 18:00 GMT.
        let base = day("2026-10-25") + 18 * h;
        let lineup = Lineup::new((0..6).map(|i| show(&format!("S{i}"), base + i * 2 * h, base + (i + 1) * 2 * h)));
        assert_eq!(day_end_ms(&London, base + 3 * h), Some(day("2026-10-26")));
        let titles = |v: Vec<&Show>| v.into_iter().map(|s| s.title.clone()).collect::<Vec<_>>();
        // At 19:00, three of today's left: those alone.
        let (today, tomorrow) = lineup.rest_of_day(&London, base + h, 6, 3);
        assert_eq!((titles(today), titles(tomorrow)), (vec!["S0".to_owned(), "S1".into(), "S2".into()], vec![]));
        // At 21:00: two of today's left (the one on, 22:00), and one of tomorrow's apart.
        let (today, tomorrow) = lineup.rest_of_day(&London, base + 3 * h, 6, 3);
        assert_eq!((titles(today), titles(tomorrow)), (vec!["S1".to_owned(), "S2".into()], vec!["S3".to_owned()]));
        let (today, tomorrow) = lineup.rest_of_day(&London, base + 5 * h, 6, 3);
        assert_eq!((titles(today), titles(tomorrow)), (vec!["S2".to_owned()], vec!["S3".to_owned(), "S4".into()]));
        // At 23:30 on the 23-hour spring day: midnight BST is 23:00 UTC, so 23:00 UTC's show
        // is tomorrow's.
        let spring = day("2026-03-29") + 20 * h;
        let lineup = Lineup::new((0..4).map(|i| show(&format!("P{i}"), spring + i * h, spring + (i + 1) * h)));
        let end = day_end_ms(&London, spring + 2 * h + h / 2).unwrap();
        let (today, tomorrow) = lineup.rest_of_day(&London, spring + 2 * h + h / 2, 6, 3);
        assert_eq!((titles(today), titles(tomorrow)), (vec!["P2".to_owned()], vec!["P3".to_owned()]));
        // A show running over midnight is today's.
        let late = Lineup::new([show("Late", end - h, end + h)]);
        assert_eq!(late.rest_of_day(&London, end - h / 2, 6, 3).0.len(), 1);
    }

    #[test]
    fn tomorrow_is_only_tomorrows_shows() {
        let h = 3_600_000;
        let day = |d: &str| at(&format!("{d}T00:00:00Z"));
        let titles = |v: Vec<&Show>| v.into_iter().map(|s| s.title.clone()).collect::<Vec<_>>();
        // Late on the 25-hour day the clocks go back, with nothing scheduled tomorrow (the
        // 26th) and shows again the day after: those aren't tomorrow's, so there's no
        // Tomorrow at all.
        let now = day("2026-10-25") + 23 * h;
        let after = day("2026-10-27") + 9 * h;
        let lineup = Lineup::new([show("Tonight", now - h, now + h / 2), show("Later", after, after + 2 * h), show("Later still", after + 2 * h, after + 4 * h)]);
        assert_eq!(lineup.rest_of_day(&London, now, 6, 3), (vec![&lineup.shows[0]], vec![]));
        // One the evening of the 26th is tomorrow's: the day after is still left out, and
        // tomorrow ends at its own midnight (00:00 GMT on the 27th).
        let evening = day("2026-10-26") + 23 * h;
        let lineup = Lineup::new([show("Tonight", now - h, now + h / 2), show("Tomorrow night", evening, evening + h), show("Later", after, after + 2 * h)]);
        let (today, tomorrow) = lineup.rest_of_day(&London, now, 6, 3);
        assert_eq!((titles(today), titles(tomorrow)), (vec!["Tonight".to_owned()], vec!["Tomorrow night".to_owned()]));
        // In summer, the day after tomorrow begins at 23:00 UTC, midnight BST.
        let summer = day("2026-07-04") + 21 * h;
        let lineup = Lineup::new([show("Tomorrow late", day("2026-07-05") + 22 * h, day("2026-07-05") + 23 * h), show("Day after", day("2026-07-05") + 23 * h, day("2026-07-06"))]);
        let (_, tomorrow) = lineup.rest_of_day(&London, summer, 6, 3);
        assert_eq!(titles(tomorrow), vec!["Tomorrow late".to_owned()]);
    }

    fn show(title: &str, start: i64, end: i64) -> Show {
        Show { title: title.into(), start_ms: start, end_ms: end, ..Default::default() }
    }

    #[test]
    fn merges_the_same_show_from_two_listings() {
        let rich = Show { about: Some("About".into()), ..show("A", 0, 10) };
        let plain = Show { hosts: Some("Host".into()), ..show("A (plain)", 0, 10) };
        let lineup = Lineup::new([rich, plain, show("B", 10, 20), show("", 20, 30), show("Bad", 30, 30)]);
        assert_eq!(lineup.shows.len(), 2);
        assert_eq!((lineup.shows[0].title.as_str(), lineup.shows[0].about.as_deref(), lineup.shows[0].hosts.as_deref()), ("A", Some("About"), Some("Host")));
    }

    #[test]
    fn now_next_and_the_hours_between() {
        let h = 3_600_000;
        let lineup = Lineup::new([show("A", 0, h), show("B", h, 3 * h), show("C", 4 * h, 5 * h)]);
        assert_eq!(lineup.on_at(h).unwrap().title, "B");
        assert_eq!(lineup.next_after(h).unwrap().title, "C");
        // Between shows: none on, the next to start.
        assert!(lineup.on_at(3 * h + 1).is_none());
        assert_eq!(lineup.next_after(3 * h + 1).unwrap().title, "C");
        assert!(lineup.next_after(4 * h + 1).is_none());
        let titles: Vec<_> = lineup.between(h / 2, 4 * h).map(|s| s.title.as_str()).collect();
        assert_eq!(titles, ["A", "B"]);
    }

    #[test]
    fn refreshes_near_show_boundaries_and_otherwise_every_few_minutes() {
        let min = 60_000;
        let lineup = Lineup::new([show("A", 0, 60 * min), show("B", 60 * min, 120 * min), show("C", 180 * min, 240 * min)]);
        // Mid-show: the usual interval.
        assert_eq!(lineup.refresh_at(10 * min), 10 * min + REFRESH_MS);
        // Near the end: just after it.
        assert_eq!(lineup.refresh_at(55 * min), 60 * min + SETTLE_MS);
        // Right at it: not at once again.
        assert_eq!(lineup.refresh_at(60 * min + SETTLE_MS - 1), 60 * min + SETTLE_MS - 1 + REFRESH_MS);
        assert_eq!(lineup.refresh_at(119 * min + 50_000), 119 * min + 50_000 + SOONEST_MS);
        // Between shows: when the next starts.
        assert_eq!(lineup.refresh_at(175 * min), 180 * min + SETTLE_MS);
        // Nothing known: the usual interval.
        assert_eq!(Lineup::default().refresh_at(0), REFRESH_MS);
        assert_eq!(retry_in_ms(1), 60_000);
        assert_eq!(retry_in_ms(2), 120_000);
        assert_eq!(retry_in_ms(20), REFRESH_MS);
    }
}
