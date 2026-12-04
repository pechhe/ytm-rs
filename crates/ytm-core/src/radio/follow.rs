//! Following shows: which shows are followed, which airings in the stations' schedules
//! are theirs, and the local alerts each app keeps scheduled for them.
//!
//! A show is one series within its station's network (both NTS channels, the BBC, Rinse's
//! channels, one Radiocult station), told apart by [`series_id`]: the provider's own
//! stable ID for the series where it has one (the BBC's brand or series PID, Rinse's show
//! slug), and its title as compared ([`title_key`]: without who presents it or what's in
//! brackets after it) where it has none. NTS's IDs are its hosts', not its series' ("The
//! Early Bird Show w/ Maria Somerville" and "… w/ Jack Rollo" have an ID each, and an
//! airing is sometimes listed under another show's), and Worldwide FM's come from one of
//! its two listings only (Radiocult's "Miche" is its page's "Miche (Live From DJOON)"), so
//! theirs is the title. An airing is a follow's when their series IDs are equal, or (see
//! [`Follow::matches`]) when it's under the ID the follow was made from and its title is
//! the follow's with more around it, or the other way round. Two follows are of one show
//! by the same rule ([`Follow::same_series`]), and those of one show, directly or through
//! others, are kept as one ([`canonical`], the same in whatever order they come): the
//! latest change, alerting for every airing any of them did, called by the longest title.
//! So one show followed on two devices, from one airing or from two titled either way, is
//! one follow, and unfollowing it on either ends it.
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
    /// The ID the provider gave the airing it was followed from: the series' own where
    /// [`has_series_ids`]; otherwise only a hint (an NTS host's show, a Radiocult slot),
    /// see [`Follow::matches`].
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
    /// The other follows of its show it was kept as one with ([`canonical`]), each by the
    /// provider's ID and title it was followed by: an airing that's any of theirs is its.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<FollowedAs>,
}

/// A follow of a show kept as one with another of the same show: the provider's ID for
/// the airing it was followed from, and the title it was followed by.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct FollowedAs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub title: String,
}

/// One way a follow knows its show's airings: its series ID, the provider's ID it was
/// followed from, and its title key.
struct Known {
    id: String,
    key: Option<String>,
    title_key: String,
}

/// Whether `network`'s show IDs name a series, the same for each of its episodes whoever
/// presents them and wherever they're listed: the BBC's and Rinse's. NTS's name the host's
/// show instead, and a Radiocult station's fallback listing has none (see the module's docs).
fn has_series_ids(network: &str) -> bool {
    matches!(network, "bbc" | "rinse")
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
            key: show.key.clone(),
            network,
            title_key: String::new(),
            title,
            station_url: station_url.into(),
            station_name: station_name.into(),
            updated_at_ms: now_ms,
            following: true,
            also: Vec::new(),
        };
        Some(f.canonical())
    }

    /// As kept from now on: its title key and ID as this version makes them, whatever an
    /// earlier one did (an NTS follow was its host's show's, a Radiocult one its slot's, and
    /// a title kept what was in brackets after it).
    pub fn canonical(mut self) -> Self {
        self.key = self.key.filter(|k| !k.is_empty());
        self.title_key = title_key(&self.title);
        self.id = series_id_of(&self.network, series_key(&self.network, self.key.as_deref()), &self.title_key);
        self
    }

    /// Whether `show`, on a station of `network`, is this one's, or one it was kept as one
    /// with's ([`Self::also`]): of its series ([`series_id`]); or, where the network's IDs
    /// aren't its series', under the ID it was followed from with a title that's the
    /// series' with more around it, one way or the other (Rhythm Section's "Bradley Zero
    /// Presents: Rhythm Section" and "Rhythm Section w/ Bradley Zero", both under NTS's
    /// `rhythmsection`). Not under that ID with another title: NTS lists an Early Bird Show
    /// under Flo's Breakfast Show's ID, and that's neither one's airing for the other.
    pub fn matches(&self, network: &str, show: &Show) -> bool {
        let airing = known(network, show.key.as_deref(), &show.title);
        self.following && self.network == network && self.known().iter().any(|k| k.of_series(network, &airing))
    }

    /// Whether `other`, followed or not, is a follow of this one's show: by the rule
    /// [`Self::matches`] has for an airing, between any way each knows it.
    pub fn same_series(&self, other: &Follow) -> bool {
        let theirs = other.known();
        self.network == other.network && self.known().iter().any(|k| theirs.iter().any(|t| k.of_series(&self.network, t)))
    }

    /// Each way it knows its show: as followed, and as each it was kept as one with.
    fn known(&self) -> Vec<Known> {
        let mut out = vec![Known { id: self.id.clone(), key: self.key.clone(), title_key: self.title_key.clone() }];
        out.extend(self.also.iter().map(|a| known(&self.network, a.key.as_deref(), &a.title)));
        out
    }

    /// Every series ID it's known by: its own, and each it was kept as one with's.
    pub fn ids(&self) -> Vec<String> {
        self.known().into_iter().map(|k| k.id).collect()
    }

    /// Itself, and each it was kept as one with, as followed.
    fn followed_as(&self) -> Vec<FollowedAs> {
        let mut out = vec![FollowedAs { key: self.key.clone(), title: self.title.clone() }];
        out.extend(self.also.iter().cloned());
        out
    }
}

/// An airing or follow on `network` under the provider's ID `key`, titled `title`.
fn known(network: &str, key: Option<&str>, title: &str) -> Known {
    let key = key.filter(|k| !k.is_empty());
    let title_key = title_key(title);
    Known { id: series_id_of(network, series_key(network, key), &title_key), key: key.map(str::to_owned), title_key }
}

impl Known {
    /// Whether `other`, on this one's `network`, is of its show.
    fn of_series(&self, network: &str, other: &Known) -> bool {
        self.id == other.id || !has_series_ids(network) && self.key.is_some() && self.key == other.key && titles_agree(&self.title_key, &other.title_key)
    }
}

/// Whether one title key's words run unbroken within the other's.
fn titles_agree(a: &str, b: &str) -> bool {
    let words = |t: &str| t.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_owned).collect::<Vec<_>>();
    let (a, b) = (words(a), words(b));
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    !short.is_empty() && long.windows(short.len()).any(|w| w == short.as_slice())
}

/// The follow `show` (on the station streaming from `station_url`) is of, if followed.
pub fn followed<'a>(follows: &'a [Follow], station_url: &str, show: &Show) -> Option<&'a Follow> {
    let network = super::shows::source(station_url)?.network();
    follows.iter().find(|f| f.matches(&network, show))
}

