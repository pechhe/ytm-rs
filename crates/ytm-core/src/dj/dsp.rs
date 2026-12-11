//! One deck's sound through a transition: its gain, a bass cut (two low shelves, which
//! leave it exactly as it was at 0 dB) and low- and high-pass filters that sweep.

use std::f32::consts::PI;

use super::transition::{DeckParams, OPEN_HP, OPEN_LP};

/// Channels a deck handles.
const MAX_CH: usize = 8;
/// Settings are worked out again every this many frames; the gain glides between.
pub const BLOCK: u32 = 32;
/// Where the bass shelf turns (Hz).
const SHELF_HZ: f32 = 160.0;
/// The deepest bass cut, in dB (split over the two shelves).
const KILL_DB: f32 = -48.0;
/// A little resonance on the sweeping filters, as on a DJ mixer.
const FILTER_Q: f32 = 0.9;
/// Maximum tempo-synced echo delay length (1.2 s covers dotted-8th down to ~40 BPM).
const MAX_ECHO_SECS: f32 = 1.2;
/// Feedback level for the EchoOut tail (warm club wash without runaway buildup).
const ECHO_FEEDBACK: f32 = 0.56;

/// A biquad (RBJ's cookbook), transposed direct form II.
#[derive(Clone, Copy, Default)]
struct Coeffs {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl Coeffs {
    const IDENTITY: Self = Self { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0 };

    fn norm(b: [f32; 3], a: [f32; 3]) -> Self {
        Self { b0: b[0] / a[0], b1: b[1] / a[0], b2: b[2] / a[0], a1: a[1] / a[0], a2: a[2] / a[0] }
    }

    fn low_shelf(sr: f32, hz: f32, db: f32) -> Self {
        if db.abs() < 0.01 {
            return Self::IDENTITY;
        }
        let a = 10f32.powf(db / 40.0);
        let w = 2.0 * PI * hz / sr;
        let (cos, sin) = (w.cos(), w.sin());
        // Shelf slope 1.
        let alpha = sin / 2.0 * 2f32.sqrt();
        let sa = 2.0 * a.sqrt() * alpha;
        Self::norm(
            [a * ((a + 1.0) - (a - 1.0) * cos + sa), 2.0 * a * ((a - 1.0) - (a + 1.0) * cos), a * ((a + 1.0) - (a - 1.0) * cos - sa)],
            [(a + 1.0) + (a - 1.0) * cos + sa, -2.0 * ((a - 1.0) + (a + 1.0) * cos), (a + 1.0) + (a - 1.0) * cos - sa],
        )
    }

