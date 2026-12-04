//! Live radio (Rinse FM, NTS, BBC Radio 6 Music, or any station found or pasted), with a
//! time-shift buffer to pause, go back, and catch up to live, and song capture: while a
//! station plays, it asks Shazam what's on from the stream's own audio (not the
//! microphone, nor the sound card), and keeps each song with the moment it was on, to go
//! back to while the buffer still holds it.

pub mod alerts;
mod decode;
mod ingest;
pub mod logos;
mod output;
pub mod shows;
pub mod stations;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub use stations::Station;
pub use ytm_core::radio::MAX_AGE as BUFFER_MAX_AGE;
pub use ytm_core::radio::shows::{Lineup, Show};
use ytm_core::radio::Timeshift;

use crate::library_db::{LibraryDb, RadioCapture};
use crate::recognize::Problem;

/// How much of the stream one question to Shazam is about.
const LISTEN: Duration = Duration::from_secs(12);
/// How often song capture asks (Shazam's endpoint limits how often it's asked).
pub const CAPTURE_EVERY: Duration = Duration::from_secs(30);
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
    /// The last successfully saved answer to a manual identification.
    identified: Option<String>,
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
    /// The station's line-up, where it has one.
    pub shows: Option<Arc<Lineup>>,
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
    /// The stations' line-ups.
    pub shows: shows::Shows,
    /// Shows followed, and their notifications.
    pub alerts: alerts::Alerts,
}

