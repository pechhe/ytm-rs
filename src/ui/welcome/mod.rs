//! The splash at every launch, and once (for a copy that was set up before this too) the
//! welcome: a few steps, each skippable, to sign in, connect Spotify, pick stations and
//! follow shows, each through what the app already has for it. Both are drawn from the
//! app's root (`gate`) in the splash's look (`crate::splash`): the splash over whatever's
//! drawn beneath it, the welcome in place of the app.
//!
//! Leaving partway keeps the step it was on, and it opens there at the next launch.

mod splash;
mod steps;

use egui::Ui;

use super::{App, Page};
use crate::radio::Station;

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
}

impl Welcome {
    /// With the settings as saved (`welcome`).
    pub(super) fn new(saved: Option<&str>) -> Self {
        // Dev hook: YTM_WELCOME=<step> opens on that step, whatever was saved; `seen`, on
        // the app (the splash alone).
        let progress = match super::dev_var("YTM_WELCOME") {
            Some(SEEN) => Progress::Seen,
            Some(key) => Step::from_key(key).map_or(Progress::load(saved), Progress::At),
            None => Progress::load(saved),
        };
        Self { progress, splash: splash::Clock::default(), opened: None, shows_since: None, last_height: None }
    }

    pub(super) fn save(&self, storage: &mut dyn eframe::Storage) {
        if let Some(v) = self.progress.saved() {
            storage.set_string("welcome", v.to_owned());
        }
    }

    fn step(&self) -> Option<Step> {
        self.progress.step()
    }

    fn go(&mut self, step: Step, now: f64) {
        let from = self.step().map_or(0, Step::index);
        self.opened = Some((now, if step.index() >= from { 1.0 } else { -1.0 }));
        self.progress = Progress::At(step);
    }

    fn finish(&mut self) {
        self.progress = Progress::Seen;
        self.opened = None;
        self.shows_since = None;
    }

    /// Settings › Set up again: the welcome from its first step, now.
    pub(super) fn restart(&mut self) {
        self.progress = Progress::At(Step::Welcome);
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
fn reduce_motion() -> bool {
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
        // Unknown is signed in, not read yet.
        spotify: matches!(*app.transfer.account.lock().unwrap(), crate::transfer::Account::SignedIn { .. } | crate::transfer::Account::Unknown | crate::transfer::Account::Loading),
        picked: !app.radio_ui.picked.is_empty(),
        followed: !app.radio.alerts.follows().is_empty(),
    }
}

/// The stations whose shows the Shows step lists: those picked that list their shows, or,
/// with none picked, every station that does.
fn show_stations(all: &[Station], picked: &[String]) -> Vec<Station> {
    let listed = |s: &&Station| ytm_core::radio::shows::source(&s.url).is_some();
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
        let mut w = Welcome::new(None);
        w.finish();
        let back = Progress::load(w.progress.saved());
        assert_eq!(back, Progress::Seen);
        assert_eq!(back.step(), None);
    }

    #[test]
    fn leaving_partway_opens_on_the_same_step() {
        let mut w = Welcome::new(None);
        w.go(Step::Stations, 1.0);
        let back = Welcome::new(w.progress.saved());
        assert_eq!(back.progress.step(), Some(Step::Stations));
    }

    #[test]
    fn setting_up_again_starts_over_after_it_was_seen() {
        let mut w = Welcome::new(Some(SEEN));
        assert_eq!(w.progress.step(), None);
        w.restart();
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
    fn picking_again_unpicks_and_keeps_the_order() {
        let mut picked = Vec::new();
        for url in ["a", "b", "c", "b"] {
            toggle_pick(&mut picked, url);
        }
        assert_eq!(picked, ["a", "c"]);
    }
}
