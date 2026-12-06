//! Shows followed, and a notification as each starts (and, with the heads-up on, five
//! minutes before): local ones the OS schedules from the stations' schedules ahead, so
//! they come with the app closed too. Kept in step on launch, when a show is followed or
//! unfollowed, when the heads-up setting changes, and when the schedules are read again
//! every few hours. Pressing one opens the app on that station, live.
//!
//! What's followed lives in the library (`radio_follows`), so it travels in the sync
//! snapshot with the stations. Matching and planning are `ytm_core::radio::follow`'s.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use ytm_core::radio::follow::{self, Ahead, Alert, Follow, Plan, Schedule};
use ytm_core::radio::shows::{Show, source};

use super::ingest::now_ms;
use crate::library_db::LibraryDb;

#[cfg(target_os = "macos")]
mod mac;

/// How often the schedules ahead are read again.
const REFRESH_MS: i64 = 3 * 3_600_000;
/// The most notifications kept scheduled: iOS's limit, and plenty for the days ahead.
const CAP: usize = follow::IOS_PENDING_MAX;

/// Whether this copy can schedule notifications: on macOS, an app bundle (a bare binary
/// has no identity to send them as).
pub fn available() -> bool {
    #[cfg(target_os = "macos")]
    return mac::available();
    #[cfg(not(target_os = "macos"))]
    false
}

/// Before the window opens: notifications pressed (one that launched the app included)
/// are passed on from here.
pub fn install() {
    #[cfg(target_os = "macos")]
    mac::install();
}

/// How to wake the UI when one is pressed.
pub fn set_wake(wake: fn()) {
    #[cfg(target_os = "macos")]
    mac::set_wake(wake);
    #[cfg(not(target_os = "macos"))]
    let _ = wake;
}

/// The stations of the notifications pressed since last asked: (address, name).
pub fn take_opened() -> Vec<(String, String)> {
    #[cfg(target_os = "macos")]
    return mac::take_opened();
    #[cfg(not(target_os = "macos"))]
    Vec::new()
}

/// Dev hook, in debug builds: a followed show's notification for the station streaming
/// from `url` (named `name`) pressed, as the OS hands it to the app. Whether notifications
/// are made here.
#[cfg(debug_assertions)]
pub fn dev_press(url: &str, name: &str) -> bool {
    #[cfg(target_os = "macos")]
    {
        let alert = Alert { id: String::new(), follow_id: String::new(), station_url: url.to_owned(), station_name: name.to_owned(), title: String::new(), hosts: None, start_ms: 0, fire_at_ms: 0, heads_up: false };
        mac::dev_press(&alert);
        true
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (url, name);
        false
    }
}

/// Dev hook, in debug builds: logs how many notifications are pending, each of them, and
/// those delivered.
#[cfg(debug_assertions)]
pub fn dev_report() {
    #[cfg(target_os = "macos")]
    mac::dev_report();
}

/// Whether the person has turned notifications off for the app (System Settings).
pub fn denied() -> bool {
    #[cfg(target_os = "macos")]
    return mac::denied();
    #[cfg(not(target_os = "macos"))]
    false
}

#[derive(Default)]
struct State {
    /// Every follow and unfollow, as kept (none shown for a show a later version's row
    /// holds).
    follows: Vec<Follow>,
    /// Whether `follows` was read from the store: until it is, what's pending stays as it
    /// is (a failed read isn't nothing followed).
    known: bool,
    /// Each station's shows ahead as read, by address.
    ahead: HashMap<String, Arc<Schedule>>,
    names: HashMap<String, String>,
    reading: bool,
    /// When to read the schedules ahead again, in ms since the epoch.
    due_ms: i64,
    failures: u32,
    /// Counts each change to what's planned from (follows, schedules read, the heads-up),
    /// so a plan made before one is never taken as the OS's now.
    generation: u64,
    /// The generation whose plan the OS has, every change acknowledged.
    applied: Option<u64>,
    applying: bool,
    /// Plans the OS didn't take in a row, and when to try again.
    apply_failures: u32,
    apply_at_ms: i64,
    heads_up: bool,
}

impl State {
    /// What's planned from has changed: the OS's notifications are made to match again.
    fn changed(&mut self) {
        self.generation += 1;
        self.apply_at_ms = 0;
    }

