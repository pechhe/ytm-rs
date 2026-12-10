//! The splash at every launch, and once (for a copy that was set up before this too) the
//! welcome: a few steps, each skippable, to sign in, connect Spotify, pick stations and
//! follow shows, each through what the app already has for it. Both are drawn from the
//! app's root (`gate`) in the splash's look (`crate::splash`): the splash over whatever's
//! drawn beneath it, the welcome in place of the app.
//!
//! Leaving partway keeps the step it was on, and it opens there at the next launch. A
//! followed show's notification, pressed, puts it away for the rest of that run (and the
//! splash with it), so the station it opens is what's seen; it's back at the next launch.

mod splash;
mod steps;

use egui::Ui;

use super::{App, Page};
use crate::radio::Station;
use crate::transfer::Account;

/// The welcome's steps, in order: each has its key in [`Step::key`], whether it's done in
/// [`Step::done`], and its screen in `steps`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Step {
    Welcome,
    YouTube,
    Spotify,
    Stations,
    Shows,
    Done,
}

impl Step {
    const ALL: [Step; 6] = [Step::Welcome, Step::YouTube, Step::Spotify, Step::Stations, Step::Shows, Step::Done];

    /// As saved, for opening there again.
    fn key(self) -> &'static str {
        match self {
            Step::Welcome => "welcome",
            Step::YouTube => "youtube",
            Step::Spotify => "spotify",
            Step::Stations => "stations",
            Step::Shows => "shows",
            Step::Done => "done",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.key() == key)
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|s| *s == self).unwrap_or(0)
    }

    fn next(self) -> Option<Self> {
        Self::ALL.get(self.index() + 1).copied()
    }

    fn back(self) -> Option<Self> {
        self.index().checked_sub(1).map(|i| Self::ALL[i])
    }

    /// Whether what this step is for is done already (ticked on its dot).
    fn done(self, f: Facts) -> bool {
        match self {
            Step::Welcome | Step::Done => false,
            Step::YouTube => f.signed_in,
            Step::Spotify => f.spotify,
            Step::Stations => f.picked,
            Step::Shows => f.followed,
        }
    }
}

/// What's set up already.
#[derive(Clone, Copy, Debug, Default)]
struct Facts {
    signed_in: bool,
    spotify: bool,
    picked: bool,
    followed: bool,
}

/// How far the welcome has got, as saved in the settings (`welcome`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Progress {
    /// Never shown: a new copy, or one set up before the welcome existed.
    Unseen,
    /// Left partway, on this step.
    At(Step),
    /// Gone through, or skipped.
    Seen,
}

const SEEN: &str = "seen";

impl Progress {
    fn load(saved: Option<&str>) -> Self {
        match saved.map(str::trim) {
            None | Some("") => Self::Unseen,
            Some(SEEN) => Self::Seen,
            // A step a later version has: it was shown there, so not again here.
            Some(key) => Step::from_key(key).map_or(Self::Seen, Self::At),
        }
    }

    fn saved(self) -> Option<&'static str> {
        match self {
            Self::Unseen => None,
            Self::At(step) => Some(step.key()),
            Self::Seen => Some(SEEN),
        }
    }

    /// The step to show, while the welcome is to be shown.
    fn step(self) -> Option<Step> {
        match self {
            Self::Unseen => Some(Step::Welcome),
            Self::At(step) => Some(step),
            Self::Seen => None,
        }
    }
}

pub(super) struct Welcome {
    progress: Progress,
    splash: splash::Clock,
    /// When the step on screen opened, and from which side (for its slide in).
    opened: Option<(f64, f32)>,
    /// When the Shows step opened, for how long to wait for the schedules.
    shows_since: Option<f64>,
    /// The step's height as last drawn, to centre it.
    last_height: Option<(Step, f32)>,
    /// Put away for this run (a notification was pressed), where it was left kept.
    hidden: bool,
    /// The step whose screen has read what it shows (`steps::opening`).
    read: Option<Step>,
    /// Whether a Spotify sign-in is saved, as read when the welcome is set to show (and
    /// again on its Spotify step): reading it changes nothing, unlike reading the account,
    /// which drops one Spotify turns down. Before any step is drawn, so one resumed past
    /// the Spotify step (on Done, say) still counts it.
    spotify_saved: bool,
}

impl Welcome {
    /// With the settings as saved (`welcome`), and how to read whether a Spotify sign-in
    /// is saved (read only if the welcome is to show).
    pub(super) fn new(saved: Option<&str>, spotify_saved: impl FnOnce() -> bool) -> Self {
        // Dev hook: YTM_WELCOME=<step> opens on that step, whatever was saved; `seen`, on
        // the app (the splash alone).
        let progress = match super::dev_var("YTM_WELCOME") {
            Some(SEEN) => Progress::Seen,
            Some(key) => Step::from_key(key).map_or(Progress::load(saved), Progress::At),
            None => Progress::load(saved),
        };
        let spotify_saved = progress.step().is_some() && spotify_saved();
        Self { progress, splash: splash::Clock::default(), opened: None, shows_since: None, last_height: None, hidden: false, read: None, spotify_saved }
    }

