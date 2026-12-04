//! Plays the time-shift buffer from any chunk: a decoder thread runs ahead of the sound
//! card by a second or two, and the sound card plays silence when it catches up.

use std::num::NonZero;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, bounded, unbounded};

use ytm_core::radio::Timeshift;

use super::decode::{Pcm, StreamDecoder};

enum Cmd {
    /// `feed`: the play's number, for `Output::played_out`.
    Play { buffer: Arc<Timeshift>, from: From, started: Arc<Started>, paused: bool, feed: u64 },
    Pause,
    Resume,
    Stop,
    Volume(f32),
}

/// The radio's own player, beside the app's song player (which pauses while it plays).
pub struct Output {
    tx: Sender<Cmd>,
    started: Mutex<Arc<Started>>,
    pub paused: AtomicBool,
    /// The last play's number (0: none yet), and the last one to play all it had.
    feed: AtomicU64,
    ran_out: Arc<AtomicU64>,
}

#[derive(Default)]
struct Started {
    /// The moment being heard, in ms since the epoch (0: nothing yet).
    position_ms: Arc<AtomicI64>,
    ready: AtomicBool,
}

impl Output {
    pub fn new() -> Self {
        let (tx, rx) = unbounded();
        let ran_out = Arc::new(AtomicU64::new(0));
        let out = ran_out.clone();
        let spawned = std::thread::Builder::new().name("radio-out".into()).spawn(move || run(&rx, &out));
        if let Err(e) = spawned {
            log::warn!("radio: {e}");
        }
        Self { tx, started: Default::default(), paused: AtomicBool::new(false), feed: AtomicU64::new(0), ran_out }
    }

    /// Plays `buffer` from `from` on, in place of what played.
    pub fn play(&self, buffer: Arc<Timeshift>, from: From) {
        self.play_mode(buffer, from, false);
    }

    pub fn play_mode(&self, buffer: Arc<Timeshift>, from: From, paused: bool) {
        let started = Arc::<Started>::default();
        // A draining old feed must never mark a new station as playing.
        *self.started.lock().unwrap() = started.clone();
        self.paused.store(paused, Ordering::Relaxed);
        let feed = self.feed.fetch_add(1, Ordering::Relaxed) + 1;
        let _ = self.tx.send(Cmd::Play { buffer, from, started, paused, feed });
    }

    pub fn playback(&self) -> (i64, bool) {
        let started = self.started.lock().unwrap();
        (started.position_ms.load(Ordering::Relaxed), started.ready.load(Ordering::Acquire))
    }

    /// Whether the last play has played all there was: its buffer ended (the stream gave
    /// up) and every moment of it to the end has been heard. Not while it waits on more.
    pub fn played_out(&self) -> bool {
        let feed = self.feed.load(Ordering::Relaxed);
        feed > 0 && self.ran_out.load(Ordering::Relaxed) >= feed
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
        let _ = self.tx.send(if paused { Cmd::Pause } else { Cmd::Resume });
    }

    pub fn stop(&self) {
        *self.started.lock().unwrap() = Arc::default();
        let _ = self.tx.send(Cmd::Stop);
    }

    pub fn set_volume(&self, gain: f32) {
        let _ = self.tx.send(Cmd::Volume(gain));
    }
}

/// Where `Output::play` plays from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum From {
    /// Live (`Timeshift::live_at`), once the station's first burst is in.
    Live,
    /// That moment, in ms since the epoch (the oldest held, if it's gone).
    At(i64),
}

fn run(rx: &Receiver<Cmd>, ran_out: &Arc<AtomicU64>) {
    // Opened on the first play, kept until the app quits.
    let mut sink: Option<(rodio::MixerDeviceSink, rodio::Player)> = None;
    let mut decoding: Option<Arc<AtomicBool>> = None;
    let mut volume = 1.0;
    while let Ok(cmd) = rx.recv() {
        match cmd {
            Cmd::Play { buffer, from, started, paused, feed } => {
                if let Some(old) = decoding.take() {
                    old.store(true, Ordering::Relaxed);
                }
                // Tests play nothing: they never open the sound card.
                if cfg!(test) {
                    continue;
                }
                if sink.is_none() {
                    match rodio::DeviceSinkBuilder::open_default_sink() {
                        Ok(mut s) => {
                            s.log_on_drop(false);
                            let player = rodio::Player::connect_new(s.mixer());
                            player.set_volume(volume);
                            sink = Some((s, player));
                        }
                        Err(e) => {
                            log::warn!("radio: no sound card: {e}");
                            // Nothing will play it.
                            ran_out.fetch_max(feed, Ordering::Relaxed);
                            continue;
                        }
                    }
                }
                let Some((_, player)) = &sink else { continue };
                let stop = Arc::new(AtomicBool::new(false));
                // About two seconds ahead, in decoded frames of 20 to 50 ms.
                let (tx, pcm) = bounded(64);
                let ending = stop.clone();
                let _ = std::thread::Builder::new().name("radio-decode".into()).spawn(move || decode(&buffer, from, &ending, &tx, || {}));
                decoding = Some(stop);
                player.clear();
                if paused { player.pause(); }
                player.append(Feed::new(pcm, started.position_ms.clone(), (feed, ran_out.clone())));
                if !paused { player.play(); }
                started.ready.store(true, Ordering::Release);
            }
            Cmd::Pause => {
                if let Some((_, p)) = &sink {
                    p.pause();
                }
            }
            Cmd::Resume => {
                if let Some((_, p)) = &sink {
                    p.play();
                }
            }
            Cmd::Stop => {
                if let Some(old) = decoding.take() {
                    old.store(true, Ordering::Relaxed);
                }
                if let Some((_, p)) = &sink {
                    p.clear();
                }
            }
            Cmd::Volume(v) => {
                volume = v;
                if let Some((_, p)) = &sink {
                    p.set_volume(v);
                }
            }
        }
    }
}