    /// Whether a plan is to be handed to the OS at `now_ms`.
    fn due_to_apply(&self, now_ms: i64) -> bool {
        !self.applying && self.applied != Some(self.generation) && self.apply_at_ms <= now_ms
    }

    /// The OS answered the plan made at `generation`: `done` if it took every change. Only
    /// the plan of what's planned from now counts, done or not: one made before a change
    /// is neither applied nor a failure, and the current plan goes at once. The current
    /// one failing is tried again in a minute, then less often (not just at the next read).
    fn answered(&mut self, generation: u64, done: bool, now_ms: i64) {
        self.applying = false;
        if generation != self.generation {
            return;
        }
        if done {
            self.apply_failures = 0;
            self.applied = Some(generation);
        } else {
            self.apply_failures += 1;
            self.apply_at_ms = now_ms + ytm_core::radio::shows::retry_in_ms(self.apply_failures);
        }
    }

    /// What to do at `now_ms`, every frame, with the heads-up as set and whether the OS
    /// takes notifications from this copy.
    fn step(&mut self, now_ms: i64, heads_up: bool, available: bool) -> Step {
        // The follows not read: what's pending stays as it is. Read, and none followed (the
        // last unfollowed, or hidden by a later version's row), the plan has no alert, so
        // every one of the app's pending goes.
        if !self.known {
            return Step::Wait;
        }
        if self.heads_up != heads_up {
            self.heads_up = heads_up;
            self.changed();
        }
        if !self.reading && self.due_ms <= now_ms {
            self.reading = true;
            return Step::Read;
        }
        // With whatever has been read: a station not read (yet, or since its read failed)
        // keeps its notifications, but an unfollow takes its show's away all the same.
        if !self.due_to_apply(now_ms) {
            return Step::Wait;
        }
        // Without notifications here, the schedules ahead still say when each is next on.
        if !available {
            self.applied = Some(self.generation);
            return Step::Wait;
        }
        let stations = self.stations();
        let ahead: Vec<Ahead> = stations.iter().map(|(u, n, s)| Ahead { url: u, name: n, schedule: s }).collect();
        let plan = follow::plan(&self.follows, &ahead, now_ms, self.heads_up, CAP);
        self.applying = true;
        Step::Apply(plan, self.generation)
    }

    /// Each station read: (address, name, its shows ahead).
    fn stations(&self) -> Vec<(String, String, Arc<Schedule>)> {
        self.ahead.iter().map(|(u, s)| (u.clone(), self.names.get(u).cloned().unwrap_or_default(), s.clone())).collect()
    }
}

/// What [`State::step`] says to do.
enum Step {
    Wait,
    /// Read the schedules ahead.
    Read,
    /// Hand the plan, made at that generation, to the OS.
    Apply(Plan, u64),
}

#[derive(Clone)]
pub struct Alerts {
    state: Arc<Mutex<State>>,
    db: Arc<LibraryDb>,
}

impl Alerts {
    pub fn new(db: Arc<LibraryDb>) -> Self {
        let (follows, known) = match db.radio_follows() {
            Ok(follows) => (follows, true),
            Err(e) => {
                log::warn!("radio follows: {e:#}");
                (Vec::new(), false)
            }
        };
        Self { state: Arc::new(Mutex::new(State { follows, known, ..Default::default() })), db }
    }

    /// The shows followed, oldest first.
    pub fn follows(&self) -> Vec<Follow> {
        self.state.lock().unwrap().follows.iter().filter(|f| f.following).cloned().collect()
    }

    /// The follow `show` on the station streaming from `url` is of, if it's followed.
    pub fn followed(&self, url: &str, show: &Show) -> Option<String> {
        follow::followed(&self.state.lock().unwrap().follows, url, show).map(|f| f.id.clone())
    }

    /// Follows `show`: its notifications are scheduled at once, asking for permission to
    /// show them.
    pub fn follow(&self, url: &str, name: &str, show: &Show) {
        let Some(f) = Follow::new(url, name, show, now_ms()) else { return };
        self.keep(f);
        // The system asks only the first time.
        #[cfg(target_os = "macos")]
        mac::ask();
    }

