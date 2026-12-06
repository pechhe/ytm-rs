//! What a song is made of, for mixing: its beat grid and downbeats, key, how loud its
//! bass, mids and highs are over time (which also colour its waveform), where its
//! 8-bar phrases start, where its intro ends and its outro begins, and where someone
//! is probably singing.
//!
//! Everything is worked out once per song from its decoded audio and kept (see
//! `LibraryDb::save_track_analysis`).

use std::f32::consts::PI;

use realfft::RealFftPlanner;
use serde::{Deserialize, Serialize};

/// Bumped when the analysis changes enough that kept ones should be worked out again.
pub const ANALYSIS_VERSION: u32 = 2;

/// Band envelopes are kept at this many values a second (one every 20 ms).
pub const ENV_HZ: f32 = 50.0;
/// The vocal estimate is coarser: ten a second.
pub const VOCAL_HZ: f32 = 10.0;

/// How energetic a song is (`energy_level`) goes from its rises in level, a second, as a
/// share of its level: from about this in a still song (held pads, a slow piano) to this
/// in a driving one (a kick, hats and stabs on every beat). Measured on real songs.
const STILL_RISE: f32 = 2.5;
const DRIVING_RISE: f32 = 8.5;
/// And from its loudness (RMS, dB of full scale): a quiet song's to a loud master's.
const QUIET_DB: f32 = -28.0;
const LOUD_DB: f32 = -6.0;

/// Bass is up to here (Hz); mids up to `MID_TOP`; highs above.
const BASS_TOP: f32 = 150.0;
const MID_TOP: f32 = 2_500.0;

/// One song's analysis.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TrackAnalysis {
    pub version: u32,
    pub duration_ms: f32,
    pub bpm: f32,
    /// A downbeat (ms): the grid's bars start here and every `bar_ms` either side.
    pub anchor_ms: f32,
    /// Camelot code, such as "8A".
    pub key: String,
    /// Each band's level at `ENV_HZ`, as a share of `band_ref` (0..255).
    #[serde(with = "hex_bytes")]
    pub bass: Vec<u8>,
    #[serde(with = "hex_bytes")]
    pub mid: Vec<u8>,
    #[serde(with = "hex_bytes")]
    pub high: Vec<u8>,
    /// The amplitude each band's 255 stands for (its 98th percentile), so the bands
    /// can be compared with each other.
    pub band_ref: [f32; 3],
    /// How likely someone is singing, at `VOCAL_HZ` (0..255, relative to the song).
    #[serde(with = "hex_bytes")]
    pub vocal: Vec<u8>,
    /// Where each 8-bar phrase starts (ms, on downbeats), and how much changes there (0..1).
    pub phrases: Vec<f32>,
    pub phrase_change: Vec<f32>,
    pub music_start_ms: f32,
    pub music_end_ms: f32,
    /// Where the song's full body starts, and where it ends and the outro begins.
    pub intro_end_ms: f32,
    pub outro_start_ms: f32,
    /// How far the beat grid can be trusted to line kicks up, 0..1 (see `grid_confidence`).
    #[serde(default)]
    pub grid_confidence: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Band {
    Bass,
    Mid,
    High,
}

impl TrackAnalysis {
    pub fn beat_ms(&self) -> f64 {
        60_000.0 / self.bpm.max(1.0) as f64
    }

    pub fn bar_ms(&self) -> f64 {
        self.beat_ms() * 4.0
    }

    /// The first downbeat at or after `ms`.
    pub fn downbeat_at_or_after(&self, ms: f64) -> f64 {
        let bar = self.bar_ms();
        let n = ((ms - self.anchor_ms as f64) / bar - 1e-6).ceil();
        self.anchor_ms as f64 + n * bar
    }

    /// The last downbeat at or before `ms`.
    pub fn downbeat_at_or_before(&self, ms: f64) -> f64 {
        let bar = self.bar_ms();
        let n = ((ms - self.anchor_ms as f64) / bar + 1e-6).floor();
        self.anchor_ms as f64 + n * bar
    }

    /// Where on the beat `ms` falls: 0 on a beat, to just under 1 before the next.
    pub fn beat_phase(&self, ms: f64) -> f64 {
        ((ms - self.anchor_ms as f64) / self.beat_ms()).rem_euclid(1.0)
    }

    fn env(&self, band: Band) -> &[u8] {
        match band {
            Band::Bass => &self.bass,
            Band::Mid => &self.mid,
            Band::High => &self.high,
        }
    }

    /// A band's level at `ms`, 0..1 of its reference.
    pub fn level(&self, band: Band, ms: f64) -> f32 {
        let i = (ms * ENV_HZ as f64 / 1000.0).floor();
        let env = self.env(band);
        if i < 0.0 || i as usize >= env.len() {
            return 0.0;
        }
        env[i as usize] as f32 / 255.0
    }

    /// A band's mean level from `from` to `to` (ms), 0..1 of its reference.
    pub fn mean_level(&self, band: Band, from: f64, to: f64) -> f32 {
        let env = self.env(band);
        let (a, b) = env_range(env.len(), from, to, ENV_HZ);
        if b <= a {
            return 0.0;
        }
        env[a..b].iter().map(|&v| v as f32).sum::<f32>() / (b - a) as f32 / 255.0
    }

    /// Band `k`'s amplitude (bass, mid, high) at envelope frame `i`, comparable between bands.
    fn amp(&self, k: usize, i: usize) -> f32 {
        let env = [&self.bass, &self.mid, &self.high][k];
        env.get(i).copied().unwrap_or(0) as f32 / 255.0 * self.band_ref[k]
    }

    /// The share of the energy from `from` to `to` that's bass (0..1); none where there's
    /// no sound.
    fn bass_fraction(&self, from: f64, to: f64) -> Option<f32> {
        let (a, b) = env_range(self.bass.len(), from, to, ENV_HZ);
        let mut e = [0.0f32; 3];
        for i in a..b {
            for (k, e) in e.iter_mut().enumerate() {
                *e += self.amp(k, i).powi(2);
            }
        }
        let total = e.iter().sum::<f32>();
        // Also none for a kept analysis whose references aren't numbers.
        (total > 1e-12 && total.is_finite()).then(|| (e[0] / total).clamp(0.0, 1.0))
    }

    /// The share of the energy from `from` to `to` that's bass (0..1).
    pub fn bass_share(&self, from: f64, to: f64) -> f32 {
        self.bass_fraction(from, to).unwrap_or(0.0)
    }

    /// How bass-heavy the song is, 0..1: the share of its body's energy that's bass. Most
    /// club tracks, hip-hop and dubstep come to 0.65 or more; acoustic songs, solo piano
    /// and strings under 0.35. None when the body is silent (or there's no analysis to go on).
    pub fn bass_level(&self) -> Option<f32> {
        let (from, to) = self.body();
        self.bass_fraction(from, to)
    }

    /// How energetic the song is, 0..1, through its body: mostly how driving it is (how
    /// sharply and often its levels rise, as drums and stabs do and held pads don't), and
    /// partly how loud. Ambient, solo piano and ballads come out low (under 0.35), driving
    /// club tracks high (0.65 or more). None when the body is silent.
    pub fn energy_level(&self) -> Option<f32> {
        let (from, to) = self.body();
        let (a, b) = env_range(self.bass.len(), from, to, ENV_HZ);
        let (mut power, mut level, mut rise) = (0.0f32, 0.0f32, 0.0f32);
        for i in a..b {
            for k in 0..3 {
                let x = self.amp(k, i);
                power += x * x;
                level += x;
                if i > a {
                    rise += (x - self.amp(k, i - 1)).max(0.0);
                }
            }
        }
        if !(level > 1e-9 && level.is_finite()) {
            return None;
        }
        // A band's power is half its share of the signal's mean square (see `BandFrames`).
        let rms_db = 10.0 * (2.0 * power / (b - a) as f32).log10();
        let loud = ((rms_db - QUIET_DB) / (LOUD_DB - QUIET_DB)).clamp(0.0, 1.0);
        let drive = ((rise / level * ENV_HZ - STILL_RISE) / (DRIVING_RISE - STILL_RISE)).clamp(0.0, 1.0);
        let energy = 0.65 * drive + 0.35 * loud;
        energy.is_finite().then_some(energy)
    }

    /// Where the song's full body is (ms): from its intro's end to its outro, at least 8
    /// bars; all of its music if that finds nothing.
    fn body(&self) -> (f64, f64) {
        let from = self.intro_end_ms as f64;
        let to = (self.outro_start_ms as f64).max(from + self.bar_ms() * 8.0);
        let (a, b) = env_range(self.bass.len(), from, to, ENV_HZ);
        if b > a { (from, to) } else { (self.music_start_ms as f64, self.music_end_ms as f64) }
    }