/// Decodes from `from` on, as far ahead as the channel holds: from the chunk it's in, less
/// the sound before it, so it's heard from there exactly (an HLS station's chunk is a whole
/// segment, seconds long). `out_of_patience` is called if tuning in live stops waiting
/// for the station's first burst with no sound at all yet (tests wait on it).
fn decode(buffer: &Timeshift, from: From, stop: &AtomicBool, tx: &Sender<(i64, Pcm)>, out_of_patience: impl FnOnce()) {
    let codec = loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        if let Some(c) = buffer.codec() {
            break c;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let mut decoder = StreamDecoder::new(codec);
    let target = match from {
        From::At(at) => at,
        From::Live => {
            // Just tuned in: the burst a station sends on connecting takes a moment to come
            // in (an HLS station's is its first three segments, fetched one at a time, which
            // set its clock: `ingest::hls`).
            let started = std::time::Instant::now();
            let enough = |b: &Timeshift| if b.segmented() { b.hold_back() * 3 / 2 } else { b.hold_back() };
            let held = |b: &Timeshift| b.edges().is_some_and(|(from, to, _)| to - from >= enough(b));
            let patience = |b: &Timeshift| Duration::from_millis(if b.segmented() { 3_000 } else { 1_200 });
            while !held(buffer) && started.elapsed() < patience(buffer) {
                if stop.load(Ordering::Relaxed) || buffer.ended() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            // Out of patience with no audio at all yet (its header can come well before
            // its first sound): wait on that, and play from live once it's here.
            if buffer.edges().is_none() {
                out_of_patience();
            }
            loop {
                if let Some(live) = buffer.live_at(super::ingest::now_ms()) {
                    break live;
                }
                if stop.load(Ordering::Relaxed) || buffer.ended() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    };
    let mut seq = buffer.seq_before(target).unwrap_or(0);
    // The sound before `target` in the first chunk, still to leave out.
    let mut skip = Some(target);
    while !stop.load(Ordering::Relaxed) {
        let Some(chunk) = buffer.get(seq, Duration::from_millis(250)) else {
            if buffer.ended() {
                break;
            }
            continue;
        };
        seq = chunk.seq + 1;
        let mut at = chunk.at_ms;
        for mut pcm in decoder.decode(&chunk.bytes) {
            if let Some(to) = skip {
                let channels = pcm.channels.max(1) as usize;
                let frames = pcm.samples.len() / channels;
                let ms = |frames: usize| (frames as u64 * 1000 / pcm.rate.max(1) as u64) as i64;
                let cut = ((to - at).max(0) as u64 * pcm.rate as u64 / 1000).min(frames as u64) as usize;
                if cut == frames && ms(frames) < to - at {
                    at += ms(frames);
                    continue;
                }
                pcm.samples.drain(..cut * channels);
                at += ms(cut);
                skip = None;
                if pcm.samples.is_empty() {
                    continue;
                }
            }
            // The rest of a chunk goes by where its first sound heard is.
            let mut item = (at, pcm);
            loop {
                match tx.send_timeout(item, Duration::from_millis(100)) {
                    Ok(()) => break,
                    Err(crossbeam_channel::SendTimeoutError::Timeout(back)) if !stop.load(Ordering::Relaxed) => item = back,
                    Err(_) => return,
                }
            }
        }
    }
}

/// What the sound card plays: decoded frames as they come, silence while none have.
struct Feed {
    rx: Receiver<(i64, Pcm)>,
    samples: Vec<f32>,
    at: usize,
    rate: u32,
    channels: u16,
    /// The chunk being heard, and how many frames of it have played.
    chunk_ms: i64,
    frames: u64,
    position: Arc<AtomicI64>,
    /// Its play's number, and where to put it once the decoder has finished and every
    /// frame it sent has played.
    done: (u64, Arc<AtomicU64>),
}

impl Feed {
    fn new(rx: Receiver<(i64, Pcm)>, position: Arc<AtomicI64>, done: (u64, Arc<AtomicU64>)) -> Self {
        let mut f = Self { rx, samples: Vec::new(), at: 0, rate: 44_100, channels: 2, chunk_ms: 0, frames: 0, position, done };
        f.refill();
        f
    }

    /// The next frame's samples, or 20 ms of silence if it hasn't been decoded yet.
    fn refill(&mut self) {
        self.at = 0;
        match self.rx.try_recv() {
            Ok((at_ms, pcm)) if !pcm.samples.is_empty() && pcm.channels > 0 && pcm.rate > 0 => {
                if at_ms != self.chunk_ms {
                    (self.chunk_ms, self.frames) = (at_ms, 0);
                }
                (self.rate, self.channels, self.samples) = (pcm.rate, pcm.channels, pcm.samples);
                self.position.store(self.chunk_ms + (self.frames * 1000 / self.rate as u64) as i64, Ordering::Relaxed);
                self.frames += (self.samples.len() / self.channels as usize) as u64;
            }
            got => {
                if matches!(got, Err(crossbeam_channel::TryRecvError::Disconnected)) {
                    // The decoder is done, and all it sent has played.
                    self.done.1.fetch_max(self.done.0, Ordering::Relaxed);
                }
                let n = (self.rate / 50) as usize * self.channels as usize;
                self.samples.clear();
                self.samples.resize(n.max(self.channels as usize), 0.0);
            }
        }
    }
}

impl Iterator for Feed {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        let s = self.samples[self.at];
        self.at += 1;
        if self.at >= self.samples.len() {
            self.refill();
        }
        Some(s)
    }
}

impl rodio::Source for Feed {
    fn current_span_len(&self) -> Option<usize> {
        Some(self.samples.len() - self.at)
    }
    fn channels(&self) -> rodio::ChannelCount {
        NonZero::new(self.channels).unwrap_or(NonZero::<u16>::MIN)
    }
    fn sample_rate(&self) -> rodio::SampleRate {
        NonZero::new(self.rate).unwrap_or(NonZero::new(44_100).unwrap())
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A station whose header arrives at once but whose first sound comes only after the
    /// decoder has run out of patience: it waits for that sound, and plays it, from live.
    #[test]
    fn first_audio_after_the_prebuffer_timeout_is_waited_for_and_played() {
        let buffer = Arc::new(Timeshift::default());
        buffer.set_codec(ytm_core::radio::Codec::Mp3);
        let (stop, (tx, rx)) = (Arc::new(AtomicBool::new(false)), bounded(64));
        let (gave_up, given_up) = bounded(1);
        let decoding = {
            let (buffer, stop) = (buffer.clone(), stop.clone());
            std::thread::spawn(move || decode(&buffer, From::Live, &stop, &tx, move || gave_up.send(()).unwrap()))
        };
        // Until it has run out of patience (an MP3 station's is 1.2 s) with nothing held.
        given_up.recv_timeout(Duration::from_secs(30)).expect("the decoder runs out of patience with no sound held");
        assert!(!decoding.is_finished(), "still waiting for the first sound");
        let mp3 = include_bytes!("../../ios/RadioFixtures/test.mp3");
        let now = super::super::ingest::now_ms();
        for (i, part) in mp3.chunks(mp3.len().div_ceil(4)).enumerate() {
            buffer.push(now - 3_000 + i as i64 * 1_000, 1_000, bytes::Bytes::copy_from_slice(part));
        }
        let (at, pcm) = rx.recv_timeout(Duration::from_secs(10)).expect("the first sound is decoded and sent");
        let (oldest, newest, _) = buffer.edges().unwrap();
        assert!(!pcm.samples.is_empty());
        assert!((oldest..=newest).contains(&at), "heard from a moment held: {at} not in {oldest}..={newest}");
        stop.store(true, Ordering::Relaxed);
        drop(rx);
        decoding.join().expect("the decoder finishes without a panic");
    }

    /// A play has played out only once its decoder is done and every frame it sent has
    /// been heard: not while the last of them is still playing, nor while it waits on more.
    #[test]
    fn a_play_runs_out_only_once_the_last_frame_has_played() {
        let ran_out = Arc::new(AtomicU64::new(0));
        let (tx, rx) = bounded(4);
        let pcm = |n: usize| Pcm { rate: 1_000, channels: 1, samples: vec![0.5; n] };
        tx.send((1_000, pcm(40))).unwrap();
        tx.send((1_040, pcm(40))).unwrap();
        let mut feed = Feed::new(rx, Arc::new(AtomicI64::new(0)), (3, ran_out.clone()));
        assert!(feed.by_ref().take(80).all(|s| s == 0.5), "both frames play");
        // Caught up with the decoder: not run out while it may send more.
        assert_eq!(ran_out.load(Ordering::Relaxed), 0, "still waiting on more");
        tx.send((1_080, pcm(40))).unwrap();
        drop(tx);
        // The silence it was playing while it waited, then the last frame.
        assert!(feed.by_ref().take(20).all(|s| s == 0.0));
        // The decoder is done, but its last frame is still playing.
        assert!(feed.by_ref().take(39).all(|s| s == 0.5));
        assert_eq!(ran_out.load(Ordering::Relaxed), 0, "the last frame is still playing");
        assert_eq!(feed.next(), Some(0.5));
        assert_eq!(ran_out.load(Ordering::Relaxed), 3);
        // An older play running out later doesn't undo it.
        ran_out.fetch_max(2, Ordering::Relaxed);
        assert_eq!(ran_out.load(Ordering::Relaxed), 3);
    }
}
