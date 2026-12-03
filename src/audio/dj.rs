//! Mixing one song into the next, on the desktop: each song analysed from its stream,
//! the transition the UI armed for the playing song, and `DjDeck`, which plays a song's
//! side of it (its gain, bass and filters, and the incoming song's tempo) in step with
//! the other's. The engine and `render_mix` use the same decks, so a rendered mix is
//! what's heard.

use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::tempo;
use crate::stream::{self, Shared};

pub use ytm_core::dj::*;

/// A whole song's mixing analysis, decoded from its stream (which has to be complete).
/// Mixed down to mono and analysed as it's decoded: the song's samples are never all
/// held at once.
pub fn analyze_shared(shared: Arc<Shared>) -> Option<TrackAnalysis> {
    let length = Duration::from_millis(shared.duration_ms);
    analyze_source(stream::decoder(shared, true).ok()?, length)
}

/// A song's analysis from its decoder, about `length` long if it doesn't say.
fn analyze_source(d: impl rodio::Source, length: Duration) -> Option<TrackAnalysis> {
    let ch = d.channels().get() as usize;
    let rate = d.sample_rate().get();
    let length = d.total_duration().unwrap_or(length);
    let mut a = Analyzer::new(rate, (length.as_secs_f64() * rate as f64) as usize);
    // As `mono` mixes down, a block at a time.
    let mut block = Vec::with_capacity(8_192);
    let (mut acc, mut i) = (0.0f32, 0usize);
    for s in d {
        acc += s;
        i += 1;
        if i == ch {
            block.push(acc / ch as f32);
            (acc, i) = (0.0, 0);
            if block.len() == block.capacity() {
                a.push(&block);
                block.clear();
            }
        }
    }
    a.push(&block);
    if a.len() < rate as usize * 8 {
        return None;
    }
    Some(a.finish())
}

/// A song from `from_ms` to `to_ms` (or its end), as stereo samples at its own rate.
pub fn decode_stereo(shared: Arc<Shared>, from_ms: f64, to_ms: f64) -> Option<(Vec<f32>, u32)> {
    let d = stream::decoder(shared, true).ok()?;
    let ch = rodio::Source::channels(&d).get() as usize;
    let rate = rodio::Source::sample_rate(&d).get();
    let frame = |ms: f64| (ms.max(0.0) * rate as f64 / 1000.0) as usize;
    let (skip, take) = (frame(from_ms), frame(to_ms).saturating_sub(frame(from_ms)));
    let raw: Vec<f32> = d.skip(skip * ch).take(take * ch).collect();
    let out = match ch {
        2 => raw,
        1 => raw.iter().flat_map(|&s| [s, s]).collect(),
        // More than two: the first two.
        _ => raw.chunks(ch).flat_map(|f| [f[0], f[1]]).collect(),
    };
    Some((out, rate))
}

/// Stereo samples at `from` Hz brought to `to` Hz (linear: enough to hear a transition ahead).
pub fn resample_stereo(v: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to {
        return v.to_vec();
    }
    let n = v.len() / 2;
    let out_n = (n as f64 * to as f64 / from as f64) as usize;
    let step = from as f64 / to as f64;
    let mut out = Vec::with_capacity(out_n * 2);
    for i in 0..out_n {
        let x = i as f64 * step;
        let (j, f) = (x.floor() as usize, (x - x.floor()) as f32);
        for c in 0..2 {
            let a = v.get(j * 2 + c).copied().unwrap_or(0.0);
            let b = v.get((j + 1) * 2 + c).copied().unwrap_or(a);
            out.push(a + (b - a) * f);
        }
    }
    out
}

/// A transition rendered to hear ahead: stereo samples and their rate, from `from_ms`
/// on the outgoing song to `after_ms` past the transition's end. Only what's heard is
/// decoded: both songs' times are taken from where that starts.
pub fn preview(out: Arc<Shared>, inn: Arc<Shared>, plan: &Plan, from_ms: f64, after_ms: f64) -> Option<(Vec<f32>, u16, u32)> {
    let end = plan.mix_out_ms + plan.len_ms + after_ms;
    let (a, rate) = decode_stereo(out, from_ms, end + 1_000.0)?;
    let in_from = plan.mix_in_ms;
    let (b, b_rate) = decode_stereo(inn, in_from, in_from + (plan.len_ms + after_ms) * plan.ratio + 2_000.0)?;
    let b = resample_stereo(&b, b_rate, rate);
    let shifted = Plan {
        mix_out_ms: plan.mix_out_ms - from_ms,
        out_anchor_ms: plan.out_anchor_ms - from_ms,
        mix_in_ms: 0.0,
        in_anchor_ms: plan.in_anchor_ms - in_from,
        ..*plan
    };
    let r = render_mix(&a, &b, 2, rate, &shifted, 0.0, after_ms);
    Some((r.mix, 2, rate))
}

/// Interleaved samples mixed down to one channel.
#[cfg(test)]
pub fn mono(src: &mut impl Iterator<Item = f32>, ch: usize) -> Vec<f32> {
    let mut out = Vec::new();
    let (mut acc, mut i) = (0.0f32, 0usize);
    for s in src {
        acc += s;
        i += 1;
        if i == ch {
            out.push(acc / ch as f32);
            (acc, i) = (0.0, 0);
        }
    }
    out
}

/// The transition the UI worked out for the playing song (`out_gen`) into the next
/// (`in_id`), which gets `in_gen` once it's asked for.
#[derive(Clone, Debug)]
pub struct Armed {
    pub out_gen: u64,
    pub in_id: String,
    pub in_gen: u64,
    pub plan: Plan,
    /// Where the outgoing song's music ends (ms): a transition cut short ends by then.
    pub out_end_ms: f64,
}

/// How long before the transition the next song is asked for, so its stream is open
/// and waiting when it begins.
pub const LEAD: Duration = Duration::from_millis(2_500);

/// The incoming song eases back to its own tempo over this many bars after a transition.
const EASE_BARS: f64 = 8.0;

/// A skip mid-song mixes over at most this many bars, from the next downbeat.
pub const SKIP_BARS: f64 = 4.0;

/// One transition, shared by its two decks.
pub struct DjLink {
    pub spec: TransitionSpec,
    /// Where on the outgoing song it begins (ms, f64 bits) and how long it lasts
    /// (ms, f64 bits): set before `ready`.
    start_ms: AtomicU64,
    len_ms: AtomicU64,
    /// The incoming deck is in the mixer, waiting.
    ready: AtomicBool,
    /// The DSP clock can start while B is still silent. Only B's first frame
    /// at nonzero gain commits the handoff against cancellation.
    clock: AtomicU8,
    state: AtomicU8,
    cut: AtomicBool,
    hushed: Arc<AtomicBool>,
    /// The incoming song's tempo factor while mixed.
    pub ratio: f64,
    ease_ms: f64,
    /// Count of active transitions sharing the output limiter. A new transition can
    /// begin while the previous one is still easing.
    live: Arc<AtomicU32>,
    /// The listener's speed: the transition's lengths are on the outgoing song's clock,
    /// and the decks count the frames heard, which go by that much faster.
    speed: Arc<tempo::Speed>,
}

impl DjLink {
    const PENDING: u8 = 0;
    const HEARD: u8 = 1;
    const CANCELED: u8 = 2;
    const WAITING: u8 = 0;
    const ACTIVE: u8 = 1;
    const OVER: u8 = 2;

    pub fn new(plan: &Plan, live: Arc<AtomicU32>, speed: Arc<tempo::Speed>, hushed: Arc<AtomicBool>) -> Arc<Self> {
        Self::for_plan(Some(plan), live, speed, hushed)
    }

