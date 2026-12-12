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
pub const ANALYSIS_VERSION: u32 = 6;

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
    /// Correlation margin of the detected key vs best non-relative runner-up (0..1).
    #[serde(default)]
    pub key_confidence: f32,
    /// Per-phrase local grid confidence (0..1, parallel to `phrases`).
    #[serde(default)]
    pub phrase_confidence: Vec<f32>,
    /// Compact per-bar musical features aligned to `anchor_ms + k * bar_ms`.
    #[serde(default)]
    pub bars: Vec<BarFeature>,
    /// Where the kicks fall against the grid in each 8-bar stretch of the music (see
    /// `local_phase`).
    #[serde(default)]
    pub grid_sections: Vec<GridSection>,
}

/// An 8-bar stretch's kicks against the song's grid.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct GridSection {
    pub start_ms: f32,
    /// How far after the grid's beats its kicks fall (ms, within half a beat either way).
    pub offset_ms: f32,
    /// How sharply they pile up there, against the stretch's average (0 for a stretch
    /// too quiet to say: a breakdown, a tail).
    pub clarity: f32,
}

/// A stretch's kicks are unmistakable from this `GridSection::clarity` on: a drum alone,
/// as in an intro or an outro made to be mixed.
const CLEAR_KICKS: f32 = 4.5;
/// Kicks this near the grid's beats (ms) are on them.
const CLEAR_NEAR_MS: f64 = 12.0;

impl GridSection {
    /// Its kicks are unmistakable.
    fn clear(&self) -> bool {
        self.clarity >= CLEAR_KICKS
    }

    /// And on the grid's beats.
    fn on_grid(&self) -> bool {
        self.clear() && (self.offset_ms as f64).abs() <= CLEAR_NEAR_MS
    }
}

/// Compact per-bar musical summary for candidate-search transition planning.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct BarFeature {
    pub start_ms: f32,
    pub bass: u8,
    pub mid: u8,
    pub high: u8,
    /// Kick-drum presence in this bar (0..255, relative to the song's peak kick bar).
    pub kick: u8,
    pub vocal: u8,
    pub loudness: u8,
    /// Local beat-grid lock confidence around this bar (0..255).
    pub confidence: u8,
    /// 12-bin pitch-class chroma for this bar (0..255 normalized, C..B).
    pub chroma: [u8; 12],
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

    /// Local grid confidence over `[from_ms, to_ms]`, falling back to global `grid_confidence`.
    pub fn region_confidence(&self, from_ms: f64, to_ms: f64) -> f32 {
        if self.bars.is_empty() {
            return self.grid_confidence;
        }
        let bar = self.bar_ms();
        let mut sum = 0.0f32;
        let mut count = 0usize;
        for b in &self.bars {
            let s = b.start_ms as f64;
            if s + bar > from_ms && s < to_ms {
                sum += b.confidence as f32 / 255.0;
                count += 1;
            }
        }
        if count == 0 { self.grid_confidence } else { (sum / count as f32).max(self.grid_confidence * 0.85) }
    }

    /// The kicks over `[from_ms, to_ms]` are unmistakable and on the grid: so are most
    /// of the 8-bar stretches there.
    pub fn kicks_clear(&self, from_ms: f64, to_ms: f64) -> bool {
        let section = self.beat_ms() * CONFIDENCE_SECTION_BEATS;
        let least = section.min(to_ms - from_ms) * 0.25;
        let (mut touched, mut clear) = (0usize, 0usize);
        for s in &self.grid_sections {
            let a = s.start_ms as f64;
            let overlap = (a + section).min(to_ms) - a.max(from_ms);
            if overlap < least || overlap <= 0.0 {
                continue;
            }
            touched += 1;
            clear += s.on_grid() as usize;
        }
        clear > 0 && clear * 2 >= touched
    }

    /// The kicks over `[from_ms, to_ms]` can be lined up with another song's: they're
    /// unmistakable there and on the grid, or the song's grid is trusted, there too.
    pub fn beats_trusted(&self, from_ms: f64, to_ms: f64) -> bool {
        use super::transition::MIN_GRID_CONFIDENCE;
        self.kicks_clear(from_ms, to_ms) || (self.grid_confidence >= MIN_GRID_CONFIDENCE && self.region_confidence(from_ms, to_ms) >= MIN_GRID_CONFIDENCE - 0.05)
    }

    /// Mean kick presence (0..1) over `[from_ms, to_ms]`.
    pub fn region_kick(&self, from_ms: f64, to_ms: f64) -> f32 {
        if self.bars.is_empty() {
            return self.mean_level(Band::Bass, from_ms, to_ms);
        }
        let bar = self.bar_ms();
        let (mut sum, mut count) = (0.0f32, 0usize);
        for b in &self.bars {
            let s = b.start_ms as f64;
            if s + bar > from_ms && s < to_ms {
                sum += b.kick as f32 / 255.0;
                count += 1;
            }
        }
        if count == 0 { 0.0 } else { sum / count as f32 }
    }

    /// Mean normalized 12-bin chroma over `[from_ms, to_ms]` (returns `None` if silent/missing).
    pub fn region_chroma(&self, from_ms: f64, to_ms: f64) -> Option<[f32; 12]> {
        if self.bars.is_empty() {
            return None;
        }
        let bar = self.bar_ms();
        let mut acc = [0.0f32; 12];
        let mut count = 0usize;
        for b in &self.bars {
            let s = b.start_ms as f64;
            if s + bar > from_ms && s < to_ms {
                for (a, &c) in acc.iter_mut().zip(&b.chroma) {
                    *a += c as f32;
                }
                count += 1;
            }
        }
        if count == 0 {
            return None;
        }
        let norm = acc.iter().map(|v| v * v).sum::<f32>().sqrt();
        if norm <= 1e-6 {
            return None;
        }
        for v in &mut acc {
            *v /= norm;
        }
        Some(acc)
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
    key: KeyFrames,
}

