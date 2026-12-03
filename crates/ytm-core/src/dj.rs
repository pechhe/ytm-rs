//! Spotify-style DJ Mixing engine: fast local track analysis (BPM, beat grid,
//! Camelot musical key, intro/outro cues), per-deck transition DSP (bass swap,
//! HPF/LPF filter sweeps, equal-power club curves), beat-matched transition
//! planning, and harmonic + BPM queue/playlist ordering.

use std::f32::consts::{FRAC_PI_2, PI};

use realfft::RealFftPlanner;
use serde::{Deserialize, Serialize};

use crate::library_db::{DjAnalysis, TrackRecord};
use crate::smart_playlist::{camelot_compatible, parse_camelot};

/// Spotify-Mix-inspired DJ transition style.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DjPreset {
    /// Smooth beat-matched bass swap + equal-power blend.
    #[default]
    Blend = 0,
    /// Outgoing high-pass filter sweep + incoming low-pass open.
    Rise = 1,
    /// Warm equal-power club fade with subtle low-end ducking.
    Fade = 2,
    /// Tight 4-bar phrase cut.
    QuickCut = 3,
}

impl DjPreset {
    pub const ALL: [Self; 4] = [Self::Blend, Self::Rise, Self::Fade, Self::QuickCut];

    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Rise,
            2 => Self::Fade,
            3 => Self::QuickCut,
            _ => Self::Blend,
        }
    }

    pub fn as_u8(self) -> u8 {
        self as u8
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Blend => "Blend (Bass Swap)",
            Self::Rise => "Rise (Filter Sweep)",
            Self::Fade => "Club Fade",
            Self::QuickCut => "Quick Cut",
        }
    }
}

/// Planned DJ transition between an outgoing track A and incoming track B.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DjTransitionPlan {
    pub preset: DjPreset,
    /// Transition length in milliseconds (phrase-aligned when beat-matched).
    pub transition_ms: u32,
    /// Temporary pitch-preserving tempo ratio for deck B (1.0 when unmatched).
    pub incoming_tempo_ratio: f32,
    /// Micro-seek offset (ms) on deck B to phase-align downbeats.
    pub phase_nudge_ms: u32,
    /// Whether the two tracks were beat-matched (within +/-10% BPM after half/double time).
    pub beat_matched: bool,
    /// Whether Camelot keys are harmonically compatible.
    pub harmonic_match: bool,
}

impl DjTransitionPlan {
    pub fn summary(&self) -> String {
        format!(
            "{} · {}ms · ratio {:.3} · nudge {}ms · beat={} · harmonic={}",
            self.preset.label(),
            self.transition_ms,
            self.incoming_tempo_ratio,
            self.phase_nudge_ms,
            self.beat_matched,
            self.harmonic_match,
        )
    }
}

/// Compute the best BPM ratio aligning `incoming_bpm` to `outgoing_bpm`,
/// considering 0.5x (half-time), 1.0x, and 2.0x (double-time).
pub fn best_bpm_ratio(outgoing_bpm: f32, incoming_bpm: f32) -> f32 {
    if outgoing_bpm <= 1.0 || incoming_bpm <= 1.0 {
        return 1.0;
    }
    let candidates = [
        outgoing_bpm / incoming_bpm,
        outgoing_bpm / (incoming_bpm * 2.0),
        outgoing_bpm / (incoming_bpm * 0.5),
    ];
    candidates
        .into_iter()
        .min_by(|a, b| (a - 1.0).abs().total_cmp(&(b - 1.0).abs()))
        .unwrap_or(1.0)
}

