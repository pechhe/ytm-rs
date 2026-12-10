//! Live radio (Rinse FM, NTS, BBC Radio 6 Music, or any station found or pasted), with a
//! time-shift buffer to pause, go back, and catch up to live, and song capture ("What's
//! this song?", switched on): while a station plays, it asks Shazam what's on from the
//! stream's own audio at the moment being heard (not the microphone, nor the sound card),
//! and keeps each song with the moment it was on, to go back to while the buffer still
//! holds it.

pub mod alerts;
mod decode;
mod ingest;
pub mod logos;
pub mod nts;
pub(crate) use ingest::now_ms;
pub mod on_demand;
mod output;
pub mod shows;
pub mod stations;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;

pub use stations::Station;
pub use ytm_core::radio::MAX_AGE as BUFFER_MAX_AGE;
pub use ytm_core::radio::shows::{Lineup, Show};
use ytm_core::radio::Timeshift;

use crate::library_db::{LibraryDb, RadioCapture};
use crate::recognize::{Heard, Problem};

/// How much of the stream one question to Shazam is about.
const LISTEN: Duration = Duration::from_secs(12);
/// How often song capture asks while it keeps naming songs: often enough to catch each new
/// one, and well inside what Shazam's endpoint allows (it says when it's asked too often,
/// and is then left alone as long as it says).
pub const CAPTURE_EVERY: Duration = Duration::from_secs(30);
/// The longest it waits between asks after Shazam has named nothing a few times running
/// (talk, a mix, music it doesn't know): fewer wasted asks, still a few a song.
const CAPTURE_MOST: Duration = Duration::from_secs(120);
/// After a seek, a moment for it to settle (a drag seeks many times) before asking.
const AFTER_SEEK: Duration = Duration::from_secs(2);
/// A song heard again this soon (the DJ talked over it) isn't a new one.
const SAME_SONG: Duration = Duration::from_secs(15 * 60);

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Health {
    #[default]
    Connecting,
    Live,
    /// The stream dropped: trying again.
    Reconnecting,
    /// Given up: why.
    Failed(String),
}

/// The station's side of things, kept up to date by the stream.
#[derive(Clone, Debug, Default)]
pub struct Live {
    pub health: Health,
    /// What the stream calls itself.
    pub station_name: Option<String>,
    /// What's on air, as the station says (a show, or artist and title).
    pub on_air: Option<String>,
}

struct Session {
    station: Station,
    buffer: Arc<Timeshift>,
    live: Arc<Mutex<Live>>,
    stop: Arc<AtomicBool>,
    /// Playback was live when last looked at (see `ytm_core::radio::still_live`), or was
    /// sent there (tuning in, going live) and hasn't been heard yet.
    at_live: AtomicBool,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Where the radio runs and what song capture asks of the world: the app's `Backend`, or a
/// test's stand-in.
pub trait Host: Send + Sync + 'static {
    fn spawn(&self, f: BoxFuture<'static, ()>);
    /// There's news for the UI.
    fn wake(&self);
    fn http(&self) -> reqwest::Client;
    /// What Shazam names in `audio`.
    fn identify(&self, audio: Vec<f32>, rate: u32) -> BoxFuture<'static, Result<Option<Heard>, Problem>>;
    /// The song YouTube Music has by that name, as JSON, and whether it's surely the one.
    fn find(&self, title: String, artist: String) -> BoxFuture<'static, (Option<String>, bool)>;
}

impl Host for crate::backend::Backend {
    fn spawn(&self, f: BoxFuture<'static, ()>) {
        crate::backend::Backend::spawn(self, f);
    }

    fn wake(&self) {
        crate::backend::Backend::wake(self);
    }

    fn http(&self) -> reqwest::Client {
        crate::backend::Backend::http(self)
    }

    fn identify(&self, audio: Vec<f32>, rate: u32) -> BoxFuture<'static, Result<Option<Heard>, Problem>> {
        let http = self.http();
        Box::pin(async move { crate::recognize::identify(&http, audio, rate).await })
    }

    fn find(&self, title: String, artist: String) -> BoxFuture<'static, (Option<String>, bool)> {
        let api = self.api();
        Box::pin(async move {
            let (track, sure) = match crate::ytm::recognized_song(&api, &title, &artist).await {
                Ok(Ok(t)) => (Some(t), true),
                Ok(Err(top)) => (top, false),
                Err(e) => {
                    log::warn!("radio: YouTube Music search: {e:#}");
                    (None, false)
                }
            };
            (track.and_then(|t| serde_json::to_string(&t).ok()), sure)
        })
    }
}

/// One ask about what's heard: its ticket, and the audio up to the playhead when it began.
struct Ask {
    ticket: Ticket,
    chunks: Vec<ytm_core::radio::Chunk>,
    codec: ytm_core::radio::Codec,
    station: String,
    from_ms: i64,
    to_ms: i64,
}

#[derive(Default)]
struct Capture {
    on: bool,
    /// Counts capture runs: an older one stops when it sees a newer.
    run: u64,
    /// Asking Shazam now.
    asking: bool,
    problem: Option<CaptureProblem>,
    cool_down: Option<Instant>,
    /// The playhead was moved (a seek, or going live) since capture last looked.
    moved: bool,
    /// Where the output was last sent (`None`: live), for what's heard until it says
    /// it's playing there.
    heading: Option<i64>,
    /// Counts asks: one under way is stale, and comes to nothing, once this has moved on.
    ask: u64,
    /// The song it named last, saved or already heard: what the result card shows.
    identified: Option<String>,
}

/// One ask's claim to what it finds: good while nothing has made it stale.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Ticket {
    run: u64,
    ask: u64,
}