    /// Unfollows the show followed as `id`: every follow of it (see `follow::canonical`),
    /// whichever airing or title each was made from.
    pub fn unfollow(&self, id: &str) {
        let now = now_ms();
        let Some(f) = self.state.lock().unwrap().follows.iter().find(|f| f.id == id && f.following).cloned() else { return };
        self.keep(Follow { following: false, updated_at_ms: now, ..f });
    }

    fn keep(&self, mut f: Follow) {
        // After what's kept for its show, so the change wins in a sync.
        let last = self.state.lock().unwrap().follows.iter().filter(|o| o.same_series(&f)).map(|o| o.updated_at_ms).max();
        if let Some(last) = last {
            f.updated_at_ms = f.updated_at_ms.max(last + 1);
        }
        // As kept: one with every other follow of its show.
        let follows = match self.db.set_radio_follow(&f).and_then(|_| self.db.radio_follows()) {
            Ok(follows) => follows,
            Err(e) => {
                log::warn!("radio follows: {e:#}");
                return;
            }
        };
        let mut st = self.state.lock().unwrap();
        st.follows = follows;
        st.known = true;
        // Read what's newly followed's station's schedule now; the plan is made again
        // either way.
        st.due_ms = 0;
        st.changed();
    }

    /// The follows as kept now, after a sync snapshot was merged in. Not read, they stay
    /// as they were.
    pub fn reload(&self) {
        let follows = match self.db.radio_follows() {
            Ok(follows) => follows,
            Err(e) => {
                log::warn!("radio follows: {e:#}");
                return;
            }
        };
        let mut st = self.state.lock().unwrap();
        st.follows = follows;
        st.known = true;
        st.due_ms = 0;
        st.changed();
    }

    /// Whether the schedules ahead are being read.
    pub fn reading(&self) -> bool {
        self.state.lock().unwrap().reading
    }

    /// When the show followed as `id` is next on, and where: (start, end, station's name).
    pub fn next(&self, id: &str) -> Option<(i64, i64, String)> {
        let st = self.state.lock().unwrap();
        let f = st.follows.iter().find(|f| f.id == id)?;
        let stations = st.stations();
        let ahead: Vec<Ahead> = stations.iter().map(|(u, n, s)| Ahead { url: u, name: n, schedule: s }).collect();
        follow::next_airing(f, &ahead, now_ms()).map(|(st, s)| (s.start_ms, s.end_ms, st.name.to_owned()))
    }

    /// Every frame: reads the schedules ahead of the stations with followed shows when
    /// due, and keeps the OS's notifications in step with them and `heads_up`. Cheap when
    /// nothing's due.
    pub fn tick(&self, backend: &crate::backend::Backend, heads_up: bool) {
        let now = now_ms();
        let mut st = self.state.lock().unwrap();
        match st.step(now, heads_up, available()) {
            Step::Wait => {}
            Step::Read => {
                // The presets and the person's own, as on the Stations page.
                let mut stations: Vec<(String, String)> = super::stations::presets().into_iter().map(|s| (s.url, s.name)).collect();
                stations.extend(self.db.radio_stations().unwrap_or_default().into_iter().map(|s| (s.url, s.name)));
                for (u, n) in &stations {
                    st.names.insert(u.clone(), n.clone());
                }
                let urls: Vec<String> = follow::stations_to_read(&st.follows, stations.iter().map(|(u, _)| u.as_str())).into_iter().map(str::to_owned).collect();
                drop(st);
                let (this, http, wake) = (self.clone(), backend.http(), backend.clone());
                backend.spawn(async move {
                    let mut read = HashMap::new();
                    let mut failed = false;
                    for url in urls {
                        let Some(src) = source(&url) else { continue };
                        let at = now_ms();
                        let requests = src.ahead_requests(at);
                        let mut bodies = Vec::new();
                        super::shows::fetch_all(&http, requests.clone(), &mut bodies).await;
                        match Schedule::read(&src, &requests, bodies.iter().map(|(r, b)| (r.as_str(), b.as_str())), at) {
                            Ok(mut s) => {
                                super::shows::dev_fake(&url, &mut s.lineup);
                                // Part read: what was read is kept, but it cancels nothing beyond
                                // where its shows run unbroken.
                                failed |= !s.complete;
                                read.insert(url, s);
                            }
                            Err(e) => {
                                log::info!("radio alerts: {url}: {e}");
                                failed = true;
                            }
                        }
                    }
                    this.read(read, failed);
                    wake.wake();
                });
            }
            // Handed to the OS off the UI thread (it answers through callbacks).
            Step::Apply(plan, generation) => {
                drop(st);
                let this = self.clone();
                let spawned = std::thread::Builder::new().name("radio-alerts".into()).spawn(move || {
                    let done = apply(&plan);
                    this.state.lock().unwrap().answered(generation, done, now_ms());
                });
                if spawned.is_err() {
                    self.state.lock().unwrap().answered(generation, false, now);
                }
            }
        }
    }