    /// How likely someone sings from `from` to `to` (ms), 0..1.
    pub fn vocal_mean(&self, from: f64, to: f64) -> f32 {
        let (a, b) = env_range(self.vocal.len(), from, to, VOCAL_HZ);
        if b <= a {
            return 0.0;
        }
        self.vocal[a..b].iter().map(|&v| v as f32).sum::<f32>() / (b - a) as f32 / 255.0
    }

    /// The song's typical bass level through its body (0..1 of its reference).
    pub fn body_bass(&self) -> f32 {
        let from = self.intro_end_ms as f64;
        let to = (self.outro_start_ms as f64).max(from + self.bar_ms() * 8.0);
        self.mean_level(Band::Bass, from, to).max(0.05)
    }

    /// The first downbeat of its music: where it's mixed in from.
    pub fn first_downbeat(&self) -> f64 {
        let start = self.music_start_ms as f64;
        // A downbeat a little before the first sound counts (its attack is smeared).
        self.downbeat_at_or_after(start - 30.0).max(0.0)
    }

    /// The short summary kept on the song's row (BPM, key, cues) for smart playlists.
    pub fn summary(&self) -> crate::library_db::DjAnalysis {
        crate::library_db::DjAnalysis {
            bpm: (self.bpm * 10.0).round() / 10.0,
            musical_key: self.key.clone(),
            beat_offset_ms: self.anchor_ms,
            intro_cue_ms: self.first_downbeat() as f32,
            outro_cue_ms: self.outro_start_ms,
        }
    }
}

fn env_range(len: usize, from: f64, to: f64, hz: f32) -> (usize, usize) {
    let a = (from.max(0.0) * hz as f64 / 1000.0).floor() as usize;
    let b = ((to.max(0.0) * hz as f64 / 1000.0).ceil() as usize).min(len);
    (a.min(len), b)
}

/// Works out the analysis of a whole song, from its samples mixed down to mono.
pub fn analyze(mono: &[f32], sample_rate: u32) -> TrackAnalysis {
    let mut a = Analyzer::new(sample_rate, mono.len());
    for piece in mono.chunks(1 << 16) {
        a.push(piece);
    }
    a.finish()
}

/// Works a song's analysis out from its samples (mixed down to mono) as they come,
/// holding what it measures rather than the song: a few MB for 20 minutes, where its
/// samples would take hundreds. The same, sample for sample, as `analyze` on them all.
pub struct Analyzer {
    sr: u32,
    /// Samples taken so far.
    n: usize,
    /// The samples from `held_from` on, which frames still to come need.
    held: Vec<f32>,
    held_from: usize,
    bands: BandFrames,
    onsets: OnsetLevels,
    /// The lows the kick drum's found in (a two-pole low-pass at 100 Hz), and their onsets.
    kick_lp: (f32, f32, f32),
    kicks: OnsetLevels,
    key: KeyFrames,
}

impl Analyzer {
    /// For about `len` samples at `sample_rate` (where the key's measured depends on it;
    /// `analyze`'s is exact).
    pub fn new(sample_rate: u32, len: usize) -> Self {
        Self {
            sr: sample_rate,
            n: 0,
            held: Vec::new(),
            held_from: 0,
            bands: BandFrames::new(sample_rate.max(8_000) as f32),
            onsets: OnsetLevels::new(sample_rate),
            kick_lp: (1.0 - (-2.0 * PI * 100.0 / sample_rate.max(8_000) as f32).exp(), 0.0, 0.0),
            kicks: OnsetLevels::new(sample_rate),
            key: KeyFrames::new(sample_rate, len),
        }
    }

    /// How many samples it's taken.
    pub fn len(&self) -> usize {
        self.n
    }

    pub fn is_empty(&self) -> bool {
        self.n == 0
    }

    /// The next samples.
    pub fn push(&mut self, mono: &[f32]) {
        self.onsets.push(mono);
        let (k, l1, l2) = &mut self.kick_lp;
        for &x in mono {
            *l1 += *k * (x - *l1);
            *l2 += *k * (*l1 - *l2);
            self.kicks.sample(*l2);
        }
        self.held.extend_from_slice(mono);
        self.n += mono.len();
        self.bands.run(&self.held, self.held_from, self.n, None);
        self.key.run(&self.held, self.held_from, self.n);
        // Let go of what no frame needs any more, now and then (not every push).
        // At high rates both frame cursors can point beyond the samples received.
        let keep = self.bands.needs_from().min(self.key.needs_from()).min(self.n).max(self.held_from);
        if keep - self.held_from > 1 << 16 {
            self.held.drain(..keep - self.held_from);
            self.held_from = keep;
        }
    }

    pub fn finish(mut self) -> TrackAnalysis {
        let sample_rate = self.sr;
        let sr = sample_rate.max(8_000) as f32;
        let duration_ms = self.n as f32 / sr * 1000.0;
        self.bands.run(&self.held, self.held_from, self.n, Some(self.n));
        let bands = self.bands.out;
        let (onsets, onset_hz) = self.onsets.finish();
        let (bpm, beat0) = beat_grid(&onsets, onset_hz);
        let (kicks, kick_hz) = self.kicks.finish();
        let snapped = on_the_kicks(&kicks, kick_hz, bpm as f64, beat0);
        let beat0 = snapped.unwrap_or(beat0);
        let beat_ms = 60_000.0 / bpm as f64;
        let anchor = downbeat_anchor(&bands, beat0, beat_ms, duration_ms as f64);
        let key = self.key.finish(self.n);

        let total: Vec<f32> = (0..bands.bass.len()).map(|i| bands.bass[i] + bands.mid[i] + bands.high[i]).collect();
        let peak = total.iter().copied().fold(0.0f32, f32::max).max(1e-12);
        let loud = |e: f32| e > peak * 1e-4;
        let frame_ms = 1000.0 / ENV_HZ;
        let music_start_ms = total.iter().position(|&e| loud(e)).map_or(0.0, |i| i as f32 * frame_ms);
        let music_end_ms = total.iter().rposition(|&e| loud(e)).map_or(duration_ms, |i| (i + 1) as f32 * frame_ms);

        let sections = sections(&bands, anchor, beat_ms * 4.0, music_start_ms as f64, music_end_ms as f64);
        let grid_confidence = grid_confidence(&kicks, kick_hz, beat_ms, anchor, (music_start_ms as f64, music_end_ms as f64), snapped.is_some());

        let to_u8 = |env: &[f32]| -> (Vec<u8>, f32) {
            let amps: Vec<f32> = env.iter().map(|e| e.sqrt()).collect();
            let r = percentile(&amps, 0.98).max(1e-6);
            (amps.iter().map(|a| (a / r * 255.0).round().clamp(0.0, 255.0) as u8).collect(), r)
        };
        let (bass, rb) = to_u8(&bands.bass);
        let (mid, rm) = to_u8(&bands.mid);
        let (high, rh) = to_u8(&bands.high);
        let vocal = vocal_estimate(&bands, music_start_ms, music_end_ms);

        TrackAnalysis {
            version: ANALYSIS_VERSION,
            duration_ms,
            bpm,
            anchor_ms: anchor as f32,
            key,
            bass,
            mid,
            high,
            band_ref: [rb, rm, rh],
            vocal,
            phrases: sections.phrases,
            phrase_change: sections.change,
            music_start_ms,
            music_end_ms,
            intro_end_ms: sections.intro_end,
            outro_start_ms: sections.outro_start,
            grid_confidence,
        }
    }
}

/// Each band's energy per `ENV_HZ` frame, and the spectral flux that the vocal estimate uses.
struct Bands {
    bass: Vec<f32>,
    mid: Vec<f32>,
    high: Vec<f32>,
    /// Rising energy in the singing range (300 Hz to 3 kHz) and in the hiss of drums
    /// (5 to 12 kHz), per frame.
    voice_flux: Vec<f32>,
    hiss_flux: Vec<f32>,
}

impl Bands {
    /// 50 dB under the loudest frame.
    fn floor(&self) -> f32 {
        let top = (0..self.bass.len()).map(|i| self.bass[i] + self.mid[i] + self.high[i]).fold(0.0f32, f32::max);
        (top * 1e-5).max(1e-12)
    }
}

const FFT_N: usize = 2048;