/// A show's title as compared: in lower case, without who presents it ("… w/ Host",
/// "… with Host"), what's in brackets after it (a rerun's "(R)", "(Live From DJOON)") or a
/// special's " - Ten Year Special", in single spaces.
pub fn title_key(title: &str) -> String {
    let lower = split_hosts(title).0.to_lowercase();
    let mut t = lower.trim();
    loop {
        let before = t;
        if t.ends_with(')')
            && let Some(i) = t.rfind('(').filter(|&i| i > 0)
        {
            t = t[..i].trim_end();
        }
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

/// `follows` with each one's ID its series' ([`Follow::canonical`]) and one per show:
/// those of one show, directly ([`Follow::same_series`]) or through others ("Rhythm
/// Section w/ Bradley Zero" is both "Bradley Zero Presents: Rhythm Section"'s, under its
/// ID, and another NTS show "Rhythm Section"'s, by its title), kept as one ([`combine`]).
/// Taken as a whole, so the same follows give the same, in whatever order they come: in
/// the order of each show's first.
pub fn canonical(follows: impl IntoIterator<Item = Follow>) -> Vec<Follow> {
    let all: Vec<Follow> = follows.into_iter().map(Follow::canonical).collect();
    // Each one's show: the first of those it's one with, directly or through others.
    let mut show: Vec<usize> = (0..all.len()).collect();
    fn first(show: &mut [usize], mut i: usize) -> usize {
        while show[i] != i {
            show[i] = show[show[i]];
            i = show[i];
        }
        i
    }
    for i in 0..all.len() {
        for j in 0..i {
            if all[i].same_series(&all[j]) {
                let (a, b) = (first(&mut show, i), first(&mut show, j));
                show[a.max(b)] = a.min(b);
            }
        }
    }
    let mut shows: Vec<(usize, Vec<Follow>)> = Vec::new();
    for (i, f) in all.into_iter().enumerate() {
        let at = first(&mut show, i);
        match shows.iter_mut().find(|(s, _)| *s == at) {
            Some((_, fs)) => fs.push(f),
            None => shows.push((at, vec![f])),
        }
    }
    shows.into_iter().map(|(_, fs)| combine(fs)).collect()
}

/// The follows of one show as one, the same in whatever order they come, so every device
/// settles on the same one: the latest change (an unfollow winning a tie), known by every
/// way each was followed ([`Follow::also`]), so it alerts for whatever any of them did, and
/// called by the longest title any was followed by (the first in order, of those as long).
pub fn combine(follows: Vec<Follow>) -> Follow {
    let order = |f: &Follow| (f.updated_at_ms, !f.following, f.station_url.clone(), f.station_name.clone(), f.title.clone(), f.key.clone());
    let mut every: Vec<FollowedAs> = follows.iter().flat_map(Follow::followed_as).collect();
    let latest = follows.into_iter().max_by_key(order).expect("one follow at least");
    every.sort_by(|a, b| b.title.chars().count().cmp(&a.title.chars().count()).then_with(|| a.title.cmp(&b.title)).then_with(|| a.key.cmp(&b.key)));
    let named = every.remove(0);
    let mut one = Follow { key: named.key.clone(), title: named.title.clone(), also: Vec::new(), ..latest }.canonical();
    // Once each way it's known, not again as it's called.
    let mut also: Vec<FollowedAs> = Vec::new();
    for a in every {
        let k = known(&one.network, a.key.as_deref(), &a.title);
        let same = |b: &FollowedAs| b.key == a.key && known(&one.network, b.key.as_deref(), &b.title).title_key == k.title_key;
        if !(one.key == a.key && one.title_key == k.title_key) && !also.iter().any(same) {
            also.push(a);
        }
    }
    also.sort();
    one.also = also;
    one
}

/// Whether `a` is a later change to its show than `b`.
pub fn later(a: &Follow, b: &Follow) -> bool {
    a.updated_at_ms > b.updated_at_ms || a.updated_at_ms == b.updated_at_ms && b.following && !a.following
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
    /// Where it says what's on, so an airing missing there isn't on, and as of which read:
    /// see [`Self::spans`]. Left out, it's worked out from the shows and `complete`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known: Option<Vec<Span>>,
}

/// Part of where a schedule says what's on, and when the read that says so was made (its
/// requests sent, in ms since the epoch; 0 if not known): a read made later has the say
/// there, whichever of the two is taken in last ([`Schedule::overlay`]). In JSON
/// `[from, to, read_ms]`, or `[from, to]` for one read at an unknown time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "(i64, i64, i64)", from = "SpanJson")]
pub struct Span {
    pub from: i64,
    pub to: i64,
    pub read_ms: i64,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum SpanJson {
    Read(i64, i64, i64),
    Unknown(i64, i64),
}

impl From<SpanJson> for Span {
    fn from(j: SpanJson) -> Self {
        let (from, to, read_ms) = match j {
            SpanJson::Read(f, t, r) => (f, t, r),
            SpanJson::Unknown(f, t) => (f, t, 0),
        };
        Self { from, to, read_ms }
    }
}

impl From<Span> for (i64, i64, i64) {
    fn from(s: Span) -> Self {
        (s.from, s.to, s.read_ms)
    }
}

/// Shows further apart than this aren't taken to run on from one to the next.
const GAP_MS: i64 = 60_000;

/// Where `shows` (earliest first) say what's on: from the first's start to the last's end
/// if `complete`, else each run of shows one after another.
fn runs(shows: &[Show], complete: bool) -> Vec<(i64, i64)> {
    let mut out: Vec<(i64, i64)> = Vec::new();
    for s in shows {
        match out.last_mut() {
            Some(last) if complete || s.start_ms <= last.1 + GAP_MS => last.1 = last.1.max(s.end_ms),
            _ => out.push((s.start_ms, s.end_ms)),
        }
    }
    out
}

/// `ranges` as few as they make, earliest first: those that overlap or meet, one.
fn joined(mut ranges: Vec<(i64, i64)>) -> Vec<(i64, i64)> {
    ranges.sort_unstable();
    let mut out: Vec<(i64, i64)> = Vec::new();
    for (from, to) in ranges {
        match out.last_mut() {
            Some(last) if from <= last.1 => last.1 = last.1.max(to),
            _ => out.push((from, to)),
        }
    }
    out
}

/// What's left of `range` outside each of `cuts`.
fn without(range: (i64, i64), cuts: &[(i64, i64)]) -> Vec<(i64, i64)> {
    let mut left = vec![range];
    for &(cut_from, cut_to) in cuts {
        left = left
            .into_iter()
            .flat_map(|(from, to)| [(from, to.min(cut_from)), (from.max(cut_to), to)])
            .filter(|(from, to)| from < to)
            .collect();
    }
    left
}

impl Schedule {
    /// The shows from the responses to `requests` (a station's [`Source::ahead_requests`],
    /// or its line-up's [`Source::requests`]) sent at `now_ms`: complete only if each
    /// request has a response, and each reads. What follows up on them (a later show's
    /// picture, say) has no say. It says what's on, as of `now_ms`, throughout the time a
    /// request answered asked for ([`Source::window`]: a Radiocult station's dates), shows
    /// or none; and, read complete, from `now_ms` (or its first show, if that started
    /// before) to its last show's end, even where it has no show: nothing's on there. Part
    /// read, only where its shows run unbroken.
    pub fn read<'a>(source: &Source, requests: &[String], responses: impl IntoIterator<Item = (&'a str, &'a str)> + Clone, now_ms: i64) -> Result<Self, String> {
        let answered: Vec<&String> = requests.iter().filter(|r| responses.clone().into_iter().any(|(q, body)| q == *r && source.parse(q, body).is_ok())).collect();
        let complete = answered.len() == requests.len();
        let lineup = Lineup::from_responses(source, responses)?;
        let mut said = runs(&lineup.shows, complete);
        if complete && let Some(first) = said.first_mut() {
            first.0 = first.0.min(now_ms);
        }
        said.extend(answered.iter().filter_map(|r| source.window(r)));
        let known = joined(said).into_iter().map(|(from, to)| Span { from, to, read_ms: now_ms }).collect();
        Ok(Self { lineup, complete, known: Some(known) })
    }

    /// Where it says what's on, each part as of the read that says so: as read
    /// ([`Self::read`]) and taken in since ([`Self::overlay`]), else from its first show's
    /// start to its last's end if it's complete, else each run of shows one after another
    /// (a request that failed leaves a gap, and an alert in a gap stays), as of a read at an
    /// unknown time.
    pub fn known(&self) -> Vec<Span> {
        match &self.known {
            Some(known) => known.clone(),
            None => runs(&self.lineup.shows, self.complete).into_iter().map(|(from, to)| Span { from, to, read_ms: 0 }).collect(),
        }
    }

    /// Where it says what's on, whichever read says so.
    pub fn spans(&self) -> Vec<(i64, i64)> {
        joined(self.known().iter().map(|s| (s.from, s.to)).collect())
    }

    /// Whether it says what's on at `at_ms`.
    pub fn covers(&self, at_ms: i64) -> bool {
        self.spans().iter().any(|&(from, to)| from <= at_ms && at_ms < to)
    }

    /// `fresh`, another read of the same station's shows (its schedule ahead again, or a
    /// line-up read for what's on now), taken in: in place of what this had where `fresh`
    /// says what's on ([`Self::known`]), unless a read made after `fresh`'s already said so
    /// there, as one taken in before it may have (reads end in any order); the rest kept as
    /// it was. Its `complete` is `fresh`'s, unless nothing of it is newer than what's here.
    pub fn overlay(&mut self, fresh: Schedule) {
        let mine = self.known();
        let theirs = fresh.known();
        let mut taken: Vec<Span> = Vec::new();
        for t in &theirs {
            let newer: Vec<(i64, i64)> = mine.iter().filter(|m| m.read_ms > t.read_ms).map(|m| (m.from, m.to)).collect();
            taken.extend(without((t.from, t.to), &newer).into_iter().map(|(from, to)| Span { from, to, read_ms: t.read_ms }));
        }
        if taken.is_empty() && !theirs.is_empty() {
            return;
        }
        let cuts: Vec<(i64, i64)> = taken.iter().map(|s| (s.from, s.to)).collect();
        let inside = |at: i64| cuts.iter().any(|&(from, to)| from <= at && at < to);
        let mut shows = std::mem::take(&mut self.lineup.shows);
        shows.retain(|s| !inside(s.start_ms));
        shows.extend(fresh.lineup.shows.into_iter().filter(|s| inside(s.start_ms)));
        let mut known: Vec<Span> = mine
            .iter()
            .flat_map(|m| without((m.from, m.to), &cuts).into_iter().map(|(from, to)| Span { from, to, read_ms: m.read_ms }))
            .chain(taken)
            .collect();
        known.sort_by_key(|s| (s.from, s.to));
        // What one read says in parts that meet, one part.
        known.dedup_by(|next, kept| {
            let one = next.read_ms == kept.read_ms && next.from <= kept.to;
            if one {
                kept.to = kept.to.max(next.to);
            }
            one
        });
        *self = Self { lineup: Lineup::new(shows), complete: fresh.complete, known: Some(known) };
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
    /// The follows followed, hashed: each by its ID and every ID it's known by
    /// ([`Follow::also`]), so an alert made for a follow before it was kept as one with
    /// another is still followed.
    following: Vec<u64>,
    heads_up: bool,
    /// Each station read's address, hashed, and where its schedule says what's on.
    covered: Vec<(u64, Vec<(i64, i64)>)>,
    /// The most to have pending.
    cap: usize,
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
        following: follows.iter().filter(|f| f.following).flat_map(Follow::known).map(|k| fnv1a(k.id.as_bytes())).collect(),
        heads_up,
        covered: stations.iter().map(|st| (fnv1a(st.url.as_bytes()), st.schedule.spans())).collect(),
        cap,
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
    /// that failed never takes alerts away. Adds what's planned and not pending. Of what's
    /// pending then, those kept and those added, at most the cap (iOS's 64): the soonest,
    /// the rest removed or not added.
    pub fn reconcile(&self, pending: &[String]) -> Changes {
        let mut remove: Vec<String> = pending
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
        // Every one of the app's to be pending, by when it fires (a heads-up first), as the
        // plan orders them: `Ok` one kept, `Err` one added.
        let mut kept: Vec<&String> = pending.iter().filter(|id| id.starts_with(ALERT_PREFIX) && !remove.contains(id)).collect();
        kept.dedup();
        let mut after: Vec<(i64, bool, &str, Result<&String, usize>)> = kept
            .into_iter()
            .filter_map(|id| Pending::parse(id).map(|p| (p.start_ms - if p.heads_up { HEADS_UP_MS } else { 0 }, !p.heads_up, id.as_str(), Ok(id))))
            .chain(add.iter().enumerate().map(|(i, a)| (a.fire_at_ms, !a.heads_up, a.id.as_str(), Err(i))))
            .collect();
        if after.len() > self.cap {
            after.sort_by(|a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)));
            let mut dropped = Vec::new();
            for (.., which) in after.drain(self.cap..) {
                match which {
                    Ok(id) => remove.push(id.clone()),
                    Err(i) => dropped.push(i),
                }
            }
            let mut i = 0;
            add.retain(|_| {
                i += 1;
                !dropped.contains(&(i - 1))
            });
        }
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
        // The ID it was followed from, kept only as a hint (see a_renamed_show_still_matches_by_its_id).
        assert_eq!(f.key.as_deref(), Some("early-bird-show-maria-somerville"));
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

    /// The review's requirement, each part on NTS 1's captured schedule and all at once:
    /// (a) every Early Bird host is one follow; (b) Flo's Breakfast Show is never the Early
    /// Bird, nor the other way round, even on the airing listed under Flo's ID, whichever
    /// was followed from it; (c) Rhythm Section's two titles under its one ID are one show.
    #[test]
    fn nts_series_hold_across_hosts_ids_and_titles() {
        let mut shows = Lineup::from_responses(&source_of(NTS1).unwrap(), [("https://www.nts.live/api/v2/radio/schedule/1", NTS1_AHEAD)]).unwrap().shows;
        let rhythm = shows.iter().find(|s| s.key.as_deref() == Some("rhythmsection")).unwrap().clone();
        assert_eq!(rhythm.title, "BRADLEY ZERO PRESENTS: RHYTHM SECTION");
        // A week on, as NTS titles it other weeks, under the same ID.
        let mut renamed = show("Rhythm Section w/ Bradley Zero", Some("rhythmsection"), rhythm.start_ms + 7 * 24 * H);
        renamed.end_ms = renamed.start_ms + H;
        shows.push(renamed);
        let schedule = lineup(shows);
        let all = &schedule.lineup.shows;
        let stations = [Ahead { url: NTS1, name: "NTS 1", schedule: &schedule }];
        let titled = |p: &str| all.iter().filter(|s| s.title.to_uppercase().starts_with(p)).collect::<Vec<_>>();
        let (early, breakfast) = (titled("THE EARLY BIRD SHOW"), titled("THE NTS BREAKFAST SHOW"));
        let misfiled = *early.iter().find(|s| s.key.as_deref() == Some("the-breakfast-show-flo")).unwrap();
        let flo = *breakfast.iter().find(|s| s.key.as_deref() == Some("the-breakfast-show-flo")).unwrap();

        // (a) Each host's episode, the misfiled one too, makes the one follow.
        let birds: Vec<Follow> = early.iter().map(|s| Follow::new(NTS1, "NTS 1", s, 1).unwrap()).collect();
        assert!(birds.iter().all(|f| f.id == "nts:title:the early bird show"));
        assert_eq!(canonical(birds.clone()).len(), 1);
        // Each of them, alone, plans every Early Bird and nothing else.
        for f in &birds {
            let alerts = plan(std::slice::from_ref(f), &stations, 0, false, 64).alerts;
            assert_eq!(alerts.iter().map(|a| a.start_ms).collect::<Vec<_>>(), early.iter().map(|s| s.start_ms).collect::<Vec<_>>(), "{:?}", f.key);
        }
        // (b) Flo's, followed from an airing under her ID: every Breakfast Show (with a
        // guest, or plain under another ID), never the Early Bird under her ID.
        let flo_f = Follow::new(NTS1, "NTS 1", flo, 1).unwrap();
        assert!(!flo_f.matches("nts", misfiled) && !birds[0].matches("nts", flo));
        let (bird_f, rhythm_f) = (Follow::new(NTS1, "NTS 1", misfiled, 1).unwrap(), Follow::new(NTS1, "NTS 1", &rhythm, 1).unwrap());
        assert!(!bird_f.matches("nts", flo));
        // (c) Rhythm Section, under either title.
        assert!(rhythm_f.matches("nts", all.last().unwrap()));

        // All three followed at once: each airing is the one follow's it should be.
        let follows = [bird_f, flo_f, rhythm_f];
        let alerts = plan(&follows, &stations, 0, false, 64).alerts;
        let of = |id: &str| alerts.iter().filter(|a| a.follow_id == id).map(|a| a.start_ms).collect::<Vec<_>>();
        assert_eq!(of(&follows[0].id), early.iter().map(|s| s.start_ms).collect::<Vec<_>>());
        assert_eq!(of(&follows[1].id), breakfast.iter().map(|s| s.start_ms).collect::<Vec<_>>());
        assert_eq!(of(&follows[2].id), [rhythm.start_ms, rhythm.start_ms + 7 * 24 * H]);
        assert_eq!(alerts.len(), early.len() + breakfast.len() + 2);
    }

    /// The review's case: Rhythm Section followed by its long title on the Mac and its
    /// short one on the phone is one show, one follow, and unfollowing it ends every alert
    /// for either title. Containment counts only under the one kept ID.
    #[test]
    fn one_show_followed_by_two_titles_is_one_follow() {
        let long = show("BRADLEY ZERO PRESENTS: RHYTHM SECTION", Some("rhythmsection"), 10 * H);
        let short = show("Rhythm Section w/ Bradley Zero", Some("rhythmsection"), 10 * H + 7 * 24 * H);
        let mac = Follow::new(NTS1, "NTS 1", &long, 100).unwrap();
        let phone = Follow::new(NTS1, "NTS 1", &short, 150).unwrap();
        assert_ne!(mac.id, phone.id);
        assert!(mac.same_series(&phone) && phone.same_series(&mac));
        // Either way round, on either device: one follow, by the longer title, latest change.
        for both in [vec![mac.clone(), phone.clone()], vec![phone.clone(), mac.clone()]] {
            let one = canonical(both);
            assert_eq!(one.len(), 1);
            assert_eq!(
                (one[0].id.as_str(), one[0].key.as_deref(), one[0].updated_at_ms),
                ("nts:title:bradley zero presents: rhythm section", Some("rhythmsection"), 150)
            );
            assert!(one[0].matches("nts", &long) && one[0].matches("nts", &short));
        }
        let mine = canonical([mac.clone(), phone.clone()]);
        assert_eq!(mine.len(), 1);
        let schedule = lineup(vec![long.clone(), short.clone()]);
        let stations = [Ahead { url: NTS1, name: "NTS 1", schedule: &schedule }];
        let pending: Vec<String> = plan(&mine, &stations, 0, false, 64).alerts.iter().map(|a| a.id.clone()).collect();
        assert_eq!(pending.len(), 2);
        // Unfollowed: both airings' alerts go.
        let off = [Follow { following: false, updated_at_ms: 200, ..mine[0].clone() }];
        assert_eq!(plan(&off, &stations, 0, false, 64).reconcile(&pending).remove, pending);
        // An older follow from either title doesn't bring it back.
        for f in [&mac, &phone] {
            let kept = canonical(off.iter().cloned().chain([f.clone()]));
            assert!(kept.len() == 1 && !kept[0].following);
        }
        // A title containing it under another ID is another show.
        let other = Follow::new(NTS1, "NTS 1", &show("Rhythm Section International", Some("rsi"), 0), 1).unwrap();
        assert!(!mac.same_series(&other) && !phone.same_series(&other));
        assert_eq!(canonical([mac.clone(), phone.clone(), other]).len(), 2);
        // Kept as one, it alerts for whatever either did: the short title's follow alone
        // was another NTS show called just "Rhythm Section"'s too, so the one is.
        let elsewhere = show("Rhythm Section w/ Someone Else", Some("rhythm-section-other"), 0);
        assert!(phone.matches("nts", &elsewhere) && !mac.matches("nts", &elsewhere));
        assert!(mine[0].matches("nts", &elsewhere));
    }

    /// The fifth review's case: the other "Rhythm Section"'s alert pending, its follow then
    /// kept as one with Bradley Zero's (a sync): still followed, so with no schedule read
    /// it stays; a read in full replaces it; unfollowed, every member's alert goes.
    #[test]
    fn alerts_pending_for_a_follow_kept_as_one_stay_followed() {
        let long = show("BRADLEY ZERO PRESENTS: RHYTHM SECTION", Some("rhythmsection"), 10 * H);
        let short = show("Rhythm Section w/ Bradley Zero", Some("rhythmsection"), 34 * H);
        let separate = show("Rhythm Section", Some("rhythm-section-other"), 58 * H);
        let follows = [Follow::new(NTS1, "NTS 1", &long, 100).unwrap(), Follow::new(NTS1, "NTS 1", &short, 200).unwrap(), Follow::new(NTS1, "NTS 1", &separate, 150).unwrap()];
        let schedule = lineup(vec![long.clone(), short.clone(), separate.clone()]);
        let stations = [Ahead { url: NTS1, name: "NTS 1", schedule: &schedule }];
        // Each one's alerts, pending from when it was followed alone.
        let mut pending: Vec<String> = Vec::new();
        for f in &follows {
            pending.extend(plan(std::slice::from_ref(f), &stations, 0, false, 64).alerts.into_iter().map(|a| a.id));
        }
        let separate_alert = plan(&follows[2..], &stations, 0, false, 64).alerts[0].id.clone();
        assert!(pending.contains(&separate_alert));

        let one = canonical(follows.clone());
        assert_eq!(one.len(), 1);
        assert_ne!(one[0].id, follows[2].id);
        // No schedule read: every alert pending stays.
        assert_eq!(plan(&one, &[], 0, false, 64).reconcile(&pending), Changes::default());
        // A read failing partway (nothing said where the shows are): the same.
        let gap = Schedule { lineup: Lineup::new(vec![show("Elsewhere", None, 90 * H)]), complete: false, known: None };
        assert!(plan(&one, &[Ahead { url: NTS1, name: "NTS 1", schedule: &gap }], 0, false, 64).reconcile(&pending).remove.is_empty());
        // Read in full: what's pending becomes the one's own, for the same three airings.
        let read = plan(&one, &stations, 0, false, 64);
        let c = read.reconcile(&pending);
        assert!(!c.remove.is_empty());
        let mut after: Vec<String> = pending.iter().filter(|p| !c.remove.contains(p)).cloned().chain(c.add.iter().map(|a| a.id.clone())).collect();
        after.sort();
        after.dedup();
        let mut want: Vec<String> = read.alerts.iter().map(|a| a.id.clone()).collect();
        want.sort();
        assert_eq!(after, want);
        assert_eq!(read.alerts.iter().map(|a| a.start_ms).collect::<Vec<_>>(), [long.start_ms, short.start_ms, separate.start_ms]);
        // Unfollowed, as one: every member's alert goes, read or not.
        let off = [Follow { following: false, updated_at_ms: 300, ..one[0].clone() }];
        assert_eq!(plan(&off, &[], 0, false, 64).reconcile(&pending).remove, pending);
        assert_eq!(plan(&off, &stations, 0, false, 64).reconcile(&pending).remove, pending);
    }

    /// The fourth review's case: Bradley Zero's long and short titles under
    /// `rhythmsection`, and another show called just "Rhythm Section" under its own ID,
    /// each from a snapshot of its own, taken in every order: always the same one follow,
    /// alerting for all three shows' airings; unfollowed, for none.
    #[test]
    fn follows_kept_as_one_whatever_order_they_come_in() {
        let long = show("BRADLEY ZERO PRESENTS: RHYTHM SECTION", Some("rhythmsection"), 10 * H);
        let short = show("Rhythm Section w/ Bradley Zero", Some("rhythmsection"), 34 * H);
        let separate = show("Rhythm Section", Some("rhythm-section-other"), 58 * H);
        let snapshots = [Follow::new(NTS1, "NTS 1", &long, 100).unwrap(), Follow::new(NTS2, "NTS 2", &short, 200).unwrap(), Follow::new(NTS1, "NTS 1", &separate, 150).unwrap()];
        let schedule = lineup(vec![long.clone(), short.clone(), separate.clone()]);
        let stations = [Ahead { url: NTS1, name: "NTS 1", schedule: &schedule }];
        let airings = |fs: &[Follow]| plan(fs, &stations, 0, false, 64).alerts.iter().map(|a| a.start_ms).collect::<Vec<_>>();
        let orders = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];
        let mut kept = Vec::new();
        for order in orders {
            // Taken in one by one, as each snapshot is imported, and all at once.
            let mut one_by_one: Vec<Follow> = Vec::new();
            for i in order {
                one_by_one = canonical(one_by_one.into_iter().chain([snapshots[i].clone()]));
            }
            assert_eq!(one_by_one, canonical(order.map(|i| snapshots[i].clone())), "{order:?}");
            assert_eq!(airings(&one_by_one), [long.start_ms, short.start_ms, separate.start_ms], "{order:?}");
            kept.push(one_by_one);
        }
        assert!(kept.iter().all(|k| *k == kept[0]));
        let one = &kept[0];
        assert_eq!(one.len(), 1);
        assert_eq!((one[0].title.as_str(), one[0].updated_at_ms, one[0].station_name.as_str()), ("BRADLEY ZERO PRESENTS: RHYTHM SECTION", 200, "NTS 2"));
        // Each alone alerts for no more than the one does.
        for f in &snapshots {
            assert!(airings(std::slice::from_ref(f)).iter().all(|a| airings(one).contains(a)));
        }
        // Unfollowed: none of them alerts, and no older follow of any of them brings it
        // back, in whatever order they come.
        let off = Follow { following: false, updated_at_ms: 300, ..one[0].clone() };
        let pending: Vec<String> = plan(one, &stations, 0, false, 64).alerts.iter().map(|a| a.id.clone()).collect();
        assert_eq!(plan(std::slice::from_ref(&off), &stations, 0, false, 64).reconcile(&pending).remove, pending);
        for order in orders {
            let after = canonical([off.clone()].into_iter().chain(order.map(|i| snapshots[i].clone())));
            let before = canonical(order.map(|i| snapshots[i].clone()).into_iter().chain([off.clone()]));
            assert_eq!(after, before, "{order:?}");
            assert!(after.len() == 1 && !after[0].following && airings(&after).is_empty(), "{order:?}");
        }
    }

    #[test]
    fn a_renamed_show_still_matches_by_its_id() {
        let f = follow(NTS1, "BRADLEY ZERO PRESENTS: RHYTHM SECTION", Some("rhythmsection"));
        assert!(f.matches("nts", &show("Rhythm Section w/ Bradley Zero", Some("rhythmsection"), 0)));
        assert!(f.matches("nts", &show("Bradley Zero Presents: Rhythm Section (R)", None, 0)));
        assert!(!f.matches("nts", &show("Rhythm Section International", Some("rsi"), 0)));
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
        // Worldwide FM by its title, without what's in brackets after it: its fallback
        // listing has no IDs, and titles its shows apart from Radiocult's.
        let w = Follow::new(WWFM, "Worldwide FM", &show("Miche (Live From DJOON)", None, 0), 1).unwrap();
        assert_eq!(w.id, "radiocult:worldwide-fm:title:miche");
        assert!(w.matches("radiocult:worldwide-fm", &show("MICHE (LIVE FROM DJOON)", None, 0)));
        assert!(w.matches("radiocult:worldwide-fm", &show("MICHE (LIVE FROM DJOON)", Some("slot"), 0)));
        assert!(w.matches("radiocult:worldwide-fm", &show("Miche", Some("slot"), 0)));
        assert!(!w.matches("radiocult:worldwide-fm", &show("Michelle", Some("slot"), 0)));
        assert!(Follow::new("https://example.com/stream", "X", &show("A", None, 0), 1).is_none());
    }

    #[test]
    fn one_series_followed_on_two_devices_is_one_follow() {
        // As an earlier version kept them: each by its host's NTS ID.
        let legacy = |key: &str, at: i64| Follow { id: format!("nts:{key}"), key: Some(key.into()), updated_at_ms: at, ..follow(NTS1, "The Early Bird Show", Some(key)) };
        let maria = legacy("early-bird-show-maria-somerville", 10);
        let jack = legacy("early-bird-show-jack-rollo", 20);
        let maria_as = FollowedAs { key: maria.key.clone(), title: maria.title.clone() };
        assert_eq!(canonical([maria.clone(), jack.clone()]), [Follow { id: "nts:title:the early bird show".into(), also: vec![maria_as], ..jack.clone() }]);
        // Followed on the Mac and the phone, merged: one follow; unfollowed later on one,
        // the unfollow wins for both.
        let mac = follow(NTS1, "THE EARLY BIRD SHOW W/ MARIA SOMERVILLE", Some("early-bird-show-maria-somerville"));
        let phone = Follow { updated_at_ms: 5, ..follow(NTS1, "THE EARLY BIRD SHOW W/ JACK ROLLO", Some("early-bird-show-jack-rollo")) };
        assert_eq!(phone.id, mac.id);
        let one = canonical([mac, phone]);
        assert_eq!(one.len(), 1);
        let off = Follow { following: false, updated_at_ms: 6, ..one[0].clone() };
        let one = canonical(one.into_iter().chain([off, legacy("early-bird-show-jack-rollo", 5)]));
        assert_eq!(one.len(), 1);
        assert!(!one[0].following);
        // A tie goes to the unfollow.
        let tie = Follow { following: true, ..one[0].clone() };
        assert_eq!(canonical(one.iter().cloned().chain([tie])), one);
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
        whole.overlay(Schedule { known: Some(vec![Span { from: now, to: 11 * H, read_ms: 0 }]), ..lineup(vec![show("Other", None, 10 * H)]) });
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
        ahead.overlay(Schedule { lineup: Lineup::new(vec![s(20_000)]), complete: true, known: Some(vec![Span { from: 0, to: 20_100, read_ms: 0 }]) });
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
        assert!(!part.complete && !part.covers(early));
        let shows = &part.lineup.shows;
        assert_eq!(part.spans(), runs(shows, false));
        assert!(part.known().iter().all(|s| s.read_ms == early));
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

    /// Worldwide FM's schedule page and Radiocult's schedule, as captured on 4 December 2026.
    const WWFM_PAGE_HTML: &str = include_str!("testdata/shows-worldwide-fm-schedule.html");
    const RADIOCULT_WWFM: &str = include_str!("testdata/shows-radiocult-worldwide-fm.json");

    /// The review's case: Miche followed from Worldwide FM's page, read while Radiocult was
    /// down, is the Radiocult schedule's "Miche" once it's back; and the other way round.
    #[test]
    fn worldwide_fm_follows_hold_across_its_two_listings() {
        let src = source_of(WWFM).unwrap();
        let at = chrono::DateTime::parse_from_rfc3339("2026-12-04T08:00:00Z").unwrap().timestamp_millis();
        let lineup_asked = src.requests(at);
        let ahead_asked = src.ahead_requests(at);
        // Radiocult down: the page stands in, its Miche without an ID.
        let page = Schedule::read(&src, &lineup_asked, [(lineup_asked[1].as_str(), WWFM_PAGE_HTML)], at).unwrap();
        let from_page = page.lineup.shows.iter().find(|s| s.title == "Miche (Live From DJOON)").unwrap();
        assert_eq!(from_page.key, None);
        let full = Schedule::read(&src, &ahead_asked, [(ahead_asked[0].as_str(), RADIOCULT_WWFM)], at).unwrap();
        let from_api = full.lineup.shows.iter().find(|s| s.start_ms == from_page.start_ms).unwrap();
        assert!(from_api.title == "Miche" && from_api.key.is_some());
        let by_page = Follow::new(WWFM, "Worldwide FM", from_page, 1).unwrap();
        let by_api = Follow::new(WWFM, "Worldwide FM", from_api, 1).unwrap();
        assert_eq!(by_page.id, by_api.id);
        for (f, schedule) in [(&by_page, &full), (&by_api, &page), (&by_page, &page), (&by_api, &full)] {
            let alerts = plan(std::slice::from_ref(f), &[Ahead { url: WWFM, name: "Worldwide FM", schedule }], at, false, 64).alerts;
            assert_eq!(alerts.iter().map(|a| a.start_ms).collect::<Vec<_>>(), [from_page.start_ms]);
        }
    }

    /// The review's case: Radiocult answering a date range it was asked for with no shows
    /// says nothing's on then, and cancels what was pending there; not answering says nothing.
    #[test]
    fn a_range_read_empty_says_nothing_is_on() {
        let src = source_of(WWFM).unwrap();
        let at = chrono::DateTime::parse_from_rfc3339("2026-12-04T08:00:00Z").unwrap().timestamp_millis();
        let asked = src.ahead_requests(at);
        let full = Schedule::read(&src, &asked, [(asked[0].as_str(), RADIOCULT_WWFM)], at).unwrap();
        let miche = full.lineup.shows.iter().find(|s| s.title == "Miche").unwrap().clone();
        let f = [Follow::new(WWFM, "Worldwide FM", &miche, 1).unwrap()];
        let now = miche.start_ms - 1;
        let at_now = |s: &Schedule| plan(&f, &[Ahead { url: WWFM, name: "Worldwide FM", schedule: s }], now, false, 64);
        let pending: Vec<String> = at_now(&full).alerts.iter().map(|a| a.id.clone()).collect();
        assert_eq!(pending.len(), 1);
        // Read again later: an empty answer, complete, for the whole two weeks asked for.
        let later = at + H;
        let asked = src.ahead_requests(later);
        let cleared = Schedule::read(&src, &asked, [(asked[0].as_str(), r#"{"schedules":[]}"#)], later).unwrap();
        assert!(cleared.complete && cleared.lineup.shows.is_empty());
        let (from, to) = src.window(&asked[0]).unwrap();
        assert_eq!(cleared.spans(), [(from, to)]);
        assert!(from <= later && to - from == 14 * 24 * H);
        let mut after = full.clone();
        after.overlay(cleared);
        let c = at_now(&after).reconcile(&pending);
        assert_eq!((c.remove, c.add.len()), (pending.clone(), 0));
        // Unanswered: not read, so it says nothing, and the alert stays.
        assert!(Schedule::read(&src, &asked, [], later).is_err());
        let failed = Schedule::read(&src, &asked, [(asked[0].as_str(), "<html>busy</html>")], later);
        assert!(failed.is_err());
        assert!(at_now(&full).reconcile(&pending) == Changes::default());
    }

    /// The review's case: BBC 6 Music's day read again, answered in full with no
    /// programmes, says nothing's on that day, so Craig Charles's alert goes; unanswered or
    /// answered with an error, it says nothing, and the alert stays.
    #[test]
    fn a_bbc_day_read_empty_says_nothing_is_on() {
        let src = source_of(SIX).unwrap();
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-04T10:45:00Z").unwrap().timestamp_millis();
        let asked = src.requests(now);
        let [d4, _] = bbc_days();
        assert_eq!(asked, [d4.0.clone()]);
        let full = Schedule::read(&src, &asked, [(d4.0.as_str(), d4.1.as_str())], now).unwrap();
        let craig = full.lineup.shows.iter().find(|s| s.title == "Craig Charles").unwrap().clone();
        let f = [Follow::new(SIX, "BBC 6 Music", &craig, 1).unwrap()];
        let at = |s: &Schedule| plan(&f, &[Ahead { url: SIX, name: "6 Music", schedule: s }], now, false, 64);
        let pending: Vec<String> = at(&full).alerts.iter().map(|a| a.id.clone()).collect();
        assert_eq!(pending.len(), 1);
        assert!(pending[0].contains(&format!(":{}:", craig.start_ms)));

        let later = now + H;
        let empty = r#"{"data":[{"id":"schedule_items","data":[]}]}"#;
        let cleared = Schedule::read(&src, &asked, [(d4.0.as_str(), empty)], later).unwrap();
        assert!(cleared.complete && cleared.lineup.shows.is_empty());
        let midnight = |d: &str| chrono::DateTime::parse_from_rfc3339(d).unwrap().timestamp_millis();
        assert_eq!(cleared.spans(), [(midnight("2026-12-04T00:00:00Z"), midnight("2026-12-05T00:00:00Z"))]);
        let mut after = full.clone();
        after.overlay(cleared);
        let c = at(&after).reconcile(&pending);
        assert_eq!((c.remove, c.add.len()), (pending.clone(), 0));

        // Failed: unanswered, or answered with the API's error. Nothing's read, and the
        // alert stays.
        assert!(Schedule::read(&src, &asked, [], later).is_err());
        let error = r#"{"errors":[{"status":500,"message":"Internal Server Error"}]}"#;
        assert!(Schedule::read(&src, &asked, [(d4.0.as_str(), error)], later).is_err());
        assert_eq!(at(&full).reconcile(&pending), Changes::default());
        // One of two days failing: the other's empty day says nothing about the first's.
        let [_, d5] = bbc_days();
        let two = [d4.0.clone(), d5.0.clone()];
        let part = Schedule::read(&src, &two, [(d4.0.as_str(), error), (d5.0.as_str(), empty)], later).unwrap();
        assert!(!part.complete && !part.covers(craig.start_ms));
        let mut after = full.clone();
        after.overlay(part);
        assert_eq!(at(&after).reconcile(&pending), Changes::default());
    }

    /// A BBC day is London's, from midnight to midnight: 23 hours the day the clocks go
    /// forward, 25 the day they go back, and an empty one read says so throughout.
    #[test]
    fn a_bbc_day_is_londons_whatever_the_clocks_do() {
        let src = source_of(SIX).unwrap();
        let utc = |d: &str| chrono::DateTime::parse_from_rfc3339(d).unwrap().timestamp_millis();
        let day = |d: &str| format!("https://rms.api.bbc.co.uk/v2/experience/inline/schedules/bbc_6music/{d}");
        for (date, from, to, hours) in [
            ("2027-03-28", "2027-03-28T00:00:00Z", "2027-03-28T23:00:00Z", 23),
            ("2027-10-31", "2027-10-30T23:00:00Z", "2027-11-01T00:00:00Z", 25),
            ("2027-07-01", "2027-06-30T23:00:00Z", "2027-07-01T23:00:00Z", 24),
            ("2026-12-04", "2026-12-04T00:00:00Z", "2026-12-05T00:00:00Z", 24),
        ] {
            let window = src.window(&day(date)).unwrap();
            assert_eq!(window, (utc(from), utc(to)), "{date}");
            assert_eq!(window.1 - window.0, hours * H, "{date}");
            let asked = [day(date)];
            let empty = Schedule::read(&src, &asked, [(asked[0].as_str(), r#"{"data":[{"id":"schedule_items","data":[]}]}"#)], utc(from) - 7 * 24 * H).unwrap();
            assert_eq!(empty.spans(), [window], "{date}");
        }
        // Another station's day, or no day, isn't one.
        assert_eq!(src.window("https://rms.api.bbc.co.uk/v2/experience/inline/schedules/bbc_radio_one/2027-03-28"), None);
        assert_eq!(src.window(&day("soon")), None);
    }

    /// The review's case: a read that ends after a later one began and ended (a slow
    /// schedule ahead, say, and the line-up read meanwhile) never undoes what the later one
    /// said, whichever order they're taken in.
    #[test]
    fn a_later_read_has_the_say_whichever_ends_first() {
        let s = |start: i64| Show { title: "Daily".into(), start_ms: start, end_ms: start + 90, key: Some("daily".into()), ..Default::default() };
        let f = [follow(NTS1, "Daily", Some("daily"))];
        let at = |s: &Schedule| plan(&f, &[Ahead { url: NTS1, name: "NTS", schedule: s }], 0, false, 64);
        let older = Schedule { lineup: Lineup::new(vec![s(10_000)]), complete: true, known: Some(vec![Span { from: 0, to: 20_100, read_ms: 100 }]) };
        let newer = Schedule { lineup: Lineup::new(vec![s(20_000)]), complete: true, known: Some(vec![Span { from: 0, to: 20_100, read_ms: 200 }]) };
        // In the order they were made, then taken in the other way round: the same.
        let mut in_order = older.clone();
        in_order.overlay(newer.clone());
        let mut delayed = newer.clone();
        delayed.overlay(older.clone());
        assert_eq!(delayed, newer);
        assert_eq!(in_order.lineup, newer.lineup);
        let pending: Vec<String> = at(&newer).alerts.iter().map(|a| a.id.clone()).collect();
        let c = at(&delayed).reconcile(&pending);
        assert_eq!(c, Changes::default());
        assert_eq!(at(&delayed).alerts.iter().map(|a| a.start_ms).collect::<Vec<_>>(), [20_000]);
        // An older read going further still says what's on beyond the newer one.
        let longer = Schedule { lineup: Lineup::new(vec![s(10_000), s(30_000)]), complete: true, known: Some(vec![Span { from: 0, to: 40_000, read_ms: 100 }]) };
        let mut both = newer.clone();
        both.overlay(longer);
        assert_eq!(both.lineup.shows.iter().map(|s| s.start_ms).collect::<Vec<_>>(), [20_000, 30_000]);
        assert_eq!(both.known, Some(vec![Span { from: 0, to: 20_100, read_ms: 200 }, Span { from: 20_100, to: 40_000, read_ms: 100 }]));
        assert_eq!(both.spans(), [(0, 40_000)]);
        // As a JSON round trip (the iPhone's) keeps it, and an unstamped one reads as oldest.
        let json = serde_json::to_string(&both).unwrap();
        assert!(json.contains("[0,20100,200]"));
        assert_eq!(serde_json::from_str::<Schedule>(&json).unwrap(), both);
        let unstamped: Schedule = serde_json::from_str(r#"{"shows":[],"complete":true,"known":[[0,20100]]}"#).unwrap();
        assert_eq!(unstamped.known(), [Span { from: 0, to: 20_100, read_ms: 0 }]);
        let mut kept = newer.clone();
        kept.overlay(unstamped);
        assert_eq!(kept, newer);
    }

    /// The review's case: 64 alerts pending for a station not read this time, and another
    /// station read with 64 sooner: at most 64 pending once done, the soonest.
    #[test]
    fn the_cap_holds_for_everything_pending_afterwards() {
        let f = [follow(NTS1, "Daily", Some("daily"))];
        let daily = |from: i64| lineup((1..=64).map(|i| show("Daily", Some("daily"), from + i * H)).collect());
        let (late, early) = (daily(1_000 * H), daily(0));
        let pending: Vec<String> = plan(&f, &[Ahead { url: NTS1, name: "NTS 1", schedule: &late }], 0, false, 64).alerts.iter().map(|a| a.id.clone()).collect();
        assert_eq!(pending.len(), 64);
        let read = plan(&f, &[Ahead { url: NTS2, name: "NTS 2", schedule: &early }], 0, false, 64);
        let c = read.reconcile(&pending);
        // The sooner 64 added; the later 64 removed for them.
        assert_eq!((c.add.len(), c.remove.len()), (64, 64));
        assert_eq!(c.remove, pending);
        // Half as many sooner: those added, as many of the latest removed; someone else's
        // notification neither counts nor goes.
        let some = lineup((1..=32).map(|i| show("Daily", Some("daily"), i * H)).collect());
        let mut with_other = pending.clone();
        with_other.push("song-1".into());
        let c = plan(&f, &[Ahead { url: NTS2, name: "NTS 2", schedule: &some }], 0, false, 64).reconcile(&with_other);
        assert_eq!(c.add.len(), 32);
        assert_eq!(c.remove, pending[32..]);
        // Under the cap: nothing taken away.
        let c = plan(&f, &[Ahead { url: NTS2, name: "NTS 2", schedule: &some }], 0, false, 64).reconcile(&pending[..32]);
        assert_eq!((c.add.len(), c.remove.len()), (32, 0));
    }

    #[test]
    fn merges_follows_by_their_latest_change() {
        let f = follow(NTS1, "A", Some("a"));
        let later_off = Follow { following: false, updated_at_ms: 5, ..f.clone() };
        let other = follow(NTS1, "B", Some("b"));
        let mine = canonical([f.clone(), later_off.clone(), other.clone()]);
        assert_eq!(mine, [later_off, other]);
        // An older follow doesn't undo the unfollow.
        assert_eq!(canonical(mine.iter().cloned().chain([f])), mine);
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