    pub(super) fn save(&self, storage: &mut dyn eframe::Storage) {
        if let Some(v) = self.progress.saved() {
            storage.set_string("welcome", v.to_owned());
        }
    }

    fn step(&self) -> Option<Step> {
        if self.hidden { None } else { self.progress.step() }
    }

    /// A followed show's notification was pressed: the welcome (and the splash) make way
    /// for its station for the rest of this run, without counting as seen.
    pub(super) fn notification_opened(&mut self) {
        self.hidden = true;
        self.splash.end();
        self.opened = None;
        self.shows_since = None;
        self.read = None;
    }

    fn go(&mut self, step: Step, now: f64) {
        let from = self.step().map_or(0, Step::index);
        self.opened = Some((now, if step.index() >= from { 1.0 } else { -1.0 }));
        self.progress = Progress::At(step);
        self.read = None;
    }

    fn finish(&mut self) {
        self.progress = Progress::Seen;
        self.opened = None;
        self.shows_since = None;
    }

    /// Settings › Set up again: the welcome from its first step, now.
    pub(super) fn restart(&mut self, spotify_saved: bool) {
        self.progress = Progress::At(Step::Welcome);
        self.spotify_saved = spotify_saved;
        self.hidden = false;
        self.read = None;
        self.opened = None;
        self.shows_since = None;
    }
}

/// Automated runs (`YTM_BACKGROUND`, unless they ask for `YTM_WELCOME`) and
/// `YTM_NO_WELCOME` go straight to the app.
fn dev_skip() -> bool {
    let asked = super::dev_var("YTM_WELCOME").is_some();
    (std::env::var_os("YTM_BACKGROUND").is_some() && !asked) || std::env::var_os("YTM_NO_WELCOME").is_some()
}

/// Whether motion is to be kept down: the system's Reduce Motion, or the app's animation
/// speed Off. Dev hook: `YTM_REDUCE_MOTION=1`.
pub(super) fn reduce_motion() -> bool {
    crate::theme::anim_off() || std::env::var_os("YTM_REDUCE_MOTION").is_some() || system_reduce_motion()
}

#[cfg(target_os = "macos")]
fn system_reduce_motion() -> bool {
    use std::sync::OnceLock;
    // Read once a launch: it decides how the splash and the welcome move from the start.
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        use objc2::runtime::AnyObject;
        // SAFETY: class methods of AppKit's NSWorkspace, which is always there in an app.
        unsafe {
            let workspace: *mut AnyObject = objc2::msg_send![objc2::class!(NSWorkspace), sharedWorkspace];
            !workspace.is_null() && objc2::msg_send![workspace, accessibilityDisplayShouldReduceMotion]
        }
    })
}

#[cfg(not(target_os = "macos"))]
fn system_reduce_motion() -> bool {
    false
}

/// From the app's root, each frame the full window shows: the splash over what's drawn
/// after, and the welcome. True when the welcome has the window, and the app isn't drawn.
pub(super) fn gate(app: &mut App, ui: &mut Ui, frame: &eframe::Frame, now: f64) -> bool {
    if dev_skip() {
        return false;
    }
    let gpu = crate::splash::Gpu::of(frame);
    let welcome = app.welcome.step().is_some();
    // Ready once the page opening has its first data, or failed to get it; the welcome
    // needs nothing loaded.
    let ready = welcome || !(app.loading || (app.page == Page::Home && app.home_loading));
    splash::show(app, ui.ctx(), gpu, now, ready);
    if !welcome {
        return false;
    }
    steps::show(app, ui, gpu, now);
    true
}

/// What's set up already, for the steps' ticks.
fn facts(app: &App) -> Facts {
    Facts {
        signed_in: app.logged_in,
        spotify: spotify_connected(&app.transfer.account.lock().unwrap(), &app.welcome),
        picked: !valid_picks(&super::radio::listed_stations(app), &app.radio_ui.picked).is_empty(),
        followed: !app.radio.alerts.follows().is_empty(),
    }
}

/// Whether Spotify is connected, as far as is known without reading the account (which
/// would drop a sign-in Spotify turns down): its account already read, or a sign-in saved.
fn spotify_connected(account: &Account, welcome: &Welcome) -> bool {
    matches!(account, Account::SignedIn { .. }) || welcome.spotify_saved
}

