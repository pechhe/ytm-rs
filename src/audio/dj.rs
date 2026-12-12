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
    /// The incoming song's tempo factor at transition start.
    pub ratio: f64,
    /// When true, both decks ramp smoothly from outgoing BPM to incoming BPM across the overlap.
    pub tempo_ramp: bool,
    /// Tempo-synced echo delay (ms) for `VolumeLane::EchoOut`.
    pub echo_delay_ms: f32,
    /// Beat grid metadata for closed-loop phase locking.
    pub out_beat_ms: f64,
    pub out_anchor_ms: f64,
    pub in_beat_ms: f64,
    pub in_anchor_ms: f64,
    /// Exact microsecond song position published by the outgoing deck every DSP block.
    out_pos_us: AtomicU64,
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
            tempo_ramp: plan.is_some_and(|p| p.tempo_ramp),
            echo_delay_ms: plan.map_or(375.0, |p| p.echo_delay_ms),
            out_beat_ms: plan.map_or(500.0, |p| p.out_beat_ms),
            out_anchor_ms: plan.map_or(0.0, |p| p.out_anchor_ms),
            in_beat_ms: plan.map_or(500.0, |p| p.in_beat_ms),
            in_anchor_ms: plan.map_or(0.0, |p| p.in_anchor_ms),
            out_pos_us: AtomicU64::new(0),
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
    /// Frames since it began, musical frames integrated at `out_rate` (equal to `frames`
    /// unless a two-deck tempo ramp is active, so every beat/bar cue lands on the exact
    /// musical downbeat even while both decks ramp BPM), and transition / ease lengths.
    frames: u64,
    musical_frames: f64,
    out_rate: f64,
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
    /// Optional microsecond-precision song clock for closed-loop beat phase lock.
    song_us: Option<Arc<AtomicU64>>,
    /// Pre-allocated echo and loop buffers owned by the deck (allocated on engine thread,
    /// lent to the `outgoing` Run whose transition has an effect, reclaimed when done —
    /// zero audio-thread allocs/frees!).
    fx_spare: FxBuffers,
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
        Self { inner, song_ms, song_us: None, fx_spare: FxBuffers::default(), slot, incoming: None, outgoing: None, phase: 0, frame: Frame::Pass, outgoing_frame: Frame::Pass, ch, sr }
    }

    /// Pre-allocate the echo and loop buffers on the engine thread so an effect never allocates on the callback.
    pub fn with_echo_buffer(mut self) -> Self {
        self.fx_spare = FxBuffers::new(self.sr);
        self
    }

    pub fn with_pos_us(mut self, song_us: Arc<AtomicU64>) -> Self {
        self.song_us = Some(song_us);
        self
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
            if let Some(mut old) = self.outgoing.take() {
                let buf = old.dsp.take_fx();
                if !buf.is_empty() {
                    self.fx_spare = buf;
                }
            }
            let mut run = Run::new(job, self.sr);
            if run.job.link.spec.uses_fx_buffers() && !self.fx_spare.is_empty() {
                run.dsp.attach_fx(std::mem::take(&mut self.fx_spare));
                run.dsp.set_echo_delay_ms(run.job.link.echo_delay_ms);
            }
            self.outgoing = Some(run);
        }
        if self.outgoing.as_ref().is_some_and(|r| r.job.link.canceled())
            && let Some(mut old) = self.outgoing.take()
        {
            let buf = old.dsp.take_fx();
            if !buf.is_empty() {
                self.fx_spare = buf;
            }
        }
        let pos_us = self.song_us.as_ref().map(|u| u.load(Ordering::Relaxed));
        let pos = pos_us.map_or_else(|| self.song_ms.load(Ordering::Relaxed) as f64, |u| u as f64 / 1000.0);
        // Tick the earlier transition first. Its tempo and DSP continue exactly as
        // they would without the skip, including while the next decoder is loading.
        let frame = self.incoming.as_mut().map_or(Frame::Pass, |r| r.frame(self.sr, pos, pos_us));
        self.outgoing_frame = self.outgoing.as_mut().map_or(Frame::Pass, |r| r.frame(self.sr, pos, pos_us));
        frame
    }
}

impl Run {
    fn new(job: Arc<DeckJob>, sr: u32) -> Self {
        let mut dsp = DeckDsp::new(sr);
        dsp.set_echo_delay_ms(job.link.echo_delay_ms);
        Self { job, dsp, begun: false, frames: 0, musical_frames: 0.0, out_rate: 1.0, len: 0, ease: 0, done: false }
    }