impl Radio {
    pub fn new(backend: crate::backend::Backend, db: Arc<LibraryDb>) -> Arc<Self> {
        let alerts = alerts::Alerts::new(db.clone());
        // A station's line-up read says what's on now and next on it: its followed shows'
        // alerts are made to match.
        let shows = shows::Shows::new({
            let alerts = alerts.clone();
            move |url, schedule| alerts.lineup_read(url, schedule)
        });
        Arc::new(Self {
            backend,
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
        let (http, wake_backend) = (self.backend.http(), self.backend.clone());
        self.backend.spawn(ingest::run(http, station.url.clone(), buffer.clone(), live.clone(), stop.clone(), move || wake_backend.wake()));
        self.output.play_mode(buffer.clone(), output::LIVE, paused);
        *self.session.lock().unwrap() = Some(Session { station, buffer, live, stop });
        if self.capture.lock().unwrap().on {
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
        self.session.lock().unwrap().take();
        self.output.stop();
    }

    pub fn set_paused(&self, paused: bool) {
        if self.session.lock().unwrap().is_some() {
            self.output.set_paused(paused);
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
        }
    }

    pub fn go_live(&self) {
        let s = self.session.lock().unwrap();
        if let Some(s) = s.as_ref() {
            self.output.play(s.buffer.clone(), output::LIVE);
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
            shows: self.shows.lineup(&s.station.url),
        }
    }

    /// Song capture on or off; it stays on across stations until switched off.
    pub fn set_capture(self: &Arc<Self>, on: bool) {
        {
            let mut c = self.capture.lock().unwrap();
            c.on = on;
            c.run += 1;
            c.problem = None;
        }
        if on {
            self.start_capture();
        }
    }

    fn start_capture(self: &Arc<Self>) {
        let run = {
            let mut c = self.capture.lock().unwrap();
            c.run += 1;
            c.run
        };
        let this = self.clone();
        self.backend.spawn(async move { this.capture_loop(run).await });
    }

    fn capture_running(&self, run: u64) -> bool {
        let c = self.capture.lock().unwrap();
        c.on && c.run == run
    }

    async fn capture_loop(self: Arc<Self>, run: u64) {
        // The first ask once there's enough to listen to.
        let mut next = tokio::time::Instant::now() + LISTEN;
        while self.capture_running(run) {
            if tokio::time::Instant::now() < next {
                tokio::time::sleep(Duration::from_millis(250)).await;
                continue;
            }
            next = tokio::time::Instant::now() + CAPTURE_EVERY;
            let cool = self.capture.lock().unwrap().cool_down.filter(|u| *u > Instant::now());
            if let Some(until) = cool {
                next = tokio::time::Instant::from_std(until);
                continue;
            }
            let Some((_, live)) = self.current_span() else { continue };
            self.identify_window(live - LISTEN.as_millis() as i64, live, Some(run)).await;
        }
    }

    fn current_span(&self) -> Option<(i64, i64)> {
        self.session.lock().unwrap().as_ref()?.buffer.span()
    }

    /// "What's this?": what was on at the moment being heard (the live edge if nothing
    /// plays yet).
    pub fn identify_now(self: &Arc<Self>) {
        let (position, _) = self.output.playback();
        let Some((from, live)) = self.current_span() else { return };
        let at = if position > 0 { position } else { live };
        let this = self.clone();
        let start = (at - LISTEN.as_millis() as i64).max(from);
        self.backend.spawn(async move { this.identify_window(start, at, None).await });
    }

    /// Asks Shazam about the stream from `from_ms` to `to_ms`, saving a new song it names.
    /// `run`: song capture's run, which a newer one or switching it off cancels.
    async fn identify_window(&self, from_ms: i64, to_ms: i64, run: Option<u64>) {
        let (chunks, codec, station) = {
            let s = self.session.lock().unwrap();
            let Some(s) = s.as_ref() else { return };
            let Some(codec) = s.buffer.codec() else { return };
            (s.buffer.window(from_ms, to_ms), codec, s.station.name.clone())
        };
        if chunks.is_empty() {
            return;
        }
        let heard_at = chunks[0].at_ms;
        self.capture.lock().unwrap().asking = true;
        self.backend.wake();
        let decoded = tokio::task::spawn_blocking(move || decode::mono(codec, &chunks)).await.ok().flatten();
        let answer = match decoded {
            // Not about silence (a station between shows).
            Some((audio, rate)) if audio.len() >= rate as usize * 3 && audio.iter().any(|s| s.abs() > 1e-3) => crate::recognize::identify(&self.backend.http(), audio, rate).await,
            _ => Ok(None),
        };
        match &answer {
            Ok(h) => log::info!("radio: {station}, {} s from {heard_at_ms}: Shazam heard {h:?}", (to_ms - from_ms) / 1000, heard_at_ms = from_ms),
            Err(p) => log::warn!("radio: {station}: Shazam: {p:?}"),
        }
        let cancelled = run.is_some_and(|r| !self.capture_running(r));
        {
            let mut c = self.capture.lock().unwrap();
            c.asking = false;
            c.problem = match &answer {
                Err(Problem::Offline) => Some(CaptureProblem::Offline),
                Err(Problem::RateLimited(until)) => {
                    c.cool_down = Some(*until);
                    Some(CaptureProblem::RateLimited)
                }
                Err(_) => Some(CaptureProblem::NoAnswer),
                Ok(_) => None,
            };
        }
        self.backend.wake();
        let Ok(Some(heard)) = answer else { return };
        if cancelled || (run.is_some() && self.heard_lately(&station, &heard.title, &heard.artist, heard_at)) {
            return;
        }
        let found = crate::ytm::recognized_song(&self.backend.api(), &heard.title, &heard.artist).await;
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
        } else if run.is_none() {
            self.capture.lock().unwrap().identified = Some(capture.id);
        }
        self.captures_changed.fetch_add(1, Ordering::Relaxed);
        self.backend.wake();
    }

    /// Whether this song was captured on `station` shortly before.
    fn heard_lately(&self, station: &str, title: &str, artist: &str, at_ms: i64) -> bool {
        let recent = self.db.radio_captures(10).unwrap_or_default();
        recent.iter().any(|c| c.station == station && c.title.eq_ignore_ascii_case(title) && c.artist.eq_ignore_ascii_case(artist) && (at_ms - c.heard_at_ms).abs() < SAME_SONG.as_millis() as i64)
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