/// The band envelopes (`Bands`), a frame at a time as the samples for it come.
struct BandFrames {
    hop: usize,
    fft: std::sync::Arc<dyn realfft::RealToComplex<f32>>,
    window: Vec<f32>,
    input: Vec<f32>,
    spectrum: Vec<realfft::num_complex::Complex<f32>>,
    scratch: Vec<realfft::num_complex::Complex<f32>>,
    /// The bands' and fluxes' FFT bins.
    bins: [usize; 8],
    /// Last frame's log magnitudes, for the fluxes.
    prev: Vec<f32>,
    /// Energies are per sample of the frame, so they don't depend on the FFT size.
    norm: f32,
    out: Bands,
}

impl BandFrames {
    fn new(sr: f32) -> Self {
        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(FFT_N);
        let bin_hz = sr / FFT_N as f32;
        let bin = |hz: f32| ((hz / bin_hz).round() as usize).clamp(1, FFT_N / 2);
        Self {
            hop: (sr / ENV_HZ).round() as usize,
            window: (0..FFT_N).map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / FFT_N as f32).cos()).collect(),
            input: fft.make_input_vec(),
            spectrum: fft.make_output_vec(),
            scratch: fft.make_scratch_vec(),
            fft,
            bins: [bin(30.0), bin(BASS_TOP), bin(MID_TOP), bin(16_000.0), bin(300.0), bin(3_000.0), bin(5_000.0), bin(12_000.0)],
            prev: vec![0.0; FFT_N / 2 + 1],
            norm: 1.0 / (FFT_N as f32 * FFT_N as f32 * 0.375),
            out: Bands { bass: Vec::new(), mid: Vec::new(), high: Vec::new(), voice_flux: Vec::new(), hiss_flux: Vec::new() },
        }
    }

    /// Where frame `f`'s window starts (a sample; before the song's start for the first).
    fn start(&self, f: usize) -> isize {
        (f * self.hop + self.hop / 2) as isize - FFT_N as isize / 2
    }

    /// The first sample a frame still to come needs.
    fn needs_from(&self) -> usize {
        self.start(self.out.bass.len()).max(0) as usize
    }

    /// Works out the frames whose samples are all here: `held` from sample `from` up to
    /// `n`. At the song's `end`, the rest of its frames (one per whole hop), silent past it.
    fn run(&mut self, held: &[f32], from: usize, n: usize, end: Option<usize>) {
        loop {
            let f = self.out.bass.len();
            let start = self.start(f);
            let whole = (f + 1) * self.hop <= n;
            if !whole || (end.is_none() && start + FFT_N as isize > n as isize) {
                return;
            }
            for (i, x) in self.input.iter_mut().enumerate() {
                let at = start + i as isize;
                *x = if at >= 0 && (at as usize) < n { held[at as usize - from] * self.window[i] } else { 0.0 };
            }
            self.frame();
        }
    }

    fn frame(&mut self) {
        let [b0, b1, b2, b3, v0, v1, h0, h1] = self.bins;
        if self.fft.process_with_scratch(&mut self.input, &mut self.spectrum, &mut self.scratch).is_err() {
            for v in [&mut self.out.bass, &mut self.out.mid, &mut self.out.high, &mut self.out.voice_flux, &mut self.out.hiss_flux] {
                v.push(0.0);
            }
            return;
        }
        let spectrum = &self.spectrum;
        let power = |a: usize, b: usize| spectrum[a..b].iter().map(|c| c.norm_sqr()).sum::<f32>() * self.norm;
        self.out.bass.push(power(b0, b1));
        self.out.mid.push(power(b1, b2));
        self.out.high.push(power(b2, b3));
        let prev = &mut self.prev;
        let mut flux = |a: usize, b: usize| {
            let mut s = 0.0;
            for k in a..b {
                let l = (1.0 + spectrum[k].norm()).ln();
                s += (l - prev[k]).max(0.0);
                prev[k] = l;
            }
            s / (b - a).max(1) as f32
        };
        let (voice, hiss) = (flux(v0, v1), flux(h0, h1));
        self.out.voice_flux.push(voice);
        self.out.hiss_flux.push(hiss);
    }
}

/// Onsets are found at this many frames a second (every 5 ms), for a precise grid.
const ONSET_HZ: f32 = 200.0;

/// How sharply the song gets louder at each moment, weighted to the kick drum: the
/// rise in level (log) of its lows and of all of it, each 5 ms. With the exact rate
/// (frames a second) they come at.
pub fn onsets(mono: &[f32], sample_rate: u32) -> (Vec<f32>, f32) {
    let mut o = OnsetLevels::new(sample_rate);
    o.push(mono);
    o.finish()
}

/// The levels `onsets` works from, a hop at a time as the samples come.
struct OnsetLevels {
    sr: f32,
    hop: usize,
    /// The lows' two-pole low-pass (150 Hz).
    a: f32,
    lp: (f32, f32),
    /// The hop so far: its samples, and the lows' and all of it's energy.
    at: usize,
    energy: (f32, f32),
    low: Vec<f32>,
    full: Vec<f32>,
}

impl OnsetLevels {
    fn new(sample_rate: u32) -> Self {
        let sr = sample_rate.max(8_000) as f32;
        Self { sr, hop: (sr / ONSET_HZ).round() as usize, a: 1.0 - (-2.0 * PI * 150.0 / sr).exp(), lp: (0.0, 0.0), at: 0, energy: (0.0, 0.0), low: Vec::new(), full: Vec::new() }
    }

    fn push(&mut self, mono: &[f32]) {
        for &s in mono {
            self.sample(s);
        }
    }

    #[inline]
    fn sample(&mut self, s: f32) {
        let (lp1, lp2) = &mut self.lp;
        *lp1 += self.a * (s - *lp1);
        *lp2 += self.a * (*lp1 - *lp2);
        self.energy.0 += *lp2 * *lp2;
        self.energy.1 += s * s;
        self.at += 1;
        if self.at == self.hop {
            let (el, ef) = std::mem::take(&mut self.energy);
            self.low.push((1.0 + 1e4 * el / self.hop as f32).ln());
            self.full.push((1.0 + 1e4 * ef / self.hop as f32).ln());
            self.at = 0;
        }
    }

    /// The onsets, and the rate they come at. (A last part hop's left out.)
    fn finish(self) -> (Vec<f32>, f32) {
        let n = self.full.len();
        let (low, full) = (self.low, self.full);
        let mut o = vec![0.0f32; n];
        for i in 1..n {
            o[i] = 0.3 * (low[i] - low[i - 1]).max(0.0) + (full[i] - full[i - 1]).max(0.0);
        }
        // Rises only stand out against what's around them.
        let w = (ONSET_HZ * 0.5) as usize;
        let mut sum = 0.0f32;
        let mut mean = vec![0.0f32; n];
        for i in 0..n {
            sum += o[i];
            if i >= w {
                sum -= o[i - w];
            }
            mean[i] = sum / w.min(i + 1) as f32;
        }
        (o.iter().zip(&mean).map(|(x, m)| (x - m).max(0.0)).collect(), self.sr / self.hop as f32)
    }
}

