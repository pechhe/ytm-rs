//! Following shows: which shows are followed, which airings in the stations' schedules
//! are theirs, and the local alerts each app keeps scheduled for them.
//!
//! A show is one series within its station's network (both NTS channels, the BBC, Rinse's
//! channels, one Radiocult station), told apart by [`series_id`]: the provider's own
//! stable ID for the series where it has one (the BBC's brand or series PID, Rinse's show
//! slug, Radiocult's recurring slot), and its title without who presents it where it has
//! none. NTS's IDs are its hosts', not its series' ("The Early Bird Show w/ Maria
//! Somerville" and "… w/ Jack Rollo" have an ID each, and an airing is sometimes listed
//! under another show's), so an NTS series is its title. A follow's ID is its series',
//! and an airing is the follow's when their series IDs are equal: one show followed on
//! two devices is one follow, and unfollowing it on either ends it.
//!
//! Each app fetches [`Source::ahead_requests`] for the stations with followed shows,
//! reads them into [`Schedule`]s and passes them to [`plan`]; [`Plan::reconcile`] then
//! says which of the alerts it has pending to cancel and which to add. An alert's ID
//! changes whenever what it says or when it fires changes, so moved or renamed airings
//! are replaced, never doubled; and it says which follow and station it's for, so only
//! what was read, completely, cancels an alert, and an unfollow always does.

use serde::{Deserialize, Serialize};

use super::shows::{Lineup, Show, Source, split_hosts};

/// What every alert's ID starts with, so other notifications are left alone.
pub const ALERT_PREFIX: &str = "radio-alert:";
/// How far ahead of a show the heads-up comes.
pub const HEADS_UP_MS: i64 = 5 * 60_000;
/// The most local notifications iOS keeps pending for an app.
pub const IOS_PENDING_MAX: usize = 64;

/// A followed show, or one that was (`following` false), kept so an unfollow reaches the
/// other device through the sync snapshot rather than the follow coming back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Follow {
    /// Its series' ID, as [`series_id`] has it: the same show followed twice, here or on
    /// another device, is one follow.
    pub id: String,
    pub network: String,
    /// The series' own ID at its station, where the provider has a stable one (not NTS).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// Its title, as [`title_key`] has it.
    pub title_key: String,
    /// Its title as shown, without who presents it.
    pub title: String,
    /// The station it was followed on.
    pub station_url: String,
    pub station_name: String,
    /// When it was followed or unfollowed, in ms since the epoch: the later wins in a sync.
    pub updated_at_ms: i64,
    pub following: bool,
}

/// Whether `network`'s show IDs name a series, the same for each of its episodes whoever
/// presents them. NTS's name the host's show instead (see the module's docs).
fn has_series_ids(network: &str) -> bool {
    network != "nts"
}

/// The series an airing on a station of `network` is of: `<network>:<its ID>` where the
/// provider has a stable series ID, else `<network>:title:<title key>`.
pub fn series_id(network: &str, show: &Show) -> String {
    let key = series_key(network, show.key.as_deref());
    series_id_of(network, key, &title_key(&show.title))
}

fn series_key<'a>(network: &str, key: Option<&'a str>) -> Option<&'a str> {
    key.filter(|k| has_series_ids(network) && !k.is_empty())
}

fn series_id_of(network: &str, key: Option<&str>, title_key: &str) -> String {
    match key {
        Some(k) => format!("{network}:{k}"),
        None => format!("{network}:title:{title_key}"),
    }
}

impl Follow {
    /// Following `show` on the station streaming from `station_url`: none for a station
    /// without a schedule.
    pub fn new(station_url: &str, station_name: &str, show: &Show, now_ms: i64) -> Option<Self> {
        let network = super::shows::source(station_url)?.network();
        let title = split_hosts(&show.title).0;
        let title = title.strip_suffix("(R)").map_or(title.as_str(), str::trim_end).to_owned();
        let f = Self {
            id: String::new(),
            key: series_key(&network, show.key.as_deref()).map(str::to_owned),
            network,
            title_key: title_key(&show.title),
            title,
            station_url: station_url.into(),
            station_name: station_name.into(),
            updated_at_ms: now_ms,
            following: true,
        };
        Some(f.canonical())
    }

    /// As kept from now on: its ID its series', whatever an earlier version made it (an NTS
    /// follow was its host's show's).
    pub fn canonical(mut self) -> Self {
        self.key = series_key(&self.network, self.key.as_deref()).map(str::to_owned);
        self.id = series_id_of(&self.network, self.key.as_deref(), &self.title_key);
        self
    }

    /// Whether `show`, on a station of `network`, is this one.
    pub fn matches(&self, network: &str, show: &Show) -> bool {
        self.following && self.network == network && self.id == series_id(network, show)
    }
}

/// The follow `show` (on the station streaming from `station_url`) is of, if followed.
pub fn followed<'a>(follows: &'a [Follow], station_url: &str, show: &Show) -> Option<&'a Follow> {
    let network = super::shows::source(station_url)?.network();
    follows.iter().find(|f| f.matches(&network, show))
}