impl Analyzer {
    /// For about `len` samples at `sample_rate` (streaming `push` matches `analyze` bit-for-bit).
    pub fn new(sample_rate: u32, _len: usize) -> Self {
        Self {
            sr: sample_rate,
            n: 0,
            held: Vec::new(),
            held_from: 0,
            bands: BandFrames::new(sample_rate.max(8_000) as f32),
            onsets: OnsetLevels::new(sample_rate),
            key: KeyFrames::new(sample_rate),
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
        self.key.push(mono);
        self.held.extend_from_slice(mono);
        self.n += mono.len();
        self.bands.run(&self.held, self.held_from, self.n, None);
        let keep = self.bands.needs_from().min(self.n).max(self.held_from);
        if keep - self.held_from > 1 << 16 {
            self.held.drain(..keep - self.held_from);
            self.held_from = keep;
        }
    }

    pub fn finish(mut self) -> TrackAnalysis {
        let sr = self.sr.max(8_000) as f32;
        let duration_ms = self.n as f32 / sr * 1000.0;
        self.bands.run(&self.held, self.held_from, self.n, Some(self.n));
        let bands = self.bands.out;
        let onset_streams = self.onsets.finish_streams();
        let onset_hz = onset_streams.hz;

        let (bpm, beat0, use_kicks) = beat_grid_v3(&onset_streams);
        let beat_ms = 60_000.0 / bpm as f64;
        let bar_ms = beat_ms * 4.0;

        let total: Vec<f32> = (0..bands.bass.len()).map(|i| bands.bass[i] + bands.mid[i] + bands.high[i]).collect();
        let peak = total.iter().copied().fold(0.0f32, f32::max).max(1e-12);
        let loud = |e: f32| e > peak * 1e-4;
        let frame_ms = 1000.0 / ENV_HZ;
        let music_start_ms = total.iter().position(|&e| loud(e)).map_or(0.0, |i| i as f32 * frame_ms);
        let music_end_ms = total.iter().rposition(|&e| loud(e)).map_or(duration_ms, |i| (i + 1) as f32 * frame_ms);
        let music = (music_start_ms as f64, music_end_ms as f64);

        // The grid sits where most of the song's low end does, which in a song whose body
        // is all bassline isn't where its kick is. Where the kick's heard alone (an intro
        // and an outro made to be mixed) there's no mistaking it: the grid goes by those
        // stretches, when they agree.
        let beat0 = beat0 + clear_kick_offset(&grid_sections(&onset_streams.kick_coinc, onset_hz, beat_ms, beat0, music), beat_ms).unwrap_or(0.0);

        // Keep the established phase if both detectors already agree.
        let beat0 = self.onsets.intro_attack(beat_ms).filter(|attack| {
            let distance = (attack - beat0).rem_euclid(beat_ms);
            distance.min(beat_ms - distance) > CLEAR_NEAR_MS
        }).unwrap_or(beat0);
        drop(self.onsets);

        let key_out = self.key.finish(self.n);
        let vocal = vocal_estimate(&bands, music_start_ms, music_end_ms);

        // Joint downbeat (bar-1) + 8-bar phrase detection using bands + kick re-entry novelty.
        let (anchor, sections) = joint_downbeat_and_sections(
            &bands,
            &onset_streams.kick_coinc,
            onset_hz,
            beat0,
            beat_ms,
            music.0,
            music.1,
        );
        let grid_sections = grid_sections(&onset_streams.kick_coinc, onset_hz, beat_ms, anchor, music);

        // Region-aware confidence (margin-based, breakdowns abstain, drift-aware):
        // when the track has real sub-bass power, measure section-to-section grid steadiness
        // against `sub_pow`'s own global peak (so rolling basslines in log space don't
        // falsely fail a rock-steady 4-on-the-floor track, while wandering kicks still fail).
        let pow_sum: f64 = onset_streams.sub_pow.iter().map(|&v| v as f64).sum();
        let (conf_sig, conf_anchor) = if pow_sum > 1e-6 && (use_kicks || grid_sections.iter().filter(|g| g.clarity >= 2.0).count() >= 2) {
            let (pow_at, _, _) = fold_peak_with_margin(&onset_streams.sub_pow, onset_hz, beat_ms, music.0, music.1);
            (&onset_streams.sub_pow, (pow_at - 3.0).rem_euclid(beat_ms))
        } else if use_kicks {
            (&onset_streams.sub, anchor)
        } else {
            (&onset_streams.full, anchor)
        };
        let conf = compute_grid_confidence(
            conf_sig,
            &onset_streams.full,
            onset_hz,
            beat_ms,
            conf_anchor,
            music,
            &sections.phrases,
        );
        let grid_confidence = conf.global;

        let to_u8 = |env: &[f32]| -> (Vec<u8>, f32) {
            let amps: Vec<f32> = env.iter().map(|e| e.sqrt()).collect();
            let r = percentile(&amps, 0.98).max(1e-6);
            (amps.iter().map(|a| (a / r * 255.0).round().clamp(0.0, 255.0) as u8).collect(), r)
        };
        let (bass, rb) = to_u8(&bands.bass);
        let (mid, rm) = to_u8(&bands.mid);
        let (high, rh) = to_u8(&bands.high);

        let bars = build_bar_features(
            &bass,
            &mid,
            &high,
            &vocal,
            &onset_streams.kick_coinc,
            onset_hz,
            &key_out.frame_chromas,
            anchor,
            bar_ms,
            music_end_ms as f64,
            &conf.section_scores,
            grid_confidence,
        );

        TrackAnalysis {
            version: ANALYSIS_VERSION,
            duration_ms,
            bpm,
            anchor_ms: anchor as f32,
            key: key_out.camelot,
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
            key_confidence: key_out.confidence,
            phrase_confidence: conf.phrase_scores,
            bars,
            grid_sections,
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

/// Multi-band onset streams extracted at ~200 Hz (5 ms hops).
struct OnsetStreams {
    hz: f32,
    /// Full-band + low combined onset (tracks all percussion & rhythm).
    full: Vec<f32>,
    /// Log-compressed sub-bass (<100 Hz) rise: fires at the exact physical kick attack.
    sub: Vec<f32>,
    /// Linear sub-bass (<100 Hz) power rise (smoothed over 20 ms): kicks tower over
    /// rolling techno rumbles for rock-solid BPM detection.
    sub_pow: Vec<f32>,
    /// Kick-weighted onset: log sub-bass (<100 Hz) rise boosted by coinciding low-mid
    /// kick-beater punch (100..400 Hz) within ±10 ms.
    kick_coinc: Vec<f32>,
}

/// The levels `onsets` works from, a hop at a time as the samples come.
struct OnsetLevels {
    sr: f32,
    hop: usize,
    /// Sub-bass two-pole low-pass (100 Hz) for kick body.
    a_sub: f32,
    sub_lp: (f32, f32),
    /// Low-mid two-pole low-pass (400 Hz); `mid_lp - sub_lp` captures 100..400 Hz kick punch
    /// without letting 5..14 kHz open hi-hats pollute the kick detector!
    a_punch: f32,
    punch_lp: (f32, f32),
    at: usize,
    energy: (f32, f32, f32),
    // First-difference power, only kept for the first minute.
    previous: f32,
    edge_power: f32,
    edge: Vec<f32>,
    sub: Vec<f32>,
    sub_pow: Vec<f32>,
    punch: Vec<f32>,
    full: Vec<f32>,
}

impl OnsetLevels {
    fn new(sample_rate: u32) -> Self {
        let sr = sample_rate.max(8_000) as f32;
        Self {
            sr,
            hop: (sr / ONSET_HZ).round() as usize,
            a_sub: 1.0 - (-2.0 * PI * 100.0 / sr).exp(),
            sub_lp: (0.0, 0.0),
            a_punch: 1.0 - (-2.0 * PI * 400.0 / sr).exp(),
            punch_lp: (0.0, 0.0),
            at: 0,
            energy: (0.0, 0.0, 0.0),
            previous: 0.0,
            edge_power: 0.0,
            edge: Vec::new(),
            sub: Vec::new(),
            sub_pow: Vec::new(),
            punch: Vec::new(),
            full: Vec::new(),
        }
    }

    fn push(&mut self, mono: &[f32]) {
        for &s in mono {
            self.sample(s);
        }
    }

    #[inline]
    fn sample(&mut self, s: f32) {
        let (s1, s2) = &mut self.sub_lp;
        *s1 += self.a_sub * (s - *s1);
        *s2 += self.a_sub * (*s1 - *s2);
        let (p1, p2) = &mut self.punch_lp;
        *p1 += self.a_punch * (s - *p1);
        *p2 += self.a_punch * (*p1 - *p2);
        let punch = *p2 - *s2;
        self.energy.0 += *s2 * *s2;
        self.energy.1 += punch * punch;
        self.edge_power += (s - self.previous).powi(2);
        self.previous = s;
        self.energy.2 += s * s;
        self.at += 1;
        if self.at == self.hop {
            let (es, ep, ef) = std::mem::take(&mut self.energy);
            let hop = self.hop as f32;
            let inv = 1e4 / hop;
            self.sub.push((1.0 + es * inv).ln());
            if self.edge.len() < (60.0 * ONSET_HZ) as usize {
                self.edge.push(self.edge_power / hop);
            }
            self.edge_power = 0.0;
            self.sub_pow.push(es / hop);
            self.punch.push((1.0 + ep * inv).ln());
            self.full.push((1.0 + ef * inv).ln());
            self.at = 0;
        }
    }

    fn finish(self) -> (Vec<f32>, f32) {
        let s = self.finish_streams();
        (s.full, s.hz)
    }

    /// A rolling bassline can repeat more clearly than the kick. In a clean drum
    /// intro, check for a sharp edge followed by both punch and sub energy. A hat
    /// alone or a slow bass swell alone shouldn't move the grid.
    fn intro_attack(&self, beat_ms: f64) -> Option<f64> {
        let hz = self.sr / self.hop as f32;
        let frame_ms = 1000.0 / hz as f64;
        let start = self.full.iter().position(|&level| level > 1.0)?;
        let end = start + (64.0 * beat_ms / frame_ms).ceil() as usize;
        if end + 9 > self.edge.len() {
            return None;
        }
        let floor = self.edge[start..end].iter().sum::<f32>() * 0.1 / (end - start) as f32;
        let mut attacks = vec![0.0; end];
        let punch = |i: usize| self.punch[i].exp_m1().sqrt();
        for (i, attack) in attacks.iter_mut().enumerate().skip(start.max(4)) {
            // At 5 ms per frame compare against the preceding 20 ms. The click
            // leads the drum body, so allow the lower bands time to develop.
            let before = self.edge[i - 4..i].iter().sum::<f32>() * 0.25;
            let edge = (self.edge[i].sqrt() - before.sqrt()).max(0.0);
            let contrast = (self.edge[i] / (before + floor + 1e-12)).min(100.0);
            let mid = (i..i + 5).map(punch).fold(0.0, f32::max) - (i - 4..i).map(punch).sum::<f32>() * 0.25;
            let sub_before = (self.sub_pow[i - 4..i].iter().sum::<f32>() * 0.25).sqrt();
            let sub = self.sub_pow[i..i + 9].iter().copied().fold(0.0, f32::max).sqrt() - sub_before;
            *attack = edge * (contrast * mid.max(0.0) * sub.max(0.0)).sqrt();
        }
        // Demand a distinct peak in the opening eight bars, close to the first
        // sound, and verify it keeps recurring for another eight bars.
        let first = start as f64 * frame_ms;
        let (phase, clarity, margin) = fold_peak_with_margin(&attacks, hz, beat_ms, first, first + 32.0 * beat_ms);
        let offset = (phase - first + beat_ms * 0.5).rem_euclid(beat_ms) - beat_ms * 0.5;
        if clarity < 20.0 || margin < 3.0 || offset.abs() > CLEAR_NEAR_MS {
            return None;
        }
        let mut hits = [0.0f32; 64];
        for (j, hit) in hits.iter_mut().enumerate() {
            let i = ((first + offset + j as f64 * beat_ms) / frame_ms) as usize;
            *hit = attacks[i.saturating_sub(1)..(i + 2).min(end)].iter().copied().fold(0.0, f32::max);
        }
        hits.sort_by(f32::total_cmp);
        // At least three quarters of the beats must have a hit at least
        // 5% as strong as a typical loud one (the 87.5th percentile).
        (hits[16] > hits[56] * 0.05).then_some((phase - frame_ms * 0.5).rem_euclid(beat_ms))
    }

    fn finish_streams(&self) -> OnsetStreams {
        let n = self.full.len();
        let hz = self.sr / self.hop as f32;
        let adaptive = |raw: &[f32]| -> Vec<f32> {
            let mut d = vec![0.0f32; n];
            for i in 1..n {
                d[i] = (raw[i] - raw[i - 1]).max(0.0);
            }
            let w = (hz * 0.5).round().max(1.0) as usize;
            let mut sum = 0.0f32;
            let mut out = vec![0.0f32; n];
            for i in 0..n {
                sum += d[i];
                if i >= w {
                    sum -= d[i - w];
                }
                let m = sum / w.min(i + 1) as f32;
                out[i] = (d[i] - m).max(0.0);
            }
            out
        };
        let sub_r = adaptive(&self.sub);
        let punch_r = adaptive(&self.punch);
        let full_r = adaptive(&self.full);

        // 4-hop (20 ms) moving average removes the 100 Hz double-frequency ripple of a
        // squared 50 Hz sub-bass sine, then scales linear sub power to match `full_r`.
        let smooth_pow: Vec<f32> = (0..n)
            .map(|i| {
                let lo = i.saturating_sub(3);
                self.sub_pow[lo..=i].iter().sum::<f32>() / (i - lo + 1) as f32
            })
            .collect();
        let mut sub_pow = adaptive(&smooth_pow);
        let pow_sum: f32 = sub_pow.iter().sum();
        let full_sum: f32 = full_r.iter().sum();
        let mean_pow = self.sub_pow.iter().sum::<f32>() / self.sub_pow.len().max(1) as f32;
        if pow_sum > 1e-7 && full_sum > 1e-6 && mean_pow > 1e-6 {
            let scale = full_sum / pow_sum;
            for v in &mut sub_pow {
                *v *= scale;
            }
        } else {
            sub_pow.fill(0.0);
        }

        let mut full = vec![0.0f32; n];
        for i in 0..n {
            full[i] = 0.35 * sub_r[i] + full_r[i];
        }

        // Kick stream: log sub-bass rise (<100 Hz) boosted by coinciding 100..400 Hz
        // kick-beater punch within ±10 ms. Fires right at the physical kick attack.
        let punch_ref = percentile(&punch_r, 0.95).max(1e-6);
        let reach = ((hz * 0.010).round() as usize).max(1);
        let mut kick_coinc = vec![0.0f32; n];
        for i in 0..n {
            if sub_r[i] <= 0.0 {
                continue;
            }
            let lo = i.saturating_sub(reach);
            let hi = (i + reach).min(n - 1);
            let mut best_punch = 0.0f32;
            for &p in &punch_r[lo..=hi] {
                if p > best_punch {
                    best_punch = p;
                }
            }
            let boost = 0.60 + 0.40 * (best_punch / punch_ref).clamp(0.0, 1.5);
            kick_coinc[i] = sub_r[i] * boost;
        }
        OnsetStreams { hz, full, sub: sub_r, sub_pow, kick_coinc }
    }
}

fn resultant_len(signal: &[f32], hz: f32, bpm: f64) -> f64 {
    let dt = 1.0 / hz as f64;
    let t0 = 0.5 * dt;
    let period = 60.0 / bpm;
    let w = 2.0 * std::f64::consts::PI * dt / period;
    let (wr, wi) = (w.cos(), w.sin());
    let ph0 = 2.0 * std::f64::consts::PI * t0 / period;
    let (mut zr, mut zi) = (ph0.cos(), ph0.sin());
    let (mut sr, mut si) = (0.0f64, 0.0f64);
    for (i, &o) in signal.iter().enumerate() {
        if o > 0.0 {
            sr += o as f64 * zr;
            si += o as f64 * zi;
        }
        let r = zr * wr - zi * wi;
        zi = zr * wi + zi * wr;
        zr = r;
        if i % 4096 == 4095 {
            let m = (zr * zr + zi * zi).sqrt();
            zr /= m;
            zi /= m;
        }
    }
    sr.hypot(si)
}

/// How strongly `signal` pulses at `bpm`, 0..1: the length of its resultant over 20 s
/// windows, summed, against all of it. Windowed, so a tempo a little off (an unrefined
/// candidate, up to about a third of a BPM) still scores as itself, where a resultant
/// over the whole song has long since drifted to nothing.
fn tempo_strength(signal: &[f32], hz: f32, bpm: f64) -> f64 {
    let win = (hz as f64 * 20.0) as usize;
    if signal.is_empty() || win == 0 {
        return 0.0;
    }
    let w = 2.0 * std::f64::consts::PI * bpm / 60.0 / hz as f64;
    let (wr, wi) = (w.cos(), w.sin());
    let (mut total, mut acc) = (0.0f64, 0.0f64);
    for chunk in signal.chunks(win) {
        let (mut zr, mut zi) = (1.0f64, 0.0f64);
        let (mut sr, mut si) = (0.0f64, 0.0f64);
        for &o in chunk {
            if o > 0.0 {
                sr += o as f64 * zr;
                si += o as f64 * zi;
                total += o as f64;
            }
            let r = zr * wr - zi * wi;
            zi = zr * wi + zi * wr;
            zr = r;
        }
        acc += sr.hypot(si);
    }
    if total > 1e-9 { acc / total } else { 0.0 }
}

/// Beat-grid v3: estimates tempo using full-band + kick-coincidence periodicity with
/// explicit metrical-ratio (1/2, 2/3, 3/2, 2x) disambiguation, anchors beat phase on the
/// steepest rise of the averaged kick attack (avoiding off-beat basslines and hats), and
/// returns `(bpm, beat0_ms, has_clear_kicks)`.
fn beat_grid_v3(s: &OnsetStreams) -> (f32, f64, bool) {
    let hz = s.hz;
    let n = s.full.len();
    if n < (hz * 6.0) as usize {
        return (120.0, 0.0, false);
    }

    // Combined onset favors linear sub-bass power kicks strongly when present so
    // 4-on-the-floor beats win decisively over rolling sub rumbles and 3:2 synth riffs.
    let pow_sum: f64 = s.sub_pow.iter().map(|&v| v as f64).sum();
    let kick_sum: f64 = s.kick_coinc.iter().map(|&v| v as f64).sum();
    let full_sum: f64 = s.full.iter().map(|&v| v as f64).sum();
    let tempo_kick: &[f32] = if pow_sum > 1e-6 { &s.sub_pow } else { &s.kick_coinc };
    let tempo_kick_sum = if pow_sum > 1e-6 { pow_sum } else { kick_sum };
    let kick_scale = if tempo_kick_sum > 1e-6 && full_sum > 1e-6 {
        (full_sum / tempo_kick_sum).clamp(0.5, 4.0) as f32
    } else {
        0.0
    };
    let combined: Vec<f32> = (0..n).map(|i| s.full[i] + 1.2 * kick_scale * tempo_kick[i]).collect();

    let lag_of = |bpm: f32| 60.0 * hz / bpm;
    let (min_lag, max_lag) = (lag_of(185.0).floor() as usize, lag_of(75.0).ceil() as usize);
    let acf = |sig: &[f32], lag: usize| -> f32 {
        if lag >= n {
            return 0.0;
        }
        let mut acc = 0.0f32;
        for i in 0..n - lag {
            acc += sig[i] * sig[i + lag];
        }
        acc / (n - lag) as f32
    };
    let raw: Vec<f32> = (0..=2 * max_lag + 2).map(|l| if l >= min_lag / 2 { acf(&combined, l) } else { 0.0 }).collect();
    let mut best = (min_lag, f32::MIN);
    for lag in min_lag..=max_lag {
        let bpm = 60.0 * hz / lag as f32;
        // Centered around 128 BPM with generous width so 95..175 BPM all score fairly.
        let prior = (-0.5 * ((bpm / 128.0).log2() / 0.50).powi(2)).exp();
        let score = (raw[lag] + 0.5 * raw[2 * lag] + 0.25 * raw[lag / 2]) * (0.55 + 0.45 * prior);
        if score > best.1 {
            best = (lag, score);
        }
    }
    let rough0 = 60.0 * hz as f64 / best.0 as f64;

    // The lag the autocorrelation likes best isn't always the tempo: a riff can repeat
    // more strongly than the beat. So it competes against its metrical multiples and the
    // tempo the kicks themselves pulse at most strongly (a scan of every tempo), each
    // scored the same way, over windows so a rough candidate still scores as itself.
    let strength = |bpm: f64| -> f64 {
        let k = if tempo_kick_sum > 1e-6 { tempo_strength(tempo_kick, hz, bpm) } else { 0.0 };
        let f = tempo_strength(&s.full, hz, bpm);
        let prior = (-0.5 * ((bpm / 128.0).log2() / 0.55).powi(2)).exp();
        (2.0 * k + 0.6 * f) * (0.7 + 0.3 * prior)
    };
    let best_between = |from: f64, to: f64| -> (f64, f64) {
        let mut best = (from, f64::MIN);
        let mut bpm = from;
        while bpm <= to {
            let sc = strength(bpm);
            if sc > best.1 {
                best = (bpm, sc);
            }
            bpm += 0.25;
        }
        best
    };
    let scanned = best_between(75.0, 185.0);
    let mut picked = best_between(rough0 * 0.985, rough0 * 1.015);
    for cand in [rough0 * 0.5, rough0 * 1.5, rough0 * 2.0, scanned.0] {
        if !(75.0..=185.0).contains(&cand) {
            continue;
        }
        let c = best_between(cand * 0.985, cand * 1.015);
        // Only away from the first pick for one that's clearly better.
        if c.1 > picked.1 * 1.08 {
            picked = c;
        }
    }
    let rough = picked.0;

    // Refine BPM to 0.001 BPM using multi-harmonic resultant on combined + kick stream.
    let fit = |bpm: f64| -> f64 {
        let f = resultant_len(&s.full, hz, bpm) + resultant_len(&s.full, hz, bpm * 2.0) + 0.5 * resultant_len(&s.full, hz, bpm * 4.0);
        let k = if kick_scale > 0.0 {
            kick_scale as f64 * (1.5 * resultant_len(tempo_kick, hz, bpm) + 0.75 * resultant_len(tempo_kick, hz, bpm * 2.0))
        } else {
            0.0
        };
        f + k
    };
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
    let period_ms = 60_000.0 / fine;

    // Anchor beat phase directly on the sub-bass kick fold peak whenever kicks are clear
    // (pure 100 Hz sub onset aligns within 2-3 ms of the physical kick transient on club tracks;
    // kick_coinc resolves half-beat ties when an off-beat bassline is as loud as the kick).
    // Evaluate kicks over the track body (15%..85%) too so long ambient intros/outros don't
    // dilute kick clarity on hypnotic club tracks.
    let dur_ms = n as f64 / hz as f64 * 1000.0;
    let (sub_at_all, sub_cl_all, _) = fold_peak_with_margin(&s.sub, hz, period_ms, 0.0, f64::MAX);
    let (sub_at_body, sub_cl_body, _) = fold_peak_with_margin(&s.sub, hz, period_ms, dur_ms * 0.15, dur_ms * 0.85);
    let (sub_at, sub_clarity) = if sub_cl_body > sub_cl_all { (sub_at_body, sub_cl_body) } else { (sub_at_all, sub_cl_all) };
    let (kick_at, kick_clarity, _) = fold_peak_with_margin(&s.kick_coinc, hz, period_ms, dur_ms * 0.15, dur_ms * 0.85);
    let has_clear_kicks = sub_clarity >= 1.95 || kick_clarity >= 1.95;
    let kick_sig = if sub_clarity >= kick_clarity * 0.90 { &s.sub } else { &s.kick_coinc };
    let raw_beat0 = if has_clear_kicks {
        let primary_at = if sub_clarity >= kick_clarity * 0.90 { sub_at } else { kick_at };
        let p_a = primary_at.rem_euclid(period_ms);
        let p_b = (primary_at + period_ms * 0.5).rem_euclid(period_ms);
        let sub_a = fold_energy_at(&s.sub, hz, period_ms, p_a, 10.0);
        let sub_b = fold_energy_at(&s.sub, hz, period_ms, p_b, 10.0);
        // Only switch to the half-beat if the half-beat is nearly as strong in sub (>=85%)
        // AND has clearly stronger low-mid kick-beater coincidence.
        let chosen = if sub_b >= sub_a * 0.85
            && fold_energy_at(&s.kick_coinc, hz, period_ms, p_b, 10.0)
                > fold_energy_at(&s.kick_coinc, hz, period_ms, p_a, 10.0) * 1.15
        {
            p_b
        } else {
            p_a
        };
        refine_kick_attack(kick_sig, hz, period_ms, chosen)
    } else {
        let (full_at, _, _) = fold_peak_with_margin(&s.full, hz, period_ms, 0.0, f64::MAX);
        full_at.rem_euclid(period_ms)
    };

    // Final least-squares line fit across actual beat hits, guarded so it can ONLY sharpen
    // the beat grid (never tilt BPM onto off-beat bass/rumble!).
    let sig = if has_clear_kicks { kick_sig } else { &s.full };
    let (cand_bpm, cand_beat0) = refine_grid(sig, hz, fine, raw_beat0);
    let (_, c_before, _) = fold_peak_with_margin(sig, hz, period_ms, 0.0, f64::MAX);
    let cand_period = 60_000.0 / cand_bpm as f64;
    let (_, c_after, _) = fold_peak_with_margin(sig, hz, cand_period, 0.0, f64::MAX);
    let (final_bpm, base_beat0) = if c_after >= c_before * 0.97 {
        (cand_bpm, cand_beat0)
    } else {
        (fine as f32, raw_beat0)
    };
    let final_period = 60_000.0 / final_bpm as f64;
    let final_beat0 = if has_clear_kicks {
        // Re-fold on sub-bass kick signal at the locked BPM so beat0 is always dead-on the kick.
        let (locked_at, _, _) = fold_peak_with_margin(kick_sig, hz, final_period, 0.0, f64::MAX);
        refine_kick_attack(kick_sig, hz, final_period, locked_at)
    } else {
        base_beat0
    };
    (final_bpm, final_beat0, has_clear_kicks)
}

/// Sum of onset values within `±window_ms` of `phase_ms` modulo `period_ms`.
fn fold_energy_at(o: &[f32], hz: f32, period_ms: f64, phase_ms: f64, window_ms: f64) -> f64 {
    fold_energy_in(o, hz, period_ms, phase_ms, window_ms, 0.0, f64::MAX)
}

/// Sum of onset values over `[from_ms, to_ms]` within `±window_ms` of `phase_ms` modulo `period_ms`.
fn fold_energy_in(o: &[f32], hz: f32, period_ms: f64, phase_ms: f64, window_ms: f64, from_ms: f64, to_ms: f64) -> f64 {
    let frame = |ms: f64| ((ms * hz as f64 / 1000.0).max(0.0) as usize).min(o.len());
    let mut sum = 0.0f64;
    for (i, &v) in o.iter().enumerate().take(frame(to_ms)).skip(frame(from_ms)) {
        if v <= 0.0 {
            continue;
        }
        let t = (i as f64 + 0.5) / hz as f64 * 1000.0;
        let d = (t - phase_ms).rem_euclid(period_ms);
        if d.min(period_ms - d) <= window_ms {
            sum += v as f64;
        }
    }
    sum
}

/// Averages the kick-coincidence onset profile around `peak_ms` (±20 ms at 1 ms resolution)
/// and anchors on the leading edge (half-max of the steepest attack rise), giving a crisp,
/// decoder-independent beat anchor within ±1–2 ms of the physical kick transient.
fn refine_kick_attack(kicks: &[f32], hz: f32, period_ms: f64, peak_ms: f64) -> f64 {
    refine_kick_attack_in(kicks, hz, period_ms, peak_ms, 0.0, f64::MAX)
}

/// `refine_kick_attack` from the kicks over `[from_ms, to_ms]` alone.
fn refine_kick_attack_in(kicks: &[f32], hz: f32, period_ms: f64, peak_ms: f64, from_ms: f64, to_ms: f64) -> f64 {
    const HALF: i32 = 20;
    let mut prof = [0.0f64; (HALF * 2 + 1) as usize];
    let frame = |ms: f64| ((ms * hz as f64 / 1000.0).max(0.0) as usize).min(kicks.len());
    for (i, &v) in kicks.iter().enumerate().take(frame(to_ms)).skip(frame(from_ms)) {
        if v <= 0.0 {
            continue;
        }
        let t = (i as f64 + 0.5) / hz as f64 * 1000.0;
        let mut d = (t - peak_ms).rem_euclid(period_ms);
        if d > period_ms * 0.5 {
            d -= period_ms;
        }
        if d.abs() <= HALF as f64 {
            let idx = (d + HALF as f64).round() as usize;
            if idx < prof.len() {
                prof[idx] += v as f64;
            }
        }
    }
    // Light 3-tap smooth to suppress 5 ms hop quantization jitter.
    let mut sm = [0.0f64; (HALF * 2 + 1) as usize];
    for (i, dst) in sm.iter_mut().enumerate() {
        let l = if i > 0 { prof[i - 1] } else { prof[i] };
        let r = if i + 1 < prof.len() { prof[i + 1] } else { prof[i] };
        *dst = 0.25 * l + 0.5 * prof[i] + 0.25 * r;
    }
    let pk = (0..sm.len()).max_by(|&a, &b| sm[a].total_cmp(&sm[b])).unwrap_or(HALF as usize);
    let pk_val = sm[pk];
    if pk_val <= 1e-9 {
        return peak_ms.rem_euclid(period_ms);
    }
    // Sub-ms quadratic interpolation of the kick attack peak, minus the ~3 ms 2-pole
    // 100 Hz filter group-delay offset so the grid lands right on the physical transient.
    let (l, c, r) = (sm[pk.saturating_sub(1)], sm[pk], sm[(pk + 1).min(sm.len() - 1)]);
    let denom = l - 2.0 * c + r;
    let sub_pk = pk as f64 + if denom.abs() > 1e-12 { (0.5 * (l - r) / denom).clamp(-0.5, 0.5) } else { 0.0 };
    let shift_ms = (sub_pk - HALF as f64) - 3.0;
    (peak_ms + shift_ms).rem_euclid(period_ms)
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

/// Legacy low-pass lag constant kept for ignored diagnostic test.
#[cfg(test)]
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

/// Fold onsets over `period` ms and return `(peak_ms, clarity_vs_mean, margin_vs_runner_up)`.
/// Runner-up is the highest peak at least `0.20 * period` away from the main peak so
/// off-beat basslines / syncopations compete explicitly against the beat.
fn fold_peak_with_margin(o: &[f32], hz: f32, period: f64, from_ms: f64, to_ms: f64) -> (f64, f64, f64) {
    let bins = period.round().max(8.0) as usize;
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
    if mean <= 1e-12 {
        return (0.0, 0.0, 0.0);
    }
    let excl = ((bins as f64 * 0.20).round() as usize).max(4);
    let mut runner_up = 0.0f64;
    for (i, &val) in smooth.iter().enumerate() {
        let d = (i as isize - peak as isize).unsigned_abs();
        let circ = d.min(bins - d);
        if circ >= excl && val > runner_up {
            runner_up = val;
        }
    }
    let (l, c, r) = (smooth[(peak + bins - 1) % bins], smooth[peak], smooth[(peak + 1) % bins]);
    let d = l - 2.0 * c + r;
    let at = (peak as f64 + if d.abs() > 1e-12 { 0.5 * (l - r) / d } else { 0.0 }) / bins as f64 * period;
    let margin = if runner_up > 1e-12 { c / runner_up } else { c / mean };
    (at.rem_euclid(period), c / mean, margin)
}

#[cfg(test)]
fn fold_peak(o: &[f32], hz: f32, period: f64, from_ms: f64, to_ms: f64) -> (f64, f64) {
    let (at, clarity, _) = fold_peak_with_margin(o, hz, period, from_ms, to_ms);
    (at, clarity)
}

/// Each whole 8-bar stretch of the music's kicks against the grid (`GridSection`), found
/// as the grid's own anchor is, so one can stand in for the other.
fn grid_sections(kicks: &[f32], hz: f32, beat_ms: f64, anchor: f64, (start, end): (f64, f64)) -> Vec<GridSection> {
    let section = beat_ms * CONFIDENCE_SECTION_BEATS;
    let frame = |ms: f64| ((ms * hz as f64 / 1000.0).max(0.0) as usize).min(kicks.len());
    let mut out: Vec<(GridSection, f64)> = Vec::new();
    let mut from = start.max(0.0);
    while from + section <= end + 1.0 {
        let energy: f64 = kicks[frame(from)..frame(from + section)].iter().map(|&v| v as f64).sum();
        let (at, clarity, _) = fold_peak_with_margin(kicks, hz, beat_ms, from, from + section);
        let at = refine_kick_attack_in(kicks, hz, beat_ms, at, from, from + section);
        let mut off = (at - anchor).rem_euclid(beat_ms);
        if off > beat_ms * 0.5 {
            off -= beat_ms;
        }
        out.push((GridSection { start_ms: from as f32, offset_ms: off as f32, clarity: clarity as f32 }, energy));
        from += section;
    }
    // A stretch with few kicks in it (a breakdown, a tail's last hits) says nothing,
    // however sharply those few pile up.
    let mut energies: Vec<f64> = out.iter().map(|o| o.1).collect();
    energies.sort_by(f64::total_cmp);
    let usual = energies.get(energies.len() / 2).copied().unwrap_or(0.0);
    out.into_iter()
        .map(|(mut s, e)| {
            if e < usual * 0.5 {
                s.clarity = 0.0;
            }
            s
        })
        .collect()
}

/// How far off the grid the song's unmistakable kicks are (ms), if it has them and
/// they agree with each other.
fn clear_kick_offset(sections: &[GridSection], beat_ms: f64) -> Option<f64> {
    let clear: Vec<(f64, f64)> = sections.iter().filter(|g| g.clear()).map(|g| (g.offset_ms as f64, g.clarity as f64 - 2.0)).collect();
    let apart = |a: f64, b: f64| {
        let d = (a - b).rem_euclid(beat_ms);
        if d > beat_ms * 0.5 { d - beat_ms } else { d }
    };
    let total: f64 = clear.iter().map(|c| c.1).sum();
    let within = |at: f64| clear.iter().filter(move |c| apart(c.0, at).abs() <= CLEAR_NEAR_MS);
    let (center, weight) = clear.iter().map(|c| (c.0, within(c.0).map(|m| m.1).sum::<f64>())).max_by(|a, b| a.1.total_cmp(&b.1))?;
    if within(center).count() < 2 || weight < total * 0.6 {
        return None;
    }
    Some(center + within(center).map(|m| apart(m.0, center) * m.1).sum::<f64>() / weight)
}

/// Sections `compute_grid_confidence` checks the grid over, in beats (8 bars).
const CONFIDENCE_SECTION_BEATS: f64 = 32.0;
/// A section's kicks are on the grid within this share of a beat (~38 ms at 126 BPM).
const ON_GRID: f64 = 1.0 / 12.0;

struct ConfidenceResult {
    global: f32,
    /// Per-8-bar-section confidence `(start_ms, end_ms, score)`.
    section_scores: Vec<(f64, f64, f32)>,
    /// Per-phrase confidence parallel to `phrases`.
    phrase_scores: Vec<f32>,
}

/// Margin-based, per-region grid confidence:
/// - Evaluates kick coincidence (with full-onset fallback) per 8-bar section.
/// - Quiet breakdowns abstain instead of dragging down the whole song.
/// - Measures best-phase vs runner-up margin + alignment to the global grid.
/// - Detects systematic drift across sections and attenuates confidence if the grid wanders.
fn compute_grid_confidence(
    primary: &[f32],
    full: &[f32],
    hz: f32,
    beat_ms: f64,
    anchor: f64,
    (start, end): (f64, f64),
    phrases: &[f32],
) -> ConfidenceResult {
    let section = beat_ms * CONFIDENCE_SECTION_BEATS;
    let frame = |ms: f64| ((ms * hz as f64 / 1000.0).max(0.0) as usize).min(primary.len());

    // Measure section energy so breakdowns (< 15% of active median) abstain cleanly.
    let mut windows: Vec<(f64, f64, f64)> = Vec::new();
    let mut from = start;
    while from + section <= end + beat_ms {
        let to = (from + section).min(end);
        let (a, b) = (frame(from), frame(to));
        let energy: f64 = primary[a..b].iter().map(|&v| v as f64).sum::<f64>() / (b - a).max(1) as f64;
        windows.push((from, to, energy));
        from += section;
    }
    if windows.len() < 2 {
        return ConfidenceResult {
            global: 0.0,
            section_scores: Vec::new(),
            phrase_scores: vec![0.0; phrases.len()],
        };
    }
    let mut energies: Vec<f64> = windows.iter().map(|w| w.2).filter(|&e| e > 0.0).collect();
    energies.sort_by(f64::total_cmp);
    let active_ref = energies.get((energies.len() * 3) / 4).copied().unwrap_or(0.0);
    let energy_floor = active_ref * 0.15;

    let mut active = 0usize;
    let mut score_sum = 0.0f32;
    let mut section_scores: Vec<(f64, f64, f32)> = Vec::with_capacity(windows.len());
    let mut signed_offsets: Vec<f64> = Vec::new();

    for &(w_from, w_to, energy) in &windows {
        if energy < energy_floor || active_ref <= 1e-9 {
            // Breakdown / ambient section abstains from global grid confidence,
            // and gets a modest local score only if full onsets still lock cleanly.
            let (at_f, clar_f, marg_f) = fold_peak_with_margin(full, hz, beat_ms, w_from, w_to);
            let off_f = (at_f - anchor).rem_euclid(beat_ms);
            let dist_f = off_f.min(beat_ms - off_f);
            let s = if dist_f <= beat_ms * ON_GRID && clar_f >= 2.0 && marg_f >= 1.3 { 0.65 } else { 0.35 };
            section_scores.push((w_from, w_to, s));
            continue;
        }
        let (at, clarity, margin) = fold_peak_with_margin(primary, hz, beat_ms, w_from, w_to);
        active += 1;
        if clarity < 1.8 {
            score_sum += 0.20;
            section_scores.push((w_from, w_to, 0.20));
            continue;
        }
        // Compensate the ~3 ms 2-pole filter lag when comparing raw kick fold to attack-aligned anchor.
        let mut signed = (at - 3.0 - anchor).rem_euclid(beat_ms);
        if signed > beat_ms * 0.5 {
            signed -= beat_ms;
        }
        let dist = signed.abs();
        let sec_score = if dist <= beat_ms * ON_GRID {
            signed_offsets.push(signed);
            // Smoothly rewards tight phase lock and clean pulse; never drops steady kicks below 0.90!
            let d_fac = (1.0 - (dist / (beat_ms * 0.18)).powi(2)).clamp(0.65, 1.0) as f32;
            let c_fac = ((clarity - 1.6) / 1.4).clamp(0.6, 1.0) as f32;
            let m_bonus = if margin >= 1.20 { 1.0 } else { 0.92 };
            (0.55 * d_fac + 0.45 * c_fac) * m_bonus
        } else {
            // Check if a strong kick sits at `anchor` in THIS section even when an off-beat bassline edged it out slightly.
            let at_anchor = fold_energy_in(primary, hz, beat_ms, anchor + 3.0, 14.0, w_from, w_to);
            let at_peak = fold_energy_in(primary, hz, beat_ms, at, 14.0, w_from, w_to).max(1e-9);
            if at_anchor >= at_peak * 0.80 && clarity >= 2.2 {
                // (Not a section whose kicks were found: it says nothing of drift.)
                0.78
            } else {
                0.0
            }
        };
        score_sum += sec_score;
        section_scores.push((w_from, w_to, sec_score));
    }

    let mut global = if active < 2 { 0.0 } else { (score_sum / active as f32).clamp(0.0, 1.0) };

    // Drift check: if on-grid sections drift > 30 ms across the track, penalize confidence.
    if signed_offsets.len() >= 3 {
        let mut sorted = signed_offsets;
        sorted.sort_by(f64::total_cmp);
        // Without the odd section out at either end: one doesn't make a drift.
        let trim = sorted.len() / 8;
        let spread = sorted[sorted.len() - 1 - trim] - sorted[trim];
        if spread > 30.0 {
            let pen = (1.0 - ((spread - 30.0) / 50.0)).clamp(0.25, 1.0) as f32;
            global *= pen;
        }
    }

    let phrase_scores: Vec<f32> = phrases
        .iter()
        .map(|&p| {
            let pf = p as f64;
            let pt = pf + section;
            let mut sum = 0.0f32;
            let mut cnt = 0usize;
            for &(sf, st, sc) in &section_scores {
                if st > pf && sf < pt {
                    sum += sc;
                    cnt += 1;
                }
            }
            if cnt == 0 { global } else { (sum / cnt as f32).clamp(0.0, 1.0) }
        })
        .collect();

    ConfidenceResult { global, section_scores, phrase_scores }
}

/// How far in from a bar's edges its level is measured (ms).
const EDGE_MS: f64 = 40.0;

struct Sections {
    phrases: Vec<f32>,
    change: Vec<f32>,
    intro_end: f32,
    outro_start: f32,
}

/// Jointly determines bar-1 downbeat (`anchor`) and 8-bar phrase starts using per-beat
/// band novelty + kick re-entry anchoring (drops / intro-ends land squarely on phrase bar 1).
fn joint_downbeat_and_sections(
    b: &Bands,
    kicks: &[f32],
    kick_hz: f32,
    beat0: f64,
    beat_ms: f64,
    music_start: f64,
    music_end: f64,
) -> (f64, Sections) {
    let bar_ms = beat_ms * 4.0;
    let mean_band = |env: &[f32], from: f64, to: f64| -> f32 {
        let (a, z) = env_range(env.len(), from, to, ENV_HZ);
        if z <= a { 0.0 } else { env[a..z].iter().sum::<f32>() / (z - a) as f32 }
    };
    let mean_kick = |from: f64, to: f64| -> f32 {
        let (a, z) = env_range(kicks.len(), from, to, kick_hz);
        if z <= a { 0.0 } else { kicks[a..z].iter().sum::<f32>() / (z - a) as f32 }
    };
    let floor = b.floor();
    let log = |e: f32| (e + floor).log10();

    // Per-beat feature vectors: [log_bass, log_mid, log_high, kick_strength].
    let mut beats: Vec<(f64, [f32; 4])> = Vec::new();
    let mut k_idx = 0usize;
    let kick_ref = percentile(kicks, 0.98).max(1e-6);
    loop {
        let t = beat0 + k_idx as f64 * beat_ms;
        if t + beat_ms > music_end + beat_ms * 0.5 {
            break;
        }
        let from = t + 10.0;
        let to = (t + beat_ms - 10.0).max(from + 5.0);
        let kf = (mean_kick(t - 15.0, t + 35.0) / kick_ref).clamp(0.0, 2.0);
        beats.push((t, [log(mean_band(&b.bass, from, to)), log(mean_band(&b.mid, from, to)), log(mean_band(&b.high, from, to)), kf]));
        k_idx += 1;
    }

    let nb = beats.len();
    if nb < 32 {
        let anchor = beat0.rem_euclid(bar_ms);
        return (
            anchor,
            Sections {
                phrases: vec![anchor as f32],
                change: vec![0.0],
                intro_end: music_start as f32,
                outro_start: (music_end - bar_ms * 8.0).max(music_start) as f32,
            },
        );
    }

    let avg_beats = |from: usize, to: usize| -> [f32; 4] {
        let mut m = [0.0f32; 4];
        let cnt = (to - from).max(1) as f32;
        for (_, f) in &beats[from..to] {
            for j in 0..4 {
                m[j] += f[j];
            }
        }
        m.map(|v| v / cnt)
    };

    // Structural phrase novelty (4-bar before vs 4-bar after + kick re-entry bonus)
    // and 1-beat harmonic/energy step novelty (chords and sections change on beat 1!).
    let mut phrase_nov = vec![0.0f32; nb];
    let mut beat_step_nov = vec![0.0f32; nb];
    let frame_ms = 1000.0 / ENV_HZ as f64;
    for i in 1..nb {
        // Only score 4-bar structural phrase novelty on interior beats with full 16-beat windows
        // on both sides — prevents end-of-track cliffs from biasing phase to the last beat!
        if i >= 16 && i + 16 <= nb {
            let (x4, y4) = (avg_beats(i - 16, i), avg_beats(i, i + 16));
            let band_diff: f32 = (0..3).map(|j| (x4[j] - y4[j]).abs()).sum();
            let kick_reentry = (y4[3] - x4[3]).max(0.0) * 1.4;
            phrase_nov[i] = band_diff + kick_reentry;
        }

        let t = beats[i].0;
        if t >= beat_ms && t + beat_ms <= music_end {
            // Stay 25 ms clear of the 2048-sample FFT window edge so a downbeat 1 ms early
            // never bleeds into the preceding beat's mean.
            let pad = 25.0f64.min(beat_ms * 0.15);
            let mut change = 0.0f32;
            for env in [&b.bass, &b.mid, &b.high] {
                let after = mean_band(env, t + pad, t + beat_ms - pad);
                let before = mean_band(env, t - beat_ms + pad, t - pad);
                change += (log(after) - log(before)).abs();
            }
            let hit = (log(mean_band(&b.bass, t + pad, t + pad + 3.0 * frame_ms))
                - log(mean_band(&b.bass, t - pad - 3.0 * frame_ms, t - pad)))
                .max(0.0);
            beat_step_nov[i] = change + 0.5 * hit;
        }
    }

    // Jointly pick beat phase modulo 32 beats (8 bars): combines phrase-level section jumps
    // with per-bar beat-1 change energy so both downbeat and 8-bar phrases align cleanly.
    let best_p0 = (0..32)
        .max_by(|&a, &c| {
            let score = |p: usize| -> f32 {
                let p_sum: f32 = phrase_nov.iter().skip(p).step_by(32).sum();
                let b_sum: f32 = beat_step_nov.iter().skip(p % 4).step_by(4).sum();
                p_sum * 1.5 + b_sum * 0.45
            };
            score(a).total_cmp(&score(c))
        })
        .unwrap_or(0);

    let anchor = (beat0 + (best_p0 % 4) as f64 * beat_ms).rem_euclid(bar_ms);

    // Now build bar-aligned structural map starting from `anchor`.
    let mut bars: Vec<(f64, [f32; 3], f32)> = Vec::new();
    let mut d = anchor;
    while d + bar_ms <= music_end + bar_ms * 0.5 {
        let (from, to) = (d + EDGE_MS, d + bar_ms - EDGE_MS);
        let kf = (mean_kick(d, d + bar_ms) / kick_ref).clamp(0.0, 2.0);
        bars.push((d, [log(mean_band(&b.bass, from, to)), log(mean_band(&b.mid, from, to)), log(mean_band(&b.high, from, to))], kf));
        d += bar_ms;
    }
    let n = bars.len();
    if n < 8 {
        return (
            anchor,
            Sections {
                phrases: vec![anchor as f32],
                change: vec![0.0],
                intro_end: music_start as f32,
                outro_start: (music_end - bar_ms * 8.0).max(music_start) as f32,
            },
        );
    }

    let block = |from: usize, to: usize| -> ([f32; 3], f32) {
        let mut m = [0.0f32; 3];
        let mut km = 0.0f32;
        let cnt = (to - from).max(1) as f32;
        for (_, f, kf) in &bars[from..to] {
            for k in 0..3 {
                m[k] += f[k];
            }
            km += *kf;
        }
        (m.map(|v| v / cnt), km / cnt)
    };
    let mut novelty = vec![0.0f32; n];
    for (i, nv) in novelty.iter_mut().enumerate().skip(1) {
        let (a, z) = (i.saturating_sub(4), (i + 4).min(n));
        let ((x, kx), (y, ky)) = (block(a, i), block(i, z));
        *nv = (0..3).map(|k| (x[k] - y[k]).abs()).sum::<f32>() + (ky - kx).max(0.0) * 1.2;
    }
    let offset = (0..8)
        .max_by(|&a, &c| {
            let s = |o: usize| novelty.iter().skip(o).step_by(8).sum::<f32>();
            s(a).total_cmp(&s(c))
        })
        .unwrap_or(0);
    let top = novelty.iter().copied().fold(0.0f32, f32::max).max(1e-6);
    let starts: Vec<usize> = (offset..n).step_by(8).collect();
    let phrases: Vec<f32> = starts.iter().map(|&i| bars[i].0 as f32).collect();
    let change: Vec<f32> = starts.iter().map(|&i| novelty[i] / top).collect();

    // Full body: within ~3.5 dB of loud level AND bass within ~5 dB of body bass.
    let level: Vec<f32> = bars.iter().map(|(_, f, _)| log(f.iter().map(|v| 10f32.powf(*v)).sum())).collect();
    let max_level = level.iter().copied().fold(f32::MIN, f32::max);
    let body = median(level.iter().copied().filter(|&l| l >= max_level - 1.2).collect());
    let body_bass = median(bars.iter().zip(&level).filter(|(_, l)| **l >= max_level - 1.2).map(|((_, f, _), _)| f[0]).collect());
    let full: Vec<bool> = bars.iter().zip(&level).map(|((_, f, _), &l)| l >= body - 0.35 && f[0] >= body_bass - 0.5).collect();
    let full_from = |i: usize| full[i..(i + 8).min(n)].iter().filter(|&&x| x).count() >= 6.min(n - i);
    let full_before = |i: usize| full[i.saturating_sub(8)..i].iter().filter(|&&x| x).count() >= 6.min(i);
    let intro_end = starts.iter().copied().find(|&i| full_from(i)).map_or(music_start, |i| bars[i].0).max(music_start);
    let mut outro_start = starts.iter().copied().rev().find(|&i| i > 0 && full_before(i)).map_or(music_end - bar_ms * 16.0, |i| bars[i].0).max(intro_end);
    // For club tracks that stay loud right to the end, ensure outro_start leaves at least 8–16 bars
    // at a phrase boundary when the track is long enough.
    if music_end - outro_start < bar_ms * 6.0 && music_end - intro_end > bar_ms * 24.0 {
        let target = music_end - bar_ms * 16.0;
        if let Some(&ph) = starts.iter().rev().find(|&&i| bars[i].0 <= target && bars[i].0 >= intro_end) {
            outro_start = bars[ph].0;
        }
    }
    (anchor, Sections { phrases, change, intro_end: intro_end as f32, outro_start: outro_start as f32 })
}

#[allow(clippy::too_many_arguments)]
fn build_bar_features(
    bass: &[u8],
    mid: &[u8],
    high: &[u8],
    vocal: &[u8],
    kicks: &[f32],
    kick_hz: f32,
    frame_chromas: &[(f64, [f32; 12])],
    anchor: f64,
    bar_ms: f64,
    music_end_ms: f64,
    section_scores: &[(f64, f64, f32)],
    global_conf: f32,
) -> Vec<BarFeature> {
    if bar_ms < 200.0 || music_end_ms <= anchor {
        return Vec::new();
    }
    let avg_u8 = |v: &[u8], hz: f32, from: f64, to: f64| -> u8 {
        let (a, b) = env_range(v.len(), from, to, hz);
        if b <= a { 0 } else { (v[a..b].iter().map(|&x| x as u32).sum::<u32>() / (b - a) as u32).min(255) as u8 }
    };
    let mut raw_kicks: Vec<f32> = Vec::new();
    let mut d = anchor;
    while d < music_end_ms {
        let (a, b) = env_range(kicks.len(), d, d + bar_ms, kick_hz);
        let mk = if b <= a { 0.0 } else { kicks[a..b].iter().sum::<f32>() / (b - a) as f32 };
        raw_kicks.push(mk);
        d += bar_ms;
    }
    let kick_ref = percentile(&raw_kicks, 0.95).max(1e-6);

    let mut out = Vec::with_capacity(raw_kicks.len());
    let mut ci = 0usize;
    for (idx, &rk) in raw_kicks.iter().enumerate() {
        let s = anchor + idx as f64 * bar_ms;
        let e = s + bar_ms;
        let b_v = avg_u8(bass, ENV_HZ, s, e);
        let m_v = avg_u8(mid, ENV_HZ, s, e);
        let h_v = avg_u8(high, ENV_HZ, s, e);
        let v_v = avg_u8(vocal, VOCAL_HZ, s, e);
        let k_v = ((rk / kick_ref).clamp(0.0, 1.0) * 255.0).round() as u8;
        let loud = ((0.45 * b_v as f32 + 0.40 * m_v as f32 + 0.15 * h_v as f32).clamp(0.0, 255.0)).round() as u8;

        let mut c_sum = 0.0f32;
        let mut c_cnt = 0usize;
        for &(sf, st, sc) in section_scores {
            if st > s && sf < e {
                c_sum += sc;
                c_cnt += 1;
            }
        }
        let conf = if c_cnt == 0 { global_conf } else { c_sum / c_cnt as f32 };
        let conf_u8 = (conf.clamp(0.0, 1.0) * 255.0).round() as u8;

        // Average chroma frames inside this bar.
        while ci < frame_chromas.len() && frame_chromas[ci].0 < s {
            ci += 1;
        }
        let mut acc = [0.0f32; 12];
        let mut cj = ci;
        while cj < frame_chromas.len() && frame_chromas[cj].0 < e {
            for (a, &c) in acc.iter_mut().zip(&frame_chromas[cj].1) {
                *a += c;
            }
            cj += 1;
        }
        let max_c = acc.iter().copied().fold(0.0f32, f32::max);
        let mut chroma = [0u8; 12];
        if max_c > 1e-9 {
            for (dst, &v) in chroma.iter_mut().zip(&acc) {
                *dst = ((v / max_c) * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }

        out.push(BarFeature {
            start_ms: s as f32,
            bass: b_v,
            mid: m_v,
            high: h_v,
            kick: k_v,
            vocal: v_v,
            loudness: loud,
            confidence: conf_u8,
            chroma,
        });
    }
    out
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

/// High-resolution decimated key & per-bar chroma analyzer (v3).
/// Decimates to ~11–12 kHz and runs an 8192-point FFT (~1.35 Hz bin spacing!) with
/// peak picking, quadratic frequency interpolation, log magnitude compression,
/// 36-bin tuning estimation, and percussive-frame suppression via spectral flatness.
struct KeyFrames {
    decim: usize,
    decim_sr: f64,
    aa_a: f32,
    aa_lp: (f32, f32),
    decim_phase: usize,
    decim_total: usize,
    buf: Vec<f32>,
    fft: std::sync::Arc<dyn realfft::RealToComplex<f32>>,
    window: Vec<f32>,
    input: Vec<f32>,
    spectrum: Vec<realfft::num_complex::Complex<f32>>,
    scratch: Vec<realfft::num_complex::Complex<f32>>,
    /// 36-bin (1/3-semitone) global pitch histogram for tuning estimation and key scoring.
    fine_chroma: [f64; 36],
    /// Timestamped per-frame 12-bin chromas for per-bar local harmonic clash scoring.
    frame_chromas: Vec<(f64, [f32; 12])>,
}

struct KeyOutput {
    camelot: String,
    confidence: f32,
    frame_chromas: Vec<(f64, [f32; 12])>,
}

const KEY_N: usize = 8192;
const KEY_HOP: usize = 4096;

impl KeyFrames {
    fn new(sr: u32) -> Self {
        let sr_f = sr.max(8_000) as f32;
        let decim = ((sr_f / 11_025.0).round() as usize).max(1);
        let decim_sr = sr_f as f64 / decim as f64;
        let cutoff = (decim_sr as f32 * 0.40).min(4_500.0);
        let aa_a = 1.0 - (-2.0 * PI * cutoff / sr_f).exp();
        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(KEY_N);
        Self {
            decim,
            decim_sr,
            aa_a,
            aa_lp: (0.0, 0.0),
            decim_phase: 0,
            decim_total: 0,
            buf: Vec::with_capacity(KEY_N + KEY_HOP),
            window: (0..KEY_N).map(|i| 0.5 * (1.0 - (2.0 * PI * i as f32 / KEY_N as f32).cos())).collect(),
            input: vec![0.0; KEY_N],
            spectrum: fft.make_output_vec(),
            scratch: fft.make_scratch_vec(),
            fft,
            fine_chroma: [0.0; 36],
            frame_chromas: Vec::new(),
        }
    }

    fn push(&mut self, mono: &[f32]) {
        for &x in mono {
            self.aa_lp.0 += self.aa_a * (x - self.aa_lp.0);
            self.aa_lp.1 += self.aa_a * (self.aa_lp.0 - self.aa_lp.1);
            self.decim_phase += 1;
            if self.decim_phase >= self.decim {
                self.decim_phase = 0;
                self.buf.push(self.aa_lp.1);
                if self.buf.len() >= KEY_N {
                    self.process_frame();
                    self.buf.drain(..KEY_HOP);
                    self.decim_total += KEY_HOP;
                }
            }
        }
    }

    fn process_frame(&mut self) {
        for (dst, (&b, &w)) in self.input.iter_mut().zip(self.buf.iter().zip(&self.window)) {
            *dst = b * w;
        }
        if self.fft.process_with_scratch(&mut self.input, &mut self.spectrum, &mut self.scratch).is_err() {
            return;
        }
        let bin_hz = self.decim_sr / KEY_N as f64;
        let lo_bin = ((65.0 / bin_hz).floor() as usize).max(2);
        let hi_bin = ((2200.0 / bin_hz).ceil() as usize).min(self.spectrum.len().saturating_sub(2));
        if hi_bin <= lo_bin + 2 {
            return;
        }

        // Measure spectral flatness (tonality vs percussive noise) over 150..2200 Hz.
        let flat_lo = ((150.0 / bin_hz).floor() as usize).max(lo_bin);
        let (mut log_sum, mut lin_sum, mut cnt) = (0.0f64, 0.0f64, 0usize);
        for c in &self.spectrum[flat_lo..=hi_bin] {
            let p = (c.re as f64 * c.re as f64 + c.im as f64 * c.im as f64) + 1e-18;
            log_sum += p.ln();
            lin_sum += p;
            cnt += 1;
        }
        let flatness = if cnt > 0 && lin_sum > 1e-15 {
            (log_sum / cnt as f64).exp() / (lin_sum / cnt as f64)
        } else {
            1.0
        };
        // Suppress percussive/noisy frames while keeping tonal pads, leads, and basslines.
        let tonal_w = (1.0 - flatness * 2.2).clamp(0.05, 1.0);

        let mag = |b: usize| (self.spectrum[b].re as f64).hypot(self.spectrum[b].im as f64);
        let mut frame_c = [0.0f32; 12];
        for b in lo_bin..=hi_bin {
            let m = mag(b);
            let ml = mag(b - 1);
            let mr = mag(b + 1);
            // Local spectral peak picking + quadratic frequency interpolation.
            if m <= ml || m < mr || m < 1e-6 {
                continue;
            }
            let denom = ml - 2.0 * m + mr;
            let delta = if denom.abs() > 1e-12 { (0.5 * (ml - mr) / denom).clamp(-0.5, 0.5) } else { 0.0 };
            let freq = (b as f64 + delta) * bin_hz;
            if !(65.0..=2200.0).contains(&freq) {
                continue;
            }
            let w = (1.0 + 15.0 * m).ln() * tonal_w;
            let midi = 69.0 + 12.0 * (freq / 440.0).log2();
            // 36-bin (1/3 semitone) accumulation for tuning compensation.
            let fine_bin = ((midi * 3.0).round() as i32).rem_euclid(36) as usize;
            self.fine_chroma[fine_bin] += w;
            let pc = (midi.round() as i32).rem_euclid(12) as usize;
            frame_c[pc] += w as f32;
        }
        let center_ms = (self.decim_total as f64 + KEY_N as f64 * 0.5) * 1000.0 / self.decim_sr;
        self.frame_chromas.push((center_ms, frame_c));
    }

    fn finish(self, n: usize) -> KeyOutput {
        if n < KEY_N || self.fine_chroma.iter().sum::<f64>() <= 1e-9 {
            return KeyOutput { camelot: "8A".to_owned(), confidence: 0.0, frame_chromas: self.frame_chromas };
        }
        // Estimate tuning offset among the 3 third-semitone sub-bins (0 = A440, 1 = +33c, 2 = -33c).
        let mut sub_energy = [0.0f64; 3];
        for i in 0..36 {
            sub_energy[i % 3] += self.fine_chroma[i];
        }
        let best_sub = (0..3).max_by(|&a, &b| sub_energy[a].total_cmp(&sub_energy[b])).unwrap_or(0);
        let mut chroma = [0.0f64; 12];
        for (pc, dst) in chroma.iter_mut().enumerate() {
            let center = (pc * 3 + best_sub) % 36;
            let left = (center + 35) % 36;
            let right = (center + 1) % 36;
            *dst = self.fine_chroma[center] + 0.35 * (self.fine_chroma[left] + self.fine_chroma[right]);
        }

        // Temperley profiles (well-calibrated for modern electronic / pop / minor tracks).
        const MAJOR: [f64; 12] = [5.0, 2.0, 3.5, 2.0, 4.5, 4.0, 2.0, 4.5, 2.0, 3.5, 1.5, 4.0];
        const MINOR: [f64; 12] = [5.0, 2.0, 3.5, 4.5, 2.0, 4.0, 2.0, 4.5, 3.5, 2.0, 1.5, 4.0];
        const CAMELOT_MAJOR: [&str; 12] = ["8B", "3B", "10B", "5B", "12B", "7B", "2B", "9B", "4B", "11B", "6B", "1B"];
        const CAMELOT_MINOR: [&str; 12] = ["5A", "12A", "7A", "2A", "9A", "4A", "11A", "6A", "1A", "8A", "3A", "10A"];

        let mut scores: Vec<(&str, usize, bool, f64)> = Vec::with_capacity(24);
        for root in 0..12 {
            scores.push((CAMELOT_MAJOR[root], root, true, correlate(&chroma, &MAJOR, root)));
            scores.push((CAMELOT_MINOR[root], root, false, correlate(&chroma, &MINOR, root)));
        }
        scores.sort_by(|a, b| b.3.total_cmp(&a.3));
        let top = scores[0];
        // Best runner-up excluding the relative major/minor (same Camelot number).
        let top_num = &top.0[..top.0.len() - 1];
        let runner = scores
            .iter()
            .skip(1)
            .find(|s| &s.0[..s.0.len() - 1] != top_num)
            .map_or(0.0, |s| s.3);
        let confidence = ((top.3 - runner) / 0.35).clamp(0.0, 1.0) as f32;
        KeyOutput { camelot: top.0.to_owned(), confidence, frame_chromas: self.frame_chromas }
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

    // Every beat has a heavy low note 150 ms in and a loud offbeat hat.
    // Change only how often the sharp opening drum comes back.
    fn delayed_bass_phase(every: usize) -> f32 {
        let sr = 44_100;
        let beat = 60.0 / 138.0;
        let lead = 0.13;
        let pcm: Vec<_> = (0..sr * 35)
            .map(|i| {
                let t = i as f32 / sr as f32 - lead;
                if t < 0.0 {
                    return 0.0;
                }
                let x = t % beat;
                let click = |t: f32| (-t * 300.0).exp() * (2.0 * PI * 3400.0 * t).sin();
                let kick = if ((t / beat) as usize).is_multiple_of(every) {
                    0.3 * click(x) + 0.5 * (-x * 28.0).exp() * (2.0 * PI * (180.0 - 900.0 * x) * x).sin()
                } else {
                    0.0
                };
                let bass = (x - 0.15).max(0.0);
                let hat = (x - beat * 0.5).max(0.0);
                kick + 0.8 * (-bass * 16.0).exp() * (2.0 * PI * 55.0 * bass).sin() + 0.55 * click(hat)
            })
            .collect();
        let a = analyze(&pcm, sr);
        assert!((a.bpm - 138.0).abs() < 0.01, "{}", a.bpm);
        (a.anchor_ms - lead * 1000.0 + beat * 500.0).rem_euclid(beat * 1000.0) - beat * 500.0
    }

    #[test]
    fn a_sparse_accent_does_not_pull_the_grid_off_the_steady_bass_drum() {
        let phase = delayed_bass_phase(4);
        assert!((phase - 150.0).abs() < 5.0, "grid moved to the accent: {phase} ms");
    }

    #[test]
    fn kick_attack_sets_the_beat_even_when_the_bass_hits_later() {
        let phase = delayed_bass_phase(1);
        assert!(phase.abs() < 5.0, "kick displaced by {phase} ms");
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

    /// Tempo candidates of each file in `YTM_DJ_RAW` (mono 44.1 kHz f32le), as the kick
    /// and full onset streams pulse at them.
    #[test]
    #[ignore]
    fn tempo_candidates_of_files() {
        for path in std::env::var("YTM_DJ_RAW").expect("set YTM_DJ_RAW").split(',') {
            let bytes = std::fs::read(path).unwrap();
            let pcm: Vec<f32> = bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
            let mut o = OnsetLevels::new(44_100);
            o.push(&pcm);
            let s = o.finish_streams();
            let mut scan: Vec<(f64, f64, f64)> = Vec::new();
            let mut bpm = 75.0;
            while bpm <= 185.0 {
                scan.push((bpm, tempo_strength(&s.kick_coinc, s.hz, bpm), tempo_strength(&s.full, s.hz, bpm)));
                bpm += 0.25;
            }
            let mut by_kick = scan.clone();
            by_kick.sort_by(|a, b| b.1.total_cmp(&a.1));
            let mut by_full = scan.clone();
            by_full.sort_by(|a, b| b.2.total_cmp(&a.2));
            let (got, _, _) = beat_grid_v3(&s);
            println!("{path}: picked {got:.2}");
            println!("  kick: {}", by_kick.iter().take(8).map(|c| format!("{:.2}={:.3}", c.0, c.1)).collect::<Vec<_>>().join(" "));
            println!("  full: {}", by_full.iter().take(8).map(|c| format!("{:.2}={:.3}", c.0, c.2)).collect::<Vec<_>>().join(" "));
        }
    }

    /// Where each onset stream's energy falls in the beat against the grid's anchor, for
    /// each file in `YTM_DJ_RAW`: 48 bins from the anchor on, each a share of the peak (0..9).
    #[test]
    #[ignore]
    fn beat_profiles_of_files() {
        for path in std::env::var("YTM_DJ_RAW").expect("set YTM_DJ_RAW").split(',') {
            let bytes = std::fs::read(path).unwrap();
            let pcm: Vec<f32> = bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
            let a = analyze(&pcm, 44_100);
            let mut o = OnsetLevels::new(44_100);
            o.push(&pcm);
            let s = o.finish_streams();
            let beat = a.beat_ms();
            println!("{path}: {:.3} BPM anchor {:.1} conf {:.2} beat {:.1} ms (bin {:.1} ms)", a.bpm, a.anchor_ms, a.grid_confidence, beat, beat / 48.0);
            for (name, sig) in [("sub ", &s.sub), ("kick", &s.kick_coinc), ("full", &s.full)] {
                let mut h = [0.0f64; 48];
                for (i, &v) in sig.iter().enumerate() {
                    let t = (i as f64 + 0.5) / s.hz as f64 * 1000.0;
                    let ph = (t - a.anchor_ms as f64 + beat / 96.0).rem_euclid(beat) / beat;
                    h[((ph * 48.0) as usize).min(47)] += v as f64;
                }
                let mx = h.iter().copied().fold(0.0, f64::max).max(1e-9);
                println!("  {name} {}", h.iter().map(|v| char::from(b'0' + (v / mx * 9.0).round() as u8)).collect::<String>());
            }
            println!("  grid sections: {}", a.grid_sections.iter().map(|g| format!("{:+.0}/{:.1}", g.offset_ms, g.clarity)).collect::<Vec<_>>().join(" "));
            for (name, sig) in [("sub ", &s.sub), ("kick", &s.kick_coinc), ("full", &s.full)] {
                let mut secs = Vec::new();
                let mut from = 0.0;
                while from + beat * 16.0 <= a.duration_ms as f64 {
                    let (at, c, _) = fold_peak_with_margin(sig, s.hz, beat, from, from + beat * CONFIDENCE_SECTION_BEATS);
                    let off = (at - 3.0 - a.anchor_ms as f64 + beat / 2.0).rem_euclid(beat) - beat / 2.0;
                    secs.push(format!("{off:+.0}/{c:.1}"));
                    from += beat * CONFIDENCE_SECTION_BEATS;
                }
                println!("  {name} sections: {}", secs.join(" "));
            }
        }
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
            key_confidence: 0.8,
            phrase_confidence: Vec::new(),
            bars: Vec::new(),
            grid_sections: Vec::new(),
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