    pub(super) fn for_plan(plan: Option<&Plan>, live: Arc<AtomicU32>, speed: Arc<tempo::Speed>, hushed: Arc<AtomicBool>) -> Arc<Self> {
        Arc::new(Self {
            spec: plan.map_or_else(TransitionSpec::default, |p| p.spec),
            start_ms: AtomicU64::new(plan.map_or(0.0, |p| p.mix_out_ms).to_bits()),
            len_ms: AtomicU64::new(plan.map_or(0.0, |p| p.len_ms).to_bits()),
            ready: AtomicBool::new(false),
            clock: AtomicU8::new(Self::WAITING),
            state: AtomicU8::new(Self::PENDING),
            cut: AtomicBool::new(false),
            hushed,
            ratio: plan.map_or(1.0, |p| p.ratio),
            ease_ms: plan.map_or(0.0, |p| p.out_beat_ms * 4.0 * EASE_BARS),
            live,
            speed,
        })
    }

    /// The incoming deck is in place: begin at `start_ms` on the outgoing song, for `len_ms`.
    pub fn arm(&self, start_ms: f64, len_ms: f64) {
        self.start_ms.store(start_ms.to_bits(), Ordering::Relaxed);
        self.len_ms.store(len_ms.to_bits(), Ordering::Relaxed);
        self.ready.store(true, Ordering::Release);
    }

    /// Use a short gain ramp instead of the beat-aligned mix and tempo match.
    pub fn arm_cut(&self, start_ms: f64, len_ms: f64) {
        self.cut.store(true, Ordering::Relaxed);
        self.arm(start_ms, len_ms);
    }

    /// Start the DSP clock, including when A runs out before the planned start.
    pub fn begin(&self) {
        if self.begun() {
            return;
        }
        // Acquire the limiter before publishing ACTIVE, so cancellation can release
        // it exactly once even when it races this start.
        self.live.fetch_add(1, Ordering::Relaxed);
        if self.clock.compare_exchange(Self::WAITING, Self::ACTIVE, Ordering::SeqCst, Ordering::Acquire).is_err() {
            self.live.fetch_sub(1, Ordering::Relaxed);
        } else if self.state.load(Ordering::SeqCst) == Self::CANCELED {
            self.over();
        }
    }

    fn render_incoming(&self) -> bool {
        match self.state.compare_exchange(Self::PENDING, Self::HEARD, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => true,
            Err(state) => state == Self::HEARD,
        }
    }

    pub fn heard(&self) -> bool {
        self.state.load(Ordering::Acquire) == Self::HEARD
    }

    pub fn cancel(&self) -> bool {
        if self.state.compare_exchange(Self::PENDING, Self::CANCELED, Ordering::SeqCst, Ordering::Acquire).is_err() {
            return false;
        }
        // Paired with the cancellation check in begin: at least one of the two
        // threads observes the other, and over releases the count only once.
        if self.clock.load(Ordering::SeqCst) == Self::ACTIVE {
            self.over();
        }
        true
    }

    fn params(&self, t: f32, incoming: bool) -> DeckParams {
        if self.cut.load(Ordering::Relaxed) {
            let t = t.clamp(0.0, 1.0);
            DeckParams { gain: if incoming { t } else { 1.0 - t }, ..DeckParams::UNITY }
        } else {
            deck_params(&self.spec, t, incoming)
        }
    }

    fn canceled(&self) -> bool {
        self.state.load(Ordering::Acquire) == Self::CANCELED
    }

    /// The incoming song's done with it.
    fn over(&self) {
        if self.clock.compare_exchange(Self::ACTIVE, Self::OVER, Ordering::AcqRel, Ordering::Acquire).is_ok() {
            self.live.fetch_sub(1, Ordering::Relaxed);
        }
    }

    pub fn begun(&self) -> bool {
        self.clock.load(Ordering::Acquire) != Self::WAITING
    }

    fn start_ms(&self) -> f64 {
        f64::from_bits(self.start_ms.load(Ordering::Relaxed))
    }

    fn len_ms(&self) -> f64 {
        f64::from_bits(self.len_ms.load(Ordering::Relaxed))
    }
}

impl std::fmt::Debug for DjLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DjLink").field("spec", &self.spec).field("start_ms", &self.start_ms()).field("len_ms", &self.len_ms()).field("begun", &self.begun()).finish()
    }
}

/// A song's part in a transition.
#[derive(Clone, Debug)]
pub struct DeckJob {
    pub link: Arc<DjLink>,
    pub incoming: bool,
    /// The incoming song's tempo factor, which its `Tempo` follows.
    pub factor: Option<Arc<AtomicU32>>,
}

/// Keeps the last reference to each mailbox on the engine thread, even if the
/// mixer drops its deck after the engine has moved on to another song.
#[derive(Default)]
pub(super) struct DeckSlots(Vec<DeckSlot>);

impl DeckSlots {
    pub(super) fn new_slot(&mut self) -> DeckSlot {
        let slot = DeckSlot::default();
        self.0.push(slot.clone());
        slot
    }

    pub(super) fn collect(&mut self) {
        self.0.retain(|slot| {
            if Arc::strong_count(&slot.0) == 1 {
                return false;
            }
            slot.0.jobs.lock().unwrap().retain(|job| Arc::strong_count(job) > 1);
            true
        });
    }
}

/// Single-slot handoff: a pointer is published only when the job is ready, so
/// the device callback never waits for a producer or runs a destructor.
#[derive(Clone, Default)]
pub struct DeckSlot(Arc<Mailbox>);

#[derive(Default)]
struct Mailbox {
    pending: AtomicPtr<DeckJob>,
    /// Engine-side ownership. The callback never accesses this list or its lock.
    jobs: Mutex<Vec<Arc<DeckJob>>>,
}

impl Drop for Mailbox {
    fn drop(&mut self) {
        let _ = self.take();
    }
}

impl Mailbox {
    fn take(&self) -> Option<Arc<DeckJob>> {
        let ptr = self.pending.swap(std::ptr::null_mut(), Ordering::Acquire);
        // SAFETY: every non-null pointer owns exactly one reference from
        // Arc::into_raw. Only the thread that swaps it out may recover it.
        (!ptr.is_null()).then(|| unsafe { Arc::from_raw(ptr) })
    }
}

impl DeckSlot {
    fn keep(&self, job: DeckJob) -> Arc<DeckJob> {
        let job = Arc::new(job);
        self.0.jobs.lock().unwrap().push(job.clone());
        job
    }

    pub fn set(&self, job: DeckJob) -> Result<(), DeckJob> {
        if !self.0.pending.load(Ordering::Relaxed).is_null() {
            return Err(job);
        }
        let ptr = Arc::into_raw(self.keep(job)).cast_mut();
        if self.0.pending.compare_exchange(std::ptr::null_mut(), ptr, Ordering::Release, Ordering::Relaxed).is_err() {
            // SAFETY: the failed exchange did not publish the reference.
            return Err(unsafe { Arc::from_raw(ptr) }.as_ref().clone());
        }
        Ok(())
    }

    pub fn clear(&self) {
        let _ = self.0.take();
    }
}

struct Run {
    job: Arc<DeckJob>,
    dsp: DeckDsp,
    begun: bool,
    /// Frames since it began, and how many the transition and the tempo's ease take.
    frames: u64,
    len: u64,
    ease: u64,
    /// All done: plays on as it is.
    done: bool,
}

/// A song on its way to the mixer, which plays its side of a transition once it's
/// given one (see `DeckSlot`); until then, exactly as it is.
pub struct DjDeck<S> {
    inner: S,
    /// The song's position (ms), as its `Tempo` counts it.
    song_ms: Arc<AtomicU64>,
    // Keep the incoming run intact when this deck is handed on, including its DSP
    // history and tempo ramp. If the next song never plays, only `outgoing` goes away.
    // Drop both runs before releasing the slot that keeps their jobs alive.
    incoming: Option<Run>,
    outgoing: Option<Run>,
    slot: DeckSlot,
    phase: usize,
    frame: Frame,
    outgoing_frame: Frame,
    ch: usize,
    sr: u32,
}