/// A show's title as compared: in lower case, without who presents it ("… w/ Host",
/// "… with Host"), a rerun's "(R)" or a special's " - Ten Year Special", in single spaces.
pub fn title_key(title: &str) -> String {
    let lower = split_hosts(title).0.to_lowercase();
    let mut t = lower.trim();
    loop {
        let before = t;
        t = t.strip_suffix("(r)").unwrap_or(t).trim_end();
        for cut in [" with ", " w/ ", " - ", " – ", " | "] {
            if let Some(i) = t.find(cut).filter(|&i| i > 0) {
                t = t[..i].trim_end();
            }
        }
        if t == before {
            break;
        }
    }
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `follows` with each one's ID its series' ([`Follow::canonical`]) and one per series:
/// the latest change, an unfollow winning a tie. In the order of each series' first.
pub fn canonical(follows: impl IntoIterator<Item = Follow>) -> Vec<Follow> {
    let mut out: Vec<Follow> = Vec::new();
    for f in follows.into_iter().map(Follow::canonical) {
        match out.iter_mut().find(|o| o.id == f.id) {
            Some(o) if later(&f, o) => *o = f,
            Some(_) => {}
            None => out.push(f),
        }
    }
    out
}

/// Whether `a` is a later change to its series than `b`.
pub fn later(a: &Follow, b: &Follow) -> bool {
    a.updated_at_ms > b.updated_at_ms || a.updated_at_ms == b.updated_at_ms && b.following && !a.following
}

/// Merges `incoming` follows (from the other device) into `mine`: per series, the later
/// change wins. What changed in `mine`.
pub fn merge(mine: &mut Vec<Follow>, incoming: &[Follow]) -> Vec<Follow> {
    let mut changed = Vec::new();
    *mine = canonical(std::mem::take(mine));
    for f in canonical(incoming.iter().cloned()) {
        match mine.iter_mut().find(|m| m.id == f.id) {
            Some(m) if later(&f, m) => {
                *m = f.clone();
                changed.push(f);
            }
            Some(_) => {}
            None => {
                mine.push(f.clone());
                changed.push(f);
            }
        }
    }
    changed
}

/// A station's shows ahead as read: what [`plan`] schedules from, and what says which of
/// the alerts pending for it are still right.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Schedule {
    #[serde(flatten)]
    pub lineup: Lineup,
    /// Every request for it was answered and read.
    #[serde(default)]
    pub complete: bool,
    /// Where it says what's on, so an airing missing there isn't on: see [`Self::spans`].
    /// Left out, it's worked out from the shows and `complete`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known: Option<Vec<(i64, i64)>>,
}

/// Shows further apart than this aren't taken to run on from one to the next.
const GAP_MS: i64 = 60_000;

impl Schedule {
    /// The shows from the responses to `requests` (a station's [`Source::ahead_requests`],
    /// or its line-up's [`Source::requests`]) made at `now_ms`: complete only if each
    /// request has a response, and each reads. What follows up on them (a later show's
    /// picture, say) has no say. A complete read says what's on from `now_ms` (or its first
    /// show, if that started before) to its last show's end, even where it has no show:
    /// nothing's on there.
    pub fn read<'a>(source: &Source, requests: &[String], responses: impl IntoIterator<Item = (&'a str, &'a str)> + Clone, now_ms: i64) -> Result<Self, String> {
        let complete = requests.iter().all(|r| responses.clone().into_iter().any(|(q, body)| q == r && source.parse(q, body).is_ok()));
        let mut read = Self { lineup: Lineup::from_responses(source, responses)?, complete, known: None };
        if complete {
            let shows = &read.lineup.shows;
            let end = shows.iter().map(|s| s.end_ms).max();
            read.known = Some(end.map(|end| vec![(shows[0].start_ms.min(now_ms), end)]).unwrap_or_default());
        }
        Ok(read)
    }

    /// Where it says what's on: as read ([`Self::read`]), else from its first show's start
    /// to its last's end if it's complete, else each run of shows one after another (a
    /// request that failed leaves a gap, and an alert in a gap stays).
    pub fn spans(&self) -> Vec<(i64, i64)> {
        if let Some(known) = &self.known {
            return known.clone();
        }
        let mut out: Vec<(i64, i64)> = Vec::new();
        for s in &self.lineup.shows {
            match out.last_mut() {
                Some(last) if self.complete || s.start_ms <= last.1 + GAP_MS => last.1 = last.1.max(s.end_ms),
                _ => out.push((s.start_ms, s.end_ms)),
            }
        }
        out
    }

    /// Whether it says what's on at `at_ms`.
    pub fn covers(&self, at_ms: i64) -> bool {
        self.spans().iter().any(|&(from, to)| from <= at_ms && at_ms < to)
    }

    /// `fresh`, a later read of the same station's shows (its schedule ahead again, or a
    /// line-up read for what's on now), taken in: in place of what this had where `fresh`
    /// says what's on ([`Self::spans`]), the rest kept as it was. Its `complete` is the
    /// later read's.
    pub fn overlay(&mut self, fresh: Schedule) {
        let spans = fresh.spans();
        let mut known = self.spans();
        known.extend(spans.iter().copied());
        known.sort_unstable();
        let mut merged: Vec<(i64, i64)> = Vec::new();
        for (from, to) in known {
            match merged.last_mut() {
                Some(last) if from <= last.1 => last.1 = last.1.max(to),
                _ => merged.push((from, to)),
            }
        }
        let mut shows = std::mem::take(&mut self.lineup.shows);
        shows.retain(|s| !spans.iter().any(|&(from, to)| from <= s.start_ms && s.start_ms < to));
        shows.extend(fresh.lineup.shows);
        *self = Self { lineup: Lineup::new(shows), complete: fresh.complete, known: Some(merged) };
    }
}

/// A station's shows ahead, for [`plan`].
pub struct Ahead<'a> {
    pub url: &'a str,
    pub name: &'a str,
    pub schedule: &'a Schedule,
}

/// One local notification: a followed show starting on a station, or about to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Alert {
    /// [`ALERT_PREFIX`], then the follow's and the station's (hashed), the show's start and
    /// whether it's the heads-up (see [`Pending`]), then a hash of the rest: it changes
    /// whenever any other field does.
    pub id: String,
    /// The follow it's for.
    #[serde(default)]
    pub follow_id: String,
    pub station_url: String,
    pub station_name: String,
    /// The show's title, without who presents it; `hosts` has them.
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hosts: Option<String>,
    pub start_ms: i64,
    /// When the notification shows: the show's start, or [`HEADS_UP_MS`] before it.
    pub fire_at_ms: i64,
    pub heads_up: bool,
}