/// Plan a DJ transition between two tracks.
pub fn plan_transition(
    outgoing: Option<&DjAnalysis>,
    incoming: Option<&DjAnalysis>,
    requested_preset: DjPreset,
    base_crossfade_ms: u32,
) -> DjTransitionPlan {
    let base_ms = base_crossfade_ms.clamp(3_000, 16_000);
    let (Some(out_a), Some(in_b)) = (outgoing, incoming) else {
        let transition_ms = if requested_preset == DjPreset::QuickCut { base_ms.min(4_000) } else { base_ms };
        return DjTransitionPlan {
            preset: requested_preset,
            transition_ms,
            incoming_tempo_ratio: 1.0,
            phase_nudge_ms: 0,
            beat_matched: false,
            harmonic_match: false,
        };
    };

    let ratio = best_bpm_ratio(out_a.bpm, in_b.bpm);
    let delta = (ratio - 1.0).abs();
    let harmonic_match = camelot_compatible(&out_a.musical_key, &in_b.musical_key);

    if delta <= 0.10 {
        // Beat-matchable: align transition length to 4-bar (QuickCut) or 8-bar phrase.
        let beat_ms = 60_000.0 / out_a.bpm.clamp(60.0, 200.0);
        let bars = if requested_preset == DjPreset::QuickCut { 4.0 } else { 8.0 };
        let phrase_ms = (beat_ms * 4.0 * bars).round().clamp(3_500.0, 16_000.0) as u32;
        let beat_period = beat_ms.max(250.0);
        let phase_diff = (in_b.beat_offset_ms - out_a.beat_offset_ms).rem_euclid(beat_period);
        let phase_nudge_ms = if phase_diff < beat_period * 0.5 {
            phase_diff.round() as u32
        } else {
            0
        };
        DjTransitionPlan {
            preset: requested_preset,
            transition_ms: phrase_ms,
            incoming_tempo_ratio: ratio.clamp(0.90, 1.10),
            phase_nudge_ms,
            beat_matched: true,
            harmonic_match,
        }
    } else {
        // BPMs too far apart: fall back to clean filter sweep (Rise) without pitch/tempo warp.
        DjTransitionPlan {
            preset: if requested_preset == DjPreset::QuickCut { DjPreset::QuickCut } else { DjPreset::Rise },
            transition_ms: base_ms.min(8_000),
            incoming_tempo_ratio: 1.0,
            phase_nudge_ms: 0,
            beat_matched: false,
            harmonic_match,
        }
    }
}

/// Zero-allocation per-deck DJ transition DSP filter (runs inline inside Meter<S>).
/// Uses lightweight per-channel 1-pole crossover & resonant filter sweep so outgoing
/// and incoming tracks blend with clean bass separation and equal-power gain.
pub struct DjDeckFilter {
    sample_rate: f32,
    /// 200 Hz low-pass state per channel (max 8 channels) for bass/high band split.
    lp_bass: [f32; 8],
    /// Swept filter state per channel for Rise preset.
    sweep_lp: [f32; 8],
    bass_alpha: f32,
}

impl DjDeckFilter {
    pub fn new(sample_rate: u32) -> Self {
        let sr = (sample_rate.max(8_000)) as f32;
        let bass_alpha = one_pole_alpha(200.0, sr);
        Self {
            sample_rate: sr,
            lp_bass: [0.0; 8],
            sweep_lp: [0.0; 8],
            bass_alpha,
        }
    }