    /// The line-up of the station streaming from `url` read (for what's on now and next):
    /// taken into its schedule ahead, if it has one, where it says what's on. A complete
    /// read says that from when it was made, so an airing moved there, or gone, is
    /// cancelled; a part read only where its shows run unbroken. Not where a read made
    /// after it has said so already: reads end in any order, and the later-made one counts.
    pub fn lineup_read(&self, url: &str, fresh: Schedule) {
        let mut st = self.state.lock().unwrap();
        let Some(old) = st.ahead.get(url) else { return };
        let mut schedule = Schedule::clone(old);
        schedule.overlay(fresh);
        if *old.as_ref() != schedule {
            st.ahead.insert(url.to_owned(), Arc::new(schedule));
            st.changed();
        }
    }

    fn read(&self, read: HashMap<String, Schedule>, failed: bool) {
        let now = now_ms();
        let mut st = self.state.lock().unwrap();
        st.reading = false;
        // Only those read: one that failed keeps what it had, and one part read keeps it
        // where it didn't read.
        for (url, fresh) in read {
            let mut schedule = st.ahead.get(&url).map_or_else(Schedule::default, |s| Schedule::clone(s));
            schedule.overlay(fresh);
            st.ahead.insert(url, Arc::new(schedule));
        }
        st.failures = if failed { st.failures + 1 } else { 0 };
        st.due_ms = now + if failed { ytm_core::radio::shows::retry_in_ms(st.failures) } else { REFRESH_MS };
        st.changed();
    }
}

/// The OS's pending notifications made to match `plan`: true once the OS has
/// acknowledged every one added.
fn apply(plan: &Plan) -> bool {
    #[cfg(target_os = "macos")]
    {
        let Some(pending) = mac::pending() else { return false };
        let changes = plan.reconcile(&pending);
        if !changes.remove.is_empty() {
            mac::remove(&changes.remove);
        }
        let added: Vec<_> = changes.add.iter().map(|a| {
            let (title, body) = text(a);
            mac::add(a, &title, &body)
        }).collect();
        let ok = mac::acknowledged(added);
        if !changes.remove.is_empty() || !changes.add.is_empty() {
            log::info!("radio alerts: {} planned, {} added, {} removed{}", plan.alerts.len(), changes.add.len(), changes.remove.len(), if ok { "" } else { "; not all added" });
        }
        ok
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = plan;
        true
    }
}

