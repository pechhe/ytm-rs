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
//! reads them into [`Lineup`]s and passes them to [`plan`]; [`reconcile`] then says which
//! of the alerts it has pending to cancel and which to add. An alert's ID changes whenever
//! what it says or when it fires changes, so moved or renamed airings are replaced, never
//! doubled.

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

/// A station's shows ahead, for [`plan`].
pub struct Ahead<'a> {
    pub url: &'a str,
    pub name: &'a str,
    pub lineup: &'a Lineup,
}

/// One local notification: a followed show starting on a station, or about to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Alert {
    /// Starts with [`ALERT_PREFIX`]; changes whenever any other field does.
    pub id: String,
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
    fn new(station: &Ahead, show: &Show, heads_up: bool) -> Self {
        let fire_at_ms = if heads_up { show.start_ms - HEADS_UP_MS } else { show.start_ms };
        let mut alert = Alert {
            id: String::new(),
            station_url: station.url.into(),
            station_name: station.name.into(),
            title: show.title.clone(),
            hosts: show.hosts.clone(),
            start_ms: show.start_ms,
            fire_at_ms,
            heads_up,
        };
        let what = serde_json::to_string(&alert).unwrap_or_default();
        alert.id = format!("{ALERT_PREFIX}{}:{}:{:016x}", show.start_ms, if heads_up { "soon" } else { "on" }, fnv1a(what.as_bytes()));
        alert
    }
}

/// FNV-1a: a hash that stays the same from run to run and build to build.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

/// The alerts to have scheduled at `now_ms`, soonest first and at most `cap` of them: one
/// as each followed show starts and, with `heads_up`, one [`HEADS_UP_MS`] before. One per
/// station and start, whichever follows it matches; none for a moment already past.
pub fn plan(follows: &[Follow], stations: &[Ahead], now_ms: i64, heads_up: bool, cap: usize) -> Vec<Alert> {
    let mut out: Vec<Alert> = Vec::new();
    for station in stations {
        let Some(network) = super::shows::source(station.url).map(|s| s.network()) else { continue };
        for show in station.lineup.shows.iter().filter(|s| s.start_ms > now_ms) {
            if !follows.iter().any(|f| f.matches(&network, show)) {
                continue;
            }
            if heads_up && show.start_ms - HEADS_UP_MS > now_ms {
                out.push(Alert::new(station, show, true));
            }
            out.push(Alert::new(station, show, false));
        }
    }
    out.sort_by(|a, b| (a.fire_at_ms, !a.heads_up, &a.station_url, &a.id).cmp(&(b.fire_at_ms, !b.heads_up, &b.station_url, &b.id)));
    out.dedup_by(|a, b| a.id == b.id || a.station_url == b.station_url && a.start_ms == b.start_ms && a.heads_up == b.heads_up);
    out.truncate(cap);
    out
}

/// What to change to go from the alerts `pending` (their IDs; others' are left alone) to
/// `wanted`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Changes {
    pub remove: Vec<String>,
    pub add: Vec<Alert>,
}

pub fn reconcile(pending: &[String], wanted: &[Alert]) -> Changes {
    let remove = pending.iter().filter(|id| id.starts_with(ALERT_PREFIX) && !wanted.iter().any(|w| &w.id == *id)).cloned().collect();
    let mut add: Vec<Alert> = wanted.iter().filter(|w| !pending.contains(&w.id)).cloned().collect();
    add.dedup_by(|a, b| a.id == b.id);
    Changes { remove, add }
}