    /// Process one sample during a DJ transition.
    /// `progress` runs 0.0 -> 1.0 over the transition window.
    /// `incoming` = true for Deck B fading in, false for Deck A fading out.
    #[inline]
    pub fn process(&mut self, sample: f32, channel: usize, progress: f32, incoming: bool, preset: DjPreset) -> f32 {
        let ch = channel.min(7);
        let t = progress.clamp(0.0, 1.0);

        // Split sample into low (<200 Hz) and mid/high (>=200 Hz) bands.
        let lp = self.lp_bass[ch] + self.bass_alpha * (sample - self.lp_bass[ch]);
        self.lp_bass[ch] = lp;
        let low = lp;
        let high = sample - lp;

        match preset {
            DjPreset::Blend | DjPreset::QuickCut => {
                // Equal-power curve for highs; crisp bass swap across t = 0.42..0.58
                // so kick drums never double up in the low end.
                let high_gain = if incoming { (t * FRAC_PI_2).sin() } else { (t * FRAC_PI_2).cos() };
                let swap = ((t - 0.42) / 0.16).clamp(0.0, 1.0);
                let low_gain = if incoming { swap * high_gain.max(swap) } else { (1.0 - swap) * high_gain.max(1.0 - swap) };
                low * low_gain + high * high_gain
            }
            DjPreset::Rise => {
                if !incoming {
                    // Outgoing deck: sweep high-pass filter from 60 Hz -> 2600 Hz while fading out.
                    let cutoff = 60.0 * (2600.0_f32 / 60.0).powf(t);
                    let a = one_pole_alpha(cutoff, self.sample_rate);
                    self.sweep_lp[ch] += a * (sample - self.sweep_lp[ch]);
                    let hp = sample - self.sweep_lp[ch];
                    hp * (t * FRAC_PI_2).cos()
                } else {
                    // Incoming deck: open low-pass filter from 700 Hz -> 18 kHz while fading in.
                    let cutoff = 700.0 * (18_000.0_f32 / 700.0).powf(t);
                    let a = one_pole_alpha(cutoff, self.sample_rate);
                    self.sweep_lp[ch] += a * (sample - self.sweep_lp[ch]);
                    self.sweep_lp[ch] * (t * FRAC_PI_2).sin()
                }
            }
            DjPreset::Fade => {
                // Smooth equal-power fade with gentle outgoing bass duck in second half.
                let g = if incoming { (t * FRAC_PI_2).sin() } else { (t * FRAC_PI_2).cos() };
                let low_g = if incoming { g } else { g * (1.0 - 0.65 * t) };
                low * low_g + high * g
            }
        }
    }
}

#[inline]
fn one_pole_alpha(cutoff_hz: f32, sample_rate: f32) -> f32 {
    let fc = cutoff_hz.clamp(20.0, sample_rate * 0.45);
    let x = (-2.0 * PI * fc / sample_rate).exp();
    (1.0 - x).clamp(0.0, 1.0)
}

/// Analyze mono PCM samples for BPM, beat phase offset, Camelot key, and intro/outro cues.
pub fn analyze_mono(mono: &[f32], sample_rate: u32, total_duration_ms: f32) -> DjAnalysis {
    let (bpm, beat_offset_ms) = estimate_bpm_and_offset(mono, sample_rate);
    let musical_key = estimate_camelot_key(mono, sample_rate);
    let (intro_cue_ms, outro_cue_ms) = estimate_cues(mono, sample_rate, total_duration_ms);
    DjAnalysis {
        bpm,
        musical_key,
        beat_offset_ms,
        intro_cue_ms,
        outro_cue_ms,
    }
}