    fn low_pass(sr: f32, hz: f32) -> Self {
        let w = 2.0 * PI * hz.min(sr * 0.45) / sr;
        let (cos, alpha) = (w.cos(), w.sin() / (2.0 * FILTER_Q));
        Self::norm([(1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0], [1.0 + alpha, -2.0 * cos, 1.0 - alpha])
    }

    fn high_pass(sr: f32, hz: f32) -> Self {
        let w = 2.0 * PI * hz.min(sr * 0.45) / sr;
        let (cos, alpha) = (w.cos(), w.sin() / (2.0 * FILTER_Q));
        Self::norm([(1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0], [1.0 + alpha, -2.0 * cos, 1.0 - alpha])
    }
}

#[derive(Clone, Copy, Default)]
struct State {
    s1: f32,
    s2: f32,
}

impl State {
    #[inline]
    fn run(&mut self, c: &Coeffs, x: f32) -> f32 {
        let y = c.b0 * x + self.s1;
        self.s1 = c.b1 * x - c.a1 * y + self.s2;
        self.s2 = c.b2 * x - c.a2 * y;
        y
    }
}

/// A filter that sweeps in from fully open: mixed in over a few ms as it starts, since
/// even wide open it isn't quite the dry sound.
#[derive(Clone, Copy, Default)]
struct Sweep {
    c: Coeffs,
    st: [State; MAX_CH],
    wet: f32,
    on: bool,
}

impl Sweep {
    #[inline]
    fn run(&mut self, x: f32, ch: usize, step: f32) -> f32 {
        if !self.on && self.wet == 0.0 {
            return x;
        }
        let y = self.st[ch].run(&self.c, x);
        if ch == 0 {
            self.wet = if self.on { (self.wet + step).min(1.0) } else { (self.wet - step).max(0.0) };
        }
        x + (y - x) * self.wet
    }
}

/// One deck's transition sound, for interleaved samples.
pub struct DeckDsp {
    sr: f32,
    shelf: [Coeffs; 2],
    shelf_st: [[State; MAX_CH]; 2],
    lp: Sweep,
    hp: Sweep,
    gain: f32,
    gain_step: f32,
    /// How far a filter mixes in each frame (over 10 ms).
    wet_step: f32,
    bass: f32,
    /// Pre-allocated stereo ring buffer for tempo-synced EchoOut (zero audio-thread allocs).
    echo_buf: Vec<[f32; 2]>,
    echo_pos: usize,
    echo_delay_frames: usize,
    echo_send: f32,
    echo_active: bool,
    echo_tail_env: f32,
    /// 1-pole 260 Hz high-pass state inside the echo feedback loop so repeats stay airy.
    echo_hp_a: f32,
    echo_hp_lp: [f32; 2],
    hold_incoming: bool,
}

impl DeckDsp {
    pub fn new(sample_rate: u32) -> Self {
        Self::with_echo(sample_rate, false)
    }

    /// Create a `DeckDsp`, optionally pre-allocating the stereo echo ring buffer
    /// (called on the engine thread, never on the audio callback thread).
    pub fn with_echo(sample_rate: u32, with_echo: bool) -> Self {
        let sr = sample_rate.max(8_000) as f32;
        let max_frames = if with_echo { (sr * MAX_ECHO_SECS).ceil() as usize + 8 } else { 0 };
        Self {
            sr,
            shelf: [Coeffs::IDENTITY; 2],
            shelf_st: [[State::default(); MAX_CH]; 2],
            lp: Sweep { c: Coeffs::IDENTITY, ..Default::default() },
            hp: Sweep { c: Coeffs::IDENTITY, ..Default::default() },
            gain: 1.0,
            gain_step: 0.0,
            wet_step: 1.0 / (sr * 0.01),
            bass: 1.0,
            echo_buf: if with_echo { vec![[0.0; 2]; max_frames] } else { Vec::new() },
            echo_pos: 0,
            echo_delay_frames: (sr * 0.375).round() as usize,
            echo_send: 0.0,
            echo_active: false,
            echo_tail_env: 0.0,
            echo_hp_a: 1.0 - (-2.0 * PI * 260.0 / sr).exp(),
            echo_hp_lp: [0.0; 2],
            hold_incoming: false,
        }
    }

    /// Set tempo-synced echo delay time in milliseconds (e.g. 3/4 beat dotted eighth).
    pub fn set_echo_delay_ms(&mut self, ms: f32) {
        if ms > 20.0 && self.echo_buf.len() > 66 {
            let frames = (ms * self.sr / 1000.0).round() as usize;
            self.echo_delay_frames = frames.clamp(64, self.echo_buf.len().saturating_sub(2));
        }
    }

    /// Attach a pre-allocated echo buffer (e.g. transferred from `DjDeck` without allocating).
    pub fn attach_echo_buf(&mut self, buf: Vec<[f32; 2]>) {
        self.echo_buf = buf;
        self.echo_pos = 0;
        self.echo_tail_env = 0.0;
        self.echo_active = false;
        self.echo_hp_lp = [0.0; 2];
    }

    /// Take the echo buffer back so `DeckDsp` drops with zero deallocations on the audio thread.
    pub fn take_echo_buf(&mut self) -> Vec<[f32; 2]> {
        self.echo_active = false;
        std::mem::take(&mut self.echo_buf)
    }

    /// Where the deck goes over the next `BLOCK` frames; `first` jumps straight there.
    pub fn set(&mut self, p: DeckParams, first: bool) {
        if first {
            self.gain = p.gain;
        }
        self.gain_step = (p.gain - self.gain) / BLOCK as f32;
        if (p.bass - self.bass).abs() > 1e-4 || first {
            self.bass = p.bass;
            let db = (20.0 * p.bass.max(1e-4).log10()).max(KILL_DB) / 2.0;
            let c = Coeffs::low_shelf(self.sr, SHELF_HZ, db);
            self.shelf = [c, c];
        }
        self.lp.on = p.lp_hz < OPEN_LP * 0.99;
        if self.lp.on {
            self.lp.c = Coeffs::low_pass(self.sr, p.lp_hz);
        }
        self.hp.on = p.hp_hz > OPEN_HP * 1.01;
        if self.hp.on {
            self.hp.c = Coeffs::high_pass(self.sr, p.hp_hz);
        }
        self.echo_send = p.echo_send.clamp(0.0, 1.0);
        if self.echo_send > 0.0 && self.echo_buf.len() > 66 {
            self.echo_active = true;
        }
        self.hold_incoming = p.hold_incoming;
    }

    /// One sample of channel `ch`; `last` is the frame's last channel (the gain moves on).
    #[inline]
    pub fn process(&mut self, x: f32, ch: usize, last: bool) -> f32 {
        let ch = ch.min(MAX_CH - 1);
        let mut y = x;
        if self.bass < 0.9999 {
            y = self.shelf_st[0][ch].run(&self.shelf[0], y);
            y = self.shelf_st[1][ch].run(&self.shelf[1], y);
        } else {
            // Kept settled at the input, so cutting again starts without a jump.
            self.shelf_st[0][ch] = State::default();
            self.shelf_st[1][ch] = State::default();
        }
        y = self.lp.run(y, ch, self.wet_step);
        y = self.hp.run(y, ch, self.wet_step);

        let dry = y * self.gain;
        let out = if self.echo_active && ch < 2 {
            let len = self.echo_buf.len();
            let read_idx = (self.echo_pos + len - self.echo_delay_frames) % len;
            let delayed = self.echo_buf[read_idx][ch];
            // High-pass the feedback path at 260 Hz so sub-bass kicks don't muddy the tail.
            self.echo_hp_lp[ch] += self.echo_hp_a * (delayed - self.echo_hp_lp[ch]);
            let hp_del = delayed - self.echo_hp_lp[ch];
            let write_val = (y * self.echo_send + hp_del * ECHO_FEEDBACK).clamp(-2.0, 2.0);
            self.echo_buf[self.echo_pos][ch] = write_val;
            self.echo_tail_env = self.echo_tail_env * 0.9995 + hp_del.abs() * 0.0005;
            if self.echo_send <= 0.0 && self.echo_tail_env < 1e-4 {
                self.echo_active = false;
            }
            dry + hp_del * 0.65
        } else {
            dry
        };

        if last {
            self.gain = (self.gain + self.gain_step).clamp(0.0, 4.0);
            if self.echo_active {
                self.echo_pos = (self.echo_pos + 1) % self.echo_buf.len();
            }
        }
        out
    }

    /// The gain applied to the current frame, before advancing to the next one.
    pub fn gain(&self) -> f32 {
        self.gain
    }

    /// Whether the incoming deck should hold at sample 0 until the cut/echo entry downbeat.
    pub fn hold_incoming(&self) -> bool {
        self.hold_incoming
    }

    /// Whether the deck can switch to passing samples through untouched.
    pub fn is_unity(&self) -> bool {
        (self.gain - 1.0).abs() <= f32::EPSILON * BLOCK as f32 && self.gain_step.abs() <= f32::EPSILON
            && self.bass >= 0.9999 && !self.lp.on && self.lp.wet == 0.0 && !self.hp.on && self.hp.wet == 0.0
            && !self.echo_active && !self.hold_incoming
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f32, sr: f32, n: usize) -> Vec<f32> {
        (0..n).map(|i| (2.0 * PI * hz * i as f32 / sr).sin()).collect()
    }

    fn rms(v: &[f32]) -> f32 {
        (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt()
    }

    #[test]
    fn at_unity_samples_pass_unchanged_and_a_bass_kill_removes_the_lows_only() {
        let sr = 44_100.0;
        let mut d = DeckDsp::new(44_100);
        d.set(DeckParams::UNITY, true);
        let x = tone(60.0, sr, 4410);
        let y: Vec<f32> = x.iter().map(|&s| d.process(s, 0, true)).collect();
        assert_eq!(x, y);
        assert!(d.is_unity());

        let mut d = DeckDsp::new(44_100);
        d.set(DeckParams { bass: 0.0, ..DeckParams::UNITY }, true);
        let low: Vec<f32> = tone(55.0, sr, 44_100).iter().map(|&s| d.process(s, 0, true)).collect();
        let mut d = DeckDsp::new(44_100);
        d.set(DeckParams { bass: 0.0, ..DeckParams::UNITY }, true);
        let mid: Vec<f32> = tone(2_000.0, sr, 44_100).iter().map(|&s| d.process(s, 0, true)).collect();
        let (low, mid) = (rms(&low[22_050..]) / 0.7071, rms(&mid[22_050..]) / 0.7071);
        assert!(low < 0.03, "55 Hz left at {low}");
        assert!(mid > 0.95, "2 kHz cut to {mid}");
    }
}