/// The tempo (BPM) and where a beat falls (ms), from onsets at `hz` a second: the
/// tempo roughly from how the onsets repeat, then exactly from how well beats at a
/// period line up with all of them (the length of their mean phasor).
fn beat_grid(onsets: &[f32], hz: f32) -> (f32, f64) {
    let n = onsets.len();
    if n < (hz * 6.0) as usize {
        return (120.0, 0.0);
    }
    let lag_of = |bpm: f32| 60.0 * hz / bpm;
    let (min_lag, max_lag) = (lag_of(180.0).floor() as usize, lag_of(75.0).ceil() as usize);
    let acf = |lag: usize| -> f32 {
        if lag >= n {
            return 0.0;
        }
        let mut s = 0.0f32;
        for i in 0..n - lag {
            s += onsets[i] * onsets[i + lag];
        }
        s / (n - lag) as f32
    };
    let raw: Vec<f32> = (0..=2 * max_lag + 2).map(|l| if l >= min_lag / 2 { acf(l) } else { 0.0 }).collect();
    let mut best = (min_lag, f32::MIN);
    for lag in min_lag..=max_lag {
        let bpm = 60.0 * hz / lag as f32;
        // Favours the usual dance tempos, so half and double time are told apart.
        let prior = (-0.5 * ((bpm / 122.0).log2() / 0.45).powi(2)).exp();
        let s = (raw[lag] + 0.5 * raw[2 * lag] + 0.25 * raw[lag / 2]) * (0.5 + 0.5 * prior);
        if s > best.1 {
            best = (lag, s);
        }
    }
    let rough = 60.0 * hz as f64 / best.0 as f64;
    let dt = 1.0 / hz as f64;
    // The onset at frame i is the rise into it: it happened about half a frame in.
    let t0 = 0.5 * dt;
    let resultant = |bpm: f64| -> (f64, f64) {
        let period = 60.0 / bpm;
        let w = 2.0 * std::f64::consts::PI * dt / period;
        let (wr, wi) = (w.cos(), w.sin());
        let ph0 = 2.0 * std::f64::consts::PI * t0 / period;
        let (mut zr, mut zi) = (ph0.cos(), ph0.sin());
        let (mut sr, mut si) = (0.0f64, 0.0f64);
        for (i, &o) in onsets.iter().enumerate() {
            if o > 0.0 {
                sr += o as f64 * zr;
                si += o as f64 * zi;
            }
            let r = zr * wr - zi * wi;
            zi = zr * wi + zi * wr;
            zr = r;
            // Keeps the rotation from drifting in length over a long song.
            if i % 4096 == 4095 {
                let m = (zr * zr + zi * zi).sqrt();
                zr /= m;
                zi /= m;
            }
        }
        (sr.hypot(si), si.atan2(sr))
    };
    // Off-beats (a bass line, hats) sit half a turn round from the beats, so a tempo a
    // little off can line a section of one up with a section of the other: twice and
    // four times as fast, they're all in line.
    let fit = |bpm: f64| resultant(bpm).0 + resultant(bpm * 2.0).0 + 0.5 * resultant(bpm * 4.0).0;
    let search = |from: f64, to: f64, step: f64| -> f64 {
        let mut best = (from, f64::MIN);
        let mut bpm = from;
        while bpm <= to {
            let r = fit(bpm);
            if r > best.1 {
                best = (bpm, r);
            }
            bpm += step;
        }
        best.0
    };
    let coarse = search(rough * 0.97, rough * 1.03, 0.02);
    let fine = search(coarse - 0.03, coarse + 0.03, 0.001);
    // Where the beat falls: the sharpest pile-up of onsets with the song folded over one
    // beat (1 ms apart, lightly smoothed). Their mean would be pulled late by what rings
    // on after each hit.
    let period_ms = 60_000.0 / fine;
    let bins = period_ms.round() as usize;
    let mut fold = vec![0.0f64; bins];
    for (i, &o) in onsets.iter().enumerate() {
        if o > 0.0 {
            let t = (i as f64 * dt + t0) * 1000.0;
            fold[((t.rem_euclid(period_ms)) / period_ms * bins as f64) as usize % bins] += o as f64;
        }
    }
    let smooth: Vec<f64> = (0..bins)
        .map(|i| (-6i64..=6).map(|k| fold[(i as i64 + k).rem_euclid(bins as i64) as usize] * (7 - k.abs()) as f64).sum())
        .collect();
    let peak = (0..bins).max_by(|&a, &b| smooth[a].total_cmp(&smooth[b])).unwrap_or(0);
    let (l, c, r) = (smooth[(peak + bins - 1) % bins], smooth[peak], smooth[(peak + 1) % bins]);
    let d = l - 2.0 * c + r;
    let refined = peak as f64 + if d.abs() > 1e-12 { 0.5 * (l - r) / d } else { 0.0 };
    let beat0 = ((refined + 0.5) / bins as f64 * period_ms).rem_euclid(period_ms);
    refine_grid(onsets, hz, fine, beat0)
}

/// The grid fitted to the beats themselves: each beat's onset found near where the
/// grid puts it, and a straight line through them (twice, the second time without
/// those far off it). A tempo a hair off adds up over a song, and transitions happen
/// near its end.
fn refine_grid(onsets: &[f32], hz: f32, bpm: f64, beat0: f64) -> (f32, f64) {
    let dt_ms = 1000.0 / hz as f64;
    let period = 60_000.0 / bpm;
    // Each beat: where its onset peaks (between frames), and how strongly.
    let mut hits: Vec<(f64, f64, f64)> = Vec::new();
    let reach = (period / 6.0 / dt_ms) as i64;
    let mut k = 0i64;
    loop {
        let t = beat0 + k as f64 * period;
        // Onset frame i is the rise into it: about half a frame in.
        let c = (t / dt_ms - 0.5).round() as i64;
        if c + reach + 1 >= onsets.len() as i64 {
            break;
        }
        if c - reach > 0 {
            let best = (c - reach..=c + reach).max_by(|&a, &b| onsets[a as usize].total_cmp(&onsets[b as usize])).unwrap_or(c);
            let at = |i: i64| onsets[i.clamp(0, onsets.len() as i64 - 1) as usize] as f64;
            let (l, m, r) = (at(best - 1), at(best), at(best + 1));
            let d = l - 2.0 * m + r;
            let frac = if d.abs() > 1e-12 { (0.5 * (l - r) / d).clamp(-0.5, 0.5) } else { 0.0 };
            if m > 0.0 {
                hits.push((k as f64, (best as f64 + frac + 0.5) * dt_ms, m));
            }
        }
        k += 1;
    }
    let fit = |hits: &[(f64, f64, f64)]| -> Option<(f64, f64)> {
        let w: f64 = hits.iter().map(|h| h.2).sum();
        if hits.len() < 16 || w <= 0.0 {
            return None;
        }
        let mk = hits.iter().map(|h| h.0 * h.2).sum::<f64>() / w;
        let mt = hits.iter().map(|h| h.1 * h.2).sum::<f64>() / w;
        let skk = hits.iter().map(|h| h.2 * (h.0 - mk).powi(2)).sum::<f64>();
        let skt = hits.iter().map(|h| h.2 * (h.0 - mk) * (h.1 - mt)).sum::<f64>();
        (skk > 0.0).then(|| (skt / skk, mt - skt / skk * mk))
    };
    // Only beats that hit: a quiet stretch's strongest frame is anywhere.
    let mut strong: Vec<f64> = hits.iter().map(|h| h.2).collect();
    strong.sort_by(f64::total_cmp);
    let floor = strong.get(strong.len() / 2).copied().unwrap_or(0.0) * 0.5;
    hits.retain(|h| h.2 >= floor);
    let Some((slope, icept)) = fit(&hits) else { return (bpm as f32, beat0) };
    hits.retain(|h| (h.1 - (icept + slope * h.0)).abs() <= period / 16.0);
    let Some((slope, icept)) = fit(&hits) else { return (bpm as f32, beat0) };
    // Only a correction: a fit that strays from the grid it started from is wrong.
    if (slope / period - 1.0).abs() > 0.002 {
        return (bpm as f32, beat0);
    }
    ((60_000.0 / slope) as f32, icept.rem_euclid(slope))
}

/// How far a low-passed onset lags the hit it comes from (ms): `on_the_kicks` takes it off.
const KICK_LAG_MS: f64 = 3.0;

/// Two-pole low-pass at `hz`.
#[cfg(test)]
fn low_pass(v: &[f32], hz: f32, sample_rate: u32) -> Vec<f32> {
    let k = 1.0 - (-2.0 * PI * hz / sample_rate.max(8_000) as f32).exp();
    let (mut l1, mut l2) = (0.0f32, 0.0f32);
    v.iter()
        .map(|&x| {
            l1 += k * (x - l1);
            l2 += k * (l1 - l2);
            l2
        })
        .collect()
}

/// Where onsets at `hz` a second, from `from_ms` to `to_ms`, pile up folded over a beat
/// of `period` ms: the peak (ms into the beat, between bins) and how many times the
/// average it is.
fn fold_peak(o: &[f32], hz: f32, period: f64, from_ms: f64, to_ms: f64) -> (f64, f64) {
    let bins = period.round().max(1.0) as usize;
    let mut fold = vec![0.0f64; bins];
    let frame = |ms: f64| ((ms * hz as f64 / 1000.0).max(0.0) as usize).min(o.len());
    for (i, &v) in o.iter().enumerate().take(frame(to_ms)).skip(frame(from_ms)) {
        if v > 0.0 {
            let t = (i as f64 + 0.5) / hz as f64 * 1000.0;
            fold[(t.rem_euclid(period) / period * bins as f64) as usize % bins] += v as f64;
        }
    }
    let smooth: Vec<f64> = (0..bins)
        .map(|i| (-3i64..=3).map(|k| fold[(i as i64 + k).rem_euclid(bins as i64) as usize] * (4 - k.abs()) as f64).sum())
        .collect();
    let peak = (0..bins).max_by(|&a, &b| smooth[a].total_cmp(&smooth[b])).unwrap_or(0);
    let mean = smooth.iter().sum::<f64>() / bins as f64;
    if mean <= 0.0 {
        return (0.0, 0.0);
    }
    let (l, c, r) = (smooth[(peak + bins - 1) % bins], smooth[peak], smooth[(peak + 1) % bins]);
    let d = l - 2.0 * c + r;
    let at = (peak as f64 + if d.abs() > 1e-12 { 0.5 * (l - r) / d } else { 0.0 }) / bins as f64 * period;
    (at, c / mean)
}