/// A notification's title and the line under it.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn text(a: &Alert) -> (String, String) {
    let title = if a.heads_up {
        crate::tr!("radio-alert-soon", show = a.title.as_str(), station = a.station_name.as_str())
    } else {
        crate::tr!("radio-alert-on", show = a.title.as_str(), station = a.station_name.as_str())
    };
    let body = a.hosts.as_deref().map(|h| crate::tr!("radio-show-hosts", hosts = h)).unwrap_or_default();
    (title, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_are_kept_and_unfollowed() {
        let dir = std::env::temp_dir().join(format!("ytm-radio-alerts-{}", uuid::Uuid::new_v4()));
        let db = LibraryDb::open(&dir).unwrap();
        let alerts = Alerts::new(db.clone());
        let nts = "https://stream-relay-geo.ntslive.net/stream";
        let show = Show { title: "THE EARLY BIRD SHOW".into(), hosts: Some("JACK ROLLO".into()), key: Some("ebs-jack".into()), ..Default::default() };
        alerts.follow(nts, "NTS 1", &show);
        let id = alerts.followed(nts, &show).unwrap();
        // Another host's episode is the same show.
        let other = Show { key: Some("ebs-maria".into()), hosts: Some("MARIA SOMERVILLE".into()), ..show.clone() };
        assert_eq!(alerts.followed(nts, &other).as_deref(), Some(id.as_str()));
        assert_eq!(Alerts::new(db.clone()).follows().len(), 1);
        alerts.unfollow(&id);
        assert!(alerts.followed(nts, &show).is_none());
        assert!(Alerts::new(db).follows().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_plan_overtaken_or_failed_is_not_taken_as_applied() {
        let mut st = State::default();
        assert!(st.due_to_apply(0));
        // A plan handed over; an unfollow comes before the OS answers.
        st.applying = true;
        let made = st.generation;
        st.changed();
        assert!(!st.due_to_apply(0));
        st.answered(made, true, 0);
        assert_eq!(st.applied, None);
        // So it's planned again at once, and this one counts.
        assert!(st.due_to_apply(0));
        st.applying = true;
        st.answered(st.generation, true, 0);
        assert_eq!(st.applied, Some(st.generation));
        assert!(!st.due_to_apply(0));
        // Not all added: tried again in a minute, then less often; a change, at once.
        st.changed();
        st.applying = true;
        st.answered(st.generation, false, 0);
        assert!(!st.due_to_apply(59_999) && st.due_to_apply(60_000));
        st.applying = true;
        st.answered(st.generation, false, 60_000);
        assert!(!st.due_to_apply(60_000 + 119_999) && st.due_to_apply(60_000 + 120_000));
        st.changed();
        assert!(st.due_to_apply(60_001));
    }

    /// The review's MacEpochProbe: an add handed over, then an unfollow; the add fails.
    #[test]
    fn an_obsolete_plan_failing_never_holds_back_the_current_one() {
        let mut st = State { applying: true, ..Default::default() };
        let old = st.generation;
        st.changed();
        st.answered(old, false, 0);
        // The unfollow's plan goes at once, not in a minute.
        assert!(st.due_to_apply(1));
        assert_eq!((st.apply_failures, st.apply_at_ms), (0, 0));
        // Nor does an obsolete one's failure count towards the current one's retries.
        st.applying = true;
        st.answered(st.generation, false, 1);
        assert!(!st.due_to_apply(60_000) && st.due_to_apply(60_001));
    }

    #[test]
    fn says_what_is_on_where() {
        let a = Alert { id: String::new(), follow_id: String::new(), station_url: String::new(), station_name: "NTS 1".into(), title: "THE EARLY BIRD SHOW".into(), hosts: Some("Jack Rollo".into()), start_ms: 0, fire_at_ms: 0, heads_up: false };
        let (title, body) = text(&a);
        assert_eq!(title, crate::tr!("radio-alert-on", show = "THE EARLY BIRD SHOW", station = "NTS 1"));
        assert_eq!(body, crate::tr!("radio-show-hosts", hosts = "Jack Rollo"));
        assert_ne!(text(&Alert { heads_up: true, ..a }).0, title);
    }

    /// The ninth review's case: the last show followed hidden (a later version's row kept
    /// by an ID it's known by), or unfollowed. The follows are read, so with none followed
    /// every one of the app's pending goes, and nothing else; a read that failed takes
    /// none away.
    #[test]
    fn none_followed_takes_every_alert_away_but_a_failed_read_none() {
        let dir = std::env::temp_dir().join(format!("ytm-radio-alerts-{}", uuid::Uuid::new_v4()));
        let nts = "https://stream-relay-geo.ntslive.net/stream";
        let (h, now) = (3_600_000, 1_000_000_000_000);
        let show = Show { title: "THE EARLY BIRD SHOW".into(), hosts: Some("JACK ROLLO".into()), key: Some("ebs-jack".into()), start_ms: now + h, end_ms: now + 2 * h, ..Default::default() };
        // The same show under a shorter title: kept as one, by another ID.
        let other = Show { title: "EARLY BIRD".into(), start_ms: now + 3 * h, end_ms: now + 4 * h, ..show.clone() };
        // A frame: the plan it hands to the OS, if any, the schedule read first if due.
        let plan = |alerts: &Alerts| {
            let step = |alerts: &Alerts| {
                let mut st = alerts.state.lock().unwrap();
                st.applying = false;
                st.step(now, false, true)
            };
            match step(alerts) {
                Step::Read => {
                    let lineup = ytm_core::radio::shows::Lineup::new([show.clone(), other.clone()]);
                    alerts.state.lock().unwrap().names.insert(nts.into(), "NTS 1".into());
                    alerts.read(HashMap::from([(nts.to_owned(), Schedule { lineup, complete: false, known: None })]), false);
                    match step(alerts) {
                        Step::Apply(plan, _) => Some(plan),
                        _ => None,
                    }
                }
                Step::Apply(plan, _) => Some(plan),
                Step::Wait => None,
            }
        };
        let sql = |f: &dyn Fn(&rusqlite::Connection)| f(&rusqlite::Connection::open(dir.join("library.db")).unwrap());
        let theirs = "other-app:reminder".to_owned();

        // Followed by both titles (kept as one), two alerts pending, and
        // another app's notification.
        let db = LibraryDb::open(&dir).unwrap();
        let alerts = Alerts::new(db.clone());
        alerts.follow(nts, "NTS 1", &show);
        alerts.follow(nts, "NTS 1", &other);
        let made = plan(&alerts).unwrap();
        assert_eq!(made.alerts.len(), 2);
        let mut pending: Vec<String> = made.alerts.iter().map(|a| a.id.clone()).collect();
        pending.push(theirs.clone());
        assert_eq!(made.reconcile(&pending), follow::Changes::default());
        let ids = alerts.state.lock().unwrap().follows[0].ids();
        assert_eq!(ids.len(), 2);

        // Hidden by a later version's row kept by the ID it's known by besides its own.
        let alias = ids[1].clone();
        assert_ne!(alias, ids[0]);
        sql(&|c| {
            c.execute("INSERT OR REPLACE INTO radio_follows (id, follow_json, updated_at_ms) VALUES (?1, ?2, 9999)", rusqlite::params![alias, format!(r#"{{"id":"{alias}","shape":"a later version's"}}"#)]).unwrap();
        });
        alerts.reload();
        assert!(alerts.follows().is_empty());
        let hidden = plan(&alerts).expect("the follows were read");
        assert_eq!(hidden.reconcile(&pending), follow::Changes { remove: pending[..2].to_vec(), add: Vec::new() });
        // And from a fresh start, as on the next launch.
        let fresh = Alerts::new(db.clone());
        assert_eq!(plan(&fresh).unwrap().reconcile(&pending).remove, pending[..2]);

        // Shown again, then the last show unfollowed.
        sql(&|c| {
            c.execute("DELETE FROM radio_follows WHERE id = ?1", [&alias]).unwrap();
        });
        alerts.reload();
        assert_eq!(plan(&alerts).unwrap().reconcile(&pending), follow::Changes::default());
        alerts.unfollow(&alerts.follows()[0].id);
        assert!(alerts.follows().is_empty());
        assert_eq!(plan(&alerts).unwrap().reconcile(&pending), follow::Changes { remove: pending[..2].to_vec(), add: Vec::new() });

        // Followed again; then the follows can't be read: what's pending stays, whether
        // they were read before (a reload) or not (a launch).
        alerts.follow(nts, "NTS 1", &show);
        let before = plan(&alerts).unwrap();
        sql(&|c| {
            c.execute("ALTER TABLE radio_follows RENAME TO radio_follows_away", []).unwrap();
        });
        alerts.reload();
        let after = plan(&alerts).unwrap();
        assert_eq!((after.alerts.len(), after.reconcile(&pending)), (before.alerts.len(), before.reconcile(&pending)));
        assert!(after.reconcile(&pending).remove.is_empty());
        let unread = Alerts::new(db.clone());
        assert!(unread.follows().is_empty());
        assert!(plan(&unread).is_none(), "no plan, so nothing pending is touched");
        assert!(matches!(unread.state.lock().unwrap().step(now, false, true), Step::Wait));
        drop((alerts, fresh, unread, db));
        let _ = std::fs::remove_dir_all(dir);
    }
}