impl<S: rodio::Source> DjDeck<S> {
    pub fn new(inner: S, song_ms: Arc<AtomicU64>, slot: DeckSlot) -> Self {
        let (ch, sr) = (inner.channels().get() as usize, inner.sample_rate().get());
        Self { inner, song_ms, slot, incoming: None, outgoing: None, phase: 0, frame: Frame::Pass, outgoing_frame: Frame::Pass, ch, sr }
    }

    /// Comes in as `job` (the incoming song) says. Its part as the outgoing one, later,
    /// still comes through its slot.
    pub fn incoming(mut self, job: DeckJob) -> Self {
        self.incoming = Some(Run::new(self.slot.keep(job), self.sr));
        self
    }

    /// Moved somewhere else in the song (a seek): the transition it was playing its part
    /// in no longer lines up, so it plays on as it is, at its own tempo.
    fn leave_transition(&mut self) {
        self.frame = Frame::Pass;
        self.outgoing_frame = Frame::Pass;
        self.outgoing = None;
        if let Some(run) = self.incoming.take() {
            if let Some(f) = &run.job.factor {
                f.store(1f32.to_bits(), Ordering::Relaxed);
            }
            if run.job.incoming && !run.done {
                run.job.link.over();
            }
        }
    }

    /// At the start of a frame: whether it's waiting (silent), and whether it's over.
    fn frame(&mut self) -> Frame {
        if self.incoming.as_ref().is_some_and(|r| r.done) {
            self.incoming = None;
        }
        if let Some(job) = self.slot.0.take() {
            self.outgoing = Some(Run::new(job, self.sr));
        }
        if self.outgoing.as_ref().is_some_and(|r| r.job.link.canceled()) {
            self.outgoing = None;
        }
        let pos = self.song_ms.load(Ordering::Relaxed) as f64;
        // Tick the earlier transition first. Its tempo and DSP continue exactly as
        // they would without the skip, including while the next decoder is loading.
        let frame = self.incoming.as_mut().map_or(Frame::Pass, |r| r.frame(self.sr, pos));
        self.outgoing_frame = self.outgoing.as_mut().map_or(Frame::Pass, |r| r.frame(self.sr, pos));
        frame
    }
}

impl Run {
    fn new(job: Arc<DeckJob>, sr: u32) -> Self {
        Self { job, dsp: DeckDsp::new(sr), begun: false, frames: 0, len: 0, ease: 0, done: false }
    }

    fn frame(&mut self, sr: u32, pos: f64) -> Frame {
        let run = self;
        if run.done {
            return Frame::Pass;
        }
        let link = &run.job.link;
        if link.canceled() {
            if run.job.incoming {
                return Frame::End;
            }
            return Frame::Pass;
        }
        let waiting = if run.job.incoming { Frame::Wait } else { Frame::Pass };
        if link.hushed.load(Ordering::Relaxed) && !link.heard() {
            return waiting;
        }
        if !run.begun {
            if !run.job.incoming && link.ready.load(Ordering::Acquire) && pos >= link.start_ms() {
                link.begin();
            }
            if !link.begun() {
                return waiting;
            }
            let speed = link.speed.get();
            run.begun = true;
            let frames = |ms: f64| (ms.max(0.0) / speed.max(0.01) as f64 * sr as f64 / 1000.0).round() as u64;
            run.len = frames(link.len_ms()).max(1);
            run.ease = frames(link.ease_ms).max(1);
            run.dsp.set(link.params(0.0, run.job.incoming), true);
        }
        if run.frames >= run.len && !run.job.incoming {
            return Frame::End;
        }
        if run.frames.is_multiple_of(dsp::BLOCK as u64) {
            let t = run.frames as f32 / run.len as f32;
            run.dsp.set(link.params(t, run.job.incoming), false);
            if let Some(f) = &run.job.factor {
                let after = run.frames.saturating_sub(run.len) as f64 / run.ease as f64;
                let k = if run.frames < run.len { 0.0 } else { smooth(after) };
                f.store(((link.ratio + (1.0 - link.ratio) * k) as f32).to_bits(), Ordering::Relaxed);
                if after >= 1.0 && run.dsp.is_unity() {
                    run.done = true;
                    link.over();
                    return Frame::Pass;
                }
            } else if run.frames >= run.len && run.dsp.is_unity() {
                run.done = true;
                if run.job.incoming {
                    link.over();
                }
                return Frame::Pass;
            }
        }
        Frame::Mix
    }
}

fn smooth(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

#[derive(Clone, Copy)]
enum Frame {
    Pass,
    Wait,
    Mix,
    End,
}

impl<S> Drop for DjDeck<S> {
    /// Gone mid-transition (a skip, a stop): the songs aren't mixing any more.
    fn drop(&mut self) {
        if let Some(run) = &self.incoming {
            run.job.link.over();
        }
    }
}

impl<S: rodio::Source> Iterator for DjDeck<S> {
    type Item = rodio::Sample;
    fn next(&mut self) -> Option<Self::Item> {
        if self.phase == 0 {
            self.frame = self.frame();
        }
        if matches!(self.outgoing_frame, Frame::End) {
            return None;
        }
        let last = self.phase + 1 == self.ch;
        let mut s = match self.frame {
            Frame::Pass => self.inner.next()?,
            Frame::Wait => 0.0,
            Frame::End => return None,
            Frame::Mix => {
                let x = self.inner.next()?;
                let run = self.incoming.as_mut().unwrap();
                // A planned start, a zero-gain frame, or an exhausted decoder
                // cannot win the race with cancellation.
                if run.job.incoming && run.dsp.gain() > 0.0 && !run.job.link.heard() && !run.job.link.render_incoming() {
                    return None;
                }
                run.process(x, self.phase, last)
            }
        };
        if matches!(self.outgoing_frame, Frame::Mix) {
            s = self.outgoing.as_mut().unwrap().process(s, self.phase, last);
        }
        self.phase = (self.phase + 1) % self.ch;
        Some(s)
    }
}

impl Run {
    fn process(&mut self, x: f32, phase: usize, last: bool) -> f32 {
        if last {
            self.frames += 1;
        }
        self.dsp.process(x, phase, last)
    }
}

impl<S: rodio::Source> rodio::Source for DjDeck<S> {
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
    }
    fn channels(&self) -> rodio::ChannelCount {
        self.inner.channels()
    }
    fn sample_rate(&self) -> rodio::SampleRate {
        self.inner.sample_rate()
    }
    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }
    /// Out of any transition first, so what's read from the new spot is at its own tempo.
    fn try_seek(&mut self, pos: Duration) -> Result<(), rodio::source::SeekError> {
        self.leave_transition();
        self.inner.try_seek(pos)
    }
}

/// Where a transition planned to begin at `plan.mix_out_ms` begins when the next song
/// is in place with the outgoing one at `pos_ms`, and how long it lasts: as planned if
/// that's still ahead; from the next downbeat, over at most `SKIP_BARS` (cut short to
/// the music that's left), if it's a skip. If the next song came late, as planned a
/// whole number of phrases on, so it lands on a phrase as chosen. None if it doesn't fit
/// in the music that's left.
pub fn start_at(plan: &Plan, pos_ms: f64, music_end_ms: f64, speed: f32) -> Option<(f64, f64)> {
    // Room for the incoming deck's first block to be pulled before it begins.
    const SAFETY_MS: f64 = 150.0;
    let bar = plan.out_beat_ms * 4.0;
    if pos_ms + SAFETY_MS <= plan.mix_out_ms && plan.mix_out_ms - pos_ms > (LEAD.as_millis() as f64 + 1_000.0) * speed as f64 {
        // Well before it: a skip, not the song running into the next.
        let start = plan.out_downbeat_after(pos_ms + SAFETY_MS);
        let room = ((music_end_ms - start) / bar).floor() * bar;
        let len = plan.len_ms.min(bar * SKIP_BARS).min(room);
        return (len >= bar).then_some((start, len));
    }
    let start = plan.phrase_start_after(pos_ms + SAFETY_MS);
    // Only whole: cut short, a cut would land off its phrase.
    (start + plan.len_ms <= music_end_ms + 1.0).then_some((start, plan.len_ms))
}