/// Estimate BPM (normalized to 80..165 BPM) and beat grid phase offset via onset flux autocorrelation.
fn estimate_bpm_and_offset(mono: &[f32], sample_rate: u32) -> (f32, f32) {
    let hop = ((sample_rate as usize) / 100).max(1); // ~10 ms frames (100 Hz onset envelope)
    let hop_hz = sample_rate as f32 / hop as f32;
    let n_frames = mono.len() / hop;
    if n_frames < 200 {
        return (120.0, 0.0);
    }

    // Compute short-time RMS energy and half-wave rectified onset flux.
    let mut energy = Vec::with_capacity(n_frames);
    for i in 0..n_frames {
        let slice = &mono[i * hop..(i + 1) * hop];
        let rms = (slice.iter().map(|s| s * s).sum::<f32>() / hop as f32).sqrt();
        energy.push(rms);
    }
    let mut flux = vec![0.0f32; n_frames];
    for i in 1..n_frames {
        let diff = energy[i] - energy[i - 1];
        if diff > 0.0 {
            flux[i] = diff;
        }
    }
    // Subtract local mean to emphasize transient peaks.
    let mean = flux.iter().sum::<f32>() / n_frames as f32;
    for x in &mut flux {
        *x = (*x - mean).max(0.0);
    }

    // Autocorrelation across lags corresponding to 75..175 BPM.
    let min_lag = ((60.0 / 175.0) * hop_hz).floor().max(1.0) as usize;
    let max_lag = ((60.0 / 75.0) * hop_hz).ceil().min((n_frames / 2) as f32) as usize;
    if max_lag <= min_lag + 2 {
        return (120.0, 0.0);
    }

    let mut scores = vec![0.0f32; max_lag + 1];
    for lag in min_lag..=max_lag {
        let mut sum = 0.0f32;
        for i in 0..(n_frames - lag) {
            sum += flux[i] * flux[i + lag];
        }
        // Slight perceptual prior favoring 105..140 BPM to discourage octave errors.
        let cand_bpm = 60.0 * hop_hz / lag as f32;
        let prior = (-0.5 * ((cand_bpm - 122.0) / 38.0).powi(2)).exp();
        scores[lag] = sum * (0.7 + 0.3 * prior);
    }

    let mut best_lag = min_lag;
    let mut best_score = -1.0f32;
    for (lag, &sc) in scores.iter().enumerate().take(max_lag + 1).skip(min_lag) {
        if sc > best_score {
            best_score = sc;
            best_lag = lag;
        }
    }

    // Parabolic refinement around peak lag.
    let refined_lag = if best_lag > min_lag && best_lag < max_lag {
        let y0 = scores[best_lag - 1];
        let y1 = scores[best_lag];
        let y2 = scores[best_lag + 1];
        let denom = y0 - 2.0 * y1 + y2;
        if denom.abs() > 1e-9 {
            best_lag as f32 + 0.5 * (y0 - y2) / denom
        } else {
            best_lag as f32
        }
    } else {
        best_lag as f32
    };

    let mut bpm = 60.0 * hop_hz / refined_lag.max(1.0);
    while bpm < 80.0 {
        bpm *= 2.0;
    }
    while bpm > 165.0 {
        bpm *= 0.5;
    }

    // Find best beat grid phase offset within one beat period.
    let period = (60.0 * hop_hz / bpm).round().max(1.0) as usize;
    let mut best_phase = 0usize;
    let mut best_phase_score = -1.0f32;
    for phase in 0..period {
        let mut s = 0.0f32;
        let mut idx = phase;
        while idx < n_frames {
            s += flux[idx];
            idx += period;
        }
        if s > best_phase_score {
            best_phase_score = s;
            best_phase = phase;
        }
    }
    let beat_offset_ms = (best_phase as f32 / hop_hz) * 1000.0;
    ((bpm * 10.0).round() / 10.0, beat_offset_ms)
}

/// Estimate musical key using FFT chromagram + Krumhansl-Schmuckler key profiles,
/// mapped directly to Camelot Wheel notation ("1A".."12B").
fn estimate_camelot_key(mono: &[f32], sample_rate: u32) -> String {
    const FFT_SIZE: usize = 4096;
    if mono.len() < FFT_SIZE {
        return "8A".to_owned();
    }
    let mut planner = RealFftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(FFT_SIZE);
    let mut input = vec![0.0f32; FFT_SIZE];
    let mut spectrum = fft.make_output_vec();
    let mut scratch = fft.make_scratch_vec();
    let window: Vec<f32> = (0..FFT_SIZE).map(|i| 0.5 * (1.0 - (2.0 * PI * i as f32 / FFT_SIZE as f32).cos())).collect();

    let mut chroma = [0.0f64; 12];
    let step = (mono.len().saturating_sub(FFT_SIZE) / 32).max(FFT_SIZE / 2);
    let bin_hz = sample_rate as f64 / FFT_SIZE as f64;
    let mut pos = 0usize;
    while pos + FFT_SIZE <= mono.len() {
        for i in 0..FFT_SIZE {
            input[i] = mono[pos + i] * window[i];
        }
        if fft.process_with_scratch(&mut input, &mut spectrum, &mut scratch).is_ok() {
            for (bin, c) in spectrum.iter().enumerate().skip(1) {
                let freq = bin as f64 * bin_hz;
                if !(65.0..=2000.0).contains(&freq) {
                    continue;
                }
                let mag = (c.re as f64).hypot(c.im as f64);
                let midi = 69.0 + 12.0 * (freq / 440.0).log2();
                let pc = (midi.round() as i32).rem_euclid(12) as usize;
                chroma[pc] += mag;
            }
        }
        pos += step;
    }

    // Krumhansl-Schmuckler major & minor pitch-class profiles (starting at C = 0).
    const MAJOR: [f64; 12] = [6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88];
    const MINOR: [f64; 12] = [6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17];
    // Camelot codes indexed by pitch class 0..12 (C, C#, D, D#, E, F, F#, G, G#, A, A#, B).
    const CAMELOT_MAJOR: [&str; 12] = ["8B", "3B", "10B", "5B", "12B", "7B", "2B", "9B", "4B", "11B", "6B", "1B"];
    const CAMELOT_MINOR: [&str; 12] = ["5A", "12A", "7A", "2A", "9A", "4A", "11A", "6A", "1A", "8A", "3A", "10A"];

    let mut best_code = "8A";
    let mut best_corr = f64::NEG_INFINITY;
    for root in 0..12 {
        let corr_maj = correlate(&chroma, &MAJOR, root);
        if corr_maj > best_corr {
            best_corr = corr_maj;
            best_code = CAMELOT_MAJOR[root];
        }
        let corr_min = correlate(&chroma, &MINOR, root);
        if corr_min > best_corr {
            best_corr = corr_min;
            best_code = CAMELOT_MINOR[root];
        }
    }
    best_code.to_owned()
}