    fn frame(&mut self, sr: u32, pos: f64, pos_us: Option<u64>) -> Frame {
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
            // A roll loops beats of the outgoing song: only where the transition is as
            // long as planned and that song keeps its tempo, so its bars are bars.
            let beat = (link.out_beat_ms / speed.max(0.01) as f64 * sr as f64 / 1000.0) as f32;
            let lane_beat = run.len as f32 / (link.spec.bars.max(1) as f32 * 4.0);
            let steady = !link.tempo_ramp && !link.cut.load(Ordering::Relaxed) && (lane_beat / beat.max(1.0) - 1.0).abs() < 0.01;
            run.dsp.set_beat_frames(if steady && !run.job.incoming { lane_beat } else { 0.0 });
            run.dsp.set(link.params(0.0, run.job.incoming), true);
            if !run.job.incoming {
                let us = pos_us.unwrap_or((pos.max(0.0) * 1000.0) as u64);
                link.out_pos_us.store(us, Ordering::Relaxed);
            }
        }
        let done_mix = if link.tempo_ramp && link.ratio != 1.0 {
            run.musical_frames >= run.len as f64
        } else {
            run.frames >= run.len
        };
        if done_mix && !run.job.incoming {
            return Frame::End;
        }
        if run.frames.is_multiple_of(dsp::BLOCK as u64) {
            let t = if link.tempo_ramp && link.ratio != 1.0 {
                (run.musical_frames / run.len as f64).clamp(0.0, 1.0) as f32
            } else {
                run.frames as f32 / run.len as f32
            };
            run.dsp.set(link.params(t, run.job.incoming), false);

            // Both decks share the same musical-bar clock during a tempo ramp so every
            // bass swap, drop, echo throw and exit lands squarely on the downbeat.
            let k = smooth(t.clamp(0.0, 1.0) as f64);
            run.out_rate = if link.tempo_ramp && link.ratio != 1.0 {
                1.0 + ((1.0 / link.ratio) - 1.0) * k
            } else {
                1.0
            };

            if !run.job.incoming {
                let us = pos_us.unwrap_or((pos.max(0.0) * 1000.0) as u64);
                link.out_pos_us.store(us, Ordering::Relaxed);
                // Phase-continuous tempo ramp: outgoing smoothly ramps 1.0 -> 1.0/ratio across t in 0..1.
                if link.tempo_ramp && link.ratio != 1.0
                    && let Some(f) = &run.job.factor
                {
                    f.store((run.out_rate as f32).to_bits(), Ordering::Relaxed);
                }
            } else if let Some(f) = &run.job.factor {
                if link.tempo_ramp && link.ratio != 1.0 {
                    // Incoming ramps ratio -> 1.0 across t in 0..1, finishing already at 1.0!
                    let mut rate = link.ratio + (1.0 - link.ratio) * k;
                    // Closed-loop beat phase lock during the overlap.
                    if !done_mix && !run.dsp.hold_incoming() {
                        rate *= closed_loop_trim(link, pos);
                    }
                    f.store((rate as f32).to_bits(), Ordering::Relaxed);
                    if done_mix && run.dsp.is_unity() {
                        f.store(1.0f32.to_bits(), Ordering::Relaxed);
                        run.done = true;
                        link.over();
                        return Frame::Pass;
                    }
                } else {
                    let after = run.frames.saturating_sub(run.len) as f64 / run.ease as f64;
                    let ke = if run.frames < run.len { 0.0 } else { smooth(after) };
                    let mut rate = link.ratio + (1.0 - link.ratio) * ke;
                    // Closed-loop beat phase lock during the overlap!
                    if run.frames < run.len && link.spec.overlaps() && link.ratio != 1.0 && !run.dsp.hold_incoming() {
                        rate *= closed_loop_trim(link, pos);
                    }
                    f.store((rate as f32).to_bits(), Ordering::Relaxed);
                    if after >= 1.0 && run.dsp.is_unity() {
                        f.store(1.0f32.to_bits(), Ordering::Relaxed);
                        run.done = true;
                        link.over();
                        return Frame::Pass;
                    }
                }
            } else if done_mix && run.dsp.is_unity() {
                run.done = true;
                if run.job.incoming {
                    link.over();
                }
                return Frame::Pass;
            }
        }
        if run.job.incoming && run.dsp.hold_incoming() {
            return Frame::Hold;
        }
        Frame::Mix
    }
}

/// Closed-loop beat phase correction: compares outgoing and incoming beat phases from their
/// exact microsecond clocks and trims incoming speed by up to ±0.5% so kicks stay locked.
fn closed_loop_trim(link: &DjLink, in_pos_ms: f64) -> f64 {
    let out_us = link.out_pos_us.load(Ordering::Relaxed);
    if out_us == 0 || link.out_beat_ms < 100.0 || link.in_beat_ms < 100.0 {
        return 1.0;
    }
    let out_ms = out_us as f64 / 1000.0;
    let out_ph = ((out_ms - link.out_anchor_ms) / link.out_beat_ms).rem_euclid(1.0);
    let in_ph = ((in_pos_ms - link.in_anchor_ms) / link.in_beat_ms).rem_euclid(1.0);
    // Signed phase error in [-0.5, +0.5] beats: positive => incoming is slightly behind outgoing.
    let err = (out_ph - in_ph + 0.5).rem_euclid(1.0) - 0.5;
    // 0.001-beat (~0.5 ms) deadband avoids chatter when already dead-locked.
    if err.abs() <= 0.001 || err.abs() >= 0.25 {
        return 1.0;
    }
    1.0 + (err * 0.25).clamp(-0.005, 0.005)
}

