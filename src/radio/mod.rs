//! Live radio (Rinse FM, NTS, BBC Radio 6 Music, or any station found or pasted), with a
//! time-shift buffer to pause, go back, and catch up to live, and song capture ("What's
//! this song?", switched on): while a station plays, it asks Shazam what's on from the
//! stream's own audio at the moment being heard (not the microphone, nor the sound card),
//! and keeps each song with the moment it was on, to go back to while the buffer still
//! holds it.

mod decode;
mod ingest;
mod output;
pub mod stations;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub use stations::Station;
pub use ytm_core::radio::MAX_AGE as BUFFER_MAX_AGE;
use ytm_core::radio::Timeshift;

use crate::library_db::{LibraryDb, RadioCapture};
use crate::recognize::Problem;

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
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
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

    /// The playhead was moved (a seek, or going live): what was being asked about isn't
    /// what's heard, and what is will be asked about soon.
    fn seeked(&mut self) {
        self.stale();
        self.moved = true;
    }

    /// Paused, stopped, or another station: nothing to ask about until it plays again.
    fn halted(&mut self) {
        self.stale();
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
    /// The oldest and newest moments held.
    pub span: Option<(i64, i64)>,
    /// What's held has all been heard, and no more is coming: the stream gave up, and
    /// playback reached the end of it.
    pub played_out: bool,
    pub paused: bool,
    pub output_ready: bool,
    pub capturing: bool,
    pub asking: bool,
    pub problem: Option<CaptureProblem>,
    pub identified: Option<String>,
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
    backend: crate::backend::Backend,
    db: Arc<LibraryDb>,
    output: output::Output,
    session: Mutex<Option<Session>>,
    capture: Mutex<Capture>,
    /// Bumped when a capture is saved, so the page reloads its list.
    pub captures_changed: std::sync::atomic::AtomicU64,
}