impl Capture {
    /// An ask begins, for song capture's run `run`.
    fn begin(&mut self, run: u64) -> Ticket {
        self.asking = true;
        Ticket { run, ask: self.ask }
    }

    /// Whether what `t`'s ask finds is still wanted: capture is on, in the same run, and
    /// nothing has happened since it began that makes it about something else.
    fn owns(&self, t: Ticket) -> bool {
        self.on && self.run == t.run && self.ask == t.ask
    }

    /// An ask under way is no longer wanted: what it finds isn't asked about, saved or shown.
    fn stale(&mut self) {
        self.ask += 1;
        self.asking = false;
    }

    /// The playhead was moved to `to` (`None`: live): what was being asked about isn't
    /// what's heard, and what is will be asked about soon.
    fn seeked(&mut self, to: Option<i64>) {
        self.stale();
        self.moved = true;
        self.heading = to;
    }

    /// Paused, stopped, or another station: nothing to ask about until it plays again.
    fn halted(&mut self) {
        self.stale();
    }

    /// Whether an ask may go to Shazam at `now`: no move since the cadence last looked (it
    /// would wait a moment after it), and Shazam's wait, whoever's answer set it, is over.
    fn may_ask(&self, now: Instant) -> bool {
        !self.moved && self.cool_down.is_none_or(|until| until <= now)
    }

    /// Shazam asked to be left alone until `until`: the later of that and any wait already
    /// asked for, whichever ask's answer came first.
    fn wait(&mut self, until: Instant) {
        self.cool_down = Some(self.cool_down.map_or(until, |c| c.max(until)));
    }

    /// Switched on or off; either way a new run, and nothing older is wanted.
    fn switch(&mut self, on: bool) -> u64 {
        self.stale();
        self.on = on;
        self.problem = None;
        self.run += 1;
        self.run
    }
}

/// What came of one ask.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Asked {
    /// A song, new or already heard.
    Named,
    /// Nothing named: no match, silence, or no answer.
    Nothing,
    /// Shazam asked to be left alone until then.
    Busy(Instant),
}

/// When song capture asks next: at once when switched on (or on a new station), every
/// `CAPTURE_EVERY` while songs keep being named, backing off to `CAPTURE_MOST` after
/// nothing is named twice running, and only while the station plays. Never before Shazam
/// said it may be asked again, whatever else moves the next ask.
#[derive(Clone, Copy, Debug)]
struct Cadence {
    due: Instant,
    /// Asks running that named nothing.
    misses: u32,
    /// Shazam asked to be left alone until then.
    busy: Option<Instant>,
}

impl Cadence {
    /// Switched on (or a new station) at `now`, with Shazam's wait, if it set one.
    fn new(now: Instant, busy: Option<Instant>) -> Self {
        Self { due: now, misses: 0, busy: busy.filter(|until| *until > now) }
    }

    /// When it asks next: when due, and not before Shazam's wait is over.
    fn next(&self) -> Instant {
        self.busy.map_or(self.due, |until| until.max(self.due))
    }

    /// Whether to ask now: due, and the station is to be heard (not paused or stopped).
    fn ready(&self, now: Instant, playing: bool) -> bool {
        playing && now >= self.next()
    }

    /// Shazam asked to be left alone until `until` (this ask's or another's answer).
    fn busy(&mut self, until: Instant) {
        self.busy = Some(self.busy.map_or(until, |b| b.max(until)));
    }

    /// The playhead moved somewhere else: what's there is asked about soon, from the
    /// shortest wait.
    fn moved(&mut self, now: Instant) {
        self.misses = 0;
        self.due = now + AFTER_SEEK;
    }