/// Mixes `out` into `inn` as the engine would, from `from_ms` on the outgoing song to
/// `after_ms` past the end of the transition. Both are interleaved samples at one rate.
/// Returns the mix (through the limiter, a couple of ms behind) and each deck's own part
/// (for measuring), all at `channels`.
pub fn render_mix(out: &[f32], inn: &[f32], channels: u16, rate: u32, plan: &Plan, from_ms: f64, after_ms: f64) -> Rendered {
    render_mix_at(out, inn, channels, rate, plan, from_ms, after_ms, 1.0)
}

/// `render_mix` with the listener's speed at `speed`.
#[allow(clippy::too_many_arguments)]
fn render_mix_at(out: &[f32], inn: &[f32], channels: u16, rate: u32, plan: &Plan, from_ms: f64, after_ms: f64, speed: f32) -> Rendered {
    let ch = channels as usize;
    let mut d = Decks::new(out, inn, channels, rate, plan, from_ms, speed);
    // The transition's end is heard `len_ms / speed` after it begins.
    let total = (((plan.mix_out_ms - from_ms) + plan.len_ms + after_ms * speed as f64).max(0.0) / speed as f64 * rate as f64 / 1000.0) as usize * ch;
    let mut r = Rendered { mix: Vec::with_capacity(total), out: Vec::with_capacity(total), inn: Vec::with_capacity(total), begun_at: None, in_ms_at_end: 0, out_ended_at: None };
    for i in 0..total {
        let (a, b, m) = d.next(i % ch);
        if r.begun_at.is_none() && d.link.begun() {
            r.begun_at = Some(i / ch);
        }
        if r.out_ended_at.is_none() && d.out_ended {
            r.out_ended_at = Some((i / ch, d.out_ms.load(Ordering::Relaxed)));
        }
        r.out.push(a);
        r.inn.push(b);
        r.mix.push(m);
    }
    r.in_ms_at_end = d.in_ms.load(Ordering::Relaxed);
    r
}

/// Both decks of a transition, set up as the engine sets them up, and the limiter after
/// them, pulled a sample at a time.
struct Decks {
    out: DjDeck<tempo::Tempo<rodio::buffer::SamplesBuffer>>,
    inn: DjDeck<tempo::Tempo<rodio::buffer::SamplesBuffer>>,
    link: Arc<DjLink>,
    live: Arc<AtomicU32>,
    limiter: super::limiter::Limiter,
    out_ms: Arc<AtomicU64>,
    in_ms: Arc<AtomicU64>,
    /// The incoming song's tempo factor (the tests watch it).
    #[cfg_attr(not(test), allow(dead_code))]
    factor: Arc<AtomicU32>,
    /// The outgoing deck has played its last.
    out_ended: bool,
}

impl Decks {
    #[allow(clippy::too_many_arguments)]
    fn new(out: &[f32], inn: &[f32], channels: u16, rate: u32, plan: &Plan, from_ms: f64, speed: f32) -> Self {
        use rodio::buffer::SamplesBuffer;
        let ch = channels as usize;
        let nz_ch = std::num::NonZero::new(channels).unwrap();
        let nz_sr = std::num::NonZero::new(rate).unwrap();
        let frame_at = |ms: f64| ((ms * rate as f64 / 1000.0).round() as usize).min(out.len() / ch);
        let listener = Arc::new(tempo::Speed::default());
        listener.set(speed);
        let live = Arc::<AtomicU32>::default();
        let link = DjLink::new(plan, live.clone(), listener.clone(), Arc::default());
        // As the device's output has it (see `Bridge`): on while the songs are mixing.
        let limiter = super::limiter::Limiter::new(Arc::new(AtomicBool::new(false)), rate, channels);
        link.arm(plan.mix_out_ms, plan.len_ms);

        let out_from = frame_at(from_ms);
        let out_ms = Arc::new(AtomicU64::new(0));
        let out_slot: DeckSlot = Default::default();
        let _ = out_slot.set(DeckJob { link: link.clone(), incoming: false, factor: None });
        let out_src = SamplesBuffer::new(nz_ch, nz_sr, out[out_from * ch..].to_vec());
        let out_tempo = tempo::Tempo::new(out_src, listener.clone(), Duration::from_secs_f64(out_from as f64 / rate as f64), out_ms.clone());
        let out_deck = DjDeck::new(out_tempo, out_ms.clone(), out_slot);

        let in_from = ((plan.mix_in_ms * rate as f64 / 1000.0).round() as usize).min(inn.len() / ch);
        let in_ms = Arc::new(AtomicU64::new(0));
        let factor = Arc::new(AtomicU32::new((plan.ratio as f32).to_bits()));
        let job = DeckJob { link: link.clone(), incoming: true, factor: Some(factor.clone()) };
        let in_src = SamplesBuffer::new(nz_ch, nz_sr, inn[in_from * ch..].to_vec());
        let in_tempo = tempo::Tempo::with_factor(in_src, listener, Duration::from_secs_f64(in_from as f64 / rate as f64), in_ms.clone(), Some(factor.clone()));
        let in_deck = DjDeck::new(in_tempo, in_ms.clone(), Default::default()).incoming(job);
        Self { out: out_deck, inn: in_deck, link, live, limiter, out_ms, in_ms, factor, out_ended: false }
    }

    /// The next sample (channel `c` of its frame) of each deck, and of the mix.
    fn next(&mut self, c: usize) -> (f32, f32, f32) {
        // In the mixer's order: the outgoing song was there first.
        let a = self.out.next();
        self.out_ended |= a.is_none();
        let (a, b) = (a.unwrap_or(0.0), self.inn.next().unwrap_or(0.0));
        if c == 0 && self.live.load(Ordering::Relaxed) != 0 {
            self.limiter.boost();
        }
        (a, b, self.limiter.process(a + b, c))
    }
}

/// A rendered mix, and each deck's part of it.
pub struct Rendered {
    pub mix: Vec<f32>,
    pub out: Vec<f32>,
    pub inn: Vec<f32>,
    /// The frame the transition began on.
    pub begun_at: Option<usize>,
    pub in_ms_at_end: u64,
    /// The frame the outgoing song's part ended on, and where on its clock (ms) that was.
    pub out_ended_at: Option<(usize, u64)>,
}

/// Measurements of a rendered transition.
#[cfg(test)]
#[derive(Debug)]
pub struct MixCheck {
    /// Largest sample of the mix.
    pub peak: f32,
    /// Where each song's kicks pile up over the overlap (ms from the shared beat, which
    /// the outgoing song's downbeat starts), how clearly (times the average), and how
    /// far apart that puts them.
    pub out_kick_ms: f64,
    pub out_kick_clarity: f64,
    pub in_kick_ms: f64,
    pub in_kick_clarity: f64,
    pub beats_apart_ms: f64,
    /// How loud the quieter song's bass is (dB, against its own loudest beat of bass)
    /// at its loudest beat away from the swap: one bass line at a time if it's well down.
    pub both_bass_db: f32,
}

/// `plan` with nothing done to either song's sound (both at full, no EQ or filter), for
/// rendering where their kicks fall: the bass swap takes the incoming song's away.
#[cfg(test)]
pub fn untouched(plan: &Plan) -> Plan {
    let spec = TransitionSpec { volume: VolumeLane::Overlap, eq: EqLane::None, filter: FilterLane::None, ..plan.spec };
    Plan { spec, ..*plan }
}