/// The beat moved onto the kick drum: where the song's lows (onsets of it under
/// 100 Hz, `kicks` at `hz` a second) hit, folded over a beat, if they pile up clearly
/// (a four-on-the-floor kick) and within an eighth of a beat of it. Mixing lines two
/// songs' beats up by their kicks, and the grid from all of the song can sit a few ms
/// off them. Lows that pile up less are a bass line as much as a kick, and say nothing
/// sure about where the beat is: None.
fn on_the_kicks(kicks: &[f32], hz: f32, bpm: f64, beat0: f64) -> Option<f64> {
    let period = 60_000.0 / bpm;
    let (at, clarity) = fold_peak(kicks, hz, period, 0.0, f64::MAX);
    if clarity < 2.5 {
        return None;
    }
    let kick = (at - KICK_LAG_MS).rem_euclid(period);
    let d = (beat0 - kick).rem_euclid(period);
    (d.min(period - d) <= period / 8.0).then_some(kick)
}

/// Sections `grid_confidence` checks the grid over, in beats (8 bars).
const CONFIDENCE_SECTION_BEATS: f64 = 32.0;
/// A section's lows pulse when they pile up this many times their average on one point
/// of the beat.
const SECTION_PULSE: f64 = 2.0;
/// A section's kicks are on the grid within this share of a beat (about 40 ms at 124 BPM).
const ON_GRID: f64 = 1.0 / 12.0;

/// How far the grid (`beat_ms`, a beat at `anchor` ms) can be trusted to line two
/// songs' kicks up, 0..1: of the song's 8-bar sections whose lows pulse, the share whose
/// pulse falls on the grid. A kick that wanders from the grid between sections (the
/// tempo isn't steady, or the grid has caught a bass line or the off-beat) brings it
/// down; so does a song too short or too quiet in its lows to tell. Halved when the
/// grid couldn't be moved onto a kick (`snapped` false) at all.
fn grid_confidence(kicks: &[f32], hz: f32, beat_ms: f64, anchor: f64, (start, end): (f64, f64), snapped: bool) -> f32 {
    let section = beat_ms * CONFIDENCE_SECTION_BEATS;
    let (mut pulsing, mut on) = (0usize, 0usize);
    let mut from = start;
    while from + section <= end {
        let (at, clarity) = fold_peak(kicks, hz, beat_ms, from, from + section);
        if clarity >= SECTION_PULSE {
            pulsing += 1;
            let off = (at - KICK_LAG_MS - anchor).rem_euclid(beat_ms);
            if off.min(beat_ms - off) <= beat_ms * ON_GRID {
                on += 1;
            }
        }
        from += section;
    }
    if pulsing < 2 {
        return 0.0;
    }
    let share = on as f32 / pulsing as f32;
    if snapped { share } else { share * 0.5 }
}

/// Which of each four beats is the downbeat: where the song changes most (chords and
/// sections change on the one) and its bass hits hardest. Returns that grid's first
/// downbeat, at or after 0.
fn downbeat_anchor(b: &Bands, beat0: f64, beat_ms: f64, duration_ms: f64) -> f64 {
    let frame_ms = 1000.0 / ENV_HZ as f64;
    let mean = |env: &[f32], from: f64, to: f64| -> f32 {
        let (a, z) = env_range(env.len(), from, to, ENV_HZ);
        if z <= a { 0.0 } else { env[a..z].iter().sum::<f32>() / (z - a) as f32 }
    };
    // Levels in decibels (tenths), down to 50 dB under the song's loudest: below that is
    // silence, and the difference between near and total silence isn't a change.
    let floor = b.floor();
    let log = |e: f32| (e + floor).log10();
    let mut score = [0.0f32; 4];
    let mut k = 0usize;
    loop {
        let t = beat0 + k as f64 * beat_ms;
        if t + beat_ms > duration_ms {
            break;
        }
        if t >= beat_ms {
            let mut change = 0.0;
            for env in [&b.bass, &b.mid, &b.high] {
                change += (log(mean(env, t, t + beat_ms)) - log(mean(env, t - beat_ms, t))).abs();
            }
            let hit = (log(mean(&b.bass, t, t + 3.0 * frame_ms)) - log(mean(&b.bass, t - 3.0 * frame_ms, t))).max(0.0);
            score[k % 4] += change + 0.5 * hit;
        }
        k += 1;
    }
    let c = (0..4).max_by(|&a, &b| score[a].total_cmp(&score[b])).unwrap_or(0);
    (beat0 + c as f64 * beat_ms).rem_euclid(beat_ms * 4.0)
}

/// How far in from a bar's edges its level is measured (ms).
const EDGE_MS: f64 = 40.0;

struct Sections {
    phrases: Vec<f32>,
    change: Vec<f32>,
    intro_end: f32,
    outro_start: f32,
}

/// The song's 8-bar phrases (lined up with where it changes most), and where its full
/// body (loud, with its bass) starts and ends.
fn sections(b: &Bands, anchor: f64, bar_ms: f64, music_start: f64, music_end: f64) -> Sections {
    let mean = |env: &[f32], from: f64, to: f64| -> f32 {
        let (a, z) = env_range(env.len(), from, to, ENV_HZ);
        if z <= a { 0.0 } else { env[a..z].iter().sum::<f32>() / (z - a) as f32 }
    };
    // Levels in decibels (tenths), down to 50 dB under the song's loudest: below that is
    // silence, and the difference between near and total silence isn't a change.
    let floor = b.floor();
    let log = |e: f32| (e + floor).log10();
    let mut bars: Vec<(f64, [f32; 3])> = Vec::new();
    let mut d = anchor;
    while d + bar_ms <= music_end + bar_ms * 0.5 {
        // Away from its edges: the next bar's first hit smears a little way back.
        let (from, to) = (d + EDGE_MS, d + bar_ms - EDGE_MS);
        bars.push((d, [log(mean(&b.bass, from, to)), log(mean(&b.mid, from, to)), log(mean(&b.high, from, to))]));
        d += bar_ms;
    }
    let n = bars.len();
    if n < 8 {
        return Sections { phrases: vec![anchor as f32], change: vec![0.0], intro_end: music_start as f32, outro_start: (music_end - bar_ms * 8.0).max(music_start) as f32 };
    }
    let block = |from: usize, to: usize| -> [f32; 3] {
        let mut m = [0.0f32; 3];
        for (_, f) in &bars[from..to] {
            for k in 0..3 {
                m[k] += f[k];
            }
        }
        m.map(|v| v / (to - from).max(1) as f32)
    };
    let mut novelty = vec![0.0f32; n];
    for (i, nv) in novelty.iter_mut().enumerate() {
        let (a, z) = (i.saturating_sub(4), (i + 4).min(n));
        if i == 0 || i >= n {
            continue;
        }
        let (x, y) = (block(a, i), block(i, z));
        *nv = (0..3).map(|k| (x[k] - y[k]).abs()).sum();
    }
    let offset = (0..8).max_by(|&a, &c| {
        let s = |o: usize| novelty.iter().skip(o).step_by(8).sum::<f32>();
        s(a).total_cmp(&s(c))
    }).unwrap_or(0);
    let top = novelty.iter().copied().fold(0.0f32, f32::max).max(1e-6);
    let starts: Vec<usize> = (offset..n).step_by(8).collect();
    let phrases: Vec<f32> = starts.iter().map(|&i| bars[i].0 as f32).collect();
    let change: Vec<f32> = starts.iter().map(|&i| novelty[i] / top).collect();

    // Full: within ~3.5 dB of the song's loud level, with its bass within ~5 dB of its usual.
    let level: Vec<f32> = bars.iter().map(|(_, f)| log(f.iter().map(|v| 10f32.powf(*v)).sum())).collect();
    let max_level = level.iter().copied().fold(f32::MIN, f32::max);
    let body = median(level.iter().copied().filter(|&l| l >= max_level - 1.2).collect());
    let body_bass = median(bars.iter().zip(&level).filter(|(_, l)| **l >= max_level - 1.2).map(|((_, f), _)| f[0]).collect());
    let full: Vec<bool> = bars.iter().zip(&level).map(|((_, f), &l)| l >= body - 0.35 && f[0] >= body_bass - 0.5).collect();
    let full_from = |i: usize| full[i..(i + 8).min(n)].iter().filter(|&&x| x).count() >= 6.min(n - i);
    let full_before = |i: usize| full[i.saturating_sub(8)..i].iter().filter(|&&x| x).count() >= 6.min(i);
    let intro_end = starts.iter().copied().find(|&i| full_from(i)).map_or(music_start, |i| bars[i].0).max(music_start);
    let outro_start = starts.iter().copied().rev().find(|&i| i > 0 && full_before(i)).map_or(music_end - bar_ms * 16.0, |i| bars[i].0).max(intro_end);
    Sections { phrases, change, intro_end: intro_end as f32, outro_start: outro_start as f32 }
}

