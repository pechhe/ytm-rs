//! One deck's sound through a transition: its gain, a three-band EQ (a bass cut of two
//! low shelves, a mid cut and a high shelf, which leave it exactly as it was at 0 dB),
//! low- and high-pass filters that sweep, a tempo-synced echo and a loop roll.

use std::f32::consts::PI;

use super::transition::{DeckParams, FILTER_Q, OPEN_HP, OPEN_LP};

/// Channels a deck handles.
const MAX_CH: usize = 8;
/// Settings are worked out again every this many frames; the gain glides between.
pub const BLOCK: u32 = 32;
/// Where the bass shelf turns (Hz).
const SHELF_HZ: f32 = 160.0;
/// The deepest bass cut, in dB (split over the two shelves).
const KILL_DB: f32 = -48.0;
/// Where the mids are cut (a wide dip), how deep, and the same for the highs' shelf.
const MID_HZ: f32 = 1_000.0;
const MID_Q: f32 = 0.6;
const MID_KILL_DB: f32 = -24.0;
const HIGH_HZ: f32 = 3_500.0;
const HIGH_KILL_DB: f32 = -30.0;
/// A loop fades in and out over this long (ms) where it comes round, so it doesn't click.
const ROLL_FADE_IN_MS: f32 = 1.0;
const ROLL_FADE_OUT_MS: f32 = 3.0;
/// Maximum tempo-synced echo delay length (1.2 s covers dotted-8th down to ~40 BPM).
const MAX_ECHO_SECS: f32 = 1.2;
/// Smooth slewing of EQ and filter parameters per `BLOCK` (~0.67 ms at 48 kHz)
/// eliminates biquad zipper/click transients while keeping bass swaps crisp.
const EQ_SLEW: f32 = 0.45;
const FILTER_SLEW: f32 = 0.28;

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

    /// A dip (or a bump) of `db` around `hz`.
    fn peak(sr: f32, hz: f32, q: f32, db: f32) -> Self {
        if db.abs() < 0.01 {
            return Self::IDENTITY;
        }
        let a = 10f32.powf(db / 40.0);
        let w = 2.0 * PI * hz.min(sr * 0.45) / sr;
        let (cos, alpha) = (w.cos(), w.sin() / (2.0 * q));
        Self::norm([1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a], [1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a])
    }

    fn high_shelf(sr: f32, hz: f32, db: f32) -> Self {
        if db.abs() < 0.01 {
            return Self::IDENTITY;
        }
        let a = 10f32.powf(db / 40.0);
        let w = 2.0 * PI * hz.min(sr * 0.45) / sr;
        let (cos, sin) = (w.cos(), w.sin());
        let sa = 2.0 * a.sqrt() * (sin / 2.0 * 2f32.sqrt());
        Self::norm(
            [a * ((a + 1.0) + (a - 1.0) * cos + sa), -2.0 * a * ((a - 1.0) + (a + 1.0) * cos), a * ((a + 1.0) + (a - 1.0) * cos - sa)],
            [(a + 1.0) - (a - 1.0) * cos + sa, 2.0 * ((a - 1.0) - (a + 1.0) * cos), (a + 1.0) - (a - 1.0) * cos - sa],
        )
    }

    fn low_pass(sr: f32, hz: f32, q: f32) -> Self {
        let w = 2.0 * PI * hz.min(sr * 0.45) / sr;
        let (cos, alpha) = (w.cos(), w.sin() / (2.0 * q.max(0.3)));
        Self::norm([(1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0], [1.0 + alpha, -2.0 * cos, 1.0 - alpha])
    }

    fn high_pass(sr: f32, hz: f32, q: f32) -> Self {
        let w = 2.0 * PI * hz.min(sr * 0.45) / sr;
        let (cos, alpha) = (w.cos(), w.sin() / (2.0 * q.max(0.3)));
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

/// A band of the EQ that's left out of the path at 0 dB.
#[derive(Clone, Copy)]
struct EqBand {
    c: Coeffs,
    st: [State; MAX_CH],
    level: f32,
}

impl EqBand {
    const FLAT: Self = Self { c: Coeffs::IDENTITY, st: [State { s1: 0.0, s2: 0.0 }; MAX_CH], level: 1.0 };

    #[inline]
    fn run(&mut self, x: f32, ch: usize) -> f32 {
        if self.level < 0.9999 {
            self.st[ch].run(&self.c, x)
        } else {
            // Kept settled at the input, so cutting again starts without a jump.
            self.st[ch] = State::default();
            x
        }
    }
}

/// The outgoing deck's echo line and loop, allocated off the audio thread and lent to
/// the transition that needs them.
#[derive(Default)]
pub struct FxBuffers {
    echo: Vec<[f32; 2]>,
    roll: Vec<[f32; 2]>,
}

impl FxBuffers {
    pub fn new(sample_rate: u32) -> Self {
        let frames = (sample_rate.max(8_000) as f32 * MAX_ECHO_SECS).ceil() as usize + 8;
        Self { echo: vec![[0.0; 2]; frames], roll: vec![[0.0; 2]; frames] }
    }

    pub fn is_empty(&self) -> bool {
        self.echo.is_empty()
    }

    fn clear(&mut self) {
        self.echo.fill([0.0; 2]);
        self.roll.fill([0.0; 2]);
    }
}

/// One deck's transition sound, for interleaved samples.
pub struct DeckDsp {
    sr: f32,
    shelf: [Coeffs; 2],
    shelf_st: [[State; MAX_CH]; 2],
    mid: EqBand,
    high: EqBand,
    lp: Sweep,
    hp: Sweep,
    lp_hz: f32,
    hp_hz: f32,
    gain: f32,
    gain_step: f32,
    /// How far a filter mixes in each frame (over 10 ms).
    wet_step: f32,
    bass: f32,
    /// Pre-allocated stereo buffers for the tempo-synced echo and the roll (zero
    /// audio-thread allocs).
    fx: FxBuffers,
    /// A beat of the outgoing song, in frames heard; 0 with no roll to be had.
    beat_frames: f32,
    /// The loop's length (frames; 0 not rolling), frames since it began, and how many
    /// of them were recorded: its first time round.
    roll_len: f32,
    roll_at: usize,
    roll_kept: usize,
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
        let sr = sample_rate.max(8_000) as f32;
        Self {
            sr,
            shelf: [Coeffs::IDENTITY; 2],
            shelf_st: [[State::default(); MAX_CH]; 2],
            mid: EqBand::FLAT,
            high: EqBand::FLAT,
            lp: Sweep { c: Coeffs::IDENTITY, ..Default::default() },
            hp: Sweep { c: Coeffs::IDENTITY, ..Default::default() },
            lp_hz: OPEN_LP,
            hp_hz: OPEN_HP,
            gain: 1.0,
            gain_step: 0.0,
            wet_step: 1.0 / (sr * 0.01),
            bass: 1.0,
            fx: FxBuffers::default(),
            beat_frames: 0.0,
            roll_len: 0.0,
            roll_at: 0,
            roll_kept: 0,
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
        if ms > 20.0 && self.fx.echo.len() > 66 {
            let frames = (ms * self.sr / 1000.0).round() as usize;
            self.echo_delay_frames = frames.clamp(64, self.fx.echo.len().saturating_sub(2));
        }
    }

    /// How long a beat of this deck's song is heard for, in frames: what a roll loops.
    /// 0 leaves it playing on instead.
    pub fn set_beat_frames(&mut self, frames: f32) {
        self.beat_frames = frames.max(0.0);
    }

    /// Attach pre-allocated effect buffers (lent by `DjDeck` without allocating), cleared.
    pub fn attach_fx(&mut self, mut fx: FxBuffers) {
        fx.clear();
        self.fx = fx;
        self.echo_pos = 0;
        self.echo_tail_env = 0.0;
        self.echo_active = false;
        self.echo_hp_lp = [0.0; 2];
        self.roll_len = 0.0;
    }

    /// Take the buffers back so `DeckDsp` drops with zero deallocations on the audio thread.
    pub fn take_fx(&mut self) -> FxBuffers {
        self.echo_active = false;
        self.roll_len = 0.0;
        std::mem::take(&mut self.fx)
    }

    /// Where the deck goes over the next `BLOCK` frames; `first` jumps straight there.
    pub fn set(&mut self, p: DeckParams, first: bool) {
        if first {
            self.gain = p.gain;
        }
        self.gain_step = (p.gain - self.gain) / BLOCK as f32;
        let slew = |cur: f32, target: f32, alpha: f32| -> f32 {
            if first || (target - cur).abs() < 1e-4 {
                target
            } else {
                cur + (target - cur) * alpha
            }
        };
        let next_bass = slew(self.bass, p.bass, EQ_SLEW);
        if next_bass != self.bass || first {
            self.bass = next_bass;
            let db = (20.0 * self.bass.max(1e-4).log10()).max(KILL_DB) / 2.0;
            let c = Coeffs::low_shelf(self.sr, SHELF_HZ, db);
            self.shelf = [c, c];
        }
        let next_mid = slew(self.mid.level, p.mid, EQ_SLEW);
        if next_mid != self.mid.level || first {
            self.mid.level = next_mid;
            self.mid.c = Coeffs::peak(self.sr, MID_HZ, MID_Q, (20.0 * self.mid.level.max(1e-4).log10()).max(MID_KILL_DB));
        }
        let next_high = slew(self.high.level, p.high, EQ_SLEW);
        if next_high != self.high.level || first {
            self.high.level = next_high;
            self.high.c = Coeffs::high_shelf(self.sr, HIGH_HZ, (20.0 * self.high.level.max(1e-4).log10()).max(HIGH_KILL_DB));
        }
        let q = if p.q > 0.0 { p.q } else { FILTER_Q };
        // Slew cutoffs in log-frequency space so filter sweeps glide smoothly.
        let slew_hz = |cur: f32, target: f32| -> f32 {
            if first || (target - cur).abs() / cur.max(1.0) < 1e-3 {
                target
            } else {
                (cur.max(10.0).ln() + (target.max(10.0).ln() - cur.max(10.0).ln()) * FILTER_SLEW).exp()
            }
        };
        self.lp.on = p.lp_hz < OPEN_LP * 0.99;
        self.lp_hz = if self.lp.on { slew_hz(self.lp_hz, p.lp_hz) } else { OPEN_LP };
        if self.lp.on {
            self.lp.c = Coeffs::low_pass(self.sr, self.lp_hz, q);
        }
        self.hp.on = p.hp_hz > OPEN_HP * 1.01;
        self.hp_hz = if self.hp.on { slew_hz(self.hp_hz, p.hp_hz) } else { OPEN_HP };
        if self.hp.on {
            self.hp.c = Coeffs::high_pass(self.sr, self.hp_hz, q);
        }
        self.echo_send = p.echo_send.clamp(0.0, 1.0);
        if self.echo_send > 0.0 && self.fx.echo.len() > 66 {
            self.echo_active = true;
        }
        // The loop: as long as it's asked for, of what's played from where it began.
        let len = (p.roll * self.beat_frames).min(self.fx.roll.len() as f32);
        if len < 32.0 {
            self.roll_len = 0.0;
        } else {
            if self.roll_len == 0.0 {
                (self.roll_at, self.roll_kept) = (0, 0);
            }
            self.roll_len = len;
        }
        self.hold_incoming = p.hold_incoming;
    }

    /// One sample of channel `ch`; `last` is the frame's last channel (the gain moves on).
    #[inline]
    pub fn process(&mut self, x: f32, ch: usize, last: bool) -> f32 {
        let ch = ch.min(MAX_CH - 1);
        let mut y = if self.roll_len > 0.0 { self.roll(x, ch, last) } else { x };
        if self.bass < 0.9999 {
            y = self.shelf_st[0][ch].run(&self.shelf[0], y);
            y = self.shelf_st[1][ch].run(&self.shelf[1], y);
        } else {
            // Kept settled at the input, so cutting again starts without a jump.
            self.shelf_st[0][ch] = State::default();
            self.shelf_st[1][ch] = State::default();
        }
        y = self.mid.run(y, ch);
        y = self.high.run(y, ch);
        y = self.lp.run(y, ch, self.wet_step);
        y = self.hp.run(y, ch, self.wet_step);

        let dry = y * self.gain;
        let out = if self.echo_active && ch < 2 {
            let len = self.fx.echo.len();
            let read_idx = (self.echo_pos + len - self.echo_delay_frames) % len;
            let delayed = self.fx.echo[read_idx][ch];
            // High-pass the feedback path at 260 Hz so sub-bass kicks don't muddy the tail.
            self.echo_hp_lp[ch] += self.echo_hp_a * (delayed - self.echo_hp_lp[ch]);
            let hp_del = delayed - self.echo_hp_lp[ch];
            let write_val = (y * self.echo_send + hp_del * ECHO_FEEDBACK).clamp(-2.0, 2.0);
            self.fx.echo[self.echo_pos][ch] = write_val;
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
                self.echo_pos = (self.echo_pos + 1) % self.fx.echo.len();
            }
        }
        out
    }

    /// The deck's sound while it rolls: what it plays the first time round the loop,
    /// which is kept, and that again from then on. The song itself plays on underneath,
    /// unheard, so it's where it would have been when the roll lets go.
    #[inline]
    fn roll(&mut self, x: f32, ch: usize, last: bool) -> f32 {
        let at = self.roll_at;
        // Recorded for as long as the first loop is.
        let recording = at == self.roll_kept && (at as f32) < self.roll_len && at < self.fx.roll.len();
        let y = if ch >= 2 {
            x
        } else if recording {
            self.fx.roll[at][ch] = x;
            x
        } else {
            let pos = at as f32 % self.roll_len;
            let i = (pos as usize).min(self.roll_kept.saturating_sub(1));
            let (fade_in, fade_out) = (ROLL_FADE_IN_MS * self.sr / 1000.0, ROLL_FADE_OUT_MS * self.sr / 1000.0);
            let edge = ((pos + 1.0) / fade_in.min(self.roll_len / 4.0)).min((self.roll_len - pos) / fade_out.min(self.roll_len / 4.0)).clamp(0.0, 1.0);
            self.fx.roll[i][ch] * edge
        };
        if last {
            self.roll_kept += recording as usize;
            self.roll_at += 1;
        }
        y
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
            && self.bass >= 0.9999 && self.mid.level >= 0.9999 && self.high.level >= 0.9999
            && !self.lp.on && self.lp.wet == 0.0 && !self.hp.on && self.hp.wet == 0.0
            && !self.echo_active && self.roll_len == 0.0 && !self.hold_incoming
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

    /// What's left of a tone at `hz` with the deck set to `p` (1 untouched).
    fn left(p: DeckParams, hz: f32) -> f32 {
        let mut d = DeckDsp::new(44_100);
        d.set(p, true);
        let y: Vec<f32> = tone(hz, 44_100.0, 44_100).iter().map(|&s| d.process(s, 0, true)).collect();
        rms(&y[22_050..]) / 0.7071
    }

    #[test]
    fn the_mids_and_the_highs_are_each_cut_on_their_own() {
        let mids = DeckParams { mid: 0.0, ..DeckParams::UNITY };
        assert!(left(mids, 1_000.0) < 0.08, "1 kHz left at {}", left(mids, 1_000.0));
        assert!(left(mids, 50.0) > 0.85 && left(mids, 12_000.0) > 0.85, "{} {}", left(mids, 50.0), left(mids, 12_000.0));
        let highs = DeckParams { high: 0.0, ..DeckParams::UNITY };
        assert!(left(highs, 10_000.0) < 0.05, "10 kHz left at {}", left(highs, 10_000.0));
        assert!(left(highs, 60.0) > 0.97 && left(highs, 600.0) > 0.9, "{} {}", left(highs, 60.0), left(highs, 600.0));
        // Hats only, as a layered blend brings a song in: neither its bass nor its mids.
        let hats = DeckParams { bass: 0.0, mid: 0.0, ..DeckParams::UNITY };
        assert!(left(hats, 55.0) < 0.03 && left(hats, 1_000.0) < 0.08 && left(hats, 9_000.0) > 0.8, "{} {} {}", left(hats, 55.0), left(hats, 1_000.0), left(hats, 9_000.0));
    }

    #[test]
    fn a_roll_repeats_what_it_first_played_ever_shorter_and_lets_go_where_the_song_is_by_then() {
        let mut d = DeckDsp::new(44_100);
        d.attach_fx(FxBuffers::new(44_100));
        d.set_beat_frames(8_192.0);
        // Each frame's sample says where in the song it's from.
        let song = |i: usize| i as f32 / 131_072.0;
        let mut out = Vec::new();
        let mut i = 0;
        let mut run = |d: &mut DeckDsp, roll: f32, frames: usize, out: &mut Vec<[f32; 2]>| {
            for k in 0..frames {
                if k % BLOCK as usize == 0 {
                    d.set(DeckParams { roll, ..DeckParams::UNITY }, i == 0);
                }
                out.push([d.process(song(i), 0, false), d.process(song(i), 1, true)]);
                i += 1;
            }
        };
        run(&mut d, 0.0, 512, &mut out);
        run(&mut d, 1.0, 32_768, &mut out);
        run(&mut d, 0.5, 16_384, &mut out);
        run(&mut d, 0.125, 8_192, &mut out);
        run(&mut d, 0.0, 512, &mut out);
        // Before it and the first time round: the song as it is.
        assert!((0..512 + 8_192).all(|k| out[k] == [song(k); 2]));
        // Then that beat again, and again; then its first half; then its first eighth.
        // (Away from where a loop comes round, which fades.)
        for (from, len, loops) in [(512 + 8_192, 8_192, 3), (512 + 32_768, 4_096, 4), (512 + 49_152, 1_024, 8)] {
            for l in 0..loops {
                for k in 64..len - 160 {
                    assert_eq!(out[from + l * len + k], [song(512 + k); 2], "loop of {len} from {from}, time {l}, frame {k}");
                }
            }
            // No louder where it comes round than the song is there.
            assert!(out[from][0].abs() <= song(512 + 1) && out[from + len - 1][0].abs() < song(512 + len) * 0.1);
        }
        // Let go: the song from where it's got to, not from where it was held.
        let end = 512 + 32_768 + 16_384 + 8_192;
        assert!((end + BLOCK as usize..end + 512).all(|k| out[k] == [song(k); 2]));
        assert!(d.is_unity());
        // Without a beat to go by, or buffers, it plays on.
        let mut d = DeckDsp::new(44_100);
        d.set(DeckParams { roll: 1.0, ..DeckParams::UNITY }, true);
        assert!(d.is_unity() && d.process(0.5, 0, true) == 0.5);
    }

    #[test]
    fn a_thrown_beat_rings_on_after_the_deck_is_cut_and_dies_away() {
        let sr = 44_100;
        let mut d = DeckDsp::new(sr);
        d.attach_fx(FxBuffers::new(sr));
        d.set_echo_delay_ms(300.0);
        let x = tone(880.0, sr as f32, sr as usize * 8);
        let mut y = Vec::with_capacity(x.len());
        for (i, &s) in x.iter().enumerate() {
            if i % BLOCK as usize == 0 {
                // Half a second sent, then the deck's fader shut.
                let p = if i < sr as usize / 2 { DeckParams { echo_send: 1.0, ..DeckParams::UNITY } } else { DeckParams { gain: 0.0, ..DeckParams::UNITY } };
                d.set(p, i == 0);
            }
            y.push(d.process(s, 0, true));
        }
        let secs = |from: f32, to: f32| rms(&y[(from * sr as f32) as usize..(to * sr as f32) as usize]);
        assert!(secs(0.6, 0.9) > 0.2, "no tail: {}", secs(0.6, 0.9));
        assert!(secs(1.5, 1.8) < secs(0.6, 0.9) * 0.6 && secs(1.5, 1.8) > 0.01, "{} then {}", secs(0.6, 0.9), secs(1.5, 1.8));
        assert!(secs(7.0, 8.0) < 1e-3, "still ringing: {}", secs(7.0, 8.0));
        assert!(y.iter().all(|v| v.abs() < 2.5));
    }
}