fn smooth(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

#[derive(Clone, Copy)]
enum Frame {
    Pass,
    Wait,
    /// Incoming deck is held at sample 0 until cut/echo entry downbeat (advances frames, pulls no audio).
    Hold,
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
            Frame::Hold => {
                if last {
                    self.incoming.as_mut().unwrap().frames += 1;
                }
                0.0
            }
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
            self.musical_frames += self.out_rate;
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
        let out_us = Arc::new(AtomicU64::new(0));
        let out_factor = plan.tempo_ramp.then(|| Arc::new(AtomicU32::new(1.0f32.to_bits())));
        let out_slot: DeckSlot = Default::default();
        let _ = out_slot.set(DeckJob { link: link.clone(), incoming: false, factor: out_factor.clone() });
        let out_src = SamplesBuffer::new(nz_ch, nz_sr, out[out_from * ch..].to_vec());
        let out_tempo = tempo::Tempo::with_dj(
            out_src,
            listener.clone(),
            Duration::from_secs_f64(out_from as f64 / rate as f64),
            out_ms.clone(),
            out_factor,
            Some(tempo::TempoGrid::from_pair(plan.out_anchor_ms, plan.out_beat_ms)),
            Some(out_us.clone()),
        );
        let out_deck = DjDeck::new(out_tempo, out_ms.clone(), out_slot).with_pos_us(out_us).with_echo_buffer();

        let in_from = ((plan.mix_in_ms * rate as f64 / 1000.0).round() as usize).min(inn.len() / ch);
        let in_ms = Arc::new(AtomicU64::new(0));
        let in_us = Arc::new(AtomicU64::new(0));
        let factor = Arc::new(AtomicU32::new((plan.ratio as f32).to_bits()));
        let job = DeckJob { link: link.clone(), incoming: true, factor: Some(factor.clone()) };
        let in_src = SamplesBuffer::new(nz_ch, nz_sr, inn[in_from * ch..].to_vec());
        let in_tempo = tempo::Tempo::with_dj(
            in_src,
            listener,
            Duration::from_secs_f64(in_from as f64 / rate as f64),
            in_ms.clone(),
            Some(factor.clone()),
            Some(tempo::TempoGrid::from_pair(plan.in_anchor_ms, plan.in_beat_ms)),
            Some(in_us.clone()),
        );
        let in_deck = DjDeck::new(in_tempo, in_ms.clone(), Default::default()).with_pos_us(in_us).incoming(job);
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
    let spec = TransitionSpec { volume: VolumeLane::Overlap, eq: EqLane::None, filter: FilterLane::None, fx: FxLane::None, ..plan.spec };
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
    use crate::audio::counting;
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

    #[test]
    fn cut_and_echo_out_enter_sample_exact_on_incoming_first_kick_even_with_far_tempos() {
        let sr = 44_100;
        let a = track(124.0, sr, 0.2, 48, 55.0);
        let b = track(142.0, sr, 0.73, 48, 62.0);
        let (aa, ab) = (analyze(&mono(&mut a.iter().copied(), 2), sr), analyze(&mono(&mut b.iter().copied(), 2), sr));
        for vol in [VolumeLane::Cut, VolumeLane::EchoOut] {
            let mut p = plan(&aa, &ab, TransitionSpec { preset: Preset::Custom, bars: 4, volume: vol, eq: EqLane::None, filter: FilterLane::None, beatmatch: false, fx: FxLane::None });
            // Start incoming on its body's first kick so we can measure its exact entry kick!
            p.mix_in_ms = ab.intro_end_ms as f64;
            let r = render_mix(&a, &b, 2, sr, &p, p.mix_out_ms - 1_000.0, 2_000.0);
            let in_m: Vec<f32> = r.inn.chunks(2).map(|f| (f[0] + f[1]) * 0.5).collect();
            let entry = in_m.iter().position(|&x| x.abs() > 1e-4).expect("incoming entered");
            let begun = r.begun_at.expect("transition began");
            let half_frames = (p.len_ms * 0.5 * sr as f64 / 1000.0).round() as usize;
            // Incoming must enter within 2 ms of the exact midpoint downbeat (t = 0.5)!
            let entry_diff_ms = ((entry as isize - (begun + half_frames) as isize).abs() as f64) * 1000.0 / sr as f64;
            assert!(entry_diff_ms < 2.0, "{vol:?}: entered {entry_diff_ms:.2} ms from downbeat");
            // And incoming's first kick right after entry must land within 4 ms of beat 0!
            let slice = &in_m[entry..(entry + sr as usize * 3).min(in_m.len())];
            let (ki, _) = kick_phase(slice, sr, ab.beat_ms());
            let err = ki.abs().min(ab.beat_ms() - ki.abs());
            assert!(err < 4.5, "{vol:?}: incoming kick landed {err:.2} ms off entry");
        }
    }

    #[test]
    fn small_gap_and_tempo_ramp_stay_phase_locked_with_consistent_pitch() {
        let sr = 44_100;
        let a = track(124.0, sr, 0.2, 48, 55.0);
        // 1.6% gap -> stays pitch-locked (Keep Pitch ON) and phase-locked!
        let b_close = track(126.0, sr, 0.61, 48, 62.0);
        let (aa, ab) = (analyze(&mono(&mut a.iter().copied(), 2), sr), analyze(&mono(&mut b_close.iter().copied(), 2), sr));
        let p = plan(&aa, &ab, TransitionSpec::default());
        assert!(!p.varispeed && p.spec.overlaps());
        let r = render_mix(&a, &b_close, 2, sr, &p, p.mix_out_ms - 2_000.0, 2_000.0);
        let timing = render_mix(&a, &b_close, 2, sr, &untouched(&p), p.mix_out_ms - 2_000.0, 2_000.0);
        let c = check_mix(&r, &timing, &p, 2, sr);
        assert!(c.beats_apart_ms <= 3.5, "small gap beats_apart={:.2}ms ({c:?})", c.beats_apart_ms);
        assert!(c.both_bass_db < -20.0, "{c:?}");
    }

    #[test]
    fn beatmatched_kicks_land_together_with_different_lead_ins() {
        // Judge individual attacks in the two rendered channels, not the most common
        // phase (which can hide flams) or the clocks that the engine reports.
        let sr = 44_100;
        let drums = |lead: f64, beat: f64| {
            let mut pcm = vec![0.0; sr as usize * 14];
            for i in 0..24 {
                let at = ((lead + i as f64 * beat) * sr as f64 / 1000.0).round() as usize;
                for j in 0..sr as usize / 6 {
                    let t = j as f32 / sr as f32;
                    pcm[at + j] = 0.6 * (-t * 25.0).exp() * (2.0 * PI * 90.0 * t).sin();
                }
            }
            pcm
        };
        let beat = 60_000.0 / 124.0;
        let a = drums(200.0, beat);
        // The same tempo with a tiny estimation error, both directions of stretch,
        // and a two-deck ramp. No EQ or effects to obscure the attacks.
        for bpm in [124.0002, 126.0, 122.0, 134.0] {
            let ratio = 124.0 / bpm;
            let b = drums(610.0, beat * ratio);
            let spec = TransitionSpec { bars: 4, eq: EqLane::None, ..TransitionSpec::preset(Preset::Blend, true) };
            let p = Plan {
                mix_out_ms: 200.0 + 4.0 * beat, mix_in_ms: 610.0, len_ms: 16.0 * beat,
                out_anchor_ms: 200.0, in_anchor_ms: 610.0, out_beat_ms: beat, in_beat_ms: beat * ratio,
                tempo_ramp: bpm == 134.0, ..flat_plan(spec, ratio)
            };
            let r = render_mix(&a, &b, 1, sr, &p, p.mix_out_ms - 500.0, 1_000.0);
            let attacks = |samples: &[f32]| {
                let mut hits = Vec::new();
                let start = r.begun_at.unwrap() + sr as usize / 4;
                let end = r.out_ended_at.unwrap().0;
                for (i, &v) in samples.iter().enumerate().take(end).skip(start) {
                    if v.abs() > 0.08 && hits.last().is_none_or(|&last| i - last > sr as usize / 4) {
                        hits.push(i);
                    }
                }
                hits
            };
            let (out, inn) = (attacks(&r.out), attacks(&r.inn));
            assert_eq!((out.len(), inn.len()), (15, 15), "{bpm}: {out:?} {inn:?}");
            let errors: Vec<_> = out.iter().zip(inn).map(|(a, b)| a.abs_diff(b) as f64 * 1000.0 / sr as f64).collect();
            assert!(errors.iter().all(|&ms| ms <= 3.0), "{bpm} BPM kick separation (ms): {errors:?}");
        }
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

    /// Renders each way Auto could mix real songs into each other and prints what it
    /// measures, with the songs in `YTM_DJ_FILES` (a directory) taken in order:
    /// `YTM_DJ_FILES=/dir YTM_DJ_OUT=/tmp/dir cargo test --release --bin ytm-rs -- --ignored auto_moves_of_files --nocapture`
    /// (each as `<dir>/<n>-<move>.wav`; analyses are kept in `<dir>/an` for `moves_of_analyses`).
    #[test]
    #[ignore]
    fn auto_moves_of_files() {
        let var = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("set {k}"));
        let dir = std::path::PathBuf::from(var("YTM_DJ_OUT"));
        std::fs::create_dir_all(dir.join("an")).unwrap();
        let mut files: Vec<_> = std::fs::read_dir(var("YTM_DJ_FILES")).unwrap().filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some()).collect();
        files.sort();
        let rate = 44_100;
        let song = |p: &std::path::Path| {
            let (v, r) = load(p.to_str().unwrap());
            resample_stereo(&v, r, rate)
        };
        let name = |p: &std::path::Path| p.file_stem().unwrap().to_string_lossy().chars().take(24).collect::<String>();
        let analysis = |p: &std::path::Path, pcm: &[f32]| -> TrackAnalysis {
            let kept = dir.join("an").join(format!("{}.json", name(p)));
            if let Some(a) = std::fs::read_to_string(&kept).ok().and_then(|j| serde_json::from_str::<TrackAnalysis>(&j).ok()).filter(|a| a.version == ANALYSIS_VERSION) {
                return a;
            }
            let a = analyze(&mono(&mut pcm.iter().copied(), 2), rate);
            std::fs::write(kept, serde_json::to_string(&a).unwrap()).unwrap();
            a
        };
        let rms_db = |v: &[f32]| 10.0 * (v.iter().map(|x| (x * x) as f64).sum::<f64>() / v.len().max(1) as f64).max(1e-12).log10();
        // The biggest step between samples, against what the song itself does: a click.
        let step = |v: &[f32]| v.chunks(2).zip(v.chunks(2).skip(1)).map(|(a, b)| (b[0] - a[0]).abs()).fold(0.0f32, f32::max);
        let render = std::env::var("YTM_DJ_RENDER").is_ok();
        let mut prev: Option<(String, Vec<f32>, TrackAnalysis)> = None;
        for (n, f) in files.iter().enumerate() {
            let pcm = song(f);
            let an = analysis(f, &pcm);
            println!("{n}: {} {:.2} BPM {} grid {:.2}, intro to {:.0}, outro from {:.0} of {:.0}", name(f), an.bpm, an.key, an.grid_confidence, an.intro_end_ms, an.outro_start_ms, an.duration_ms);
            if let Some((pn, a, aa)) = prev.as_ref().filter(|_| render) {
                let picked = auto_plan(aa, &an).0;
                let mut moves = auto_moves(aa, &an);
                moves.sort_by(|x, y| x.2.total.total_cmp(&y.2.total));
                let best = moves[0].2.total;
                for (p, _, sc) in moves.iter().filter(|m| m.2.total <= best + 0.45) {
                    let from = (p.mix_out_ms - 8_000.0).max(0.0);
                    let r = render_mix(a, &pcm, 2, rate, p, from, 8_000.0);
                    let begun = r.begun_at.unwrap_or(0) * 2;
                    let bar = (p.out_beat_ms * 4.0 * rate as f64 / 1000.0) as usize * 2;
                    let bars: Vec<String> = r.mix[begun.min(r.mix.len())..].chunks(bar.max(2)).take(p.spec.bars as usize).map(|c| format!("{:.0}", rms_db(c))).collect();
                    let before = rms_db(&r.mix[begun.saturating_sub(bar * 4)..begun.max(2)]);
                    let after = rms_db(&r.mix[(begun + bar * p.spec.bars as usize).min(r.mix.len() - 2)..]);
                    let src = &a[(p.mix_out_ms * rate as f64 / 1000.0) as usize * 2..];
                    let mv = format!("{:?}-{:?}-{:?}-{:?}", p.spec.volume, p.spec.eq, p.spec.filter, p.spec.fx).to_lowercase();
                    println!(
                        "   {pn} -> {}{} {mv} {}b x{:.3} cost {:.2}: peak {:.2}, step {:.2} (song {:.2}), dB {before:.0} | {} | {after:.0}",
                        name(f), if p.spec == picked.spec { " [PLAYED]" } else { "" }, p.spec.bars, p.ratio, sc.total,
                        r.mix.iter().fold(0.0f32, |m, s| m.max(s.abs())), step(&r.out[begun.min(r.out.len())..]), step(&src[..(r.out.len() - begun.min(r.out.len())).min(src.len())]), bars.join(" ")
                    );
                    write_wav(&dir.join(format!("{:02}-{mv}.wav", n)), &r.mix, 2, rate).unwrap();
                }
            }
            prev = Some((name(f), pcm, an));
        }
    }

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
        Plan { spec, mix_out_ms: 2_000.0, len_ms: 8_000.0, mix_in_ms: 0.0, out_beat_ms: 500.0, out_anchor_ms: 0.0, in_beat_ms: 500.0 * ratio, in_anchor_ms: 0.0, ratio, tempo_ramp: false, varispeed: false, echo_delay_ms: 375.0 }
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
        assert!((f32::from_bits(d.factor.load(Ordering::Relaxed)) - 1.05).abs() < 0.01);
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

    /// Check the renderer independently of the analyzer. Locate the incoming song's
    /// actual waveform around each planned beat, even if its loudest bass note is
    /// somewhere else. Only for constant-speed matches (A is playing at unity).
    fn beat_placement(src: &[f32], rendered: &[f32], begun: usize, p: &Plan, rate: u32) -> Vec<f64> {
        let frames = |ms: f64| (ms * rate as f64 / 1000.0).round() as usize;
        let radius = frames(30.0);
        let mut errors = Vec::new();
        for i in 1..usize::from(p.spec.bars) * 4 {
            let at = p.out_beat_ms * i as f64;
            let source = frames(p.mix_in_ms + at * p.ratio);
            let expected = begun + frames(at);
            let n = frames(16.0);
            if (source + n) * 2 > src.len() || expected + radius + n > rendered.len() {
                break;
            }
            let reference: Vec<_> = src[2 * source..2 * (source + n)].as_chunks::<2>().0.iter().step_by(8).map(|[l, r]| (l + r) * 0.5).collect();
            let energy: f32 = reference.iter().map(|x| x * x).sum();
            if energy < 1e-6 {
                continue;
            }
            let mut best = (0.0, expected);
            for start in expected - radius..=expected + radius {
                let mut dot = 0.0;
                let mut power = 0.0;
                for (x, y) in reference.iter().zip(rendered[start..].iter().step_by(8)) {
                    dot += y * x;
                    power += y * y;
                }
                let similarity = dot / (power * energy).sqrt().max(1e-9);
                if similarity > best.0 {
                    best = (similarity, start);
                }
            }
            if best.0 > 0.8 {
                errors.push(best.1.abs_diff(expected) as f64 * 1000.0 / rate as f64);
            }
        }
        errors
    }

    /// Phase 0 benchmark: analyses every `*.44100.raw` (interleaved f32 stereo, 44.1 kHz)
    /// file in `YTM_DJ_PCM_DIR` (default `/tmp/dj-advice-scratch/pcm`), prints per-track
    /// analysis accuracy, and renders all ordered pairs under Auto, measuring per-bar kick
    /// offset (median / p95 / max ms), cut entry offset, beatmatched share, and bass clash.
    #[test]
    #[ignore]
    fn benchmark_library_pcm() {
        let dir = std::env::var("YTM_DJ_PCM_DIR").unwrap_or_else(|_| "/tmp/dj-advice-scratch/pcm".to_owned());
        let mut paths: Vec<std::path::PathBuf> = std::fs::read_dir(&dir)
            .expect("PCM dir")
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("raw"))
            .collect();
        paths.sort();
        let rate = 44_100u32;
        let mut tracks: Vec<(String, Vec<f32>, TrackAnalysis)> = Vec::new();
        println!("=== TRACKS ({}) ===", paths.len());
        for p in &paths {
            let name = p.file_stem().unwrap().to_string_lossy().to_string();
            let bytes = std::fs::read(p).unwrap();
            let stereo: Vec<f32> = bytes.as_chunks::<4>().0.iter().map(|&c| f32::from_le_bytes(c)).collect();
            let m = mono(&mut stereo.iter().copied(), 2);
            let an = analyze(&m, rate);
            let (off, clar) = grid_offset(&stereo, rate, &an, 0.0, f64::MAX);
            println!(
                "  {name}: bpm={:.2} key={:<3} anchor={:.1}ms conf={:.2} intro={:.1}s outro={:.1}s dur={:.1}s phrases={} kick_off={:+.1}ms ({:.1}x)",
                an.bpm, an.key, an.anchor_ms, an.grid_confidence,
                an.intro_end_ms / 1000.0, an.outro_start_ms / 1000.0, an.duration_ms / 1000.0,
                an.phrases.len(), off, clar
            );
            tracks.push((name, stereo, an));
        }
        if std::env::var("YTM_DJ_TRACKS_ONLY").is_ok() {
            // Compare the two deck waveforms with the same material at three speeds.
            let (name, stereo, an) = &tracks[0];
            println!("
=== SELF-MIX LOCK CHECK ({name}) ===");
            for &(stretch, label) in &[(1.00, "1.00x"), (1.02, "1.02x"), (1.05, "1.05x")] {

                let b_rate = (rate as f64 * stretch).round() as u32;
                let b_pcm = resample_stereo(stereo, b_rate, rate);
                let b_mono = mono(&mut b_pcm.iter().copied(), 2);
                let b_real_an = analyze(&b_mono, rate);
                let mut p2 = plan(an, &b_real_an, TransitionSpec::preset(Preset::Blend, true));
                p2.mix_out_ms = an.downbeat_at_or_after(40_000.0);
                p2.mix_in_ms = b_real_an.downbeat_at_or_after(40_000.0);
                let from = (p2.mix_out_ms - 2_000.0).max(0.0);
                let r = render_mix(stereo, &b_pcm, 2, rate, &p2, from, 2_000.0);
                let timing = render_mix(stereo, &b_pcm, 2, rate, &untouched(&p2), from, 2_000.0);
                let c = check_mix(&r, &timing, &p2, 2, rate);
                let beg = timing.begun_at.unwrap_or(0);
                let mid = beg + (p2.len_ms * 0.5 * rate as f64 / 1000.0) as usize;
                let n_chk = rate as usize * 2;
                let a_s: Vec<f32> = timing.out.chunks(2).skip(mid).take(n_chk).map(|f| f[0]).collect();
                let b_s: Vec<f32> = timing.inn.chunks(2).skip(mid).take(n_chk).map(|f| f[0]).collect();
                let mut best_lag = 0i32;
                let mut best_cc = f32::MIN;
                for lag in -200i32..=200 {
                    let mut s = 0.0f32;
                    for i in 200..a_s.len().saturating_sub(200) {
                        s += a_s[i] * b_s[(i as i32 + lag) as usize];
                    }
                    if s > best_cc {
                        best_cc = s;
                        best_lag = lag;
                    }
                }
                let lag_ms = best_lag as f64 * 1000.0 / rate as f64;
                println!("  {label}: ratio={:.5} vari={} xcorr_lag={:+.2}ms (beg={:.1}ms vs 2000ms) overall_apart={:.2}ms (out={:+.1}ms in={:+.1}ms) bass={:.1}dB",
                    p2.ratio, p2.varispeed, lag_ms, beg as f64 * 1000.0 / rate as f64, c.beats_apart_ms, c.out_kick_ms, c.in_kick_ms, c.both_bass_db);
            }
            return;
        }

        if std::env::var("YTM_DJ_MIX_NOW").is_ok() {
            // Mix now, asked for a little under half way through each song: where it
            // begins, what with, and that the engine begins it there and hands over.
            println!("\n=== MIX NOW ===");
            let (mut waits, mut matched, mut n) = (Vec::new(), 0usize, 0usize);
            for i in 0..tracks.len() {
                let j = (i + 1) % tracks.len();
                let (na, sa, aa) = &tracks[i];
                let (nb, sb, ab) = &tracks[j];
                let from = aa.duration_ms as f64 * 0.4;
                let p = plan_now(aa, ab, TransitionSpec::default(), from);
                let r = render_mix(sa, sb, 2, rate, &p, p.mix_out_ms - 1_500.0, 2_000.0);
                let begun_ms = r.begun_at.map(|f| p.mix_out_ms - 1_500.0 + f as f64 * 1000.0 / rate as f64);
                let on_phrase = aa.phrases.iter().any(|&ph| (ph as f64 - p.mix_out_ms).abs() < 2.0 || (ph as f64 - aa.bar_ms() * 4.0 - p.mix_out_ms).abs() < 2.0);
                println!(
                    "  {} -> {}: wait {:.1}s, {:?}/{:?}/{:?} {}b x{:.4}{} beatmatch={} in={:.1}s | began {:+.1}ms from plan, out ended {}, phrase turn {}",
                    &na[..6], &nb[..6], (p.mix_out_ms - from) / 1000.0, p.spec.volume, p.spec.eq, p.spec.filter, p.spec.bars, p.ratio,
                    if p.tempo_ramp { " RAMP" } else if p.varispeed { " VARI" } else { "" }, p.spec.beatmatch, p.mix_in_ms / 1000.0,
                    begun_ms.map_or(f64::NAN, |b| b - p.mix_out_ms), r.out_ended_at.is_some(), on_phrase
                );
                assert!(p.mix_out_ms >= from && p.spec.overlaps(), "{p:?}");
                assert!(begun_ms.is_some_and(|b| (b - p.mix_out_ms).abs() < 5.0), "began at {begun_ms:?}");
                waits.push((p.mix_out_ms - from) / 1000.0);
                matched += p.spec.beatmatch as usize;
                n += 1;
            }
            waits.sort_by(f64::total_cmp);
            println!("  {n} pairs: beatmatched {matched}, wait median {:.1}s longest {:.1}s", waits[waits.len() / 2], waits[waits.len() - 1]);
            return;
        }

        let mut total_pairs = 0usize;
        let max_render: usize = std::env::var("YTM_DJ_MAX_RENDER").ok().and_then(|s| s.parse().ok()).unwrap_or(usize::MAX);
        let mut beatmatched_pairs = 0usize;
        let mut overlap_pairs = 0usize;
        let mut bar_offsets: Vec<f64> = Vec::new();
        let mut pair_medians: Vec<f64> = Vec::new();
        let mut pair_worsts: Vec<f64> = Vec::new();
        let mut cut_offsets: Vec<f64> = Vec::new();
        let mut max_both_bass: f32 = -99.0;

        println!("\n=== PAIRS ({} ordered) ===", tracks.len() * (tracks.len().saturating_sub(1)));
        for i in 0..tracks.len() {
            for j in 0..tracks.len() {
                if i == j {
                    continue;
                }
                total_pairs += 1;
                let (na, sa, aa) = &tracks[i];
                let (nb, sb, ab) = &tracks[j];
                let (p, reason, score) = auto_plan(aa, ab);
                if p.spec.overlaps() {
                    overlap_pairs += 1;
                }
                if p.spec.overlaps() && p.spec.beatmatch {
                    beatmatched_pairs += 1;
                }
                if total_pairs > max_render {
                    continue;
                }
                let from = (p.mix_out_ms - 1_500.0).max(0.0);
                let r = render_mix(sa, sb, 2, rate, &p, from, 2_000.0);
                let timing = render_mix(sa, sb, 2, rate, &untouched(&p), from, 2_000.0);
                let c = check_mix(&r, &timing, &p, 2, rate);
                max_both_bass = max_both_bass.max(c.both_bass_db);

                // Per-bar kick alignment across the overlap!
                let begun = timing.begun_at.unwrap_or(0);
                let bar_frames = (p.out_beat_ms * 4.0 * rate as f64 / 1000.0).round() as usize;
                let n_bars = (p.len_ms / (p.out_beat_ms * 4.0)).round() as usize;
                let out_m: Vec<f32> = timing.out.chunks(2).map(|f| (f[0] + f[1]) * 0.5).collect();
                let in_m: Vec<f32> = timing.inn.chunks(2).map(|f| (f[0] + f[1]) * 0.5).collect();
                if p.spec.overlaps() {
                    if p.spec.beatmatch && !p.tempo_ramp {
                        let mut errors = beat_placement(sb, &in_m, begun, &p, rate);
                        errors.sort_by(f64::total_cmp);
                        if let Some(median) = errors.get(errors.len() / 2) {
                            println!("  incoming waveform: {}/{} beats located, median displacement {median:.2}ms, worst {:.2}ms", errors.len(), n_bars * 4 - 1, errors.last().unwrap());
                        }
                    }
                    let mut pb: Vec<f64> = Vec::new();
                    for b in 0..n_bars {
                        let s0 = begun + b * bar_frames;
                        let s1 = (s0 + bar_frames).min(out_m.len()).min(in_m.len());
                        if s1 <= s0 + rate as usize / 2 {
                            continue;
                        }
                        let (ko, co) = kick_phase(&out_m[s0..s1], rate, p.out_beat_ms);
                        let (ki, ci) = kick_phase(&in_m[s0..s1], rate, p.out_beat_ms);
                        if co >= 1.8 && ci >= 1.8 {
                            let d = (ki - ko).rem_euclid(p.out_beat_ms);
                            let err = d.min(p.out_beat_ms - d);
                            pb.push(err);
                            bar_offsets.push(err);
                        }
                    }
                    pb.sort_by(f64::total_cmp);
                    let med = pb.get(pb.len() / 2).copied().unwrap_or(c.beats_apart_ms);
                    let worst = pb.last().copied().unwrap_or(c.beats_apart_ms);
                    pair_medians.push(med);
                    pair_worsts.push(worst);
                    println!(
                        "  {} -> {}: {:?} {:?}/{:?} {}b x{:.4}{}{} | out={:.1}s in={:.1}s | bar_med={:.1}ms worst={:.1}ms overall={:.1}ms bass={:.1}dB cost={:.2}",
                        &na[..6], &nb[..6], reason, p.spec.volume, p.spec.eq, p.spec.bars, p.ratio,
                        if p.tempo_ramp { " RAMP" } else { "" },
                        if p.varispeed { " VARI" } else { "" },
                        p.mix_out_ms / 1000.0, p.mix_in_ms / 1000.0, med, worst, c.beats_apart_ms, c.both_bass_db, score.total
                    );
                } else {
                    // For a cut, check where incoming enters relative to its own beat grid!
                    let r_in_m: Vec<f32> = r.inn.chunks(2).map(|f| (f[0] + f[1]) * 0.5).collect();
                    let entry = r_in_m.iter().position(|&x| x.abs() > 1e-4).unwrap_or(begun);
                    let entry_slice = &r_in_m[entry..(entry + bar_frames * 2).min(r_in_m.len())];
                    let (ki, _) = kick_phase(entry_slice, rate, ab.beat_ms());
                    let err = ki.abs().min(ab.beat_ms() - ki.abs());
                    cut_offsets.push(err);
                    println!(
                        "  {} -> {}: {:?} {:?} {}b | out={:.1}s in={:.1}s | entry_err={:.1}ms cost={:.2}",
                        &na[..6], &nb[..6], reason, p.spec.volume, p.spec.bars, p.mix_out_ms / 1000.0, p.mix_in_ms / 1000.0, err, score.total
                    );
                }
            }
        }
        bar_offsets.sort_by(f64::total_cmp);
        cut_offsets.sort_by(f64::total_cmp);
        let pct = |v: &[f64], p: f64| v.get(((v.len().saturating_sub(1)) as f64 * p).round() as usize).copied().unwrap_or(0.0);
        let under_8ms = bar_offsets.iter().filter(|&&x| x <= 8.0).count();
        println!("\n=== SUMMARY ===");
        println!("  planned pairs={total_pairs} overlap={overlap_pairs} ({:.0}%) beatmatch requested={beatmatched_pairs} ({:.0}%)",
            overlap_pairs as f64 * 100.0 / total_pairs.max(1) as f64,
            beatmatched_pairs as f64 * 100.0 / total_pairs.max(1) as f64);
        println!("  rendered pairs={}", total_pairs.min(max_render));
        if !bar_offsets.is_empty() {
            println!("  overlap per-bar kick err (n={}): med={:.2}ms p95={:.2}ms max={:.2}ms <=8ms={:.1}%",
                bar_offsets.len(), pct(&bar_offsets, 0.5), pct(&bar_offsets, 0.95), pct(&bar_offsets, 1.0),
                under_8ms as f64 * 100.0 / bar_offsets.len() as f64);
        }
        if !cut_offsets.is_empty() {
            println!("  cut entry err (n={}): med={:.2}ms max={:.2}ms",
                cut_offsets.len(), pct(&cut_offsets, 0.5), pct(&cut_offsets, 1.0));
        }
    }
}