/// When a followed show next starts, and where, for the Following list.
pub fn next_airing<'a>(follow: &Follow, stations: &'a [Ahead<'a>], now_ms: i64) -> Option<(&'a Ahead<'a>, &'a Show)> {
    stations
        .iter()
        .filter_map(|st| {
            let network = super::shows::source(st.url)?.network();
            let show = st.lineup.shows.iter().find(|s| s.end_ms > now_ms && follow.matches(&network, s))?;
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
        let lineup = Lineup::from_responses(&source_of(NTS1).unwrap(), [("https://www.nts.live/api/v2/radio/schedule/1", NTS1_AHEAD)]).unwrap();
        let early: Vec<&Show> = lineup.shows.iter().filter(|s| s.title.starts_with("THE EARLY BIRD SHOW")).collect();
        let flo: Vec<&Show> = lineup.shows.iter().filter(|s| s.key.as_deref() == Some("the-breakfast-show-flo")).collect();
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
        let stations = [Ahead { url: NTS1, name: "NTS 1", lineup: &lineup }];
        let alerts = plan(&[f], &stations, 0, false, 64);
        assert!(!alerts.is_empty());
        assert!(alerts.iter().all(|a| a.title.to_uppercase().contains("BREAKFAST")), "{:?}", alerts.iter().map(|a| &a.title).collect::<Vec<_>>());
        // Following the Early Bird plans its every airing, whoever presents it.
        let f = Follow::new(NTS1, "NTS 1", early[0], 1).unwrap();
        let alerts = plan(&[f], &stations, 0, false, 64);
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
        assert_eq!(plan(&[f], &[Ahead { url: SIX, name: "6 Music", lineup: &l }], -1, false, 64).len(), 1);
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

    fn lineup(shows: Vec<Show>) -> Lineup {
        Lineup::new(shows)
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
        let stations = [Ahead { url: NTS1, name: "NTS 1", lineup: &one }, Ahead { url: NTS2, name: "NTS 2", lineup: &two }];
        let follows = [follow(NTS1, "The Early Bird Show w/ Maria Somerville", Some("ebs-maria")), follow(NTS1, "BRADLEY ZERO PRESENTS: RHYTHM SECTION", Some("rhythmsection"))];
        let plan = plan(&follows, &stations, now, false, IOS_PENDING_MAX);
        let got: Vec<_> = plan.iter().map(|a| (a.station_name.as_str(), a.start_ms, a.heads_up)).collect();
        // The one on already isn't alerted; the rest in order, across both channels.
        assert_eq!(got, [("NTS 1", 31 * H, false), ("NTS 2", 40 * H, false), ("NTS 1", 55 * H, false)]);
        assert_eq!((plan[0].title.as_str(), plan[0].hosts.as_deref()), ("THE EARLY BIRD SHOW", Some("JACK ROLLO")));
        assert!(plan.iter().all(|a| a.id.starts_with(ALERT_PREFIX) && a.fire_at_ms == a.start_ms));
        // The same input plans the same IDs.
        assert_eq!(super::plan(&follows, &stations, now + 1, false, 64), plan);
    }

    #[test]
    fn heads_up_comes_five_minutes_before_unless_that_has_passed() {
        let now = 10 * H;
        let l = lineup(vec![show("X w/ A", Some("x"), now + 2 * 60_000), show("X w/ B", Some("x"), now + H)]);
        let stations = [Ahead { url: NTS1, name: "NTS 1", lineup: &l }];
        let plan = plan(&[follow(NTS1, "X", Some("x"))], &stations, now, true, 64);
        let got: Vec<_> = plan.iter().map(|a| (a.fire_at_ms - now, a.heads_up)).collect();
        assert_eq!(got, [(2 * 60_000, false), (H - HEADS_UP_MS, true), (H, false)]);
        assert_ne!(plan[1].id, plan[2].id);
    }

    #[test]
    fn two_follows_of_one_airing_alert_once() {
        let l = lineup(vec![show("THE EARLY BIRD SHOW W/ JACK ROLLO", Some("ebs-jack"), 2 * H)]);
        let stations = [Ahead { url: NTS1, name: "NTS 1", lineup: &l }];
        let follows = [follow(NTS1, "THE EARLY BIRD SHOW W/ MARIA", Some("ebs-maria")), follow(NTS1, "THE EARLY BIRD SHOW W/ JACK ROLLO", Some("ebs-jack"))];
        assert_eq!(plan(&follows, &stations, 0, false, 64).len(), 1);
    }

    #[test]
    fn keeps_the_soonest_within_the_cap() {
        // A daily show for a month, followed with heads-ups: 60 airings, 120 alerts.
        let l = lineup((1..=60).map(|d| show("Daily", Some("daily"), d * 24 * H)).collect());
        let stations = [Ahead { url: NTS1, name: "NTS 1", lineup: &l }];
        let plan = plan(&[follow(NTS1, "Daily", Some("daily"))], &stations, 0, true, IOS_PENDING_MAX);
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
        let stations = [Ahead { url: NTS1, name: "NTS 1", lineup: &l }];
        let f = [follow(NTS1, "A", Some("a"))];
        let first = plan(&f, &stations, now, false, 64);
        // Nothing pending: all added. Someone else's notification stays.
        let c = reconcile(&["song-1".into()], &first);
        assert_eq!((c.add.len(), c.remove.len()), (2, 0));
        let pending: Vec<String> = first.iter().map(|a| a.id.clone()).chain(["song-1".into()]).collect();
        // The same again: nothing to do, so nothing doubles.
        assert_eq!(reconcile(&pending, &first), Changes::default());
        // The second airing moves an hour: its old alert goes, the new one comes.
        shows[1].start_ms += H;
        shows[1].end_ms += H;
        let moved = lineup(shows.clone());
        let stations2 = [Ahead { url: NTS1, name: "NTS 1", lineup: &moved }];
        let second = plan(&f, &stations2, now, false, 64);
        let c = reconcile(&pending, &second);
        assert_eq!(c.remove, [first[1].id.clone()]);
        assert_eq!(c.add.iter().map(|a| a.start_ms).collect::<Vec<_>>(), [26 * H]);
        // Renamed in the schedule: replaced too.
        shows[0].title = "A (Special)".into();
        let renamed = lineup(shows);
        let third = plan(&f, &[Ahead { url: NTS1, name: "NTS 1", lineup: &renamed }], now, false, 64);
        assert_ne!(third[0].id, second[0].id);
        // Unfollowed: every alert goes.
        let none = plan(&[Follow { following: false, ..f[0].clone() }], &stations2, now, false, 64);
        let c = reconcile(&pending, &none);
        assert_eq!((c.add.len(), c.remove.len()), (0, 2));
        // Heads-up switched on: added beside the ones there.
        let with = plan(&f, &stations, now, true, 64);
        let c = reconcile(&pending, &with);
        assert_eq!((c.add.len(), c.remove.len()), (2, 0));
        assert!(c.add.iter().all(|a| a.heads_up));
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