/// Singing shows as rising energy in the voice's range that isn't drums' (whose hiss
/// rises with it), held over half a second; relative to the song itself.
fn vocal_estimate(b: &Bands, music_start_ms: f32, music_end_ms: f32) -> Vec<u8> {
    let n = b.voice_flux.len();
    let raw: Vec<f32> = (0..n).map(|i| (b.voice_flux[i] - 0.7 * b.hiss_flux[i]).max(0.0)).collect();
    let w = (ENV_HZ * 0.5) as usize;
    let mut smooth = vec![0.0f32; n];
    let mut sum = 0.0;
    for i in 0..n {
        sum += raw[i];
        if i >= w {
            sum -= raw[i - w];
        }
        smooth[i] = sum / w.min(i + 1) as f32;
    }
    let (a, z) = env_range(n, music_start_ms as f64, music_end_ms as f64, ENV_HZ);
    let inside: Vec<f32> = smooth.get(a..z).unwrap_or_default().to_vec();
    let lo = percentile(&inside, 0.3);
    let hi = percentile(&inside, 0.95).max(lo + 1e-6);
    let step = (ENV_HZ / VOCAL_HZ) as usize;
    smooth.chunks(step).map(|c| {
        let v = c.iter().sum::<f32>() / c.len() as f32;
        (((v - lo) / (hi - lo)).clamp(0.0, 1.0) * 255.0).round() as u8
    }).collect()
}

fn percentile(v: &[f32], p: f32) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    let mut s = v.to_vec();
    s.sort_by(f32::total_cmp);
    s[((s.len() - 1) as f32 * p).round() as usize]
}

fn median(v: Vec<f32>) -> f32 {
    percentile(&v, 0.5)
}

/// The song's key from its chromagram against the Krumhansl-Schmuckler profiles, as
/// a Camelot code ("1A".."12B").
/// The key's chroma, from 4096-sample frames every few seconds through the song (about
/// 96 of them), taken as the samples for each come.
struct KeyFrames {
    sr: u32,
    step: usize,
    /// Where the next frame starts.
    next: usize,
    fft: std::sync::Arc<dyn realfft::RealToComplex<f32>>,
    window: Vec<f32>,
    input: Vec<f32>,
    spectrum: Vec<realfft::num_complex::Complex<f32>>,
    scratch: Vec<realfft::num_complex::Complex<f32>>,
    chroma: [f64; 12],
}

const KEY_N: usize = 4096;

impl KeyFrames {
    /// For a song of about `len` samples.
    fn new(sr: u32, len: usize) -> Self {
        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(KEY_N);
        Self {
            sr,
            step: (len.saturating_sub(KEY_N) / 96).max(KEY_N / 2),
            next: 0,
            window: (0..KEY_N).map(|i| 0.5 * (1.0 - (2.0 * PI * i as f32 / KEY_N as f32).cos())).collect(),
            input: vec![0.0; KEY_N],
            spectrum: fft.make_output_vec(),
            scratch: fft.make_scratch_vec(),
            fft,
            chroma: [0.0; 12],
        }
    }

    fn needs_from(&self) -> usize {
        self.next
    }

    /// Takes in the frames whose samples are all here: `held` from sample `from` up to `n`.
    fn run(&mut self, held: &[f32], from: usize, n: usize) {
        while self.next + KEY_N <= n {
            let at = self.next - from;
            for i in 0..KEY_N {
                self.input[i] = held[at + i] * self.window[i];
            }
            let bin_hz = self.sr as f64 / KEY_N as f64;
            if self.fft.process_with_scratch(&mut self.input, &mut self.spectrum, &mut self.scratch).is_ok() {
                for (bin, c) in self.spectrum.iter().enumerate().skip(1) {
                    let freq = bin as f64 * bin_hz;
                    if !(65.0..=2000.0).contains(&freq) {
                        continue;
                    }
                    let mag = (c.re as f64).hypot(c.im as f64);
                    let midi = 69.0 + 12.0 * (freq / 440.0).log2();
                    self.chroma[(midi.round() as i32).rem_euclid(12) as usize] += mag;
                }
            }
            self.next += self.step;
        }
    }

    /// The key (Camelot) of the song, `n` samples long.
    fn finish(&self, n: usize) -> String {
        if n < KEY_N {
            return "8A".to_owned();
        }
        let chroma = &self.chroma;
        const MAJOR: [f64; 12] = [6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88];
        const MINOR: [f64; 12] = [6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17];
        // By pitch class from C.
        const CAMELOT_MAJOR: [&str; 12] = ["8B", "3B", "10B", "5B", "12B", "7B", "2B", "9B", "4B", "11B", "6B", "1B"];
        const CAMELOT_MINOR: [&str; 12] = ["5A", "12A", "7A", "2A", "9A", "4A", "11A", "6A", "1A", "8A", "3A", "10A"];
        let mut best = ("8A", f64::NEG_INFINITY);
        for root in 0..12 {
            for (profile, codes) in [(&MAJOR, &CAMELOT_MAJOR), (&MINOR, &CAMELOT_MINOR)] {
                let c = correlate(chroma, profile, root);
                if c > best.1 {
                    best = (codes[root], c);
                }
            }
        }
        best.0.to_owned()
    }
}

fn correlate(chroma: &[f64; 12], profile: &[f64; 12], root: usize) -> f64 {
    let mean_c = chroma.iter().sum::<f64>() / 12.0;
    let mean_p = profile.iter().sum::<f64>() / 12.0;
    let (mut dot, mut nc, mut np) = (0.0, 0.0, 0.0);
    for i in 0..12 {
        let c = chroma[(i + root) % 12] - mean_c;
        let p = profile[i] - mean_p;
        dot += c * p;
        nc += c * c;
        np += p * p;
    }
    if nc <= 1e-12 || np <= 1e-12 { 0.0 } else { dot / (nc.sqrt() * np.sqrt()) }
}