    fn asked(&mut self, now: Instant, outcome: Asked) {
        self.misses = if outcome == Asked::Nothing { self.misses + 1 } else { 0 };
        // One miss is often only the DJ talking: it backs off from the second.
        let every = (CAPTURE_EVERY * 2u32.pow(self.misses.saturating_sub(1).min(2))).min(CAPTURE_MOST);
        self.due = now + every;
        if let Asked::Busy(until) = outcome {
            self.busy(until);
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum CaptureProblem {
    Offline,
    NoAnswer,
    RateLimited,
}

/// What the Radio page shows.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub station: Option<Station>,
    pub live: Live,
    /// The moment being heard, in ms since the epoch.
    pub position_ms: Option<i64>,
    /// The oldest moment held, and live (`Timeshift::live_at`): where playing live plays, the
    /// one live that the badge, Go live, the bars and song capture all go by.
    pub span: Option<(i64, i64)>,
    /// Playback is live: playing, and near live, with hysteresis (`ytm_core::radio::still_live`).
    pub at_live: bool,
    /// What's held has all been heard, and no more is coming: the stream gave up, and
    /// playback reached the end of it.
    pub played_out: bool,
    pub paused: bool,
    pub output_ready: bool,
    pub capturing: bool,
    pub asking: bool,
    pub problem: Option<CaptureProblem>,
    pub identified: Option<String>,
    /// The station's line-up, where it has one.
    pub shows: Option<Arc<Lineup>>,
}

/// What's held up to live at `now_ms` (`Timeshift::live_at`), and whether playback at
/// `position` is live, `was` it when last read: playing, and near live, with hysteresis
/// (`ytm_core::radio::still_live`). Until the output is heard (`None`), as it was sent.
pub fn live_reading(buffer: &Timeshift, now_ms: i64, position: Option<i64>, was: bool, playing: bool) -> (Option<(i64, i64)>, bool) {
    let span = buffer.span().zip(buffer.live_at(now_ms)).map(|((from, _), live)| (from, live));
    let live = playing
        && match position.zip(span) {
            Some((p, (_, live))) => ytm_core::radio::still_live(was, live - p, buffer.hold_back()),
            None => was,
        };
    (span, live)
}

impl Snapshot {
    /// How far behind live playback is.
    pub fn behind(&self) -> Duration {
        match (self.position_ms, self.span) {
            (Some(p), Some((_, live))) => Duration::from_millis((live - p).max(0) as u64),
            _ => Duration::ZERO,
        }
    }

    /// Whether the moment `at_ms` is still in the buffer, to go back to.
    pub fn holds(&self, at_ms: i64) -> bool {
        self.span.is_some_and(|(from, to)| at_ms >= from - CAPTURE_EVERY.as_millis() as i64 && at_ms <= to)
    }
}

pub struct Radio {
    host: Arc<dyn Host>,
    db: Arc<LibraryDb>,
    output: output::Output,
    session: Mutex<Option<Session>>,
    capture: Mutex<Capture>,
    /// Bumped when a capture is saved, so the page reloads its list.
    pub captures_changed: std::sync::atomic::AtomicU64,
    /// The stations' line-ups.
    pub shows: shows::Shows,
    /// Shows followed, and their notifications.
    pub alerts: alerts::Alerts,
}

impl Radio {
    pub fn new(backend: crate::backend::Backend, db: Arc<LibraryDb>) -> Arc<Self> {
        Self::with_host(Arc::new(backend), db)
    }

    fn with_host(host: Arc<dyn Host>, db: Arc<LibraryDb>) -> Arc<Self> {
        let alerts = alerts::Alerts::new(db.clone());
        // A station's line-up read says what's on now and next on it: its followed shows'
        // alerts are made to match.
        let shows = shows::Shows::new({
            let alerts = alerts.clone();
            move |url, schedule| alerts.lineup_read(url, schedule)
        });
        Arc::new(Self {
            host,
            alerts,
            shows,
            db,
            output: output::Output::new(),
            session: Mutex::new(None),
            capture: Mutex::new(Capture::default()),
            captures_changed: 0.into(),
        })
    }

    /// Tunes in to `station`, live, in place of any other.
    pub fn play(self: &Arc<Self>, station: Station, paused: bool) {
        let buffer = Arc::new(Timeshift::default());
        let live = Arc::new(Mutex::new(Live::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (http, host) = (self.host.http(), self.host.clone());
        self.host.spawn(Box::pin(ingest::run(http, station.url.clone(), buffer.clone(), live.clone(), stop.clone(), move || host.wake())));
        let on = {
            // Under capture's lock, as every change of what's heard (see `Radio::publish`).
            let mut s = self.session.lock().unwrap();
            let mut c = self.capture.lock().unwrap();
            self.output.play_mode(buffer.clone(), output::From::Live, paused);
            *s = Some(Session { station, buffer, live, stop, at_live: AtomicBool::new(true) });
            c.halted();
            c.heading = None;
            c.on
        };
        if on {
            self.start_capture();
        }
    }

    /// A logo found for the station at `url` since it was tuned in: the one on shows it now.
    pub fn set_logo(&self, url: &str, logo: &str) {
        if let Some(s) = self.session.lock().unwrap().as_mut().filter(|s| s.station.url == url) {
            s.station.logo = Some(logo.to_owned());
        }
    }

    pub fn stop(&self) {
        let mut s = self.session.lock().unwrap();
        let mut c = self.capture.lock().unwrap();
        s.take();
        self.output.stop();
        c.halted();
    }

    pub fn set_paused(&self, paused: bool) {
        let s = self.session.lock().unwrap();
        if let Some(s) = s.as_ref() {
            // Under capture's lock, so an ask's last check and its save come wholly before
            // or wholly after (see `Radio::publish`).
            let mut c = self.capture.lock().unwrap();
            self.output.set_paused(paused);
            if paused {
                c.halted();
                // Paused isn't live, however near: played again, it's live only if near.
                s.at_live.store(false, Ordering::Relaxed);
            }
        }
    }

    pub fn set_volume(&self, gain: f32) {
        self.output.set_volume(gain);
    }

    /// Plays from the moment `at_ms` (the oldest held, if it's gone).
    pub fn seek_to(&self, at_ms: i64) {
        let s = self.session.lock().unwrap();
        if let Some(s) = s.as_ref()
            && s.buffer.span().is_some()
        {
            let mut c = self.capture.lock().unwrap();
            self.output.play(s.buffer.clone(), output::From::At(at_ms));
            // Moved by hand: live again only if it's near live.
            s.at_live.store(false, Ordering::Relaxed);
            c.seeked(Some(at_ms));
        }
    }

    /// Plays from live, which is live at once.
    pub fn go_live(&self) {
        let s = self.session.lock().unwrap();
        if let Some(s) = s.as_ref() {
            let mut c = self.capture.lock().unwrap();
            self.output.play(s.buffer.clone(), output::From::Live);
            s.at_live.store(true, Ordering::Relaxed);
            c.seeked(None);
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        let s = self.session.lock().unwrap();
        let c = self.capture.lock().unwrap();
        let Some(s) = s.as_ref() else {
            return Snapshot { capturing: c.on, identified: c.identified.clone(), ..Default::default() };
        };
        let (position, output_ready) = self.output.playback();
        let position = (position > 0).then_some(position);
        let (paused, played_out) = (self.output.paused.load(Ordering::Relaxed), self.output.played_out());
        let was = s.at_live.load(Ordering::Relaxed);
        let (span, at_live) = live_reading(&s.buffer, ingest::now_ms(), position, was, !paused && !played_out);
        s.at_live.store(at_live, Ordering::Relaxed);
        Snapshot {
            station: Some(s.station.clone()),
            live: s.live.lock().unwrap().clone(),
            position_ms: position,
            span,
            at_live,
            played_out,
            paused,
            output_ready,
            capturing: c.on,
            asking: c.asking,
            problem: c.problem.clone(),
            identified: c.identified.clone(),
            shows: self.shows.lineup(&s.station.url),
        }
    }

    /// Song capture ("What's this song?") on or off; it stays on across stations until
    /// switched off, and is off when the app starts.
    pub fn set_capture(self: &Arc<Self>, on: bool) {
        self.capture.lock().unwrap().switch(on);
        if on {
            self.start_capture();
        }
    }

    fn start_capture(self: &Arc<Self>) {
        let run = self.capture.lock().unwrap().switch(true);
        let this = self.clone();
        self.host.spawn(Box::pin(async move { this.capture_loop(run).await }));
    }

    fn capture_running(&self, run: u64) -> bool {
        let c = self.capture.lock().unwrap();
        c.on && c.run == run
    }

    async fn capture_loop(self: Arc<Self>, run: u64) {
        let mut cadence = Cadence::new(Instant::now(), self.capture.lock().unwrap().cool_down);
        while self.capture_running(run) {
            let now = Instant::now();
            {
                let mut c = self.capture.lock().unwrap();
                if std::mem::take(&mut c.moved) {
                    cadence.moved(now);
                }
                if let Some(until) = c.cool_down {
                    cadence.busy(until);
                }
            }
            // Whether the station plays, where, and whether anything since says to wait, are
            // all looked at again with the ask's ticket.
            if cadence.ready(now, true)
                && let Some(ask) = self.begin_ask(run, now)
            {
                // A stale ask (seeked, paused, stopped, switched off) leaves the cadence as
                // what made it stale left it.
                if let Some(outcome) = self.identify(ask).await {
                    cadence.asked(Instant::now(), outcome);
                }
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    /// What there is to ask about: the `LISTEN` up to the moment being heard, while the
    /// station plays and that much is held. Until the output says it plays from where it
    /// was last sent (a seek, going live, a new station), where it was sent.
    fn window(&self, s: &Session, c: &Capture) -> Option<(i64, i64)> {
        let (from, _) = s.buffer.span()?;
        let live = s.buffer.live_at(ingest::now_ms())?;
        if self.output.paused.load(Ordering::Relaxed) || self.output.played_out() {
            return None;
        }
        let (position, _) = self.output.playback();
        let at = if position > 0 { position } else { c.heading.unwrap_or(live) };
        let start = at - LISTEN.as_millis() as i64;
        (start >= from).then_some((start, at))
    }

    /// An ask about what's heard at `now`, for song capture's run `run`: whether to ask at
    /// all, the audio and the ticket are all settled under the locks a seek takes (the
    /// session's, then capture's), so a seek can't come between them and give old audio, or
    /// the live edge for a seek's, a current ticket.
    fn begin_ask(&self, run: u64, now: Instant) -> Option<Ask> {
        let s = self.session.lock().unwrap();
        let s = s.as_ref()?;
        let mut c = self.capture.lock().unwrap();
        if !(c.on && c.run == run && c.may_ask(now)) {
            return None;
        }
        let (from_ms, to_ms) = self.window(s, &c)?;
        let codec = s.buffer.codec()?;
        let chunks = s.buffer.window(from_ms, to_ms);
        if chunks.is_empty() {
            return None;
        }
        let ticket = c.begin(run);
        Some(Ask { ticket, chunks, codec, station: s.station.name.clone(), from_ms, to_ms })
    }

    /// Whether `ticket`'s ask is still wanted (see `Capture::owns`), and the station still
    /// plays: checked after every wait, before asking Shazam and before saving or showing.
    fn owns(&self, ticket: Ticket) -> bool {
        self.still_wanted(&self.capture.lock().unwrap(), ticket)
    }

    fn still_wanted(&self, c: &Capture, ticket: Ticket) -> bool {
        c.owns(ticket) && !self.output.paused.load(Ordering::Relaxed)
    }

    /// The ask ends; what it ran into (`Some`: a problem or none) is said only if it's still
    /// wanted. Shazam's wait is kept either way, never shortened.
    fn done(&self, ticket: Ticket, problem: Option<Option<CaptureProblem>>, cool_down: Option<Instant>) {
        {
            let mut c = self.capture.lock().unwrap();
            if let Some(until) = cool_down {
                c.wait(until);
            }
            let current = self.still_wanted(&c, ticket);
            if c.owns(ticket) {
                c.asking = false;
                if current && let Some(problem) = problem {
                    c.problem = problem;
                }
            }
        }
        self.host.wake();
    }

    /// Does `publish` with capture's lock held, only if `ticket`'s ask is still wanted. Every
    /// seek, pause, stop and switch takes that lock to make asks stale, so none comes between
    /// the last check and what's shown: it's wholly before (nothing is shown) or after. A new
    /// capture's save is committed the same way (`LibraryDb::add_radio_capture_if`).
    fn publish<T>(&self, ticket: Ticket, publish: impl FnOnce(&mut Capture) -> T) -> Option<T> {
        let shown = {
            let mut c = self.capture.lock().unwrap();
            if !self.still_wanted(&c, ticket) {
                return None;
            }
            publish(&mut c)
        };
        self.host.wake();
        Some(shown)
    }

    /// Asks Shazam about `ask`'s audio, saving a song it names unless it's a capture already
    /// made of the same airing. `None`: the ask went stale (see `Capture::owns`) and came to
    /// nothing; nothing it found is saved or shown.
    async fn identify(&self, ask: Ask) -> Option<Asked> {
        let Ask { ticket, chunks, codec, station, from_ms, to_ms } = ask;
        let heard_at = chunks[0].at_ms;
        self.host.wake();
        let decoded = tokio::task::spawn_blocking(move || decode::mono(codec, &chunks)).await.ok().flatten();
        // Not about silence (a station between shows), and not once it's stale: no quota spent.
        let audio = decoded.filter(|(audio, rate)| audio.len() >= *rate as usize * 3 && audio.iter().any(|s| s.abs() > 1e-3));
        // Still wanted, and Shazam hasn't since asked (another ask's answer) to be left alone.
        let send = {
            let c = self.capture.lock().unwrap();
            self.still_wanted(&c, ticket) && c.cool_down.is_none_or(|until| until <= Instant::now())
        };
        if !send {
            self.done(ticket, None, None);
            return None;
        }
        let answer = match audio {
            Some((audio, rate)) => self.host.identify(audio, rate).await,
            None => Ok(None),
        };
        match &answer {
            Ok(h) => log::info!("radio: {station}, {} s from {from_ms}: Shazam heard {h:?}", (to_ms - from_ms) / 1000),
            Err(p) => log::warn!("radio: {station}: Shazam: {p:?}"),
        }
        let (problem, cool_down) = match &answer {
            Err(Problem::Offline) => (Some(CaptureProblem::Offline), None),
            Err(Problem::RateLimited(until)) => (Some(CaptureProblem::RateLimited), Some(*until)),
            Err(_) => (Some(CaptureProblem::NoAnswer), None),
            Ok(_) => (None, None),
        };
        let current = self.owns(ticket);
        self.done(ticket, Some(problem), cool_down);
        let outcome = match &answer {
            Ok(Some(_)) => Asked::Named,
            Err(Problem::RateLimited(until)) => Asked::Busy(*until),
            _ => Asked::Nothing,
        };
        let Ok(Some(heard)) = answer else { return current.then_some(outcome) };
        if !current {
            return None;
        }
        match self.db.radio_capture_near(&station, &heard.title, &heard.artist, heard_at, SAME_SONG.as_millis() as i64) {
            // Still on, or gone back to: that capture, not a second.
            Ok(Some(again)) => return self.publish(ticket, |c| c.identified = Some(again.id)).map(|()| Asked::Named),
            Ok(None) => {}
            Err(e) => log::warn!("radio: looking for the same airing: {e:#}"),
        }
        let (track_json, sure) = self.host.find(heard.title.clone(), heard.artist.clone()).await;
        let capture = RadioCapture { id: uuid::Uuid::new_v4().to_string(), station, heard_at_ms: heard_at, title: heard.title, artist: heard.artist, track_json, sure };
        // Written (and any wait for another writer) without capture's lock, which every
        // control takes; committed only with it, if still wanted (see `Radio::publish`).
        let saved = self.db.add_radio_capture_if(&capture, || {
            let c = self.capture.lock().unwrap();
            self.still_wanted(&c, ticket).then_some(c)
        });
        let named = match saved {
            Ok(Some(mut c)) => {
                c.identified = Some(capture.id.clone());
                self.captures_changed.fetch_add(1, Ordering::Relaxed);
                true
            }
            Ok(None) => false,
            Err(e) => {
                log::warn!("radio: saving a capture: {e:#}");
                self.owns(ticket)
            }
        };
        self.host.wake();
        named.then_some(Asked::Named)
    }
}

/// Where "go back" starts for a capture: a little before it was heard, since the song had
/// begun before it was asked about.
pub fn go_back_point(heard_at_ms: i64) -> i64 {
    heard_at_ms - CAPTURE_EVERY.as_millis() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: fn(u64) -> Duration = Duration::from_secs;

    /// Something that lands while song capture waits on Shazam or YouTube Music.
    type Meanwhile = Box<dyn FnOnce() + Send>;

    /// A stand-in for the app: Shazam names what it's told to, YouTube Music finds nothing,
    /// and each can have something happen while it's asked (the last wait before a check).
    #[derive(Default)]
    struct Fake {
        answer: Mutex<Option<Result<Option<Heard>, Problem>>>,
        while_identifying: Mutex<Option<Meanwhile>>,
        while_finding: Mutex<Option<Meanwhile>>,
        asked: std::sync::atomic::AtomicUsize,
    }

    impl Host for Fake {
        fn spawn(&self, _: BoxFuture<'static, ()>) {}
        fn wake(&self) {}
        fn http(&self) -> reqwest::Client {
            reqwest::Client::new()
        }
        fn identify(&self, _: Vec<f32>, _: u32) -> BoxFuture<'static, Result<Option<Heard>, Problem>> {
            self.asked.fetch_add(1, Ordering::Relaxed);
            if let Some(meanwhile) = self.while_identifying.lock().unwrap().take() {
                meanwhile();
            }
            let answer = self.answer.lock().unwrap().take().unwrap_or(Ok(None));
            Box::pin(async move { answer })
        }
        fn find(&self, _: String, _: String) -> BoxFuture<'static, (Option<String>, bool)> {
            if let Some(meanwhile) = self.while_finding.lock().unwrap().take() {
                meanwhile();
            }
            Box::pin(async { (None, false) })
        }
    }

    const HEARD: fn() -> Heard = || Heard { title: "Pacific Jazz".into(), artist: "Mr. YT".into() };

    /// A radio playing a station with 16 s of real audio held, capture switched on: the
    /// fake, the radio and capture's run.
    fn tuned() -> (Arc<Fake>, Arc<Radio>, u64) {
        tuned_in(&std::env::temp_dir().join(format!("ytm-radio-{}", uuid::Uuid::new_v4())))
    }

    /// `tuned`, with its library in `dir`.
    fn tuned_in(dir: &std::path::Path) -> (Arc<Fake>, Arc<Radio>, u64) {
        let fake = Arc::new(Fake::default());
        let radio = Radio::with_host(fake.clone(), LibraryDb::open(dir).unwrap());
        let buffer = Arc::new(Timeshift::default());
        buffer.set_codec(ytm_core::radio::Codec::Mp3);
        let mp3 = include_bytes!("../../ios/RadioFixtures/test.mp3");
        let t0 = 1_700_000_000_000;
        for (i, part) in mp3.chunks(mp3.len().div_ceil(4)).cycle().take(16).enumerate() {
            buffer.push(t0 + (i as i64 + 1) * 1_000, 1_000, bytes::Bytes::copy_from_slice(part));
        }
        let station = Station { name: "NTS 1".into(), url: "https://example.invalid/stream".into(), about: String::new(), added: false, logo: None };
        *radio.session.lock().unwrap() = Some(Session { station, buffer, live: Default::default(), stop: Default::default(), at_live: AtomicBool::new(true) });
        let run = radio.capture.lock().unwrap().switch(true);
        (fake, radio, run)
    }

    fn ask(radio: &Arc<Radio>, run: u64) -> Option<Asked> {
        let a = radio.begin_ask(run, Instant::now()).expect("there's something to ask about");
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(radio.identify(a))
    }

    fn saved(radio: &Radio) -> usize {
        radio.db.radio_captures(100).unwrap().len()
    }

    #[test]
    fn an_ask_left_alone_saves_and_shows_the_song() {
        let (fake, radio, run) = tuned();
        *fake.answer.lock().unwrap() = Some(Ok(Some(HEARD())));
        assert_eq!(ask(&radio, run), Some(Asked::Named));
        assert_eq!(saved(&radio), 1);
        assert!(radio.snapshot().identified.is_some());
        // Asked again in the same airing: the same capture, not a second.
        *fake.answer.lock().unwrap() = Some(Ok(Some(HEARD())));
        assert_eq!(ask(&radio, run), Some(Asked::Named));
        assert_eq!(saved(&radio), 1);
    }

    #[test]
    fn a_seek_pause_stop_station_or_switch_during_the_last_wait_before_saving_saves_and_shows_nothing() {
        type Lands = fn(&Arc<Radio>);
        let events: [(&str, Lands); 6] = [
            ("a seek", |r| r.seek_to(1_700_000_004_000)),
            ("another station", |r| r.play(Station { name: "NTS 2".into(), url: "https://example.invalid/2".into(), about: String::new(), added: false, logo: None }, false)),
            ("going live", |r| r.go_live()),
            ("a pause", |r| r.set_paused(true)),
            ("a stop", |r| r.stop()),
            ("switching off", |r| r.set_capture(false)),
        ];
        for (what, lands) in events {
            let (fake, radio, run) = tuned();
            *fake.answer.lock().unwrap() = Some(Ok(Some(HEARD())));
            let r = Arc::downgrade(&radio);
            // While YouTube Music is asked: after every earlier check, just before the save.
            *fake.while_finding.lock().unwrap() = Some(Box::new(move || lands(&r.upgrade().unwrap())));
            assert_eq!(ask(&radio, run), None, "{what}: the ask is stale");
            assert_eq!(saved(&radio), 0, "{what}: nothing saved");
            assert_eq!(radio.snapshot().identified, None, "{what}: nothing shown");
            assert_eq!(radio.captures_changed.load(Ordering::Relaxed), 0, "{what}");
        }
    }

    #[test]
    fn the_same_airing_found_again_isnt_shown_after_a_seek() {
        let (fake, radio, run) = tuned();
        *fake.answer.lock().unwrap() = Some(Ok(Some(HEARD())));
        assert_eq!(ask(&radio, run), Some(Asked::Named));
        radio.capture.lock().unwrap().identified = None;
        *fake.answer.lock().unwrap() = Some(Ok(Some(HEARD())));
        let r = Arc::downgrade(&radio);
        *fake.while_identifying.lock().unwrap() = Some(Box::new(move || r.upgrade().unwrap().seek_to(1_700_000_004_000)));
        assert_eq!(ask(&radio, run), None);
        assert_eq!(radio.snapshot().identified, None, "the earlier capture isn't shown for what's heard now");
    }

    #[test]
    fn a_seek_during_decoding_spends_no_quota() {
        let (fake, radio, run) = tuned();
        let a = radio.begin_ask(run, Instant::now()).unwrap();
        radio.seek_to(SEEK_TO);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        assert_eq!(rt.block_on(radio.identify(a)), None);
        assert_eq!(fake.asked.load(Ordering::Relaxed), 0, "Shazam wasn't asked");
        // And the next ask (once the loop has seen the move) is about what's heard now, with
        // a ticket of its own.
        radio.capture.lock().unwrap().moved = false;
        let next = radio.begin_ask(run, Instant::now()).unwrap();
        assert!(radio.owns(next.ticket));
    }

    /// Where the seeks in these tests go: 14 s into the 16 s held, so there's an ask's worth
    /// before it.
    const SEEK_TO: i64 = 1_700_000_014_000;

    #[test]
    fn a_seek_between_the_cadence_and_the_ticket_asks_about_where_it_went() {
        // The loop found an ask due; before it took the ticket, a seek. The output hasn't
        // played from there yet (it says nothing is heard), so the live edge is no stand-in.
        let (_, radio, run) = tuned();
        let now = Instant::now();
        radio.seek_to(SEEK_TO);
        assert!(radio.begin_ask(run, now).is_none(), "not until the loop has seen the move");
        // The loop sees it, and asks after its moment, about where the seek went.
        radio.capture.lock().unwrap().moved = false;
        let a = radio.begin_ask(run, now + AFTER_SEEK).expect("an ask");
        assert_eq!(a.to_ms, SEEK_TO, "about the seek's moment, not the live edge");
        assert_eq!(a.from_ms, SEEK_TO - LISTEN.as_millis() as i64);
        // Going live: the live edge it went to.
        radio.go_live();
        radio.capture.lock().unwrap().moved = false;
        let live = radio.snapshot().span.unwrap().1;
        assert_eq!(radio.begin_ask(run, now + AFTER_SEEK).unwrap().to_ms, live);
    }

    #[test]
    fn shazams_wait_set_while_decoding_holds_the_ask_back() {
        // An older run's ask came back asking to be left alone while this one decoded.
        let (fake, radio, run) = tuned();
        let a = radio.begin_ask(run, Instant::now()).unwrap();
        radio.capture.lock().unwrap().wait(Instant::now() + S(300));
        *fake.answer.lock().unwrap() = Some(Ok(Some(HEARD())));
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        assert_eq!(rt.block_on(radio.identify(a)), None);
        assert_eq!(fake.asked.load(Ordering::Relaxed), 0, "Shazam wasn't asked");
        assert!(!radio.capture.lock().unwrap().asking, "and it no longer says it's asking");
        // Nor does another ask begin until the wait is over.
        assert!(radio.begin_ask(run, Instant::now()).is_none());
        assert!(radio.begin_ask(run, Instant::now() + S(301)).is_some());
    }

    #[test]
    fn a_busy_library_never_holds_up_the_controls_and_a_stale_save_is_undone() {
        // Another writer holds the library while the song is saved: the save waits for it
        // (SQLite's busy wait, up to 5 s), and a seek then must not wait with it.
        let dir = std::env::temp_dir().join(format!("ytm-radio-{}", uuid::Uuid::new_v4()));
        let (fake, radio, run) = tuned_in(&dir);
        let writer = rusqlite::Connection::open(dir.join("library.db")).unwrap();
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        *fake.answer.lock().unwrap() = Some(Ok(Some(HEARD())));
        let a = radio.begin_ask(run, Instant::now()).unwrap();
        let r = radio.clone();
        let saving = std::thread::spawn(move || tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(r.identify(a)));
        // Until the save holds the library (another of its readers then waits): within 4 s,
        // well inside SQLite's busy wait, or the test fails with what the save came to.
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            if saving.is_finished() || Instant::now() > deadline {
                writer.execute_batch("ROLLBACK").unwrap();
                let outcome = saving.join();
                panic!("the save never held the library while it waited: it came to {outcome:?}, {} saved", saved(&radio));
            }
            let db = radio.db.clone();
            let (tx, rx) = crossbeam_channel::bounded(1);
            std::thread::spawn(move || tx.send(db.radio_stations().is_ok()).ok());
            if rx.recv_timeout(Duration::from_millis(100)).is_err() {
                break;
            }
        }
        let t = Instant::now();
        radio.seek_to(SEEK_TO);
        radio.set_paused(true);
        let snap = radio.snapshot();
        assert!(t.elapsed() < Duration::from_millis(500), "the controls waited {:?} for the library", t.elapsed());
        assert!(snap.paused);
        writer.execute_batch("COMMIT").unwrap();
        assert_eq!(saving.join().unwrap(), None, "the ask went stale while it saved");
        assert_eq!(saved(&radio), 0, "and its save was undone");
        assert_eq!(radio.snapshot().identified, None);
        assert_eq!(radio.captures_changed.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_stale_answer_never_shortens_shazams_wait() {
        let (fake, radio, run) = tuned();
        let long = Instant::now() + S(300);
        // While Shazam is asked, another ask's answer sets a long wait, and a seek makes this
        // one stale; it comes back with a shorter wait.
        *fake.answer.lock().unwrap() = Some(Err(Problem::RateLimited(Instant::now() + S(5))));
        let r = Arc::downgrade(&radio);
        *fake.while_identifying.lock().unwrap() = Some(Box::new(move || {
            let r = r.upgrade().unwrap();
            r.capture.lock().unwrap().wait(long);
            r.seek_to(SEEK_TO);
        }));
        assert_eq!(ask(&radio, run), None);
        assert_eq!(radio.capture.lock().unwrap().cool_down, Some(long), "still the longer wait");
        // A longer one, current, does lengthen it (the long wait set while it was asked).
        radio.capture.lock().unwrap().cool_down = None;
        radio.capture.lock().unwrap().moved = false;
        let longer = Instant::now() + S(600);
        *fake.answer.lock().unwrap() = Some(Err(Problem::RateLimited(longer)));
        let r = Arc::downgrade(&radio);
        *fake.while_identifying.lock().unwrap() = Some(Box::new(move || r.upgrade().unwrap().capture.lock().unwrap().wait(long)));
        assert_eq!(ask(&radio, run), Some(Asked::Busy(longer)));
        assert_eq!(radio.capture.lock().unwrap().cool_down, Some(longer));
    }

    /// When it asks, over `secs` from switching on, one tick a second: `named` says what
    /// each ask comes to, and `playing` whether the station plays then.
    fn asks(secs: u64, named: impl Fn(usize) -> Asked, playing: impl Fn(u64) -> bool) -> Vec<u64> {
        let t0 = Instant::now();
        let mut cadence = Cadence::new(t0, None);
        let mut at = Vec::new();
        for s in 0..secs {
            let now = t0 + S(s);
            if cadence.ready(now, playing(s)) {
                cadence.asked(now, named(at.len()));
                at.push(s);
            }
        }
        at
    }

    #[test]
    fn capture_asks_at_once_then_every_30_s_while_songs_are_named() {
        assert_eq!(asks(100, |_| Asked::Named, |_| true), [0, 30, 60, 90]);
    }

    #[test]
    fn capture_backs_off_after_nothing_twice_and_comes_back_on_a_song() {
        // Nothing, nothing, nothing, nothing, then a song, then songs.
        let at = asks(500, |n| if n < 4 { Asked::Nothing } else { Asked::Named }, |_| true);
        // 30 s after one miss, then 60, then 120 at most; 30 again after a song.
        assert_eq!(at, [0, 30, 90, 210, 330, 360, 390, 420, 450, 480]);
    }

    #[test]
    fn capture_waits_while_paused_and_asks_on_playing_again() {
        // Paused from 20 s to 75 s: the ask due at 30 comes at 75, the next 30 s on.
        let at = asks(120, |_| Asked::Named, |s| !(20..75).contains(&s));
        assert_eq!(at, [0, 75, 105]);
    }

    #[test]
    fn capture_waits_as_long_as_shazam_says_and_a_seek_starts_afresh() {
        let t0 = Instant::now();
        let mut c = Cadence::new(t0, None);
        c.asked(t0, Asked::Busy(t0 + S(300)));
        assert!(!c.ready(t0 + S(299), true) && c.ready(t0 + S(300), true));
        c.asked(t0 + S(300), Asked::Nothing);
        c.asked(t0 + S(330), Asked::Nothing);
        assert!(!c.ready(t0 + S(389), true), "backed off to a minute");
        // Gone back to another song: asked about soon, from the shortest wait.
        c.moved(t0 + S(340));
        assert!(!c.ready(t0 + S(341), true) && c.ready(t0 + S(342), true));
        c.asked(t0 + S(342), Asked::Nothing);
        assert!(c.ready(t0 + S(372), true), "one miss after the seek: still 30 s");
    }

    #[test]
    fn a_seek_doesnt_skip_shazams_wait() {
        let t0 = Instant::now();
        let mut c = Cadence::new(t0, None);
        c.asked(t0, Asked::Busy(t0 + S(300)));
        // Gone back 1 s later: it would ask 2 s on, but Shazam said 5 minutes.
        c.moved(t0 + S(1));
        assert!(!c.ready(t0 + S(3), true) && !c.ready(t0 + S(299), true));
        assert!(c.ready(t0 + S(300), true));
        // Switched on again while it's waiting: still waits.
        let again = Cadence::new(t0 + S(10), Some(t0 + S(300)));
        assert!(!again.ready(t0 + S(10), true) && again.ready(t0 + S(300), true));
    }

    #[test]
    fn switched_on_after_shazams_wait_is_over_it_asks_at_once() {
        let t0 = Instant::now();
        let c = Cadence::new(t0 + S(400), Some(t0 + S(300)));
        assert!(c.ready(t0 + S(400), true));
    }

    #[test]
    fn an_ask_goes_stale_on_a_seek_pause_stop_new_station_or_switching_off() {
        let on = || {
            let mut c = Capture::default();
            let run = c.switch(true);
            (c, run)
        };
        type Event = fn(&mut Capture);
        let events: [(&str, Event); 4] = [
            ("a seek or going live", |c| c.seeked(None)),
            ("a pause, a stop or another station", |c| c.halted()),
            ("switching off", |c| {
                c.switch(false);
            }),
            ("switching off and on again", |c| {
                c.switch(false);
                c.switch(true);
            }),
        ];
        for (what, event) in events {
            let (mut c, run) = on();
            let ticket = c.begin(run);
            assert!(c.owns(ticket) && c.asking);
            event(&mut c);
            assert!(!c.owns(ticket), "after {what}, the ask under way is stale");
            assert!(!c.asking, "after {what}, it no longer says it's asking");
            // And the next ask is wanted, if capture's on.
            if c.on {
                let next = c.begin(c.run);
                assert!(c.owns(next), "after {what}, the next ask is wanted");
            }
        }
        // Nothing happening keeps it wanted, through another ask's claim too.
        let (mut c, run) = on();
        let ticket = c.begin(run);
        let another = c.begin(run);
        assert!(c.owns(ticket) && c.owns(another));
    }

    /// Tunes in to each preset for a while, decodes what came and asks Shazam about it.
    /// Run alone: `cargo test --bin ytm-rs -- --ignored radio::tests::presets_live --nocapture`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn presets_live() {
        let http = crate::proxy::http();
        for station in stations::presets() {
            let buffer = Arc::new(Timeshift::default());
            let live = Arc::new(Mutex::new(Live::default()));
            let stop = Arc::new(AtomicBool::new(false));
            let task = tokio::spawn(ingest::run(http.clone(), station.url.clone(), buffer.clone(), live.clone(), stop.clone(), || {}));
            tokio::time::sleep(Duration::from_secs(14)).await;
            stop.store(true, Ordering::Relaxed);
            let _ = task.await;
            let (from, to) = buffer.span().unwrap_or_else(|| panic!("{}: nothing came ({:?})", station.name, live.lock().unwrap().health));
            let chunks = buffer.window(from, to);
            let bytes: usize = chunks.iter().map(|c| c.bytes.len()).sum();
            let codec = buffer.codec().unwrap();
            let (audio, rate) = decode::mono(codec, &chunks).unwrap();
            let secs = audio.len() as f32 / rate as f32;
            let peak = audio.iter().fold(0f32, |m, s| m.max(s.abs()));
            let l = live.lock().unwrap().clone();
            println!("{}: {codec:?}, {bytes} bytes in {} chunks, {secs:.1}s at {rate} Hz, peak {peak:.2}, on air {:?}", station.name, chunks.len(), l.on_air);
            assert!(secs > 5.0, "{}: only {secs}s decoded", station.name);
            let tail = audio[audio.len().saturating_sub(rate as usize * 12)..].to_vec();
            println!("  Shazam: {:?}", crate::recognize::identify(&http, tail, rate).await);
        }
    }
}