fn correlate(chroma: &[f64; 12], profile: &[f64; 12], root: usize) -> f64 {
    let mut dot = 0.0;
    let mut norm_c = 0.0;
    let mut norm_p = 0.0;
    for i in 0..12 {
        let c = chroma[(i + root) % 12];
        let p = profile[i];
        dot += c * p;
        norm_c += c * c;
        norm_p += p * p;
    }
    if norm_c <= 1e-12 || norm_p <= 1e-12 {
        0.0
    } else {
        dot / (norm_c.sqrt() * norm_p.sqrt())
    }
}

fn estimate_cues(mono: &[f32], sample_rate: u32, total_duration_ms: f32) -> (f32, f32) {
    let win = (sample_rate as usize / 4).max(1); // 250 ms windows
    let n = mono.len() / win;
    if n < 4 {
        return (0.0, (total_duration_ms - 8_000.0).max(0.0));
    }
    let levels: Vec<f32> = (0..n)
        .map(|i| {
            let s = &mono[i * win..(i + 1) * win];
            (s.iter().map(|x| x * x).sum::<f32>() / win as f32).sqrt()
        })
        .collect();
    let peak = levels.iter().copied().fold(0.0f32, f32::max);
    let thresh = peak * 0.25;
    let intro_idx = levels.iter().position(|&l| l >= thresh).unwrap_or(0);
    let intro_cue_ms = (intro_idx as f32 * 250.0).min(12_000.0);
    let outro_cue_ms = (total_duration_ms - 10_000.0).max(intro_cue_ms);
    (intro_cue_ms, outro_cue_ms)
}

/// Reorder tracks for a smooth DJ Mix set using Camelot harmonic compatibility + BPM proximity.
pub fn order_for_dj_mix(tracks: &[TrackRecord]) -> Vec<TrackRecord> {
    if tracks.len() <= 2 {
        return tracks.to_vec();
    }
    let mut remaining: Vec<TrackRecord> = tracks.to_vec();
    // Start with the first analyzed track (or track 0) as anchor.
    let start_idx = remaining.iter().position(|t| t.bpm.is_some()).unwrap_or(0);
    let mut ordered = Vec::with_capacity(tracks.len());
    ordered.push(remaining.remove(start_idx));

    while !remaining.is_empty() {
        let prev = ordered.last().unwrap();
        let best_idx = remaining
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| transition_compatibility(prev, a).total_cmp(&transition_compatibility(prev, b)))
            .map(|(i, _)| i)
            .unwrap_or(0);
        ordered.push(remaining.remove(best_idx));
    }
    ordered
}