/// Envelopes kept as hex text in the JSON: a third of the size of a list of numbers.
mod hex_bytes {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &[u8], s: S) -> Result<S::Ok, S::Error> {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(v.len() * 2);
        for b in v {
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 15) as usize] as char);
        }
        s.serialize_str(&out)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let s = String::deserialize(d)?;
        let digit = |c: u8| match c {
            b'0'..=b'9' => Ok(c - b'0'),
            b'a'..=b'f' => Ok(c - b'a' + 10),
            _ => Err(serde::de::Error::custom("not hex")),
        };
        s.as_bytes().chunks(2).map(|p| Ok(digit(p[0])? << 4 | digit(*p.get(1).unwrap_or(&b'0'))?)).collect()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A synthetic dance track: kick on every beat, bass on the off-beats, hats, and a
    /// chord that changes each bar; an 8-bar intro of hats alone and an 8-bar outro of
    /// kick alone, with `body_bars` of everything between. The first downbeat is at `lead` s.
    pub(crate) fn synth_track(bpm: f32, sr: u32, lead: f32, body_bars: usize, bass_hz: f32) -> Vec<f32> {
        let beat = 60.0 / bpm;
        let bars = 8 + body_bars + 8;
        let len = ((lead + bars as f32 * 4.0 * beat + 1.0) * sr as f32) as usize;
        let mut pcm = vec![0.0f32; len];
        let mut add = |at: f32, dur: f32, f: &dyn Fn(f32) -> f32| {
            let s0 = (at * sr as f32).round() as usize;
            for i in 0..(dur * sr as f32) as usize {
                if let Some(p) = pcm.get_mut(s0 + i) {
                    *p += f(i as f32 / sr as f32);
                }
            }
        };
        let chords = [220.0f32, 196.0, 174.6, 246.9];
        for bar in 0..bars {
            let intro = bar < 8;
            let outro = bar >= 8 + body_bars;
            for b in 0..4 {
                let t = lead + (bar * 4 + b) as f32 * beat;
                if !intro {
                    add(t, 0.25, &|x| 0.8 * (-x * 18.0).exp() * (2.0 * PI * (50.0 + 90.0 * (-x * 30.0).exp()) * x).sin());
                }
                if !intro && !outro {
                    add(t + beat / 2.0, beat / 2.0 * 0.9, &|x| 0.35 * (2.0 * PI * bass_hz * x).sin() * (1.0 - (-x * 200.0).exp()));
                }
                if !outro {
                    add(t + beat / 2.0, 0.05, &|x| 0.08 * (-x * 80.0).exp() * ((x * 91_000.0).sin() * (x * 73_000.0).cos()));
                }
            }
            if !intro && !outro {
                let f = chords[bar % 4];
                add(lead + (bar * 4) as f32 * beat, 4.0 * beat, &|x| 0.06 * ((2.0 * PI * f * 2.0 * x).sin() + (2.0 * PI * f * 2.5 * x).sin() + (2.0 * PI * f * 3.0 * x).sin()));
            }
        }
        pcm
    }

    #[test]
    fn taken_in_pieces_it_works_out_the_same_as_all_at_once() {
        let sr = 44_100;
        let pcm = synth_track(124.0, sr, 0.37, 24, 55.0);
        let whole = analyze(&pcm, sr);
        // Pieces of all sorts of sizes, some under a hop and some over the FFT's.
        let mut a = Analyzer::new(sr, pcm.len());
        let (mut at, mut k) = (0, 0);
        while at < pcm.len() {
            let n = [1, 7, 881, 882, 2048, 4097, 65_537, 300_000][k % 8].min(pcm.len() - at);
            a.push(&pcm[at..at + n]);
            (at, k) = (at + n, k + 1);
        }
        assert_eq!(a.finish(), whole);
    }

    #[test]
    fn high_rate_audio_matches_when_streamed_in_odd_chunks() {
        for sr in [48_000, 96_000, 192_000] {
            let pcm = synth_track(120.0, sr, 0.37, 12, 55.0);
            let whole = analyze(&pcm, sr);
            let mut streamed = Analyzer::new(sr, pcm.len());
            for chunk in pcm.chunks(65_537) {
                streamed.push(chunk);
            }
            assert_eq!(streamed.finish(), whole, "{sr} Hz");
        }
    }

    /// Counts the bytes this thread has allocated, and the most it has held at once.
    mod counting {
        use std::alloc::{GlobalAlloc, Layout, System};
        use std::cell::Cell;

        pub struct Counting;

        thread_local! {
            static ON: Cell<bool> = const { Cell::new(false) };
            static NOW: Cell<isize> = const { Cell::new(0) };
            static PEAK: Cell<isize> = const { Cell::new(0) };
        }

        fn note(bytes: isize) {
            let _ = ON.try_with(|on| {
                if on.get() {
                    let now = NOW.with(|n| {
                        n.set(n.get() + bytes);
                        n.get()
                    });
                    PEAK.with(|p| p.set(p.get().max(now)));
                }
            });
        }

        // SAFETY: passes everything straight on to the system's allocator.
        unsafe impl GlobalAlloc for Counting {
            unsafe fn alloc(&self, l: Layout) -> *mut u8 {
                note(l.size() as isize);
                unsafe { System.alloc(l) }
            }
            unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
                note(l.size() as isize);
                unsafe { System.alloc_zeroed(l) }
            }
            unsafe fn realloc(&self, p: *mut u8, l: Layout, size: usize) -> *mut u8 {
                note(size as isize - l.size() as isize);
                unsafe { System.realloc(p, l, size) }
            }
            unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
                note(-(l.size() as isize));
                unsafe { System.dealloc(p, l) }
            }
        }

        /// Runs `f`: what it returns, and the most it held (bytes) at once on this thread.
        pub fn peak<R>(f: impl FnOnce() -> R) -> (R, usize) {
            NOW.with(|n| n.set(0));
            PEAK.with(|p| p.set(0));
            ON.with(|on| on.set(true));
            let r = f();
            ON.with(|on| on.set(false));
            (r, PEAK.with(Cell::get) as usize)
        }
    }

    #[global_allocator]
    static COUNTING: counting::Counting = counting::Counting;

    #[test]
    fn a_twenty_minute_song_is_analysed_in_under_50_mib() {
        let sr = 44_100;
        // A minute's track, twenty times over, as a decoder would hand it over.
        let minute = synth_track(124.0, sr, 0.37, 14, 55.0);
        let len = sr as usize * 1_200;
        let (a, peak) = counting::peak(|| {
            let mut a = Analyzer::new(sr, len);
            let mut block = Vec::with_capacity(4_096);
            for i in 0..len {
                block.push(minute[i % minute.len()]);
                if block.len() == block.capacity() {
                    a.push(&block);
                    block.clear();
                }
            }
            a.push(&block);
            a.finish()
        });
        assert!((a.duration_ms - 1_200_000.0).abs() < 1.0 && (a.bpm - 124.0).abs() < 0.5, "{} ms, {} BPM", a.duration_ms, a.bpm);
        // Its samples alone, as f32, would be 202 MiB.
        println!("peak while analysing 20 minutes: {:.1} MiB", peak as f64 / (1 << 20) as f64);
        assert!(peak < 50 << 20, "{peak} bytes");
    }

    #[test]
    fn finds_tempo_grid_downbeats_and_sections_of_a_synthetic_track() {
        for (bpm, lead, sr) in [(124.0, 0.37, 44_100), (98.0, 2.9, 48_000), (140.0, 1.234, 44_100), (172.0, 0.05, 48_000)] {
            check_synthetic(bpm, lead, sr);
        }
    }

    /// Hats on every beat and a kick drum that sits `kick_at[i]` of a beat after it in
    /// the i-th 8-bar section (round and round): a song whose kick wanders off any one grid.
    fn wandering_kick(bpm: f32, sr: u32, sections: usize, kick_at: &[f32]) -> Vec<f32> {
        let beat = 60.0 / bpm;
        let beats = sections * 32;
        let mut pcm = vec![0.0f32; ((beats as f32 * beat + 1.0) * sr as f32) as usize];
        let mut add = |at: f32, dur: f32, f: &dyn Fn(f32) -> f32| {
            let s0 = (at * sr as f32).round() as usize;
            for i in 0..(dur * sr as f32) as usize {
                if let Some(p) = pcm.get_mut(s0 + i) {
                    *p += f(i as f32 / sr as f32);
                }
            }
        };
        for b in 0..beats {
            let t = 0.2 + b as f32 * beat;
            add(t, 0.05, &|x| 0.2 * (-x * 80.0).exp() * ((x * 91_000.0).sin() * (x * 73_000.0).cos()));
            let off = kick_at[(b / 32) % kick_at.len()] * beat;
            add(t + off, 0.25, &|x| 0.8 * (-x * 18.0).exp() * (2.0 * PI * (50.0 + 90.0 * (-x * 30.0).exp()) * x).sin());
        }
        pcm
    }

    #[test]
    fn a_steady_kick_on_the_grid_is_trusted_and_a_wandering_one_is_not() {
        let sr = 44_100;
        let steady = analyze(&synth_track(124.0, sr, 0.37, 32, 55.0), sr);
        assert!(steady.grid_confidence >= 0.9, "steady: {}", steady.grid_confidence);
        let wandering = analyze(&wandering_kick(124.0, sr, 8, &[0.0, 0.35, 0.0, 0.6]), sr);
        assert!(wandering.grid_confidence < 0.6, "wandering: {}", wandering.grid_confidence);
        // Too short to tell: not trusted.
        let short = analyze(&wandering_kick(124.0, sr, 1, &[0.0]), sr);
        assert_eq!(short.grid_confidence, 0.0);
    }

    /// Each song's grid confidence and its sections' kick offsets: `YTM_DJ_RAW` is a
    /// comma-separated list of mono 44.1 kHz f32le files.
    #[test]
    #[ignore]
    fn grid_confidence_of_files() {
        for path in std::env::var("YTM_DJ_RAW").expect("set YTM_DJ_RAW").split(',') {
            let bytes = std::fs::read(path).unwrap();
            let pcm: Vec<f32> = bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
            let a = analyze(&pcm, 44_100);
            let (kicks, hz) = onsets(&low_pass(&pcm, 100.0, 44_100), 44_100);
            let beat = a.beat_ms();
            let mut secs = Vec::new();
            let mut from = a.music_start_ms as f64;
            while from + beat * CONFIDENCE_SECTION_BEATS <= a.music_end_ms as f64 {
                let (at, c) = fold_peak(&kicks, hz, beat, from, from + beat * CONFIDENCE_SECTION_BEATS);
                let off = (at - KICK_LAG_MS - a.anchor_ms as f64 + beat / 2.0).rem_euclid(beat) - beat / 2.0;
                secs.push(format!("{off:+.0}/{c:.1}"));
                from += beat * CONFIDENCE_SECTION_BEATS;
            }
            println!("{path}: {:.2} BPM, confidence {:.2}; sections (ms off/clarity): {}", a.bpm, a.grid_confidence, secs.join(" "));
        }
    }

    /// A made-up analysis of `secs` seconds whose whole length is its body: each band's
    /// level (0..1) at each frame from `level(band, s)`, against band references `refs`.
    pub(crate) fn sounding(secs: f32, refs: [f32; 3], level: impl Fn(usize, f32) -> f32) -> TrackAnalysis {
        let n = (secs * ENV_HZ) as usize;
        let env = |k: usize| (0..n).map(|i| (level(k, i as f32 / ENV_HZ).clamp(0.0, 1.0) * 255.0).round() as u8).collect();
        TrackAnalysis {
            version: ANALYSIS_VERSION,
            duration_ms: secs * 1000.0,
            bpm: 120.0,
            anchor_ms: 0.0,
            key: "8A".into(),
            bass: env(0),
            mid: env(1),
            high: env(2),
            band_ref: refs,
            vocal: vec![0; (secs * VOCAL_HZ) as usize],
            phrases: Vec::new(),
            phrase_change: Vec::new(),
            music_start_ms: 0.0,
            music_end_ms: secs * 1000.0,
            intro_end_ms: 0.0,
            outro_start_ms: secs * 1000.0,
            grid_confidence: 1.0,
        }
    }

    /// A kick (lows), and a stab (mids) and a hat (highs) between, at 120 BPM, as loud as `gain`.
    pub(crate) fn four_to_the_floor(gain: f32, refs: [f32; 3]) -> TrackAnalysis {
        sounding(60.0, refs.map(|r| r * gain), |band, s| {
            let beat = (s * 2.0).fract();
            match band {
                0 => (-beat * 12.0).exp(),
                1 => 0.15 + 0.85 * (-((beat + 0.5).fract()) * 10.0).exp(),
                _ => (-((beat + 0.5).fract()) * 20.0).exp(),
            }
        })
    }

    /// Held tones swelling over eight seconds.
    pub(crate) fn pad(gain: f32, refs: [f32; 3]) -> TrackAnalysis {
        sounding(60.0, refs.map(|r| r * gain), |_, s| 0.6 + 0.3 * (s * PI / 4.0).sin())
    }

    #[test]
    fn driving_loud_songs_have_energy_and_still_quiet_ones_dont() {
        let refs = [0.5, 0.3, 0.1];
        let club = four_to_the_floor(1.0, refs).energy_level().unwrap();
        let ambient = pad(0.05, refs).energy_level().unwrap();
        assert!(club >= 0.65, "club {club}");
        assert!(ambient < 0.35, "ambient {ambient}");
        // Loudness counts for some of it, but a still song played loud is no club track,
        // nor a driving one played quietly an ambient one.
        let loud_pad = pad(1.0, refs).energy_level().unwrap();
        let quiet_club = four_to_the_floor(0.05, refs).energy_level().unwrap();
        assert!(ambient < loud_pad && loud_pad < 0.65, "loud pad {loud_pad}");
        assert!(quiet_club < club && quiet_club >= 0.35, "quiet club {quiet_club}");
        assert!((0.0..=1.0).contains(&club));
    }

    #[test]
    fn bass_level_is_the_bodys_share_of_bass() {
        let heavy = four_to_the_floor(1.0, [0.8, 0.2, 0.05]).bass_level().unwrap();
        let bright = four_to_the_floor(1.0, [0.05, 0.4, 0.3]).bass_level().unwrap();
        assert!(heavy >= 0.65, "heavy {heavy}");
        assert!(bright < 0.35, "bright {bright}");
        // Only the body counts: a bass-heavy intro doesn't make a bright song bass-heavy.
        let mut intro = sounding(60.0, [0.8, 0.2, 0.05], |band, s| if (band == 0) == (s < 20.0) { 1.0 } else { 0.0 });
        intro.intro_end_ms = 20_000.0;
        assert!(intro.bass_level().unwrap() < 0.05);
    }

    #[test]
    fn silence_and_broken_analyses_have_no_sound_levels() {
        let silent = sounding(60.0, [0.5, 0.3, 0.1], |_, _| 0.0);
        assert_eq!((silent.energy_level(), silent.bass_level()), (None, None));
        let empty = sounding(0.0, [0.5, 0.3, 0.1], |_, _| 1.0);
        assert_eq!((empty.energy_level(), empty.bass_level()), (None, None));
        let nan = four_to_the_floor(1.0, [f32::NAN, 0.3, 0.1]);
        assert_eq!((nan.energy_level(), nan.bass_level()), (None, None));
        // A body past the end of the envelopes: all the music instead.
        let mut off = four_to_the_floor(1.0, [0.5, 0.3, 0.1]);
        off.intro_end_ms = 90_000.0;
        off.outro_start_ms = 95_000.0;
        assert!(off.energy_level().is_some_and(|e| e >= 0.65));
    }

    #[test]
    fn analysed_audio_gets_sound_levels() {
        let sr = 44_100;
        let club = analyze(&synth_track(124.0, sr, 0.37, 24, 55.0), sr);
        // A soft chord held for a minute, swelling slowly.
        let pad: Vec<f32> = (0..sr as usize * 60)
            .map(|i| {
                let t = i as f32 / sr as f32;
                let swell = 0.5 + 0.5 * (t * PI / 8.0).sin().abs();
                0.02 * swell * [440.0f32, 554.4, 659.3].iter().map(|f| (2.0 * PI * f * t).sin()).sum::<f32>()
            })
            .collect();
        let pad = analyze(&pad, sr);
        // Its kick is sharp, but it's sparse and unmastered beside a real club track.
        let (e, b) = (club.energy_level().unwrap(), club.bass_level().unwrap());
        assert!(e >= 0.35 && b >= 0.65, "club: energy {e}, bass {b}");
        let (e, b) = (pad.energy_level().unwrap(), pad.bass_level().unwrap());
        assert!(e < 0.35 && b < 0.35, "pad: energy {e}, bass {b}");
    }

    /// Each song's energy and bass levels: `YTM_DJ_RAW` is a comma-separated list of mono
    /// 44.1 kHz f32le files. What the levels' scales were set by.
    #[test]
    #[ignore]
    fn sound_levels_of_files() {
        for path in std::env::var("YTM_DJ_RAW").expect("set YTM_DJ_RAW").split(',') {
            let bytes = std::fs::read(path).unwrap();
            let pcm: Vec<f32> = bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
            let a = analyze(&pcm, 44_100);
            println!("{path}: energy {:.2?}, bass {:.2?}", a.energy_level(), a.bass_level());
        }
    }

    fn check_synthetic(bpm: f32, lead: f32, sr: u32) {
        let pcm = synth_track(bpm, sr, lead, 32, 55.0);
        let a = analyze(&pcm, sr);
        assert!((a.bpm - bpm).abs() < 0.05, "bpm {} for {bpm}", a.bpm);
        let bar = a.bar_ms();
        // The grid's downbeats land on the track's (within a few ms), not on another beat.
        let want = (lead as f64 * 1000.0).rem_euclid(bar);
        let off = ((a.anchor_ms as f64 - want + bar / 2.0).rem_euclid(bar) - bar / 2.0).abs();
        assert!(off < 4.0, "anchor {} vs {want} ({off} ms off)", a.anchor_ms);
        // The body starts after the 8-bar intro and ends before the 8-bar outro.
        let body_from = lead as f64 * 1000.0 + 8.0 * bar;
        let body_to = body_from + 32.0 * bar;
        assert!((a.intro_end_ms as f64 - body_from).abs() < bar * 0.6, "intro ends {} vs {body_from}", a.intro_end_ms);
        assert!((a.outro_start_ms as f64 - body_to).abs() < bar * 0.6, "outro starts {} vs {body_to}", a.outro_start_ms);
        // Phrases start every 8 bars, on the body's edges.
        assert!(a.phrases.iter().any(|&p| (p as f64 - body_from).abs() < 5.0));
        assert!(a.phrases.windows(2).all(|w| ((w[1] - w[0]) as f64 - 8.0 * bar).abs() < 1.0));
        // Bass-heavy body, a bass-less intro.
        assert!(a.mean_level(Band::Bass, body_from, body_to) > 0.4);
        assert!(a.mean_level(Band::Bass, lead as f64 * 1000.0, body_from) < 0.1);
        let back: TrackAnalysis = serde_json::from_str(&serde_json::to_string(&a).unwrap()).unwrap();
        assert_eq!(back, a);
    }
}