impl Radio {
    pub fn new(backend: crate::backend::Backend, db: Arc<LibraryDb>) -> Arc<Self> {
        Arc::new(Self {
            backend,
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
        let (http, wake_backend) = (self.backend.http(), self.backend.clone());
        self.backend.spawn(ingest::run(http, station.url.clone(), buffer.clone(), live.clone(), stop.clone(), move || wake_backend.wake()));
        self.output.play_mode(buffer.clone(), output::LIVE, paused);
        *self.session.lock().unwrap() = Some(Session { station, buffer, live, stop });
        let on = {
            let mut c = self.capture.lock().unwrap();
            c.halted();
            c.on
        };
        if on {
            self.start_capture();
        }
    }

    pub fn stop(&self) {
        self.session.lock().unwrap().take();
        self.output.stop();
        self.capture.lock().unwrap().halted();
    }

    pub fn set_paused(&self, paused: bool) {
        if self.session.lock().unwrap().is_some() {
            self.output.set_paused(paused);
            if paused {
                self.capture.lock().unwrap().halted();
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
            && let Some(seq) = s.buffer.seq_at(at_ms)
        {
            self.output.play(s.buffer.clone(), seq);
            self.capture.lock().unwrap().seeked();
        }
    }

    pub fn go_live(&self) {
        let s = self.session.lock().unwrap();
        if let Some(s) = s.as_ref() {
            self.output.play(s.buffer.clone(), output::LIVE);
            self.capture.lock().unwrap().seeked();
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        let s = self.session.lock().unwrap();
        let c = self.capture.lock().unwrap();
        let Some(s) = s.as_ref() else {
            return Snapshot { capturing: c.on, identified: c.identified.clone(), ..Default::default() };
        };
        let (position, output_ready) = self.output.playback();
        Snapshot {
            station: Some(s.station.clone()),
            live: s.live.lock().unwrap().clone(),
            position_ms: (position > 0).then_some(position),
            span: s.buffer.span(),
            played_out: self.output.played_out(),
            paused: self.output.paused.load(Ordering::Relaxed),
            output_ready,
            capturing: c.on,
            asking: c.asking,
            problem: c.problem.clone(),
            identified: c.identified.clone(),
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
        self.backend.spawn(async move { this.capture_loop(run).await });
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
            let window = self.listening_to();
            if cadence.ready(now, window.is_some())
                && let Some((from, to)) = window
            {
                let ticket = self.capture.lock().unwrap().begin(run);
                // A stale ask (seeked, paused, stopped, switched off) leaves the cadence as
                // what made it stale left it.
                if let Some(outcome) = self.identify_window(from, to, ticket).await {
                    cadence.asked(Instant::now(), outcome);
                }
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    /// What there is to ask about: the `LISTEN` up to the moment being heard (the live
    /// edge until playback starts), while the station plays and that much is held.
    fn listening_to(&self) -> Option<(i64, i64)> {
        let s = self.session.lock().unwrap();
        let (from, live) = s.as_ref()?.buffer.span()?;
        if self.output.paused.load(Ordering::Relaxed) || self.output.played_out() {
            return None;
        }
        let (position, _) = self.output.playback();
        let at = if position > 0 { position } else { live };
        let start = at - LISTEN.as_millis() as i64;
        (start >= from).then_some((start, at))
    }

    /// Whether `ticket`'s ask is still wanted (see `Capture::owns`), and the station still
    /// plays: checked after every wait, before asking Shazam and before saving or showing.
    fn owns(&self, ticket: Ticket) -> bool {
        self.capture.lock().unwrap().owns(ticket) && !self.output.paused.load(Ordering::Relaxed)
    }

    /// The ask ends; what it ran into (`Some`: a problem or none) is said only if it's still
    /// wanted. Shazam's wait is kept either way.
    fn done(&self, ticket: Ticket, problem: Option<Option<CaptureProblem>>, cool_down: Option<Instant>) {
        let current = self.owns(ticket);
        {
            let mut c = self.capture.lock().unwrap();
            if cool_down.is_some() {
                c.cool_down = cool_down;
            }
            if c.owns(ticket) {
                c.asking = false;
                if current && let Some(problem) = problem {
                    c.problem = problem;
                }
            }
        }
        self.backend.wake();
    }

    /// Asks Shazam about the stream from `from_ms` to `to_ms`, saving a song it names unless
    /// it's a capture already made of the same airing. `None`: the ask went stale (see
    /// `Capture::owns`) and came to nothing; nothing it found is saved or shown.
    async fn identify_window(&self, from_ms: i64, to_ms: i64, ticket: Ticket) -> Option<Asked> {
        let found = {
            let s = self.session.lock().unwrap();
            s.as_ref().and_then(|s| Some((s.buffer.window(from_ms, to_ms), s.buffer.codec()?, s.station.name.clone())))
        };
        let Some((chunks, codec, station)) = found.filter(|(chunks, ..)| !chunks.is_empty()) else {
            self.done(ticket, None, None);
            return Some(Asked::Nothing);
        };
        let heard_at = chunks[0].at_ms;
        self.backend.wake();
        let decoded = tokio::task::spawn_blocking(move || decode::mono(codec, &chunks)).await.ok().flatten();
        // Not about silence (a station between shows), and not once it's stale: no quota spent.
        let audio = decoded.filter(|(audio, rate)| audio.len() >= *rate as usize * 3 && audio.iter().any(|s| s.abs() > 1e-3));
        if !self.owns(ticket) {
            self.done(ticket, None, None);
            return None;
        }
        let answer = match audio {
            Some((audio, rate)) => crate::recognize::identify(&self.backend.http(), audio, rate).await,
            None => Ok(None),
        };
        match &answer {
            Ok(h) => log::info!("radio: {station}, {} s from {heard_at_ms}: Shazam heard {h:?}", (to_ms - from_ms) / 1000, heard_at_ms = from_ms),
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
            Ok(Some(again)) => {
                // Still on, or gone back to: that capture, not a second.
                self.capture.lock().unwrap().identified = Some(again.id);
                self.backend.wake();
                return Some(Asked::Named);
            }
            Ok(None) => {}
            Err(e) => log::warn!("radio: looking for the same airing: {e:#}"),
        }
        let found = crate::ytm::recognized_song(&self.backend.api(), &heard.title, &heard.artist).await;
        if !self.owns(ticket) {
            return None;
        }
        let (track, sure) = match found {
            Ok(Ok(t)) => (Some(t), true),
            Ok(Err(top)) => (top, false),
            Err(e) => {
                log::warn!("radio: YouTube Music search: {e:#}");
                (None, false)
            }
        };
        let capture = RadioCapture {
            id: uuid::Uuid::new_v4().to_string(),
            station,
            heard_at_ms: heard_at,
            title: heard.title,
            artist: heard.artist,
            track_json: track.and_then(|t| serde_json::to_string(&t).ok()),
            sure,
        };
        if let Err(e) = self.db.add_radio_capture(&capture) {
            log::warn!("radio: saving a capture: {e:#}");
        } else {
            self.capture.lock().unwrap().identified = Some(capture.id);
        }
        self.captures_changed.fetch_add(1, Ordering::Relaxed);
        self.backend.wake();
        Some(Asked::Named)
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
            ("a seek or going live", |c| c.seeked()),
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