/// Two-pole low-pass at `hz`.
#[cfg(test)]
fn low_pass(v: &[f32], hz: f32, rate: u32) -> Vec<f32> {
    let k = 1.0 - (-2.0 * std::f32::consts::PI * hz / rate as f32).exp();
    let (mut l1, mut l2) = (0.0f32, 0.0f32);
    v.iter().map(|&x| { l1 += k * (x - l1); l2 += k * (l1 - l2); l2 }).collect()
}

/// Where a mono signal's lows (kicks) rise, folded over `beat_ms` from its start: the
/// peak (ms, either side of the beat) and how many times the average it is.
#[cfg(test)]
pub fn kick_phase(mono: &[f32], rate: u32, beat_ms: f64) -> (f64, f64) {
    let (o, hz) = analysis::onsets(&low_pass(mono, 100.0, rate), rate);
    let bins = beat_ms.round().max(1.0) as usize;
    let mut fold = vec![0.0f64; bins];
    for (i, &v) in o.iter().enumerate() {
        let t = (i as f64 + 0.5) / hz as f64 * 1000.0;
        fold[(t.rem_euclid(beat_ms) / beat_ms * bins as f64) as usize % bins] += v as f64;
    }
    let smooth: Vec<f64> = (0..bins).map(|i| (-3i64..=3).map(|k| fold[(i as i64 + k).rem_euclid(bins as i64) as usize] * (4 - k.abs()) as f64).sum()).collect();
    let p = (0..bins).max_by(|&x, &y| smooth[x].total_cmp(&smooth[y])).unwrap_or(0);
    let (l, c, r) = (smooth[(p + bins - 1) % bins], smooth[p], smooth[(p + 1) % bins]);
    let d = l - 2.0 * c + r;
    let at = (p as f64 + if d.abs() > 1e-12 { 0.5 * (l - r) / d } else { 0.0 }) / bins as f64 * beat_ms;
    let mean = smooth.iter().sum::<f64>() / bins as f64;
    (if at > beat_ms / 2.0 { at - beat_ms } else { at }, c / mean.max(1e-12))
}

/// Measures a transition rendered by `render_mix` with `plan` (`r`), and with
/// `untouched(plan)` (`timing`), at `channels` and `rate`.
#[cfg(test)]
pub fn check_mix(r: &Rendered, timing: &Rendered, plan: &Plan, channels: u16, rate: u32) -> MixCheck {
    let ch = channels as usize;
    let sr = rate as f64;
    let peak = r.mix.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    let len = (plan.len_ms * sr / 1000.0) as usize;
    let beat_ms = plan.out_beat_ms;
    let beat = (beat_ms * sr / 1000.0) as usize;
    let overlap = |r: &Rendered, v: &[f32]| -> Vec<f32> {
        let m: Vec<f32> = v.chunks(ch).map(|f| f.iter().sum::<f32>() / ch as f32).collect();
        let begun = r.begun_at.unwrap_or(0).min(m.len());
        m[begun..(begun + len).min(m.len())].to_vec()
    };
    let (out_kick_ms, out_kick_clarity) = kick_phase(&overlap(timing, &timing.out), rate, beat_ms);
    let (in_kick_ms, in_kick_clarity) = kick_phase(&overlap(timing, &timing.inn), rate, beat_ms);
    let apart = (in_kick_ms - out_kick_ms).rem_euclid(beat_ms);
    // Bass: each deck low-passed, per beat.
    let bass = |v: &[f32]| -> Vec<f32> { low_pass(v, 120.0, rate).chunks(beat.max(1)).map(|c| (c.iter().map(|x| x * x).sum::<f32>() / c.len() as f32).sqrt()).collect() };
    let (ba, bb) = (bass(&overlap(r, &r.out)), bass(&overlap(r, &r.inn)));
    let ref_a = ba.iter().copied().fold(0.0f32, f32::max).max(1e-9);
    let ref_b = bb.iter().copied().fold(0.0f32, f32::max).max(1e-9);
    let swap = transition::swap_point(plan.spec.eq).map(|p| (p as f64 * len as f64 / beat as f64) as usize);
    let mut both = f32::MIN;
    for i in 0..ba.len().min(bb.len()) {
        if swap.is_some_and(|s| i + 1 >= s && i <= s + 1) {
            continue;
        }
        let q = (ba[i] / ref_a).min(bb[i] / ref_b);
        both = both.max(20.0 * q.max(1e-9).log10());
    }
    MixCheck { peak, out_kick_ms, out_kick_clarity, in_kick_ms, in_kick_clarity, beats_apart_ms: apart.min(beat_ms - apart), both_bass_db: both }
}

