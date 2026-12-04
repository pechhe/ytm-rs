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
    /// The song it named last, saved or already heard: what the result card shows.
    identified: Option<String>,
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
/// nothing is named twice running, and only while the station plays.
#[derive(Clone, Copy, Debug)]
struct Cadence {
    due: Instant,
    /// Asks running that named nothing.
    misses: u32,
}

impl Cadence {
    fn new(now: Instant) -> Self {
        Self { due: now, misses: 0 }
    }

    /// Whether to ask now: due, and the station is to be heard (not paused or stopped).
    fn ready(&self, now: Instant, playing: bool) -> bool {
        playing && now >= self.due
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
            self.due = self.due.max(until);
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
        if self.capture.lock().unwrap().on {
            self.start_capture();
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
            self.capture.lock().unwrap().moved = true;
        }
    }

    pub fn go_live(&self) {
        let s = self.session.lock().unwrap();
        if let Some(s) = s.as_ref() {
            self.output.play(s.buffer.clone(), output::LIVE);
            self.capture.lock().unwrap().moved = true;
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
        let mut cadence = Cadence::new(Instant::now());
        if let Some(until) = self.capture.lock().unwrap().cool_down {
            cadence.asked(Instant::now(), Asked::Busy(until));
        }
        while self.capture_running(run) {
            let now = Instant::now();
            if std::mem::take(&mut self.capture.lock().unwrap().moved) {
                cadence.moved(now);
            }
            let window = self.listening_to();
            if cadence.ready(now, window.is_some())
                && let Some((from, to)) = window
            {
                let outcome = self.identify_window(from, to, run).await;
                cadence.asked(Instant::now(), outcome);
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

    /// Asks Shazam about the stream from `from_ms` to `to_ms`, saving a song it names unless
    /// it was heard on this station just before. `run`: song capture's run, which a newer one
    /// or switching it off cancels.
    async fn identify_window(&self, from_ms: i64, to_ms: i64, run: u64) -> Asked {
        let (chunks, codec, station) = {
            let s = self.session.lock().unwrap();
            let Some(s) = s.as_ref() else { return Asked::Nothing };
            let Some(codec) = s.buffer.codec() else { return Asked::Nothing };
            (s.buffer.window(from_ms, to_ms), codec, s.station.name.clone())
        };
        if chunks.is_empty() {
            return Asked::Nothing;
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
        let cancelled = !self.capture_running(run);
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
        let heard = match answer {
            Ok(Some(heard)) => heard,
            Err(Problem::RateLimited(until)) => return Asked::Busy(until),
            _ => return Asked::Nothing,
        };
        if cancelled {
            return Asked::Named;
        }
        let recent = self.db.radio_captures(10).unwrap_or_default();
        if let Some(again) = same_airing(&recent, &station, &heard.title, &heard.artist, heard_at) {
            // Still on, or asked about again: that capture, not a second.
            self.capture.lock().unwrap().identified = Some(again.id.clone());
            self.backend.wake();
            return Asked::Named;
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
        } else {
            self.capture.lock().unwrap().identified = Some(capture.id);
        }
        self.captures_changed.fetch_add(1, Ordering::Relaxed);
        self.backend.wake();
        Asked::Named
    }
}

/// The capture of this song on `station` in the same airing, if there is one: heard within
/// `SAME_SONG` of `at_ms`, the nearest if more. The iPhone's `heardBefore`.
fn same_airing<'a>(captures: &'a [RadioCapture], station: &str, title: &str, artist: &str, at_ms: i64) -> Option<&'a RadioCapture> {
    captures
        .iter()
        .filter(|c| c.station == station && c.title.eq_ignore_ascii_case(title) && c.artist.eq_ignore_ascii_case(artist) && (at_ms - c.heard_at_ms).abs() < SAME_SONG.as_millis() as i64)
        .min_by_key(|c| (at_ms - c.heard_at_ms).abs())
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
        let mut cadence = Cadence::new(t0);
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
        let mut c = Cadence::new(t0);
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
    fn a_song_still_on_is_the_capture_already_made() {
        let t = 1_700_000_000_000;
        let caught = |id: &str, title: &str, station: &str, at: i64| RadioCapture { id: id.into(), station: station.into(), heard_at_ms: at, title: title.into(), artist: "Artist".into(), track_json: None, sure: true };
        let recent = [caught("b", "Song B", "Rinse FM", t + 4 * 60_000), caught("a", "Song A", "Rinse FM", t), caught("a2", "Song A", "Rinse FM", t - 10 * 60_000)];
        // Asked again 30 s later, in any case: the same airing.
        assert_eq!(same_airing(&recent, "Rinse FM", "song a", "ARTIST", t + 30_000).map(|c| c.id.as_str()), Some("a"));
        // Rewound to A after B came on: still A's.
        assert_eq!(same_airing(&recent, "Rinse FM", "Song A", "Artist", t + 2 * 60_000).map(|c| c.id.as_str()), Some("a"));
        // Another station, or long after: a new capture.
        assert!(same_airing(&recent, "NTS 1", "Song A", "Artist", t + 30_000).is_none());
        assert!(same_airing(&recent, "Rinse FM", "Song A", "Artist", t + 16 * 60_000).is_none());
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