impl Alert {
    fn new(follow: &Follow, station: &Ahead, show: &Show, heads_up: bool) -> Self {
        let fire_at_ms = if heads_up { show.start_ms - HEADS_UP_MS } else { show.start_ms };
        let mut alert = Alert {
            id: String::new(),
            follow_id: follow.id.clone(),
            station_url: station.url.into(),
            station_name: station.name.into(),
            title: show.title.clone(),
            hosts: show.hosts.clone(),
            start_ms: show.start_ms,
            fire_at_ms,
            heads_up,
        };
        let what = serde_json::to_string(&alert).unwrap_or_default();
        let head = Pending { follow: fnv1a(follow.id.as_bytes()), station: fnv1a(station.url.as_bytes()), start_ms: show.start_ms, heads_up };
        alert.id = format!("{}:{:016x}", head.id(), fnv1a(what.as_bytes()));
        alert
    }
}

/// What an alert's ID says of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pending {
    /// Its follow's ID and its station's address, hashed.
    follow: u64,
    station: u64,
    start_ms: i64,
    heads_up: bool,
}

impl Pending {
    fn id(&self) -> String {
        format!("{ALERT_PREFIX}{:016x}:{:016x}:{}:{}", self.follow, self.station, self.start_ms, if self.heads_up { "soon" } else { "on" })
    }

    /// One of the app's alert IDs; none for an ID made otherwise (by an earlier version).
    fn parse(id: &str) -> Option<Self> {
        let mut parts = id.strip_prefix(ALERT_PREFIX)?.split(':');
        let mut hex = || u64::from_str_radix(parts.next()?, 16).ok();
        let (follow, station) = (hex()?, hex()?);
        let start_ms = parts.next()?.parse().ok()?;
        let heads_up = match parts.next()? {
            "soon" => true,
            "on" => false,
            _ => return None,
        };
        let _what = parts.next()?;
        parts.next().is_none().then_some(Self { follow, station, start_ms, heads_up })
    }
}

/// FNV-1a: a hash that stays the same from run to run and build to build.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

/// The alerts to have scheduled, and what says which pending ones are wrong.
#[derive(Clone, Debug, Default)]
pub struct Plan {
    /// Soonest first, at most the cap.
    pub alerts: Vec<Alert>,
    /// The follows followed, hashed.
    following: Vec<u64>,
    heads_up: bool,
    /// Each station read's address, hashed, and where its schedule says what's on.
    covered: Vec<(u64, Vec<(i64, i64)>)>,
}

/// The alerts to have scheduled at `now_ms`, soonest first and at most `cap` of them: one
/// as each followed show starts and, with `heads_up`, one [`HEADS_UP_MS`] before. One per
/// station and start; none for a moment already past.
pub fn plan(follows: &[Follow], stations: &[Ahead], now_ms: i64, heads_up: bool, cap: usize) -> Plan {
    let mut out: Vec<Alert> = Vec::new();
    for station in stations {
        let Some(network) = super::shows::source(station.url).map(|s| s.network()) else { continue };
        for show in station.schedule.lineup.shows.iter().filter(|s| s.start_ms > now_ms) {
            let Some(follow) = follows.iter().find(|f| f.matches(&network, show)) else { continue };
            if heads_up && show.start_ms - HEADS_UP_MS > now_ms {
                out.push(Alert::new(follow, station, show, true));
            }
            out.push(Alert::new(follow, station, show, false));
        }
    }
    out.sort_by(|a, b| (a.fire_at_ms, !a.heads_up, &a.station_url, &a.id).cmp(&(b.fire_at_ms, !b.heads_up, &b.station_url, &b.id)));
    out.dedup_by(|a, b| a.id == b.id || a.station_url == b.station_url && a.start_ms == b.start_ms && a.heads_up == b.heads_up);
    out.truncate(cap);
    Plan {
        alerts: out,
        following: follows.iter().filter(|f| f.following).map(|f| fnv1a(f.id.as_bytes())).collect(),
        heads_up,
        covered: stations.iter().map(|st| (fnv1a(st.url.as_bytes()), st.schedule.spans())).collect(),
    }
}

/// What to change to go from the alerts pending to a [`Plan`]'s.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Changes {
    pub remove: Vec<String>,
    pub add: Vec<Alert>,
}

impl Plan {
    /// From the alerts `pending` (their IDs; others' are left alone): those of a show no
    /// longer followed go, and heads-ups once they're off, whatever was read. Otherwise
    /// one goes only if a station read says its airing isn't on then any more: one whose
    /// station wasn't read, or not that far, or not completely there, stays, so a read
    /// that failed never takes alerts away. Adds what's planned and not pending. (More
    /// than iOS's 64 pending, it keeps the soonest.)
    pub fn reconcile(&self, pending: &[String]) -> Changes {
        let remove = pending
            .iter()
            .filter(|id| id.starts_with(ALERT_PREFIX) && !self.alerts.iter().any(|w| &w.id == *id))
            .filter(|id| {
                let Some(p) = Pending::parse(id) else { return true };
                !self.following.contains(&p.follow)
                    || p.heads_up && !self.heads_up
                    || self.covered.iter().any(|(station, spans)| *station == p.station && spans.iter().any(|&(from, to)| from <= p.start_ms && p.start_ms < to))
            })
            .cloned()
            .collect();
        let mut add: Vec<Alert> = self.alerts.iter().filter(|w| !pending.contains(&w.id)).cloned().collect();
        add.dedup_by(|a, b| a.id == b.id);
        Changes { remove, add }
    }
}

/// When a followed show next starts, and where, for the Following list.
pub fn next_airing<'a>(follow: &Follow, stations: &'a [Ahead<'a>], now_ms: i64) -> Option<(&'a Ahead<'a>, &'a Show)> {
    stations
        .iter()
        .filter_map(|st| {
            let network = super::shows::source(st.url)?.network();
            let show = st.schedule.lineup.shows.iter().find(|s| s.end_ms > now_ms && follow.matches(&network, s))?;
            Some((st, show))
        })
        .min_by_key(|(_, s)| s.start_ms)
}