/// The picks that are still stations, in the order picked: one removed since, or from
/// another copy's settings, counts for nothing.
fn valid_picks(all: &[Station], picked: &[String]) -> Vec<String> {
    picked.iter().filter(|p| all.iter().any(|s| s.url == **p)).cloned().collect()
}

/// The stations whose shows the Shows step lists: those picked that list their shows, or,
/// with none of the picks still a station, every built-in station that does.
fn show_stations(all: &[Station], picked: &[String]) -> Vec<Station> {
    let listed = |s: &&Station| ytm_core::radio::shows::source(&s.url).is_some();
    let picked = valid_picks(all, picked);
    if picked.is_empty() {
        return all.iter().filter(|s| !s.added).filter(listed).cloned().collect();
    }
    all.iter().filter(|s| picked.contains(&s.url)).filter(listed).cloned().collect()
}

/// Picks `url`, or unpicks it, keeping the order picked.
fn toggle_pick(picked: &mut Vec<String>, url: &str) {
    match picked.iter().position(|p| p == url) {
        Some(i) => {
            picked.remove(i);
        }
        None => picked.push(url.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_never_shown_the_welcome_shows_it_once() {
        // A new copy, and one set up before the welcome existed: no `welcome` saved.
        let p = Progress::load(None);
        assert_eq!(p.step(), Some(Step::Welcome));
        // Nothing written until it's been shown.
        assert_eq!(p.saved(), None);
        let mut w = Welcome::new(None, || false);
        w.finish();
        let back = Progress::load(w.progress.saved());
        assert_eq!(back, Progress::Seen);
        assert_eq!(back.step(), None);
    }

    #[test]
    fn leaving_partway_opens_on_the_same_step() {
        let mut w = Welcome::new(None, || false);
        w.go(Step::Stations, 1.0);
        let back = Welcome::new(w.progress.saved(), || false);
        assert_eq!(back.progress.step(), Some(Step::Stations));
    }

    #[test]
    fn setting_up_again_starts_over_after_it_was_seen() {
        let mut w = Welcome::new(Some(SEEN), || panic!("not read for a welcome that won't show"));
        assert_eq!(w.progress.step(), None);
        w.restart(false);
        assert_eq!(w.progress.step(), Some(Step::Welcome));
    }

    #[test]
    fn a_step_this_version_does_not_know_counts_as_seen() {
        assert_eq!(Progress::load(Some("a-later-step")), Progress::Seen);
        assert_eq!(Progress::load(Some("")), Progress::Unseen);
        for step in Step::ALL {
            assert_eq!(Progress::load(Progress::At(step).saved()), Progress::At(step));
        }
    }

    #[test]
    fn steps_go_forward_and_back_in_order() {
        assert_eq!(Step::Welcome.back(), None);
        assert_eq!(Step::Welcome.next(), Some(Step::YouTube));
        assert_eq!(Step::Stations.next(), Some(Step::Shows));
        assert_eq!(Step::Shows.back(), Some(Step::Stations));
        assert_eq!(Step::Done.next(), None);
        // Every step reached from the first, once each.
        let mut seen = vec![Step::Welcome];
        while let Some(s) = seen.last().unwrap().next() {
            seen.push(s);
        }
        assert_eq!(seen, Step::ALL);
    }

    #[test]
    fn resumed_on_done_a_saved_spotify_sign_in_counts_before_anything_is_drawn() {
        // Left on Done last time, with a Spotify sign-in saved and its account not read
        // this run (reading it isn't how the welcome learns of it).
        let w = Welcome::new(Some("done"), || true);
        assert_eq!(w.step(), Some(Step::Done));
        let spotify = spotify_connected(&Account::Unknown, &w);
        assert!(spotify, "the saved sign-in counts from the first frame");
        // Done shows the Spotify line and Copy playlists, and its dot is ticked, on this.
        assert!(Step::Spotify.done(Facts { spotify, ..Facts::default() }));
        // None saved: not connected, and nothing offered.
        assert!(!spotify_connected(&Account::Unknown, &Welcome::new(Some("done"), || false)));
        // Set up again from Settings: read afresh.
        let mut seen = Welcome::new(Some(SEEN), || unreachable!());
        assert!(!spotify_connected(&Account::Unknown, &seen));
        seen.restart(true);
        assert!(spotify_connected(&Account::Unknown, &seen));
    }

    #[test]
    fn steps_already_done_are_ticked() {
        let f = Facts { signed_in: true, spotify: false, picked: true, followed: false };
        let ticked: Vec<Step> = Step::ALL.into_iter().filter(|s| s.done(f)).collect();
        assert_eq!(ticked, [Step::YouTube, Step::Stations]);
        assert!(Step::ALL.iter().all(|s| !s.done(Facts::default())));
    }

    fn station(url: &str, added: bool) -> Station {
        Station { name: url.into(), url: url.into(), about: String::new(), added, logo: None }
    }

    #[test]
    fn shows_are_listed_for_the_stations_picked_or_else_the_scheduled_ones() {
        let nts = "https://stream-relay-geo.ntslive.net/stream";
        let rinse = "https://admin.stream.rinse.fm/proxy/rinse_uk/stream";
        let plain = "https://example.com/stream.mp3";
        let all = [station(rinse, false), station(nts, false), station(plain, false), station("https://stream-relay-geo.ntslive.net/stream2", true)];
        let urls = |v: Vec<Station>| v.into_iter().map(|s| s.url).collect::<Vec<_>>();
        // Picked: those of them that list their shows, in the stations' order.
        assert_eq!(urls(show_stations(&all, &[plain.into(), nts.into()])), [nts]);
        // None picked: the built-in stations with schedules.
        assert_eq!(urls(show_stations(&all, &[])), [rinse, nts]);
    }

    #[test]
    fn a_notification_puts_the_welcome_away_until_the_next_launch() {
        // Left on Stations last time; this launch (or while it's up) a followed show's
        // notification is pressed, through the hook the OS's press goes through.
        let mut w = Welcome::new(Some("stations"), || false);
        assert_eq!(w.step(), Some(Step::Stations));
        #[cfg(all(target_os = "macos", debug_assertions))]
        {
            assert!(crate::radio::alerts::dev_press("https://stream-relay-geo.ntslive.net/stream", "NTS 1"));
            assert!(crate::radio::alerts::take_opened().iter().any(|(url, _)| url.ends_with("/stream")));
        }
        w.notification_opened();
        // Not shown, nor the splash, for the rest of the run: the station is what's seen.
        assert_eq!(w.step(), None);
        assert_eq!(w.splash.phase(0.0, false, false), None);
        // But not seen: the next launch opens where it was left.
        assert_eq!(w.progress.saved(), Some("stations"));
        assert_eq!(Welcome::new(w.progress.saved(), || false).step(), Some(Step::Stations));
        // Never shown before: still to be shown.
        let mut fresh = Welcome::new(None, || false);
        fresh.notification_opened();
        assert_eq!(fresh.step(), None);
        assert_eq!(Welcome::new(fresh.progress.saved(), || false).step(), Some(Step::Welcome));
        // Asked for again from Settings, it shows.
        fresh.restart(false);
        assert_eq!(fresh.step(), Some(Step::Welcome));
    }

    #[test]
    fn a_station_of_ones_own_in_the_library_is_there_to_pick() {
        // As in a library copied from another Mac, before Radio has been opened.
        let db = crate::library_db::LibraryDb::open(&std::env::temp_dir().join(format!("ytm-welcome-{}", uuid::Uuid::new_v4()))).unwrap();
        let own = "https://example.com/my-station.mp3";
        db.add_radio_station(own, "My Station").unwrap();
        let all = super::super::radio::stations_with(&db.radio_stations().unwrap());
        let mine = all.iter().find(|s| s.url == own).expect("the user's station is listed");
        assert!(mine.added && mine.name == "My Station");
        // The presets come first, and all of them.
        assert_eq!(all.len(), crate::radio::stations::presets().len() + 1);
        // Picked, it counts.
        assert_eq!(valid_picks(&all, &[own.into()]), [own]);
    }

    #[test]
    fn picks_no_longer_stations_count_for_nothing() {
        let db = crate::library_db::LibraryDb::open(&std::env::temp_dir().join(format!("ytm-welcome-{}", uuid::Uuid::new_v4()))).unwrap();
        let all = super::super::radio::stations_with(&db.radio_stations().unwrap());
        let defaults = show_stations(&all, &[]);
        assert!(!defaults.is_empty(), "the built-in stations list their shows");
        // Only a stale pick (a station removed, or another copy's): the default shows.
        let stale = ["https://example.com/removed.mp3".to_owned()];
        assert!(valid_picks(&all, &stale).is_empty());
        let urls = |v: Vec<Station>| v.into_iter().map(|s| s.url).collect::<Vec<_>>();
        assert_eq!(urls(show_stations(&all, &stale)), urls(defaults));
        // A stale pick beside a real one: the real one's.
        let nts = "https://stream-relay-geo.ntslive.net/stream";
        assert_eq!(urls(show_stations(&all, &[stale[0].clone(), nts.into()])), [nts]);
    }

    #[test]
    fn picking_again_unpicks_and_keeps_the_order() {
        let mut picked = Vec::new();
        for url in ["a", "b", "c", "b"] {
            toggle_pick(&mut picked, url);
        }
        assert_eq!(picked, ["a", "c"]);
    }
}