/// Writes interleaved samples as a 32-bit float WAV.
#[cfg(test)]
pub fn write_wav(path: &std::path::Path, samples: &[f32], channels: u16, rate: u32) -> std::io::Result<()> {
    use std::io::Write;
    let data = samples.len() as u32 * 4;
    let mut f = std::io::BufWriter::new(std::fs::File::create(path)?);
    f.write_all(b"RIFF")?;
    f.write_all(&(36 + data).to_le_bytes())?;
    f.write_all(b"WAVEfmt ")?;
    f.write_all(&16u32.to_le_bytes())?;
    f.write_all(&3u16.to_le_bytes())?;
    f.write_all(&channels.to_le_bytes())?;
    f.write_all(&rate.to_le_bytes())?;
    f.write_all(&(rate * channels as u32 * 4).to_le_bytes())?;
    f.write_all(&(channels * 4).to_le_bytes())?;
    f.write_all(&32u16.to_le_bytes())?;
    f.write_all(b"data")?;
    f.write_all(&data.to_le_bytes())?;
    for s in samples {
        f.write_all(&s.to_le_bytes())?;
    }
    f.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    /// A synthetic dance track, stereo: kick on the beat, a bass note on the off-beat, hats;
    /// 8 bars of hats, `body` bars of everything, 8 bars of kick and hats.
    fn track(bpm: f32, sr: u32, lead: f32, body: usize, bass_hz: f32) -> Vec<f32> {
        let beat = 60.0 / bpm;
        let bars = 8 + body + 8;
        let frames = ((lead + bars as f32 * 4.0 * beat + 1.0) * sr as f32) as usize;
        let mut pcm = vec![0.0f32; frames];
        let mut add = |at: f32, dur: f32, f: &dyn Fn(f32) -> f32| {
            let s0 = (at * sr as f32).round() as usize;
            for i in 0..(dur * sr as f32) as usize {
                if let Some(p) = pcm.get_mut(s0 + i) {
                    *p += f(i as f32 / sr as f32);
                }
            }
        };
        for bar in 0..bars {
            let (intro, outro) = (bar < 8, bar >= 8 + body);
            for b in 0..4 {
                let t = lead + (bar * 4 + b) as f32 * beat;
                if !intro {
                    add(t, 0.2, &|x| 0.45 * (-x * 20.0).exp() * (2.0 * PI * (50.0 + 80.0 * (-x * 30.0).exp()) * x).sin());
                }
                if !intro && !outro {
                    add(t + beat / 2.0, beat / 2.0 * 0.9, &|x| 0.25 * (2.0 * PI * bass_hz * x).sin() * (1.0 - (-x * 200.0).exp()));
                }
                add(t + beat / 2.0, 0.04, &|x| 0.06 * (-x * 90.0).exp() * ((x * 91_000.0).sin() * (x * 73_000.0).cos()));
            }
        }
        pcm.iter().flat_map(|&s| [s, s]).collect()
    }

    #[test]
    fn a_rendered_bass_swap_keeps_beats_together_one_bass_at_a_time_and_unclipped() {
        let sr = 44_100;
        let a = track(124.0, sr, 0.2, 48, 55.0);
        let b = track(127.0, sr, 0.9, 48, 62.0);
        let (aa, ab) = (analyze(&mono(&mut a.iter().copied(), 2), sr), analyze(&mono(&mut b.iter().copied(), 2), sr));
        let p = plan(&aa, &ab, TransitionSpec::preset(Preset::Blend, true));
        assert!((p.ratio - 124.0 / 127.0).abs() < 0.002, "ratio {}", p.ratio);
        let r = render_mix(&a, &b, 2, sr, &p, p.mix_out_ms - 4_000.0, 4_000.0);
        let begun = r.begun_at.expect("the transition began") as f64 * 1000.0 / sr as f64;
        assert!((begun - 4_000.0).abs() < 2.0, "began {begun} ms in");
        let timing = render_mix(&a, &b, 2, sr, &untouched(&p), p.mix_out_ms - 4_000.0, 4_000.0);
        let c = check_mix(&r, &timing, &p, 2, sr);
        assert!(c.peak <= 1.0, "{c:?}");
        assert!(c.beats_apart_ms <= 3.0, "{c:?}");
        assert!(c.both_bass_db < -20.0, "{c:?}");
    }

    /// Decodes a file to stereo samples and its rate.
    fn load(path: &str) -> (Vec<f32>, u32) {
        let d = rodio::Decoder::try_from(std::fs::File::open(path).unwrap()).unwrap();
        let (ch, rate) = (rodio::Source::channels(&d).get() as usize, rodio::Source::sample_rate(&d).get());
        let raw: Vec<f32> = d.collect();
        let v = match ch {
            1 => raw.iter().flat_map(|&s| [s, s]).collect(),
            2 => raw,
            _ => raw.chunks(ch).flat_map(|f| [f[0], f[1]]).collect(),
        };
        (v, rate)
    }

    /// Where a song's kicks pile up against its own grid from `from_ms` to `to_ms`.
    fn grid_offset(pcm: &[f32], rate: u32, an: &TrackAnalysis, from_ms: f64, to_ms: f64) -> (f64, f64) {
        let m = mono(&mut pcm.iter().copied(), 2);
        // From a beat of the grid on.
        let from = an.anchor_ms as f64 + ((from_ms - an.anchor_ms as f64) / an.beat_ms()).ceil() * an.beat_ms();
        let at = |ms: f64| ((ms.max(0.0) * rate as f64 / 1000.0) as usize).min(m.len());
        kick_phase(&m[at(from)..at(to_ms)], rate, an.beat_ms())
    }

    /// Renders transitions between two real songs to WAVs and prints what they measure:
    /// `YTM_DJ_A=a.mp3 YTM_DJ_B=b.mp3 YTM_DJ_OUT=/tmp/dir cargo test --bin ytm-rs -- --ignored render_two_files --nocapture`
    /// (each preset, and Auto, as `<dir>/<preset>.wav`).
    #[test]
    #[ignore]
    fn render_two_files() {
        let var = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("set {k}"));
        let (a, rate) = load(&var("YTM_DJ_A"));
        let (b, b_rate) = load(&var("YTM_DJ_B"));
        let b = resample_stereo(&b, b_rate, rate);
        let dir = std::path::PathBuf::from(var("YTM_DJ_OUT"));
        let (aa, ab) = (analyze(&mono(&mut a.iter().copied(), 2), rate), analyze(&mono(&mut b.iter().copied(), 2), rate));
        // As the app analyses it: from its decoder, as it's decoded.
        let streamed = analyze_source(rodio::Decoder::try_from(std::fs::File::open(var("YTM_DJ_A")).unwrap()).unwrap(), Duration::ZERO).unwrap();
        println!("A as decoded: the same analysis as all at once: {} ({:.2} BPM {} anchor {:.0} ms, grid confidence {:.2}, {} phrases)", streamed == aa, streamed.bpm, streamed.key, streamed.anchor_ms, streamed.grid_confidence, streamed.phrases.len());
        println!("A: {:.2} BPM {} anchor {:.0} ms, music {:.0}..{:.0}, intro to {:.0}, outro from {:.0}, grid confidence {:.2}", aa.bpm, aa.key, aa.anchor_ms, aa.music_start_ms, aa.music_end_ms, aa.intro_end_ms, aa.outro_start_ms, aa.grid_confidence);
        println!("B: {:.2} BPM {} anchor {:.0} ms, music {:.0}..{:.0}, intro to {:.0}, outro from {:.0}, grid confidence {:.2}", ab.bpm, ab.key, ab.anchor_ms, ab.music_start_ms, ab.music_end_ms, ab.intro_end_ms, ab.outro_start_ms, ab.grid_confidence);
        println!("Auto picks {:?}", auto_spec(&aa, &ab));
        // Where each song's kicks fall against its own grid, over the whole song.
        for (name, pcm, an) in [("A", &a, &aa), ("B", &b, &ab)] {
            let (off, clarity) = grid_offset(pcm, rate, an, 0.0, f64::MAX);
            println!("{name}'s kicks pile up {off:+.1} ms from its grid ({clarity:.1}x the average)");
        }
        for preset in Preset::SHOWN {
            let p = plan(&aa, &ab, TransitionSpec::preset(preset, true));
            let from = (p.mix_out_ms - 8_000.0).max(0.0);
            let r = render_mix(&a, &b, 2, rate, &p, from, 8_000.0);
            let timing = render_mix(&a, &b, 2, rate, &untouched(&p), from, 8_000.0);
            let c = check_mix(&r, &timing, &p, 2, rate);
            // Each song where the plan puts it: the untouched render against the song
            // itself, from where it should be (the incoming one only unstretched).
            let lag = |rend: &[f32], src: &[f32], from_ms: f64| -> f64 {
                let at = (from_ms * rate as f64 / 1000.0).round() as usize;
                let begun = timing.begun_at.unwrap_or(0);
                let n = rate as usize * 4;
                let r: Vec<f32> = rend.chunks(2).skip(begun).take(n).map(|f| f[0]).collect();
                let s: Vec<f32> = src.chunks(2).skip(at.saturating_sub(500)).take(n + 1000).map(|f| f[0]).collect();
                let score = |l: usize| -> f32 { r.iter().zip(&s[l..]).map(|(x, y)| x * y).sum() };
                let best = (0..=1000).max_by(|&x, &y| score(x).total_cmp(&score(y))).unwrap_or(500);
                (best as f64 - 500.0) * 1000.0 / rate as f64
            };
            let out_lag = lag(&timing.out, &a, p.mix_out_ms);
            let in_lag = ((p.ratio - 1.0).abs() < 1e-3).then(|| lag(&timing.inn, &b, p.mix_in_ms));
            println!("{preset:?}: placed: outgoing {out_lag:+.2} ms, incoming {in_lag:?} ms");
            let (oa, sa) = grid_offset(&a, rate, &aa, p.mix_out_ms, p.mix_out_ms + p.len_ms);
            let (ob, sb) = grid_offset(&b, rate, &ab, p.mix_in_ms, p.mix_in_ms + p.len_ms * p.ratio);
            println!("{preset:?}: each song's kicks against its own grid over the overlap: outgoing {oa:+.1} ms ({sa:.1}x), incoming {ob:+.1} ms ({sb:.1}x)");
            println!(
                "{preset:?}: {:?}, from {:.0} ms over {:.0} ms into {:.0} ms, x{:.4}: peak {:.3}; in the render, kicks at {:+.1} ms ({:.1}x) and {:+.1} ms ({:.1}x), {:.1} ms apart; both basses at most {:.1} dB",
                p.spec, p.mix_out_ms, p.len_ms, p.mix_in_ms, p.ratio, c.peak, c.out_kick_ms, c.out_kick_clarity, c.in_kick_ms, c.in_kick_clarity, c.beats_apart_ms, c.both_bass_db
            );
            write_wav(&dir.join(format!("{preset:?}.wav").to_lowercase()), &r.mix, 2, rate).unwrap();
            if preset == Preset::Auto {
                // Each deck on its own side, untouched: for measuring elsewhere.
                let decks: Vec<f32> = timing.out.chunks(2).zip(timing.inn.chunks(2)).flat_map(|(a, b)| [(a[0] + a[1]) / 2.0, (b[0] + b[1]) / 2.0]).collect();
                write_wav(&dir.join("auto-decks.wav"), &decks, 2, rate).unwrap();
                println!("decks.wav: begun at frame {:?}, mix_out {:.1} mix_in {:.1} ratio {:.5} out beat {:.3} in beat {:.3} from {from:.1}", timing.begun_at, p.mix_out_ms, p.mix_in_ms, p.ratio, p.out_beat_ms, ab.beat_ms());
            }
        }
    }

    /// Counts the allocations (and frees) made on a thread while it's counting.
    mod counting {
        use std::alloc::{GlobalAlloc, Layout, System};
        use std::cell::Cell;

        pub struct Counting;

        thread_local! {
            static ON: Cell<bool> = const { Cell::new(false) };
            static COUNT: Cell<usize> = const { Cell::new(0) };
        }

        fn note() {
            let _ = ON.try_with(|on| {
                if on.get() {
                    let _ = COUNT.try_with(|c| c.set(c.get() + 1));
                }
            });
        }

        // SAFETY: passes everything straight on to the system's allocator.
        unsafe impl GlobalAlloc for Counting {
            unsafe fn alloc(&self, l: Layout) -> *mut u8 {
                note();
                unsafe { System.alloc(l) }
            }
            unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
                note();
                unsafe { System.alloc_zeroed(l) }
            }
            unsafe fn realloc(&self, p: *mut u8, l: Layout, size: usize) -> *mut u8 {
                note();
                unsafe { System.realloc(p, l, size) }
            }
            unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
                note();
                unsafe { System.dealloc(p, l) }
            }
        }

        /// Runs `f`: what it returns, and how many times it allocated or freed on this thread.
        pub fn count<R>(f: impl FnOnce() -> R) -> (R, usize) {
            COUNT.with(|c| c.set(0));
            ON.with(|on| on.set(true));
            let r = f();
            ON.with(|on| on.set(false));
            (r, COUNT.with(Cell::get))
        }
    }

    #[global_allocator]
    static COUNTING: counting::Counting = counting::Counting;

    #[test]
    fn nothing_allocates_while_a_stretched_transition_plays() {
        let sr = 44_100;
        let a = track(124.0, sr, 0.2, 48, 55.0);
        let b = track(120.4, sr, 0.9, 48, 62.0);
        let (aa, ab) = (analyze(&mono(&mut a.iter().copied(), 2), sr), analyze(&mono(&mut b.iter().copied(), 2), sr));
        let p = plan(&aa, &ab, TransitionSpec::preset(Preset::Blend, true));
        assert!((p.ratio - 1.03).abs() < 0.005, "ratio {}", p.ratio);
        let mut d = Decks::new(&a, &b, 2, sr, &p, p.mix_out_ms - 1_000.0, 1.0);
        // Set up and run up to just before it begins: the device's thread does neither.
        let samples = |ms: f64| (ms * sr as f64 / 1000.0) as usize * 2;
        for i in 0..samples(900.0) {
            d.next(i % 2);
        }
        assert!(!d.link.begun());
        // Through it, and the incoming song easing back to its own tempo after.
        let ease = p.out_beat_ms * 4.0 * EASE_BARS;
        let (peak, n) = counting::count(|| (0..samples(100.0 + p.len_ms + ease + 1_000.0)).map(|i| d.next(i % 2).2.abs()).fold(0.0f32, f32::max));
        assert!(d.link.begun() && d.out_ended && peak > 0.1);
        assert_eq!(f32::from_bits(d.factor.load(Ordering::Relaxed)), 1.0, "eased back");
        assert_eq!(n, 0, "allocations on the device's thread");
    }

    #[test]
    fn canceled_handoff_never_frees_on_the_callback() {
        let mut slots = DeckSlots::default();
        let pos = Arc::new(AtomicU64::new(0));
        let slot = slots.new_slot();
        let source = rodio::source::Zero::new(rodio::nz!(1), rodio::nz!(48_000));
        let mut deck = DjDeck::new(source, pos.clone(), slot.clone());
        let plan = flat_plan(TransitionSpec::preset(Preset::Cut, true), 1.0);
        let link = DjLink::new(&plan, Arc::default(), Arc::default(), Arc::default());
        assert!(link.cancel());
        slot.set(DeckJob { link, incoming: false, factor: None }).unwrap();
        drop(slot);
        let (sample, allocations_or_frees) = counting::count(|| {
            let sample = deck.next();
            drop(deck);
            sample
        });
        assert_eq!(sample, Some(0.0));
        assert_eq!(allocations_or_frees, 0);
        assert_eq!(slots.0.len(), 1);
        slots.collect();
        assert!(slots.0.is_empty());
    }

    #[test]
    fn canceling_a_second_handoff_leaves_the_first_deck_easing_to_its_own_tempo() {
        let sr = 8_000;
        let source = rodio::source::Zero::new(rodio::nz!(1), std::num::NonZero::new(sr).unwrap());
        let live = Arc::<AtomicU32>::default();
        let factor = Arc::new(AtomicU32::new(0.9f32.to_bits()));
        let plan = flat_plan(TransitionSpec::preset(Preset::Blend, true), 0.9);
        let first = DjLink::new(&plan, live.clone(), Arc::default(), Arc::default());
        let slot = DeckSlot::default();
        let mut deck = DjDeck::new(source, Arc::default(), slot.clone()).incoming(DeckJob { link: first.clone(), incoming: true, factor: Some(factor.clone()) });
        first.arm(0.0, 100.0);
        first.begin();
        assert!((0..sr / 4).all(|_| deck.next().is_some()));
        let before = f32::from_bits(factor.load(Ordering::Relaxed));
        assert!(first.heard() && live.load(Ordering::Relaxed) == 1 && before < 1.0);

        let second = DjLink::new(&plan, live.clone(), Arc::default(), Arc::default());
        slot.set(DeckJob { link: second.clone(), incoming: false, factor: None }).unwrap();
        assert!((0..sr).all(|_| deck.next().is_some()));
        assert!(f32::from_bits(factor.load(Ordering::Relaxed)) > before, "B should still be easing while C loads");
        second.arm_cut(0.0, 120.0);
        // C's clock has started, but C has not rendered. Canceling it must not
        // switch off B's limiter or lose B's in-progress tempo ramp.
        assert!(deck.next().is_some());
        assert_eq!(live.load(Ordering::Relaxed), 2);
        assert!(second.cancel());
        slot.clear();
        assert_eq!(live.load(Ordering::Relaxed), 1);
        assert!((0..sr * 20).all(|_| deck.next().is_some()));
        assert_eq!(f32::from_bits(factor.load(Ordering::Relaxed)), 1.0);
        assert_eq!(live.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_manual_cut_starts_while_the_outgoing_deck_is_easing() {
        let sr = 8_000;
        let source = || rodio::buffer::SamplesBuffer::new(rodio::nz!(1), rodio::nz!(8_000), vec![0.25; sr as usize]);
        let plan = flat_plan(TransitionSpec::preset(Preset::Blend, true), 0.9);
        let live = Arc::default();
        let first = DjLink::new(&plan, Arc::clone(&live), Arc::default(), Arc::default());
        let factor = Arc::new(AtomicU32::new(0.9f32.to_bits()));
        let slot = DeckSlot::default();
        let mut b = DjDeck::new(source(), Arc::default(), slot.clone()).incoming(DeckJob { link: first.clone(), incoming: true, factor: Some(factor.clone()) });
        first.arm(0.0, 100.0);
        first.begin();
        for _ in 0..sr / 4 {
            b.next().unwrap();
        }
        assert!(first.heard() && f32::from_bits(factor.load(Ordering::Relaxed)) < 1.0);

        let second = DjLink::for_plan(None, live, Arc::default(), Arc::default());
        slot.set(DeckJob { link: second.clone(), incoming: false, factor: None }).unwrap();
        let mut c = DjDeck::new(source(), Arc::default(), DeckSlot::default()).incoming(DeckJob { link: second.clone(), incoming: true, factor: None });
        second.arm_cut(0.0, 120.0);
        // The first block is at zero gain; the ramp's first step is applied
        // after processing the first frame of the second block.
        assert!((0..dsp::BLOCK + 2).any(|_| {
            b.next().unwrap();
            c.next().unwrap();
            second.heard()
        }), "C must render at the start of its gain ramp, not wait for B to finish easing");
    }

    /// A plan for a constant level into another: `spec` from 2 s on the outgoing song,
    /// over 4 bars of 500 ms beats, the incoming song at `ratio` from its start.
    fn flat_plan(spec: TransitionSpec, ratio: f64) -> Plan {
        Plan { spec, mix_out_ms: 2_000.0, len_ms: 8_000.0, mix_in_ms: 0.0, out_beat_ms: 500.0, out_anchor_ms: 0.0, in_beat_ms: 500.0 * ratio, in_anchor_ms: 0.0, ratio }
    }

    #[test]
    fn a_cut_lands_on_its_phrase_and_ends_on_time_at_any_speed() {
        let sr = 44_100;
        let flat = vec![0.5f32; sr as usize * 2 * 80];
        let p = Plan { mix_out_ms: 62_000.0, ..flat_plan(TransitionSpec::preset(Preset::Cut, true), 1.0) };
        for speed in [1.0f32, 1.05, 1.5] {
            // The next song can be in place as soon as the speed-adjusted preroll starts.
            let ready_at = p.mix_out_ms - LEAD.as_secs_f64() * 1_000.0 * speed as f64;
            let (start, len) = start_at(&p, ready_at, 200_000.0, speed).expect("fits");
            assert_eq!((start, len), (p.mix_out_ms, p.len_ms), "{speed}x: promptly loaded");
            let from_ms = p.mix_out_ms - 6_000.0;
            let r = render_mix_at(&flat, &flat, 2, sr, &Plan { mix_out_ms: start, len_ms: len, ..p }, from_ms, 1_000.0, speed);
            let begun = r.begun_at.expect("began");
            let (end, end_ms) = r.out_ended_at.expect("the outgoing song's part ended");
            // Where it began and ended on the outgoing song's clock, and how long it's heard.
            let song_ms = |frame: usize| p.mix_out_ms + (frame - begun) as f64 * 1000.0 / sr as f64 * speed as f64;
            assert!((from_ms + begun as f64 * 1000.0 / sr as f64 * speed as f64 - p.mix_out_ms).abs() < 2.0, "{speed}x: began at frame {begun}");
            assert!((end_ms as f64 - (p.mix_out_ms + p.len_ms)).abs() < 3.0, "{speed}x: ended at {end_ms} ms on its clock");
            let heard = (end - begun) as f64 * 1000.0 / sr as f64;
            assert!((heard - p.len_ms / speed as f64).abs() < 2.0, "{speed}x: heard for {heard} ms");
            // The cut, half way through: on the phrase, within a sixteenth of a beat.
            let cut = (begun..end).find(|&f| r.out[f * 2] < 0.25).expect("cut");
            let at = song_ms(cut) - (p.mix_out_ms + p.len_ms / 2.0);
            assert!((0.0..=p.out_beat_ms / 16.0 + 2.0).contains(&at), "{speed}x: cut {at:+.1} ms from the phrase");
            assert!(r.inn[(cut + sr as usize / 20) * 2] > 0.45, "{speed}x: the next song's in after the cut");
        }
    }

    #[test]
    fn a_late_next_song_mixes_a_whole_phrase_on() {
        let p = Plan { mix_out_ms: 60_000.0, ..flat_plan(TransitionSpec::preset(Preset::Cut, true), 1.0) };
        let phrase = 500.0 * 4.0 * transition::PHRASE_BARS;
        // In time: as planned.
        assert_eq!(start_at(&p, 58_000.0, 200_000.0, 1.0), Some((60_000.0, 8_000.0)));
        // Late by a beat: a whole phrase on, so the cut lands on a phrase, not the next downbeat.
        assert_eq!(start_at(&p, 60_500.0, 200_000.0, 1.0), Some((60_000.0 + phrase, 8_000.0)));
        assert_eq!(start_at(&p, 60_000.0 + phrase + 10.0, 200_000.0, 1.0), Some((60_000.0 + 2.0 * phrase, 8_000.0)));
        // No room for it a phrase on: none (the engine cuts over instead).
        assert_eq!(start_at(&p, 60_500.0, 60_000.0 + phrase + 7_000.0, 1.0), None);
        // A skip well before: from the next downbeat, over at most `SKIP_BARS`.
        let skip = Plan { spec: TransitionSpec::preset(Preset::Blend, true), len_ms: 32_000.0, ..p };
        assert_eq!(start_at(&skip, 30_100.0, 200_000.0, 1.0), Some((32_000.0, 8_000.0)));
    }

    #[test]
    fn a_seek_takes_the_incoming_song_out_of_the_transition() {
        let sr = 44_100;
        let flat = vec![0.5f32; sr as usize * 2 * 20];
        let p = flat_plan(TransitionSpec::preset(Preset::Blend, true), 1.05);
        let mut d = Decks::new(&flat, &flat, 2, sr, &p, 1_000.0, 1.0);
        // A second into it: mixing, at the outgoing song's tempo, the bass swapped out.
        for i in 0..sr as usize * 2 * 2 {
            d.next(i % 2);
        }
        assert!(d.link.begun() && d.live.load(Ordering::Relaxed) == 1);
        assert_eq!(f32::from_bits(d.factor.load(Ordering::Relaxed)), 1.05);
        rodio::Source::try_seek(&mut d.inn, Duration::from_secs(5)).unwrap();
        // At its own tempo, untouched, from there; no longer mixing.
        assert_eq!(f32::from_bits(d.factor.load(Ordering::Relaxed)), 1.0);
        assert_eq!(d.live.load(Ordering::Relaxed), 0);
        let after: Vec<f32> = (0..sr as usize).map(|i| d.next(i % 2).1).collect();
        assert!(after.iter().all(|&s| s == 0.5), "{:?}", &after[..8]);
        // Half a second on from there.
        assert!(d.in_ms.load(Ordering::Relaxed).abs_diff(5_500) < 20, "at {} ms", d.in_ms.load(Ordering::Relaxed));
    }

    #[test]
    fn an_in_place_seek_leaves_the_next_handoff_available() {
        use rodio::Source;
        let src = rodio::buffer::SamplesBuffer::new(rodio::nz!(1), rodio::nz!(48_000), vec![0.5; 48_000]);
        let slot = DeckSlot::default();
        let pos = Arc::new(AtomicU64::new(2_000));
        let mut deck = DjDeck::new(src, pos, slot.clone());
        deck.try_seek(Duration::from_millis(500)).unwrap();
        let p = flat_plan(TransitionSpec::preset(Preset::Cut, true), 1.0);
        let link = DjLink::new(&p, Arc::default(), Arc::default(), Arc::default());
        link.arm(p.mix_out_ms, p.len_ms);
        slot.set(DeckJob { link: link.clone(), incoming: false, factor: None }).unwrap();
        assert!(deck.next().is_some());
        assert!(link.begun());
    }

    #[test]
    fn untouched_until_given_a_part() {
        use rodio::buffer::SamplesBuffer;
        let pcm: Vec<f32> = (0..4410).map(|i| (i as f32 * 0.01).sin()).collect();
        let src = SamplesBuffer::new(std::num::NonZero::new(1).unwrap(), std::num::NonZero::new(44_100).unwrap(), pcm.clone());
        let deck = DjDeck::new(src, Arc::new(AtomicU64::new(0)), Default::default());
        assert_eq!(deck.collect::<Vec<_>>(), pcm);
    }
}