/// The stations whose schedules are worth reading for `follows`: those of a network with
/// a followed show, from `stations` (their addresses).
pub fn stations_to_read<'a>(follows: &[Follow], stations: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
    let mut out: Vec<&str> = stations
        .into_iter()
        .filter(|url| super::shows::source(url).is_some_and(|s| follows.iter().any(|f| f.following && f.network == s.network())))
        .collect();
    out.dedup();
    out
}

/// The source of a station, for callers holding only its address.
pub fn source_of(url: &str) -> Option<Source> {
    super::shows::source(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NTS1: &str = "https://stream-relay-geo.ntslive.net/stream";
    const NTS2: &str = "https://stream-relay-geo.ntslive.net/stream2";
    const SIX: &str = "https://as-hls-ww-live.akamaized.net/pool_904/live/ww/bbc_6music/bbc_6music.isml/bbc_6music-audio%3d96000.norewind.m3u8";
    const WWFM: &str = "https://worldwide-fm.radiocult.fm/stream";
    const H: i64 = 3_600_000;

    fn show(title: &str, key: Option<&str>, start: i64) -> Show {
        let (title, hosts) = split_hosts(title);
        Show { title, hosts, start_ms: start, end_ms: start + H, key: key.map(Into::into), ..Default::default() }
    }

    fn follow(url: &str, title: &str, key: Option<&str>) -> Follow {
        Follow::new(url, "NTS 1", &show(title, key, 0), 1).unwrap()
    }

    #[test]
    fn titles_compare_without_hosts_reruns_or_case() {
        assert_eq!(title_key("THE EARLY BIRD SHOW W/ MARIA SOMERVILLE"), "the early bird show");
        assert_eq!(title_key("The Early Bird Show w/ Jack Rollo"), "the early bird show");
        assert_eq!(title_key("THE EARLY BIRD SHOW W/ SPIRIT BLUE w/ Enya"), "the early bird show");
        assert_eq!(title_key("THE EARLY BIRD SHOW W/ PAM - Ten Year Special"), "the early bird show");
        assert_eq!(title_key("The Early Bird Show (R)"), "the early bird show");
        assert_eq!(title_key("Lunch with  Jane Doe"), "lunch");
        // "Presents:" is part of the show's name, not who presents it.
        assert_eq!(title_key("BRADLEY ZERO PRESENTS: RHYTHM SECTION"), "bradley zero presents: rhythm section");
        assert_eq!(title_key("Bradley Zero Presents: Rhythm Section"), title_key("BRADLEY ZERO PRESENTS: RHYTHM SECTION"));
        assert_ne!(title_key("Rhythm Section"), title_key("Bradley Zero Presents: Rhythm Section"));
        // A title that's only a host stays whole.
        assert_eq!(title_key("w/ nobody"), "w/ nobody");
    }

    #[test]
    fn early_bird_matches_every_host() {
        // NTS's IDs for it change with the host (from its schedule on 4 Dec 2026).
        let f = follow(NTS1, "THE EARLY BIRD SHOW W/ MARIA SOMERVILLE", Some("early-bird-show-maria-somerville"));
        assert_eq!(f.id, "nts:title:the early bird show");
        assert_eq!(f.key, None);
        assert_eq!((f.title.as_str(), f.title_key.as_str()), ("THE EARLY BIRD SHOW", "the early bird show"));
        for (title, key) in [
            ("THE EARLY BIRD SHOW W/ JACK ROLLO", "early-bird-show-jack-rollo"),
            ("THE EARLY BIRD SHOW W/ PAM - Ten Year Special", "early-bird-show-w-pam"),
            // Listed under another show's ID, but still the Early Bird Show.
            ("THE EARLY BIRD SHOW W/ MARIA SOMERVILLE", "the-breakfast-show-flo"),
        ] {
            assert!(f.matches("nts", &show(title, Some(key), 0)), "{title}");
        }
        // Another show, even under this host's ID.
        assert!(!f.matches("nts", &show("THE NTS BREAKFAST SHOW w/ 404 Eros", Some("early-bird-show-maria-somerville"), 0)));
        // Another network's show of the same name isn't it.
        assert!(!f.matches("bbc", &show("The Early Bird Show", None, 0)));
        // NTS 2 is the same network.
        assert!(followed(std::slice::from_ref(&f), NTS2, &show("The Early Bird Show w/ Someone New", Some("ebs-new"), 0)).is_some());
        // Unfollowed: matches nothing.
        let off = Follow { following: false, ..f };
        assert!(!off.matches("nts", &show("THE EARLY BIRD SHOW W/ JACK ROLLO", Some("early-bird-show-jack-rollo"), 0)));
    }

    /// NTS 1's schedule from 7 to 11 December 2026, as captured, to the fields read.
    const NTS1_AHEAD: &str = include_str!("testdata/shows-nts-schedule-1-ahead.json");

    #[test]
    fn a_captured_nts_schedule_tells_early_bird_from_breakfast() {
        let schedule = lineup(Lineup::from_responses(&source_of(NTS1).unwrap(), [("https://www.nts.live/api/v2/radio/schedule/1", NTS1_AHEAD)]).unwrap().shows);
        let early: Vec<&Show> = schedule.lineup.shows.iter().filter(|s| s.title.starts_with("THE EARLY BIRD SHOW")).collect();
        let flo: Vec<&Show> = schedule.lineup.shows.iter().filter(|s| s.key.as_deref() == Some("the-breakfast-show-flo")).collect();
        // Five hosts' IDs, and on 8 December an Early Bird listed under Flo's.
        assert_eq!(early.iter().filter_map(|s| s.key.as_deref()).collect::<std::collections::BTreeSet<_>>().len(), 5);
        assert!(flo.iter().any(|s| s.title.starts_with("THE EARLY BIRD SHOW")));
        // Every Early Bird host is one series, and Flo's Breakfast Show another.
        let series = |s: &Show| series_id("nts", s);
        assert!(early.iter().all(|s| series(s) == "nts:title:the early bird show"), "{:?}", early.iter().map(|s| series(s)).collect::<Vec<_>>());
        let breakfast = flo.iter().find(|s| s.title.contains("BREAKFAST")).unwrap();
        assert_eq!(series(breakfast), "nts:title:the nts breakfast show");

        // Following Flo's show plans none of the Early Bird's airings.
        let f = Follow::new(NTS1, "NTS 1", breakfast, 1).unwrap();
        let stations = [Ahead { url: NTS1, name: "NTS 1", schedule: &schedule }];
        let alerts = plan(&[f], &stations, 0, false, 64).alerts;
        assert!(!alerts.is_empty());
        assert!(alerts.iter().all(|a| a.title.to_uppercase().contains("BREAKFAST")), "{:?}", alerts.iter().map(|a| &a.title).collect::<Vec<_>>());
        // Following the Early Bird plans its every airing, whoever presents it.
        let f = Follow::new(NTS1, "NTS 1", early[0], 1).unwrap();
        let alerts = plan(&[f], &stations, 0, false, 64).alerts;
        assert_eq!(alerts.len(), early.len());
    }

    #[test]
    fn a_series_with_an_id_matches_by_it_alone() {
        // BBC: two programmes' PIDs, their titles alike up to " - ".
        let house = show("Night Shift - House", Some("b0011111"), 0);
        let jazz = show("Night Shift - Jazz", Some("b0022222"), H);
        let f = Follow::new(SIX, "BBC 6 Music", &house, 1).unwrap();
        assert_eq!(f.id, "bbc:b0011111");
        assert!(f.matches("bbc", &house));
        assert!(!f.matches("bbc", &jazz));
        // Renamed, by its PID still; without one, not by the title it shares.
        assert!(f.matches("bbc", &show("Night Shift: House Special", Some("b0011111"), 0)));
        assert!(!f.matches("bbc", &show("Night Shift - House", None, 0)));
        let l = lineup(vec![house.clone(), jazz]);
        assert_eq!(plan(&[f], &[Ahead { url: SIX, name: "6 Music", schedule: &l }], -1, false, 64).alerts.len(), 1);
        // Without IDs (Worldwide FM's fallback) the title alone.
        let w = Follow::new(WWFM, "Worldwide FM", &show("Miche (Live From DJOON)", None, 0), 1).unwrap();
        assert_eq!(w.id, "radiocult:worldwide-fm:title:miche (live from djoon)");
        assert!(w.matches("radiocult:worldwide-fm", &show("MICHE (LIVE FROM DJOON)", None, 0)));
        assert!(!w.matches("radiocult:worldwide-fm", &show("MICHE (LIVE FROM DJOON)", Some("slot"), 0)));
        assert!(Follow::new("https://example.com/stream", "X", &show("A", None, 0), 1).is_none());
    }

    #[test]
    fn one_series_followed_on_two_devices_is_one_follow() {
        // As an earlier version kept them: each by its host's NTS ID.
        let legacy = |key: &str, at: i64| Follow { id: format!("nts:{key}"), key: Some(key.into()), updated_at_ms: at, ..follow(NTS1, "The Early Bird Show", Some(key)) };
        let maria = legacy("early-bird-show-maria-somerville", 10);
        let jack = legacy("early-bird-show-jack-rollo", 20);
        assert_eq!(canonical([maria.clone(), jack.clone()]), [Follow { id: "nts:title:the early bird show".into(), key: None, ..jack.clone() }]);
        // Followed on the Mac and the phone, merged: one follow; unfollowed later on one,
        // the unfollow wins for both.
        let mut mac = vec![follow(NTS1, "THE EARLY BIRD SHOW W/ MARIA SOMERVILLE", Some("early-bird-show-maria-somerville"))];
        let phone = Follow { updated_at_ms: 5, ..follow(NTS1, "THE EARLY BIRD SHOW W/ JACK ROLLO", Some("early-bird-show-jack-rollo")) };
        assert_eq!(phone.id, mac[0].id);
        merge(&mut mac, std::slice::from_ref(&phone));
        assert_eq!(mac.len(), 1);
        let off = Follow { following: false, updated_at_ms: 6, ..mac[0].clone() };
        merge(&mut mac, &[off, legacy("early-bird-show-jack-rollo", 5)]);
        assert_eq!(mac.len(), 1);
        assert!(!mac[0].following);
        // A tie goes to the unfollow.
        let tie = Follow { following: true, ..mac[0].clone() };
        assert!(merge(&mut mac, &[tie]).is_empty());
    }

    /// A complete read of `shows`.
    fn lineup(shows: Vec<Show>) -> Schedule {
        Schedule { lineup: Lineup::new(shows), complete: true, known: None }
    }

    #[test]
    fn plans_an_alert_at_each_airing_soonest_first() {
        let now = 10 * H;
        let one = lineup(vec![
            show("THE EARLY BIRD SHOW W/ MARIA SOMERVILLE", Some("ebs-maria"), 9 * H),
            show("THE EARLY BIRD SHOW W/ JACK ROLLO", Some("ebs-jack"), 31 * H),
            show("SOMETHING ELSE", Some("else"), 32 * H),
            show("THE EARLY BIRD SHOW W/ PAM", Some("ebs-pam"), 55 * H),
        ]);
        let two = lineup(vec![show("Bradley Zero Presents: Rhythm Section", Some("rhythmsection"), 40 * H)]);
        let stations = [Ahead { url: NTS1, name: "NTS 1", schedule: &one }, Ahead { url: NTS2, name: "NTS 2", schedule: &two }];
        let follows = [follow(NTS1, "The Early Bird Show w/ Maria Somerville", Some("ebs-maria")), follow(NTS1, "BRADLEY ZERO PRESENTS: RHYTHM SECTION", Some("rhythmsection"))];
        let plan = plan(&follows, &stations, now, false, IOS_PENDING_MAX).alerts;
        let got: Vec<_> = plan.iter().map(|a| (a.station_name.as_str(), a.start_ms, a.heads_up)).collect();
        // The one on already isn't alerted; the rest in order, across both channels.
        assert_eq!(got, [("NTS 1", 31 * H, false), ("NTS 2", 40 * H, false), ("NTS 1", 55 * H, false)]);
        assert_eq!((plan[0].title.as_str(), plan[0].hosts.as_deref()), ("THE EARLY BIRD SHOW", Some("JACK ROLLO")));
        assert!(plan.iter().all(|a| a.id.starts_with(ALERT_PREFIX) && a.fire_at_ms == a.start_ms));
        // The same input plans the same IDs.
        assert_eq!(super::plan(&follows, &stations, now + 1, false, 64).alerts, plan);
    }

    #[test]
    fn heads_up_comes_five_minutes_before_unless_that_has_passed() {
        let now = 10 * H;
        let l = lineup(vec![show("X w/ A", Some("x"), now + 2 * 60_000), show("X w/ B", Some("x"), now + H)]);
        let stations = [Ahead { url: NTS1, name: "NTS 1", schedule: &l }];
        let plan = plan(&[follow(NTS1, "X", Some("x"))], &stations, now, true, 64).alerts;
        let got: Vec<_> = plan.iter().map(|a| (a.fire_at_ms - now, a.heads_up)).collect();
        assert_eq!(got, [(2 * 60_000, false), (H - HEADS_UP_MS, true), (H, false)]);
        assert_ne!(plan[1].id, plan[2].id);
    }

    #[test]
    fn two_follows_of_one_airing_alert_once() {
        let l = lineup(vec![show("THE EARLY BIRD SHOW W/ JACK ROLLO", Some("ebs-jack"), 2 * H)]);
        let stations = [Ahead { url: NTS1, name: "NTS 1", schedule: &l }];
        let follows = [follow(NTS1, "THE EARLY BIRD SHOW W/ MARIA", Some("ebs-maria")), follow(NTS1, "THE EARLY BIRD SHOW W/ JACK ROLLO", Some("ebs-jack"))];
        assert_eq!(plan(&follows, &stations, 0, false, 64).alerts.len(), 1);
    }

    #[test]
    fn keeps_the_soonest_within_the_cap() {
        // A daily show for a month, followed with heads-ups: 60 airings, 120 alerts.
        let l = lineup((1..=60).map(|d| show("Daily", Some("daily"), d * 24 * H)).collect());
        let stations = [Ahead { url: NTS1, name: "NTS 1", schedule: &l }];
        let plan = plan(&[follow(NTS1, "Daily", Some("daily"))], &stations, 0, true, IOS_PENDING_MAX).alerts;
        assert_eq!(plan.len(), IOS_PENDING_MAX);
        assert!(plan.windows(2).all(|w| w[0].fire_at_ms <= w[1].fire_at_ms));
        assert_eq!(plan.last().unwrap().start_ms, 32 * 24 * H);
        // A heads-up never goes without its show's own alert.
        assert!(plan.last().is_some_and(|a| !a.heads_up));
    }

    #[test]
    fn reconciles_by_id() {
        let now = 0;
        let mut shows = vec![show("A", Some("a"), H), show("A", Some("a"), 25 * H)];
        let l = lineup(shows.clone());
        let stations = [Ahead { url: NTS1, name: "NTS 1", schedule: &l }];
        let f = [follow(NTS1, "A", Some("a"))];
        let first = plan(&f, &stations, now, false, 64);
        // Nothing pending: all added. Someone else's notification stays.
        let c = first.reconcile(&["song-1".into()]);
        assert_eq!((c.add.len(), c.remove.len()), (2, 0));
        let pending: Vec<String> = first.alerts.iter().map(|a| a.id.clone()).chain(["song-1".into()]).collect();
        // The same again: nothing to do, so nothing doubles.
        assert_eq!(first.reconcile(&pending), Changes::default());
        // The second airing moves an hour: its old alert goes, the new one comes.
        shows[1].start_ms += H;
        shows[1].end_ms += H;
        let moved = lineup(shows.clone());
        let stations2 = [Ahead { url: NTS1, name: "NTS 1", schedule: &moved }];
        let second = plan(&f, &stations2, now, false, 64);
        let c = second.reconcile(&pending);
        assert_eq!(c.remove, [first.alerts[1].id.clone()]);
        assert_eq!(c.add.iter().map(|a| a.start_ms).collect::<Vec<_>>(), [26 * H]);
        // Someone else presenting it: replaced too.
        shows[0].hosts = Some("Guest".into());
        let changed = lineup(shows);
        let third = plan(&f, &[Ahead { url: NTS1, name: "NTS 1", schedule: &changed }], now, false, 64);
        assert_ne!(third.alerts[0].id, second.alerts[0].id);
        assert_eq!(third.reconcile(&pending).remove.len(), 2);
        // Unfollowed: every alert goes.
        let none = plan(&[Follow { following: false, ..f[0].clone() }], &stations2, now, false, 64);
        let c = none.reconcile(&pending);
        assert_eq!((c.add.len(), c.remove.len()), (0, 2));
        // Heads-up switched on: added beside the ones there.
        let with = plan(&f, &stations, now, true, 64);
        let c = with.reconcile(&pending);
        assert_eq!((c.add.len(), c.remove.len()), (2, 0));
        assert!(c.add.iter().all(|a| a.heads_up));
        // An earlier version's alert, its ID made otherwise: replaced.
        assert_eq!(first.reconcile(&["radio-alert:3600000:on:0123456789abcdef".into()]).remove.len(), 1);
    }

    #[test]
    fn alert_ids_say_whose_they_are() {
        let l = lineup(vec![show("A", Some("a"), H)]);
        let f = follow(NTS1, "A", Some("a"));
        let alerts = plan(std::slice::from_ref(&f), &[Ahead { url: NTS1, name: "NTS 1", schedule: &l }], 0, true, 64).alerts;
        let p: Vec<Pending> = alerts.iter().map(|a| Pending::parse(&a.id).unwrap()).collect();
        assert_eq!(p[0], Pending { follow: fnv1a(f.id.as_bytes()), station: fnv1a(NTS1.as_bytes()), start_ms: H, heads_up: true });
        assert!(!p[1].heads_up);
        assert_eq!(alerts[0].follow_id, f.id);
        for bad in ["radio-alert:1:on:2", "radio-alert:zz:00:1:on:2", "radio-alert:1:2:3:later:4", "radio-alert:1:2:3:on:4:5"] {
            assert_eq!(Pending::parse(bad), None, "{bad}");
        }
    }

    /// BBC 6 Music's schedule for a day as captured, and the next day's made from it.
    fn bbc_days() -> [(String, String); 2] {
        let day = include_str!("testdata/shows-bbc-6music-2026-12-04.json");
        let next = day.replace("2026-12-04", "2026-12-05").replace("2026-12-05T00:00", "2026-12-06T00:00");
        let url = |d: &str| format!("https://rms.api.bbc.co.uk/v2/experience/inline/schedules/bbc_6music/{d}");
        [(url("2026-12-04"), day.to_owned()), (url("2026-12-05"), next)]
    }

    #[test]
    fn a_partial_read_never_cancels() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-04T10:45:00Z").unwrap().timestamp_millis();
        let src = source_of(SIX).unwrap();
        // The week's eight days asked for; two answered.
        let requests = src.ahead_requests(now);
        let [d4, d5] = bbc_days();
        let read = |days: &[&(String, String)]| Schedule::read(&src, &requests, days.iter().map(|(r, b)| (r.as_str(), b.as_str())), now).unwrap();
        let two = read(&[&d4, &d5]);
        assert!(!two.complete);
        // Every request answered: complete.
        let all: Vec<(String, String)> = requests.iter().map(|r| (r.clone(), if r == &d5.0 { d5.1.clone() } else { d4.1.clone() })).collect();
        assert!(Schedule::read(&src, &requests, all.iter().map(|(r, b)| (r.as_str(), b.as_str())), now).unwrap().complete);

        // A programme on tomorrow followed, and its alert pending.
        let tomorrow = two.lineup.shows.iter().find(|s| s.start_ms > now + 86_400_000 && s.key.is_some()).unwrap().clone();
        let f = [Follow::new(SIX, "BBC 6 Music", &tomorrow, 1).unwrap()];
        let at = |s: &Schedule| plan(&f, &[Ahead { url: SIX, name: "6 Music", schedule: s }], now, false, 64);
        let pending: Vec<String> = at(&two).alerts.iter().map(|a| a.id.clone()).collect();
        assert!(pending.iter().any(|id| id.contains(&format!(":{}:", tomorrow.start_ms))));
        // Read again, tomorrow's request failing: today's shows read fine, but tomorrow's
        // alert stays.
        let one = read(&[&d4]);
        assert!(!one.covers(tomorrow.start_ms) && one.covers(now));
        let c = at(&one).reconcile(&pending);
        assert_eq!(c, Changes::default());
        // Tomorrow read, another programme on in its place: now it goes.
        let mut gone = two.clone();
        for s in gone.lineup.shows.iter_mut().filter(|s| s.start_ms == tomorrow.start_ms) {
            (s.title, s.key) = ("Something Else".into(), Some("p0000000".into()));
        }
        assert_eq!(at(&gone).reconcile(&pending).remove.len(), pending.iter().filter(|id| id.contains(&format!(":{}:", tomorrow.start_ms))).count());
        // Not read at all: nothing goes; unfollowed, it all goes all the same.
        assert!(plan(&f, &[], now, false, 64).reconcile(&pending).remove.is_empty());
        let off = [Follow { following: false, ..f[0].clone() }];
        assert_eq!(plan(&off, &[], now, false, 64).reconcile(&pending).remove, pending);
        // Heads-ups switched off go unread too.
        let heads: Vec<String> = plan(&f, &[Ahead { url: SIX, name: "6 Music", schedule: &two }], now, true, 64).alerts.iter().map(|a| a.id.clone()).collect();
        assert_eq!(plan(&f, &[], now, false, 64).reconcile(&heads).remove.len(), heads.len() / 2);
    }

    #[test]
    fn a_line_up_read_moves_an_airing() {
        // The schedule ahead, read in full; then the line-up read for what's on now says
        // the followed show starts an hour later.
        let now = 0;
        let before = Schedule {
            lineup: Lineup::new(vec![show("Breakfast", Some("b"), now), show("Followed", Some("f"), 3 * H), show("After", Some("x"), 4 * H)]),
            complete: true,
            known: None,
        };
        let f = [follow(NTS1, "Followed", Some("f"))];
        let at = |s: &Schedule| plan(&f, &[Ahead { url: NTS1, name: "NTS 1", schedule: s }], now, false, 64);
        let pending: Vec<String> = at(&before).alerts.iter().map(|a| a.id.clone()).collect();
        let mut breakfast = show("Breakfast", Some("b"), now);
        breakfast.end_ms = 4 * H;
        let on_air = Schedule { lineup: Lineup::new(vec![breakfast, show("Followed", Some("f"), 4 * H)]), complete: false, known: None };
        let mut after = before.clone();
        after.overlay(on_air);
        assert_eq!(after.lineup.shows.iter().map(|s| s.start_ms).collect::<Vec<_>>(), [now, 4 * H]);
        let c = at(&after).reconcile(&pending);
        assert_eq!(c.remove, pending);
        assert_eq!(c.add.iter().map(|a| a.start_ms).collect::<Vec<_>>(), [4 * H]);
        // A complete read replaces what was there where it says what's on; the rest stays.
        let mut whole = before.clone();
        whole.overlay(Schedule { known: Some(vec![(now, 11 * H)]), ..lineup(vec![show("Other", None, 10 * H)]) });
        assert_eq!(whole.lineup.shows.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["Other"]);
        let mut later = before.clone();
        later.overlay(lineup(vec![show("Other", None, 10 * H)]));
        assert_eq!(later.lineup.shows.len(), 4);
        assert_eq!(later.spans(), [(now, 5 * H), (10 * H, 11 * H)]);
    }

    #[test]
    fn a_complete_line_up_read_says_nothing_is_on_before_its_first_show() {
        // The reviewer's case: the followed show's airing at 10 s, as the schedule ahead had
        // it; then the line-up, read in full at 0, has it at 20 s and nothing before. The
        // gap before its first show is its too: the old alert goes, the new one comes.
        let s = |start: i64| Show { title: "Followed".into(), start_ms: start, end_ms: start + 100, key: Some("followed".into()), ..Default::default() };
        let f = [follow(NTS1, "Followed", Some("followed"))];
        let at = |s: &Schedule| plan(&f, &[Ahead { url: NTS1, name: "NTS", schedule: s }], 0, false, 64);
        let mut ahead = Schedule { lineup: Lineup::new(vec![s(10_000)]), complete: true, known: None };
        let pending: Vec<String> = at(&ahead).alerts.iter().map(|a| a.id.clone()).collect();
        // As Schedule::read has a complete read made at 0.
        ahead.overlay(Schedule { lineup: Lineup::new(vec![s(20_000)]), complete: true, known: Some(vec![(0, 20_100)]) });
        let c = at(&ahead).reconcile(&pending);
        assert_eq!(c.remove, pending);
        assert_eq!(c.add.iter().map(|a| a.start_ms).collect::<Vec<_>>(), [20_000]);
        // Part read, it's known only where its shows are: the old alert stays.
        let mut part = Schedule { lineup: Lineup::new(vec![s(10_000)]), complete: true, known: None };
        part.overlay(Schedule { lineup: Lineup::new(vec![s(20_000)]), complete: false, known: None });
        assert!(at(&part).reconcile(&pending).remove.is_empty());
    }

    #[test]
    fn a_complete_read_is_known_from_when_it_was_read() {
        let src = source_of(NTS1).unwrap();
        let body = include_str!("../radio/testdata/shows-nts-schedule-1-ahead.json");
        let requests = ["https://www.nts.live/api/v2/radio/schedule/1".to_owned()];
        let responses = [(requests[0].as_str(), body)];
        let first = Lineup::from_responses(&src, responses).unwrap().shows[0].clone();
        let last_end = Lineup::from_responses(&src, responses).unwrap().shows.iter().map(|s| s.end_ms).max().unwrap();
        // Read an hour before its first show: known from then.
        let early = first.start_ms - H;
        let read = Schedule::read(&src, &requests, responses, early).unwrap();
        assert!(read.complete);
        assert_eq!(read.spans(), [(early, last_end)]);
        // Read during it: from its start.
        assert_eq!(Schedule::read(&src, &requests, responses, first.start_ms + 1).unwrap().spans(), [(first.start_ms, last_end)]);
        // A request unanswered: only where its shows run unbroken.
        let both = [requests[0].clone(), "https://www.nts.live/api/v2/live".to_owned()];
        let part = Schedule::read(&src, &both, responses, early).unwrap();
        assert!(!part.complete && part.known.is_none() && !part.covers(early));
    }

    #[test]
    fn a_schedule_says_whats_on_where_it_runs_unbroken() {
        let shows = vec![show("A", None, 0), show("B", None, H), show("C", None, 5 * H)];
        let partial = Schedule { lineup: Lineup::new(shows.clone()), complete: false, known: None };
        assert_eq!(partial.spans(), [(0, 2 * H), (5 * H, 6 * H)]);
        assert!(partial.covers(H) && !partial.covers(3 * H) && partial.covers(5 * H) && !partial.covers(6 * H));
        let complete = Schedule { lineup: Lineup::new(shows), complete: true, known: None };
        assert_eq!(complete.spans(), [(0, 6 * H)]);
    }

    #[test]
    fn merges_follows_by_their_latest_change() {
        let f = follow(NTS1, "A", Some("a"));
        let mut mine = vec![f.clone()];
        let later_off = Follow { following: false, updated_at_ms: 5, ..f.clone() };
        let other = follow(NTS1, "B", Some("b"));
        assert_eq!(merge(&mut mine, &[later_off.clone(), other.clone()]), [later_off.clone(), other]);
        assert!(!mine[0].following);
        // An older follow doesn't undo the unfollow.
        assert!(merge(&mut mine, &[f]).is_empty());
        assert_eq!(mine.len(), 2);
    }

    #[test]
    fn reads_the_stations_with_followed_shows() {
        let f = [follow(NTS1, "A", Some("a"))];
        assert_eq!(stations_to_read(&f, [NTS1, NTS2, SIX, "https://example.com/x"]), [NTS1, NTS2]);
        assert!(stations_to_read(&[], [NTS1]).is_empty());
    }

    #[test]
    fn asks_as_far_ahead_as_each_station_lists() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-04T10:45:00Z").unwrap().timestamp_millis();
        let bbc = source_of(SIX).unwrap().ahead_requests(now);
        assert_eq!(bbc.len(), 8);
        assert!(bbc[0].ends_with("/2026-12-04") && bbc[7].ends_with("/2026-12-11"));
        assert_eq!(source_of(NTS2).unwrap().ahead_requests(now), ["https://www.nts.live/api/v2/radio/schedule/2"]);
        assert_eq!(source_of(WWFM).unwrap().ahead_requests(now), ["https://api.radiocult.fm/api/station/worldwide-fm/schedule?startDate=2026-12-04T00:00:00Z&endDate=2026-12-18T00:00:00Z"]);
    }
}