/// Pairwise DJ transition score between consecutive tracks (higher = smoother mix).
pub fn transition_compatibility(a: &TrackRecord, b: &TrackRecord) -> f32 {
    let mut score = 0.0f32;
    if let (Some(ba), Some(bb)) = (a.bpm, b.bpm) {
        let diff = (best_bpm_ratio(ba, bb) - 1.0).abs();
        // Up to +50 pts for tight BPM match (<=10%).
        score += (1.0 - (diff / 0.15).min(1.0)) * 50.0;
    }
    if let (Some(ka), Some(kb)) = (a.musical_key.as_deref(), b.musical_key.as_deref())
        && let (Some((na, ma)), Some((nb, mb))) = (parse_camelot(ka), parse_camelot(kb))
    {
        let step = (na as i16 - nb as i16).rem_euclid(12);
        let dist = step.min(12 - step);
        if na == nb && ma == mb {
            score += 50.0;
        } else if camelot_compatible(ka, kb) {
            score += 42.0;
        } else if ma == mb && dist == 2 {
            score += 18.0;
        }
    }
    score
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_synthetic_128_bpm_click_track() {
        let sr = 44_100u32;
        let secs = 12usize;
        let mut pcm = vec![0.0f32; sr as usize * secs];
        let beat_samples = (sr as f32 * 60.0 / 128.0) as usize;
        let mut pos = 0usize;
        while pos + 400 < pcm.len() {
            for i in 0..400 {
                let env = (-(i as f32) / 100.0).exp();
                pcm[pos + i] = env * (2.0 * PI * 60.0 * i as f32 / sr as f32).sin();
            }
            pos += beat_samples;
        }
        let analysis = analyze_mono(&pcm, sr, (secs * 1000) as f32);
        assert!((analysis.bpm - 128.0).abs() < 2.0, "expected ~128 BPM, got {}", analysis.bpm);
    }

    #[test]
    fn transition_plan_beat_matches_close_bpm_and_falls_back_for_far_bpm() {
        let a = DjAnalysis { bpm: 124.0, musical_key: "8A".into(), beat_offset_ms: 10.0, intro_cue_ms: 0.0, outro_cue_ms: 180_000.0 };
        let b_close = DjAnalysis { bpm: 128.0, musical_key: "9A".into(), beat_offset_ms: 40.0, intro_cue_ms: 0.0, outro_cue_ms: 180_000.0 };
        let plan = plan_transition(Some(&a), Some(&b_close), DjPreset::Blend, 8_000);
        assert!(plan.beat_matched);
        assert!(plan.harmonic_match);
        assert!((plan.incoming_tempo_ratio - (124.0 / 128.0)).abs() < 0.01);

        let b_far = DjAnalysis { bpm: 92.0, musical_key: "2B".into(), beat_offset_ms: 0.0, intro_cue_ms: 0.0, outro_cue_ms: 180_000.0 };
        let fallback = plan_transition(Some(&a), Some(&b_far), DjPreset::Blend, 8_000);
        assert!(!fallback.beat_matched);
        assert_eq!(fallback.preset, DjPreset::Rise);
        assert_eq!(fallback.incoming_tempo_ratio, 1.0);
    }

    #[test]
    fn dj_mix_ordering_groups_harmonic_and_close_bpm_tracks() {
        let mk = |id: &str, bpm: f32, key: &str| TrackRecord {
            video_id: id.into(),
            title: id.into(),
            artist: "DJ".into(),
            album: None,
            duration_secs: Some(200),
            art_url: None,
            is_upload: false,
            liked_at: None,
            loved_at: None,
            first_seen_at: 0,
            play_count: 0,
            skip_count: 0,
            last_played_at: None,
            release_year: None,
            bpm: Some(bpm),
            musical_key: Some(key.into()),
            beat_offset_ms: None,
            outro_cue_ms: None,
            intro_cue_ms: None,
            source: "ytm".into(),
            spotify_uri: None,
            first_played_at: None,
            album_id: None,
        };
        let tracks = vec![mk("t1", 124.0, "8A"), mk("t2", 95.0, "2B"), mk("t3", 126.0, "9A")];
        let ordered = order_for_dj_mix(&tracks);
        assert_eq!(ordered[0].video_id, "t1");
        assert_eq!(ordered[1].video_id, "t3");
        assert_eq!(ordered[2].video_id, "t2");
    }
}
