//! A transition between two songs: how it's set (length, volume, EQ and filter lanes,
//! beatmatching), the candidate-search Auto DJ optimizer that evaluates phrase pairs,
//! techniques, bass/vocal/harmonic/energy curves and tempo policies, and the automation
//! curves the mixer follows (and the editor draws).

use std::f32::consts::FRAC_PI_2;

use serde::{Deserialize, Serialize};

use super::analysis::{Band, TrackAnalysis};
use crate::smart_playlist::{camelot_compatible, parse_camelot};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Preset {
    /// Picked from both songs by the candidate-search optimizer (`auto_plan`).
    #[default]
    Auto,
    Fade,
    Rise,
    Blend,
    Wave,
    Cut,
    /// A lane changed by hand.
    Custom,
    /// The next song comes in a band at a time: hats, then mids, then the bass.
    Layer,
    /// This song's last beat thrown into an echo that rings out over the next.
    Echo,
    /// This song loops ever shorter into the next one's first beat.
    Roll,
}

impl Preset {
    /// The ones offered, in order.
    pub const SHOWN: [Self; 9] = [Self::Auto, Self::Blend, Self::Layer, Self::Wave, Self::Rise, Self::Echo, Self::Roll, Self::Fade, Self::Cut];
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum VolumeLane {
    /// The next song comes up over the first quarter, both play, and this one goes over
    /// the last quarter.
    #[default]
    Overlap,
    /// Equal-power crossfade over the whole length.
    FadeOutIn,
    /// Straight over on the middle downbeat (incoming held until exact cut sample).
    Cut,
    /// Tempo-synced dotted-eighth echo tail on the outgoing track washing over the
    /// incoming track's exact downbeat entry.
    EchoOut,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EqLane {
    #[default]
    None,
    /// The next song comes in without its bass, which swaps over in one beat three
    /// quarters of the way through.
    BassSwap,
    /// The same, half way through.
    CenterBassSwap,
    /// The next song comes in a band at a time, as on a mixer's three EQ knobs: its
    /// highs ride over this song, the mids trade places half way, then the bass swaps.
    Layered,
    /// This song's bass is pulled a bar before the swap, and the next song's lands
    /// all at once on the one.
    BassDrop,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FilterLane {
    #[default]
    None,
    /// This song closes down to its lows as it goes.
    LowPassOut,
    /// The next song opens up from thin.
    HighPassIn,
    Both,
    /// This song thins away upward through a resonant high-pass once the bass has swapped.
    HighPassOut,
}

/// What's done to the outgoing song at the drop: where the bass swaps (half way with no
/// swap). From there on only the next song plays.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FxLane {
    #[default]
    None,
    /// Its last beat is thrown into a tempo-synced echo, which rings out over the next song.
    EchoThrow,
    /// It loops its last beat, then half of it, a quarter, an eighth, into the drop.
    Roll,
}

impl VolumeLane {
    pub const ALL: [Self; 4] = [Self::Overlap, Self::FadeOutIn, Self::Cut, Self::EchoOut];
}
impl EqLane {
    pub const ALL: [Self; 5] = [Self::None, Self::BassSwap, Self::CenterBassSwap, Self::Layered, Self::BassDrop];
}
impl FilterLane {
    pub const ALL: [Self; 5] = [Self::None, Self::LowPassOut, Self::HighPassIn, Self::Both, Self::HighPassOut];
}
impl FxLane {
    pub const ALL: [Self; 3] = [Self::None, Self::EchoThrow, Self::Roll];
}

/// Transition lengths offered, in bars.
pub const BAR_CHOICES: [u8; 4] = [4, 8, 16, 32];

/// Beatmatching stretches the next song only this far with constant stretch (10%).
pub const MAX_STRETCH: f64 = 0.10;
/// With a smooth two-deck tempo ramp, Auto can bridge slightly wider tempo gaps (12%).
pub const MAX_RAMP_STRETCH: f64 = 0.12;
/// Gaps at or below 2.5% (~0.4 semitones) use pure windowed-sinc varispeed (0.28 ms lock,
/// zero WSOLA transient smearing).
pub const VARISPEED_MAX_GAP: f64 = 0.025;

/// How a transition is set: what's saved for a pair of songs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TransitionSpec {
    pub preset: Preset,
    pub bars: u8,
    pub volume: VolumeLane,
    pub eq: EqLane,
    pub filter: FilterLane,
    pub beatmatch: bool,
    #[serde(default)]
    pub fx: FxLane,
}

impl Default for TransitionSpec {
    fn default() -> Self {
        Self { preset: Preset::Auto, bars: 16, volume: VolumeLane::Overlap, eq: EqLane::BassSwap, filter: FilterLane::None, beatmatch: true, fx: FxLane::None }
    }
}

impl TransitionSpec {
    /// A preset's lanes and length; Auto's come from the songs (`auto_plan`).
    pub fn preset(preset: Preset, beatmatch: bool) -> Self {
        let (bars, volume, eq, filter, fx) = match preset {
            Preset::Fade => (8, VolumeLane::FadeOutIn, EqLane::None, FilterLane::None, FxLane::None),
            Preset::Rise => (16, VolumeLane::FadeOutIn, EqLane::None, FilterLane::Both, FxLane::None),
            Preset::Blend => (16, VolumeLane::Overlap, EqLane::BassSwap, FilterLane::None, FxLane::None),
            Preset::Wave => (8, VolumeLane::Overlap, EqLane::CenterBassSwap, FilterLane::LowPassOut, FxLane::None),
            Preset::Cut => (4, VolumeLane::Cut, EqLane::None, FilterLane::None, FxLane::None),
            Preset::Layer => (32, VolumeLane::Overlap, EqLane::Layered, FilterLane::HighPassOut, FxLane::None),
            Preset::Echo => (16, VolumeLane::Overlap, EqLane::BassSwap, FilterLane::None, FxLane::EchoThrow),
            Preset::Roll => (16, VolumeLane::Overlap, EqLane::CenterBassSwap, FilterLane::None, FxLane::Roll),
            Preset::Auto | Preset::Custom => return Self { preset, beatmatch, ..Self::default() },
        };
        Self { preset, bars, volume, eq, filter, beatmatch, fx }
    }

    /// Both songs' beats play on top of each other somewhere in it (all but Cut and EchoOut).
    pub fn overlaps(&self) -> bool {
        !matches!(self.volume, VolumeLane::Cut | VolumeLane::EchoOut)
    }

    /// Where the outgoing song drops out for good (0..1), if an effect takes it out:
    /// where the bass swaps, half way with no swap or no overlap.
    pub fn drop_point(&self) -> Option<f32> {
        match self.fx {
            FxLane::None => None,
            // With no overlap the echo is the volume lane's own (`EchoOut`).
            FxLane::EchoThrow if !self.overlaps() => None,
            _ if !self.overlaps() => Some(0.5),
            _ => Some(swap_point(self.eq).unwrap_or(0.5)),
        }
    }

    /// The outgoing deck needs its echo and loop buffers.
    pub fn uses_fx_buffers(&self) -> bool {
        self.volume == VolumeLane::EchoOut || self.fx != FxLane::None
    }

    /// What Auto tells apart as one way of mixing: the lanes, whatever the length.
    fn mov(&self) -> (VolumeLane, EqLane, FilterLane, FxLane) {
        (self.volume, self.eq, self.filter, self.fx)
    }
}

/// A song's beat grid is trusted to line kicks up from this `grid_confidence` on.
pub const MIN_GRID_CONFIDENCE: f32 = 0.6;

/// Both songs' grids can be trusted to line their kicks up.
pub fn grids_trusted(out: &TrackAnalysis, inn: &TrackAnalysis) -> bool {
    out.grid_confidence >= MIN_GRID_CONFIDENCE && inn.grid_confidence >= MIN_GRID_CONFIDENCE
}

/// `plan` lines beats up where they can't be trusted to be where the grids say (only
/// when it was picked by hand: Auto doesn't), so the kicks may drift apart.
pub fn kicks_may_drift(plan: &Plan, out: &TrackAnalysis, inn: &TrackAnalysis) -> bool {
    let in_len = plan.len_ms * inn.bar_ms() / out.bar_ms().max(1.0);
    plan.spec.overlaps()
        && plan.spec.beatmatch
        && !(out.beats_trusted(plan.mix_out_ms, plan.mix_out_ms + plan.len_ms) && inn.beats_trusted(plan.mix_in_ms, plan.mix_in_ms + in_len))
}

/// Why Auto picked what it did, for tests and the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoReason {
    /// A song's beat grid can't be trusted: a phrase-aligned EchoOut or Cut with no overlapping beats.
    UncertainGrid,
    /// Tempos too far apart and keys that clash: EchoOut / Cut.
    FarAndClashing,
    /// Tempos far apart: tempo ramp or short EchoOut.
    FarTempo,
    /// Keys that clash: shorter filtered/bass-swapped blend or EchoOut.
    ClashingKeys,
    /// The next song starts in a breakdown: filtered in.
    Breakdown,
    /// Both bass-heavy: beatmatched bass swap blend.
    BothBassHeavy,
    Plain,
}

/// Per-term cost breakdown of the winning Auto transition candidate (lower = better).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PlanScore {
    pub total: f32,
    pub bass_clash: f32,
    pub vocal_clash: f32,
    pub harmonic_clash: f32,
    pub energy_dip: f32,
    pub stretch_cost: f32,
    pub position_cost: f32,
    pub phrase_bonus: f32,
}

/// The ratio that brings `incoming_bpm` to `outgoing_bpm`, allowing for half and double time.
pub fn best_bpm_ratio(outgoing_bpm: f32, incoming_bpm: f32) -> f32 {
    if outgoing_bpm <= 1.0 || incoming_bpm <= 1.0 {
        return 1.0;
    }
    [outgoing_bpm / incoming_bpm, outgoing_bpm / (incoming_bpm * 2.0), outgoing_bpm / (incoming_bpm * 0.5)]
        .into_iter()
        .min_by(|a, b| (a - 1.0).abs().total_cmp(&(b - 1.0).abs()))
        .unwrap_or(1.0)
}

/// Bass counts as heavy at this much of the song's usual (and of the mix's energy).
const BASS_HEAVY: f32 = 0.6;
const BASS_SHARE: f32 = 0.3;
/// An intro with this little of the song's usual bass is a breakdown.
const BREAKDOWN_BASS: f32 = 0.3;
/// Tempos further apart than this prefer a tempo ramp or EchoOut.
const FAR_TEMPO: f64 = 0.08;
/// What a blend without its beats lined up costs (see `auto_plan`'s stretch cost).
const UNMATCHED_COST: f32 = 0.95;

/// Local harmonic clash in `[0.0, 1.0]` (0 = harmonically seamless, 1 = dissonant clash).
/// Combines per-bar overlapping chroma cosine distance (shifted if varispeeded) with
/// Camelot compatibility weighted by key confidence.
fn harmonic_clash_score(
    out: &TrackAnalysis,
    inn: &TrackAnalysis,
    out_from: f64,
    out_to: f64,
    in_from: f64,
    in_to: f64,
    varispeed_semitones: f32,
) -> f32 {
    // 1. Local region chroma similarity (actual overlapping audio!).
    let chroma_clash = if let (Some(ca), Some(cb)) = (out.region_chroma(out_from, out_to), inn.region_chroma(in_from, in_to)) {
        // Rotate incoming chroma by varispeed pitch shift (interpolated across semitones).
        let shift = varispeed_semitones.rem_euclid(12.0);
        let lo = shift.floor() as usize % 12;
        let hi = (lo + 1) % 12;
        let frac = shift - shift.floor();
        let mut cb_rot = [0.0f32; 12];
        for (k, dst) in cb_rot.iter_mut().enumerate() {
            let src_lo = (k + 12 - lo) % 12;
            let src_hi = (k + 12 - hi) % 12;
            *dst = cb[src_lo] * (1.0 - frac) + cb[src_hi] * frac;
        }
        let dot: f32 = (0..12).map(|k| ca[k] * cb_rot[k]).sum();
        let na: f32 = ca.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-6);
        let nb: f32 = cb_rot.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-6);
        let sim = (dot / (na * nb)).clamp(0.0, 1.0);
        // High cosine similarity (>=0.75) means compatible pitch classes; <0.45 clashes.
        Some(((0.80 - sim) / 0.55).clamp(0.0, 1.0))
    } else {
        None
    };

    // 2. Global Camelot wheel distance, weighted by key confidence.
    let camelot_clash = if out.key == inn.key {
        0.0
    } else if camelot_compatible(&out.key, &inn.key) {
        0.15
    } else if let (Some((na, ma)), Some((nb, mb))) = (parse_camelot(&out.key), parse_camelot(&inn.key)) {
        let step = (na as i16 - nb as i16).rem_euclid(12);
        let dist = step.min(12 - step);
        if ma == mb && dist == 2 {
            0.45
        } else if dist <= 3 {
            0.70
        } else {
            1.0
        }
    } else {
        0.35
    };

    let key_conf = if out.key_confidence > 0.0 && inn.key_confidence > 0.0 {
        (out.key_confidence.min(inn.key_confidence)).clamp(0.25, 1.0)
    } else {
        0.65
    };

    let tonal_weight = {
        let mid_a = out.mean_level(Band::Mid, out_from, out_to);
        let mid_b = inn.mean_level(Band::Mid, in_from, in_to);
        ((mid_a * mid_b).sqrt() * 1.4).clamp(0.25, 1.0)
    };

    let raw = match chroma_clash {
        Some(cc) => 0.60 * cc + 0.40 * camelot_clash * key_conf,
        None => camelot_clash * key_conf,
    };
    raw * tonal_weight
}

/// Candidate-search Auto DJ optimizer: searches outgoing phrase × incoming phrase × length
/// × technique × tempo policy, simulates the actual EQ/volume/filter lanes bar-by-bar,
/// and picks the lowest-cost musically coherent transition.
pub fn auto_plan(out: &TrackAnalysis, inn: &TrackAnalysis) -> (Plan, AutoReason, PlanScore) {
    auto_plan_in(out, inn, None, false)
}

/// Auto's pick for mixing out of `out` as soon as it suits both songs, from `from_ms` on
/// it: the same search, over the phrase and four-bar turns of the next phrase or so
/// rather than its outro, and the sooner the better.
pub fn auto_plan_now(out: &TrackAnalysis, inn: &TrackAnalysis, from_ms: f64) -> (Plan, AutoReason, PlanScore) {
    auto_plan_in(out, inn, Some(from_ms), false)
}

fn auto_plan_in(out: &TrackAnalysis, inn: &TrackAnalysis, now: Option<f64>, pinned: bool) -> (Plan, AutoReason, PlanScore) {
    pick_move(auto_moves_in(out, inn, now, pinned), pair_seed(out, inn)).unwrap_or_else(|| {
        let out_bar = out.bar_ms().max(500.0);
        let out_end = out.music_end_ms as f64;
        let spec = TransitionSpec { preset: Preset::Auto, bars: 4, volume: VolumeLane::EchoOut, eq: EqLane::None, filter: FilterLane::None, beatmatch: false, fx: FxLane::None };
        let len_ms = (4.0 * out_bar).min((out_end - out.music_start_ms as f64).max(out_bar));
        let mix_out_ms = out.downbeat_at_or_before((out_end - len_ms).max(0.0)).max(0.0);
        let plan = Plan {
            spec,
            mix_out_ms,
            len_ms,
            mix_in_ms: inn.first_downbeat(),
            out_beat_ms: out.beat_ms(),
            out_anchor_ms: out.anchor_ms as f64,
            in_beat_ms: inn.beat_ms(),
            in_anchor_ms: inn.anchor_ms as f64,
            ratio: 1.0,
            tempo_ramp: false,
            varispeed: false,
            echo_delay_ms: (out.beat_ms() * 0.75).clamp(180.0, 900.0) as f32,
        };
        (plan, AutoReason::UncertainGrid, PlanScore::default())
    })
}

/// Every way Auto could mix `out` into `inn` (see `TransitionSpec::mov`), each at its
/// best: where, how long and at what cost. Auto plays one of the best of them.
pub fn auto_moves(out: &TrackAnalysis, inn: &TrackAnalysis) -> Vec<(Plan, AutoReason, PlanScore)> {
    auto_moves_in(out, inn, None, false)
}

/// From `now` on the outgoing song rather than in its outro; `pinned`, begun exactly there.
fn auto_moves_in(out: &TrackAnalysis, inn: &TrackAnalysis, now: Option<f64>, pinned: bool) -> Vec<(Plan, AutoReason, PlanScore)> {
    let ratio_raw = best_bpm_ratio(out.bpm, inn.bpm) as f64;
    let gap = (ratio_raw - 1.0).abs();
    let out_bar = out.bar_ms().max(500.0);
    let in_bar = inn.bar_ms().max(500.0);
    let out_end = out.music_end_ms as f64;
    let in_end = inn.music_end_ms as f64;
    let keys_ok = out.key == inn.key || camelot_compatible(&out.key, &inn.key);
    let echo_delay_ms = (out.beat_ms() * 0.75).clamp(180.0, 900.0) as f32;

    // 1. Outgoing candidate start points: phrase boundaries in the back 55% of the track
    //    (not only `outro_start_ms`) plus outro & end-anchored fallbacks; or, mixing now,
    //    the phrase and four-bar turns of the next phrase or so.
    let mut out_cands: Vec<(f64, f32)> = Vec::new();
    let fits = |at: f64| at + out_bar * 4.0 <= out_end + 1.0;
    if let Some(at) = now.filter(|&at| pinned && fits(at)) {
        out_cands.push((at, 0.5));
    } else if let Some(from) = now {
        let reach = from + out_bar * (PHRASE_BARS + 1.0);
        for (idx, &p) in out.phrases.iter().enumerate() {
            let p = p as f64;
            if p >= from && p <= reach && fits(p) {
                out_cands.push((p, out.phrase_change.get(idx).copied().unwrap_or(0.5)));
            }
        }
        // Half a phrase before each, and failing all else the next bar.
        let halves: Vec<f64> = out.phrases.iter().map(|&p| p as f64 - out_bar * 4.0).filter(|&q| q >= from && q <= reach && fits(q)).collect();
        for q in halves {
            if !out_cands.iter().any(|(x, _)| (x - q).abs() < out_bar * 0.5) {
                out_cands.push((q, 0.15));
            }
        }
        if out_cands.is_empty() {
            out_cands.push((out.downbeat_at_or_after(from), 0.0));
        }
    } else {
        let earliest_out = (out.duration_ms as f64 * 0.45).max(out.intro_end_ms as f64);
        for (idx, &p) in out.phrases.iter().enumerate() {
            let p = p as f64;
            if p >= earliest_out - 1.0 && fits(p) {
                let change = out.phrase_change.get(idx).copied().unwrap_or(0.5);
                out_cands.push((p, change));
            }
        }
        // Always include outro_start_ms (snapped to downbeat) and natural 8/16/32-bar end anchors.
        for extra in [
            out.downbeat_at_or_before(out.outro_start_ms as f64),
            out.downbeat_at_or_before(out_end - 8.0 * out_bar),
            out.downbeat_at_or_before(out_end - 16.0 * out_bar),
            out.downbeat_at_or_before(out_end - 32.0 * out_bar),
        ] {
            if extra >= earliest_out - 1.0 && fits(extra) && !out_cands.iter().any(|(x, _)| (x - extra).abs() < out_bar * 0.5) {
                out_cands.push((extra.max(0.0), 0.35));
            }
        }
        if out_cands.is_empty() {
            let fallback = out.downbeat_at_or_before((out_end - 4.0 * out_bar).max(0.0)).max(0.0);
            out_cands.push((fallback, 0.2));
        }
    }

    // 2. Incoming candidate start points: first downbeat + early intro phrase boundaries
    //    (up to intro_end + 8 bars, capped at 35% of the track so we don't skip into the middle).
    let first_in = inn.first_downbeat();
    let max_in = ((inn.intro_end_ms as f64 + 8.0 * in_bar).min(inn.duration_ms as f64 * 0.35)).max(first_in);
    let mut in_cands: Vec<(f64, f32)> = vec![(first_in, 0.8)];
    for (idx, &p) in inn.phrases.iter().enumerate() {
        let p = p as f64;
        if p > first_in + in_bar * 0.5 && p <= max_in + 1.0 && p + in_bar * 8.0 <= in_end {
            let change = inn.phrase_change.get(idx).copied().unwrap_or(0.5);
            in_cands.push((p, change));
        }
    }

    // 3. Build transition technique templates.
    //    (spec, tempo_ramp)
    let mut templates: Vec<(TransitionSpec, bool)> = Vec::new();
    let mk = |bars, volume, eq, filter, beatmatch| TransitionSpec { preset: Preset::Auto, bars, volume, eq, filter, beatmatch, fx: FxLane::None };
    let with = |fx, spec: TransitionSpec| TransitionSpec { fx, ..spec };

    // Beatmatched blends, wherever both songs' beats can be lined up (checked for each
    // pair of windows below) and their tempos are near enough to bring together.
    if gap <= MAX_RAMP_STRETCH {
        let allow_const = gap <= MAX_STRETCH;
        let allow_ramp = gap > 0.035 && gap <= MAX_RAMP_STRETCH;
        let bar_opts: &[u8] = if gap > FAR_TEMPO || now.is_some() { &[8, 16] } else { &[8, 16, 32] };
        for &bars in bar_opts {
            let eq_main = if bars <= 8 { EqLane::CenterBassSwap } else { EqLane::BassSwap };
            for ramp in [false, true] {
                if (!ramp && !allow_const) || (ramp && !allow_ramp) {
                    continue;
                }
                // Bass-swap club blend
                templates.push((mk(bars, VolumeLane::Overlap, eq_main, FilterLane::None, true), ramp));
                // Bass-swap + gentle low-pass out (great for dense techno)
                templates.push((mk(bars, VolumeLane::Overlap, eq_main, FilterLane::LowPassOut, true), ramp));
                // The same, the outgoing song thinning away upward once the bass has swapped.
                templates.push((mk(bars, VolumeLane::Overlap, eq_main, FilterLane::HighPassOut, true), ramp));
                if bars >= 16 {
                    // On the EQ, a band at a time: hats over the top, mids, then the bass.
                    templates.push((mk(bars, VolumeLane::Overlap, EqLane::Layered, FilterLane::None, true), ramp));
                    templates.push((mk(bars, VolumeLane::Overlap, EqLane::Layered, FilterLane::HighPassOut, true), ramp));
                    // A bar with no bass at all, then the new one on the one.
                    templates.push((mk(bars, VolumeLane::Overlap, EqLane::BassDrop, FilterLane::None, true), ramp));
                }
                if bars <= 16 {
                    // Layered up to the drop, where the outgoing song goes out in an echo...
                    templates.push((with(FxLane::EchoThrow, mk(bars, VolumeLane::Overlap, eq_main, FilterLane::None, true)), ramp));
                    // ...or rolls into it (its loops are a beat of its own tempo, so not
                    // while that's changing).
                    if !ramp {
                        templates.push((with(FxLane::Roll, mk(bars, VolumeLane::Overlap, EqLane::CenterBassSwap, FilterLane::None, true)), ramp));
                    }
                }
                // Breakdown / atmospheric filter blend
                if bars <= 16 {
                    templates.push((mk(bars, VolumeLane::FadeOutIn, EqLane::None, FilterLane::Both, true), ramp));
                    templates.push((mk(bars, VolumeLane::FadeOutIn, eq_main, FilterLane::None, true), ramp));
                    templates.push((mk(bars, VolumeLane::FadeOutIn, EqLane::None, FilterLane::None, true), ramp));
                }
            }
        }
    }
    // Where beats can't be lined up, the songs still blend into each other: a filtered
    // crossfade with only one song's low end heard at a time, so two kicks never thump
    // against each other.
    templates.push((mk(8, VolumeLane::FadeOutIn, EqLane::CenterBassSwap, FilterLane::Both, false), false));
    templates.push((mk(4, VolumeLane::FadeOutIn, EqLane::CenterBassSwap, FilterLane::Both, false), false));
    // The same with the outgoing song thrown into an echo half way, so the two songs'
    // beats are only heard together while it's closing down.
    templates.push((with(FxLane::EchoThrow, mk(8, VolumeLane::FadeOutIn, EqLane::CenterBassSwap, FilterLane::Both, false)), false));
    // Or only the outgoing song closing: washed out from under (its kick first, so the
    // two aren't heard against each other for long), or sunk beneath the next one.
    for filter in [FilterLane::HighPassOut, FilterLane::LowPassOut] {
        templates.push((mk(8, VolumeLane::FadeOutIn, EqLane::CenterBassSwap, filter, false), false));
        templates.push((with(FxLane::EchoThrow, mk(8, VolumeLane::FadeOutIn, EqLane::CenterBassSwap, filter, false)), false));
    }
    // The last resorts, with no overlap at all (sample-exact entry on beat 1).
    templates.push((mk(4, VolumeLane::EchoOut, EqLane::None, FilterLane::None, false), false));
    templates.push((mk(4, VolumeLane::Cut, EqLane::None, FilterLane::LowPassOut, false), false));

    let out_body_bass = out.body_bass();
    let in_body_bass = inn.body_bass();

    // The best of each way of mixing (see `TransitionSpec::mov`).
    let mut moves: Vec<(Plan, AutoReason, PlanScore)> = Vec::new();

    for &(out_start, out_nov) in &out_cands {
        for &(in_start, in_nov) in &in_cands {
            for &(spec, tempo_ramp) in &templates {
                let bars = spec.bars;
                let len_ms = bars as f64 * out_bar;
                // Cut / EchoOut lands its entry downbeat at `out_start` (so the transition begins
                // `len_ms / 2` before `out_start` to build the echo/filter sweep cleanly).
                let mix_out_ms = if !spec.overlaps() {
                    (out_start - len_ms * 0.5).max(0.0)
                } else {
                    out_start
                };
                if mix_out_ms + len_ms > out_end + 1.0 || now.is_some_and(|from| mix_out_ms < from) {
                    continue;
                }
                let in_len_ms = bars as f64 * in_bar;
                if spec.overlaps() && in_start + in_len_ms > in_end + 1.0 {
                    continue;
                }

                // Hard constraint: beats laid over each other must be ones that can be lined
                // up, in BOTH windows.
                if spec.overlaps() && spec.beatmatch && !(out.beats_trusted(mix_out_ms, mix_out_ms + len_ms) && inn.beats_trusted(in_start, in_start + in_len_ms)) {
                    continue;
                }

                let ratio = if spec.beatmatch && gap <= MAX_RAMP_STRETCH { ratio_raw } else { 1.0 };
                let varispeed = spec.beatmatch && !tempo_ramp && gap <= VARISPEED_MAX_GAP;
                let pitch_shift_st = if varispeed { (12.0 * ratio.log2()) as f32 } else { 0.0 };

                // Simulate bar-by-bar through the actual automation curves!
                let mut bass_clash_sum = 0.0f32;
                let mut vocal_clash_sum = 0.0f32;
                let mut energy_err_sum = 0.0f32;
                let mut overlap_bars = 0usize;

                let pre_energy = (out.mean_level(Band::Bass, (mix_out_ms - 4.0 * out_bar).max(0.0), mix_out_ms) * 0.5
                    + out.mean_level(Band::Mid, (mix_out_ms - 4.0 * out_bar).max(0.0), mix_out_ms) * 0.5)
                    .max(0.15);
                let post_energy = (inn.mean_level(Band::Bass, in_start + in_len_ms * 0.5, (in_start + in_len_ms + 4.0 * in_bar).min(in_end)) * 0.5
                    + inn.mean_level(Band::Mid, in_start + in_len_ms * 0.5, (in_start + in_len_ms + 4.0 * in_bar).min(in_end)) * 0.5)
                    .max(0.15);
                let target_energy = 0.5 * (pre_energy + post_energy);

                for b in 0..bars {
                    let t = (b as f32 + 0.5) / bars as f32;
                    let po = deck_params(&spec, t, false);
                    let pi = deck_params(&spec, t, true);

                    let oa = mix_out_ms + b as f64 * out_bar;
                    let ob = oa + out_bar;
                    let ia = if !spec.overlaps() {
                        // Incoming only starts playing at t >= 0.5!
                        in_start + (b as f64 - bars as f64 * 0.5).max(0.0) * in_bar
                    } else {
                        in_start + b as f64 * in_bar
                    };
                    let ib = ia + in_bar;

                    let obass_raw = (out.mean_level(Band::Bass, oa, ob) / out_body_bass).min(1.3);
                    let ibass_raw = if pi.hold_incoming { 0.0 } else { (inn.mean_level(Band::Bass, ia, ib) / in_body_bass).min(1.3) };
                    // What the filters leave of a deck's bass and of its mids.
                    let hp_bass = |p: &DeckParams| if p.hp_hz > 140.0 { (140.0 / p.hp_hz).clamp(0.05, 1.0) } else { 1.0 };
                    let hp_mid = |p: &DeckParams| if p.hp_hz > 1_500.0 { (1_500.0 / p.hp_hz).clamp(0.15, 1.0) } else { 1.0 };
                    let lp_out_mid_att = (if po.lp_hz < 2_500.0 { (po.lp_hz / 2_500.0).clamp(0.15, 1.0) } else { 1.0 }) * po.mid * hp_mid(&po);
                    let out_bass_att = po.bass * hp_bass(&po);

                    let eff_obass = obass_raw * po.gain * out_bass_att;
                    let eff_ibass = ibass_raw * pi.gain * pi.bass * hp_bass(&pi);

                    if spec.overlaps() {
                        overlap_bars += 1;
                        let both_b = eff_obass.min(eff_ibass);
                        bass_clash_sum += both_b * both_b;

                        let ovoc = out.vocal_mean(oa, ob) * po.gain * lp_out_mid_att;
                        let ivoc = inn.vocal_mean(ia, ib) * pi.gain * pi.mid;
                        vocal_clash_sum += ovoc * ivoc;
                    }

                    let oe = (out.mean_level(Band::Bass, oa, ob) * 0.5 * out_bass_att + out.mean_level(Band::Mid, oa, ob) * 0.5 * lp_out_mid_att) * po.gain;
                    let ie = if pi.hold_incoming {
                        0.0
                    } else {
                        (inn.mean_level(Band::Bass, ia, ib) * 0.5 * pi.bass + inn.mean_level(Band::Mid, ia, ib) * 0.5 * pi.mid) * pi.gain
                    };
                    let comb = (oe * oe + ie * ie).sqrt();
                    let diff = (comb - target_energy) / target_energy.max(0.15);
                    // Penalize awkward dips more than slight builds.
                    energy_err_sum += if diff < 0.0 { diff * diff * 1.4 } else { diff * diff * 0.6 };
                }

                let nb = overlap_bars.max(1) as f32;
                let bass_clash = (bass_clash_sum / nb) * 4.5;
                let vocal_clash = (vocal_clash_sum / nb) * 6.0;
                // (Unmatched, any closing filter is as much of a way out as another.)
                let closing = spec.filter == FilterLane::Both || (!spec.beatmatch && spec.filter != FilterLane::None);
                let filter_relax = if closing { 0.45 } else if spec.filter != FilterLane::None { 0.70 } else { 1.0 };
                let energy_dip = (energy_err_sum / bars.max(1) as f32) * 1.6 * filter_relax;

                let harmonic_clash = if spec.overlaps() {
                    let h = harmonic_clash_score(out, inn, mix_out_ms, mix_out_ms + len_ms, in_start, in_start + in_len_ms, pitch_shift_st);
                    // Longer overlaps expose harmonic clashes more strongly than short ones,
                    // and both filters closing leave less of either song to clash; so do
                    // mids that trade places, and an outgoing song gone at the drop.
                    h * (1.8 + (bars as f32 / 16.0) * 0.9)
                        * if closing { 0.7 } else { 1.0 }
                        * if spec.eq == EqLane::Layered { 0.7 } else { 1.0 }
                        * spec.drop_point().map_or(1.0, |at| 0.5 + 0.5 * at)
                } else {
                    0.0
                };

                // Tempo stretch cost (and non-overlap penalty when tracks ARE beatmatchable).
                let stretch_cost = if spec.overlaps() && !spec.beatmatch {
                    // Beats not lined up: always behind a beatmatched blend that's to be had.
                    UNMATCHED_COST
                } else if spec.overlaps() {
                    let g = gap as f32;
                    if varispeed {
                        g * 2.0
                    } else if tempo_ramp {
                        // Tempo ramp handles 4..9% gaps cleanly; >9% with clashing keys favors EchoOut.
                        0.15 + (g * 14.0).powi(2) * 0.45
                    } else {
                        (g * 16.0).powi(2) * 0.60
                    }
                } else {
                    // No overlap (EchoOut / Cut): the song stops and the next starts, which is
                    // heard as a jump, so only when a blend would be worse still.
                    if spec.volume == VolumeLane::EchoOut { 1.9 } else { 2.3 }
                };

                // Position cost: stay close to the natural outro (don't leave 40% of the song unplayed)
                // and near the start of the incoming track (only skip silent/non-rhythmic intros).
                let outro_diff_bars = ((out.outro_start_ms as f64 - out_start) / out_bar) as f32;
                let out_pos_cost = if let Some(from) = now {
                    // Mixing now: the sooner the better, a phrase turn worth a few bars' wait.
                    ((out_start - from) / out_bar) as f32 * 0.05
                } else if outro_diff_bars > 0.0 {
                    // Leaving before outro costs gently per bar early
                    (outro_diff_bars * 0.045).min(1.8)
                } else {
                    // Starting slightly into the outro is nearly free
                    (-outro_diff_bars * 0.015).min(0.6)
                };
                let skipped_in_bars = ((in_start - first_in) / in_bar).max(0.0) as f32;
                let skipped_in_energy = if skipped_in_bars > 0.5 {
                    inn.mean_level(Band::Bass, first_in, in_start) * 0.6 + inn.mean_level(Band::Mid, first_in, in_start) * 0.4
                } else {
                    0.0
                };
                let in_pos_cost = skipped_in_bars * (0.06 + 0.14 * skipped_in_energy);
                let position_cost = out_pos_cost + in_pos_cost;

                // Phrase & drop alignment bonus (negative = reward!).
                let mut phrase_bonus = -(out_nov * 0.45 + in_nov * 0.20);
                // Reward landing a bass swap right on the incoming track's kick/drop entry!
                if let Some(sp) = swap_point(spec.eq) {
                    let swap_in_ms = in_start + sp as f64 * in_len_ms;
                    let drop_dist_bars = ((swap_in_ms - inn.intro_end_ms as f64).abs() / in_bar) as f32;
                    if drop_dist_bars <= 1.2 && inn.intro_end_ms as f64 > first_in + in_bar * 2.0 {
                        phrase_bonus -= 1.25 * (1.0 - drop_dist_bars / 1.5).max(0.0);
                    }
                    // Also reward kick jump across the swap bar (breakdown -> kick drop!).
                    let k_before = inn.region_kick((swap_in_ms - 2.0 * in_bar).max(0.0), swap_in_ms);
                    let k_after = inn.region_kick(swap_in_ms, (swap_in_ms + 2.0 * in_bar).min(in_end));
                    if k_after - k_before > 0.30 {
                        phrase_bonus -= (k_after - k_before) * 1.1;
                    }
                }
                // Reward clean club-length blends (16 bars sweet spot for electronic music; 32 when both have huge room).
                if spec.overlaps() {
                    let out_room = ((out_end - out.outro_start_ms as f64).max(0.0) / out_bar) as f32;
                    let in_room = ((inn.intro_end_ms as f64 - first_in).max(0.0) / in_bar) as f32;
                    let both_bass = out.mean_level(Band::Bass, mix_out_ms, mix_out_ms + len_ms) / out_body_bass >= BASS_HEAVY
                        && inn.mean_level(Band::Bass, in_start, in_start + in_len_ms) / in_body_bass >= BASS_HEAVY
                        && out.bass_share(mix_out_ms, mix_out_ms + len_ms) >= BASS_SHARE
                        && inn.bass_share(in_start, in_start + in_len_ms) >= BASS_SHARE;
                    if bars == 16 {
                        phrase_bonus -= 0.30;
                    } else if bars == 32 && out_room >= 28.0 && in_room >= 28.0 && keys_ok && gap <= 0.05 {
                        phrase_bonus -= 0.48;
                    } else if bars == 8 && (!keys_ok || gap > 0.05) {
                        phrase_bonus -= 0.22;
                    }
                    // Club bass-swap preference when both tracks have full basslines.
                    if both_bass && spec.volume == VolumeLane::Overlap && spec.eq != EqLane::None && spec.filter == FilterLane::None {
                        phrase_bonus -= 0.40;
                    }
                    // Filter blend bonus when incoming starts in a bassless breakdown.
                    let in_bass_rel = inn.mean_level(Band::Bass, in_start, in_start + in_len_ms) / in_body_bass;
                    if in_bass_rel < BREAKDOWN_BASS && inn.intro_end_ms as f64 > in_start + in_bar * 4.0 && closing {
                        phrase_bonus -= 1.65;
                    }
                }

                // Each move where it suits the music (see `move_fit`).
                phrase_bonus += move_fit(out, inn, &spec, (mix_out_ms, len_ms), (in_start, in_len_ms));

                let total = bass_clash + vocal_clash + harmonic_clash + energy_dip + stretch_cost + position_cost + phrase_bonus;
                let slot = moves.iter().position(|(p, _, _)| p.spec.mov() == spec.mov());
                if slot.is_none_or(|i| total < moves[i].2.total) {
                    let reason = if !spec.beatmatch && gap <= MAX_RAMP_STRETCH {
                        AutoReason::UncertainGrid
                    } else if gap > FAR_TEMPO && !keys_ok {
                        AutoReason::FarAndClashing
                    } else if gap > FAR_TEMPO {
                        AutoReason::FarTempo
                    } else if !keys_ok {
                        AutoReason::ClashingKeys
                    } else if spec.filter == FilterLane::Both && spec.volume == VolumeLane::FadeOutIn {
                        AutoReason::Breakdown
                    } else if spec.eq != EqLane::None && spec.volume == VolumeLane::Overlap {
                        AutoReason::BothBassHeavy
                    } else {
                        AutoReason::Plain
                    };
                    let plan = Plan {
                        spec,
                        mix_out_ms,
                        len_ms,
                        mix_in_ms: in_start,
                        out_beat_ms: out.beat_ms(),
                        out_anchor_ms: out.anchor_ms as f64,
                        in_beat_ms: inn.beat_ms(),
                        in_anchor_ms: inn.anchor_ms as f64,
                        ratio,
                        tempo_ramp,
                        varispeed,
                        echo_delay_ms,
                    };
                    let score = PlanScore {
                        total,
                        bass_clash,
                        vocal_clash,
                        harmonic_clash,
                        energy_dip,
                        stretch_cost,
                        position_cost,
                        phrase_bonus,
                    };
                    match slot {
                        Some(i) => moves[i] = (plan, reason, score),
                        None => moves.push((plan, reason, score)),
                    }
                }
            }
        }
    }

    moves
}

/// How well a move suits these two songs where it would be played, as a cost (negative
/// where it's at home): a set that's all one move has no character, and one that rolls
/// into a quiet intro has the wrong one.
fn move_fit(out: &TrackAnalysis, inn: &TrackAnalysis, spec: &TransitionSpec, (mix_out_ms, len_ms): (f64, f64), (in_start, in_len_ms): (f64, f64)) -> f32 {
    let (out_bar, in_bar) = (out.bar_ms().max(500.0), inn.bar_ms().max(500.0));
    let mut fit = 0.0f32;
    // Where the outgoing song goes and the next one takes over.
    let turn = spec.drop_point().or(swap_point(spec.eq)).unwrap_or(0.5) as f64;
    let out_turn = mix_out_ms + turn * len_ms;
    let in_turn = if spec.overlaps() { in_start + turn * in_len_ms } else { in_start };
    let out_kick = out.region_kick((out_turn - 4.0 * out_bar).max(0.0), out_turn);
    let in_kick_after = inn.region_kick(in_turn, (in_turn + 4.0 * in_bar).min(inn.music_end_ms as f64));
    let in_kick_before = inn.region_kick(in_start, in_turn.max(in_start + in_bar));
    match spec.fx {
        FxLane::Roll => {
            // A build wants a drop to land on: kicks to loop, and a next song that's
            // going by then. Into a quiet intro it's a build to nothing.
            fit += if out_kick >= 0.45 && in_kick_after >= 0.45 { -0.25 - 0.45 * out_kick.min(in_kick_after) } else { 1.2 };
            fit += 1.5 * out.vocal_mean(out_turn - 2.0 * out_bar, out_turn);
        }
        FxLane::EchoThrow => {
            // Thrown from a busy bar there's something to ring out; a tail over an
            // empty intro is the nicest of all.
            let out_mid = out.mean_level(Band::Mid, out_turn - out_bar, out_turn);
            fit += -0.15 - 0.35 * out_mid.min(1.0) - 0.25 * (1.0 - in_kick_after).clamp(0.0, 1.0);
        }
        FxLane::None => {}
    }
    match spec.eq {
        EqLane::Layered => {
            // Hats to ride over the top, on two songs that both keep going.
            let hats = inn.mean_level(Band::High, in_start, in_start + in_len_ms * 0.375);
            fit += if hats >= 0.12 && out_kick >= 0.35 { -0.30 - 0.5 * hats.min(0.6) } else { 0.6 };
        }
        EqLane::BassDrop => {
            // The bar of no bass is tension only if bass comes back, and harder.
            fit += if in_kick_after >= 0.5 && out_kick >= 0.4 { -0.20 - 0.5 * (in_kick_after - in_kick_before).max(0.0) - 0.25 * in_kick_after } else { 0.8 };
        }
        _ => {}
    }
    if spec.filter == FilterLane::HighPassOut {
        // Thinning out leaves the highs for last: not over the next song's singing.
        fit += -0.20 + 1.2 * inn.vocal_mean(in_turn, in_start + in_len_ms);
    }
    fit
}

/// The same for the same two songs, whenever they're planned; different for others.
fn pair_seed(out: &TrackAnalysis, inn: &TrackAnalysis) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for a in [out, inn] {
        (a.duration_ms.to_bits(), a.bpm.to_bits(), a.anchor_ms.to_bits(), a.music_end_ms.to_bits(), a.key.as_str()).hash(&mut h);
    }
    h.finish()
}

/// Moves this close to the best one are as good as it: which of them is played is the
/// pair's own (`seed`), so a set isn't the one best-scoring move over and over.
const MOVE_SLACK: f32 = 0.45;

fn pick_move(mut moves: Vec<(Plan, AutoReason, PlanScore)>, seed: u64) -> Option<(Plan, AutoReason, PlanScore)> {
    let best = moves.iter().map(|m| m.2.total).fold(f32::INFINITY, f32::min);
    moves.retain(|m| m.2.total <= best + MOVE_SLACK);
    // Likelier the nearer the best, and a plain fade only half as likely as its score says.
    let weight = |m: &(Plan, AutoReason, PlanScore)| {
        let plain = m.0.spec.eq == EqLane::None && m.0.spec.fx == FxLane::None && m.0.spec.overlaps();
        (-(m.2.total - best) / 0.3).exp() * if plain { 0.5 } else { 1.0 }
    };
    let sum: f32 = moves.iter().map(weight).sum();
    let mut at = (seed % 10_000) as f32 / 10_000.0 * sum;
    let mut picked = moves.len().checked_sub(1)?;
    for (i, m) in moves.iter().enumerate() {
        at -= weight(m);
        if at < 0.0 {
            picked = i;
            break;
        }
    }
    Some(moves.swap_remove(picked))
}

/// What Auto picks for `out` into `inn`, and why (delegates to the candidate-search optimizer).
pub fn auto_spec(out: &TrackAnalysis, inn: &TrackAnalysis) -> (TransitionSpec, AutoReason) {
    let (p, why, _) = auto_plan(out, inn);
    (p.spec, why)
}

/// Where `out` starts mixing out over `bars`: a phrase start in its outro, with the
/// whole transition before its music ends, singing as little as can be; else the last
/// downbeat that leaves room for it.
pub fn pick_mix_out(out: &TrackAnalysis, bars: u8) -> f64 {
    let len = bars as f64 * out.bar_ms();
    let end = out.music_end_ms as f64;
    let outro = out.outro_start_ms as f64;
    let earliest = (out.duration_ms as f64 * 0.4).max(out.intro_end_ms as f64);
    let mut best: Option<(f64, f32)> = None;
    for &p in &out.phrases {
        let p = p as f64;
        if p < earliest || p + len > end + 1.0 {
            continue;
        }
        let early = if p < outro { ((outro - p) / out.bar_ms()) as f32 * 0.04 } else { ((p - outro) / out.bar_ms()) as f32 * 0.01 };
        let score = -3.0 * out.vocal_mean(p, p + len) - early;
        if best.is_none_or(|(_, s)| score > s) {
            best = Some((p, score));
        }
    }
    match best {
        Some((p, _)) => p,
        None => out.downbeat_at_or_before(end - len).max(0.0),
    }
}

/// Where and how a transition happens, worked out from a spec and both analyses.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    pub spec: TransitionSpec,
    /// Where on the outgoing song it starts (a downbeat), and how long it runs on it.
    pub mix_out_ms: f64,
    pub len_ms: f64,
    /// Where the incoming song comes in from (a downbeat/phrase start).
    pub mix_in_ms: f64,
    /// Both songs' grids: beat length and a downbeat.
    pub out_beat_ms: f64,
    pub out_anchor_ms: f64,
    pub in_beat_ms: f64,
    pub in_anchor_ms: f64,
    /// How fast the incoming song plays at transition start to match the outgoing's
    /// tempo (1 without beatmatching).
    pub ratio: f64,
    /// When true, both decks ramp smoothly together from outgoing BPM to incoming BPM
    /// across the overlap (phase-continuous tempo ramp for 4..12% BPM gaps).
    #[serde(default)]
    pub tempo_ramp: bool,
    /// When true (|ratio - 1| <= 2.5%), use pure windowed-sinc varispeed (no WSOLA).
    #[serde(default)]
    pub varispeed: bool,
    /// Tempo-synced echo delay time (ms, 3/4 beat dotted-eighth) used by `VolumeLane::EchoOut`.
    #[serde(default)]
    pub echo_delay_ms: f32,
}

impl Plan {
    pub fn beatmatched(&self) -> bool {
        self.ratio != 1.0
    }

    /// The songs' tempos are too far apart for beatmatching to stretch one to the other.
    pub fn tempos_too_far(&self) -> bool {
        let bpm = |beat_ms: f64| (60_000.0 / beat_ms.max(1.0)) as f32;
        (best_bpm_ratio(bpm(self.out_beat_ms), bpm(self.in_beat_ms)) as f64 - 1.0).abs() > MAX_RAMP_STRETCH
    }

    /// The outgoing song's next downbeat at or after `ms`.
    pub fn out_downbeat_after(&self, ms: f64) -> f64 {
        let bar = self.out_beat_ms * 4.0;
        self.out_anchor_ms + ((ms - self.out_anchor_ms) / bar - 1e-6).ceil() * bar
    }

    /// Where it would start at or after `ms` and land on its phrases as planned: where
    /// it's planned to, or a whole number of phrases on.
    pub fn phrase_start_after(&self, ms: f64) -> f64 {
        let phrase = self.out_beat_ms * 4.0 * PHRASE_BARS;
        self.mix_out_ms + ((ms - self.mix_out_ms) / phrase - 1e-6).ceil().max(0.0) * phrase
    }
}

/// Bars in a phrase: songs' sections change on these (see `TrackAnalysis::phrases`).
pub const PHRASE_BARS: f64 = 8.0;

/// The transition `spec` describes, from `out` into `inn`.
/// When `spec.preset == Preset::Auto`, uses the full candidate-search optimizer (`auto_plan`).
pub fn plan(out: &TrackAnalysis, inn: &TrackAnalysis, spec: TransitionSpec) -> Plan {
    if spec.preset == Preset::Auto {
        let (mut p, _, _) = auto_plan(out, inn);
        if !spec.beatmatch {
            p.spec.beatmatch = false;
            p.ratio = 1.0;
            p.tempo_ramp = false;
            p.varispeed = false;
        }
        return p;
    }
    let bars = if BAR_CHOICES.contains(&spec.bars) { spec.bars } else { 16 };
    let picked = pick_mix_out(out, bars);
    let mix_out_ms = if !spec.overlaps() { (picked - bars as f64 * out.bar_ms() / 2.0).max(0.0) } else { picked };
    let len_ms = (bars as f64 * out.bar_ms()).min((out.music_end_ms as f64 - mix_out_ms).max(out.bar_ms()));
    let raw_ratio = best_bpm_ratio(out.bpm, inn.bpm) as f64;
    let gap = (raw_ratio - 1.0).abs();
    let ratio = if spec.beatmatch && spec.overlaps() && gap <= MAX_STRETCH { raw_ratio } else { 1.0 };
    let varispeed = spec.beatmatch && spec.overlaps() && gap <= VARISPEED_MAX_GAP;
    let echo_delay_ms = (out.beat_ms() * 0.75).clamp(180.0, 900.0) as f32;
    Plan {
        spec: TransitionSpec { bars, ..spec },
        mix_out_ms,
        len_ms,
        mix_in_ms: inn.first_downbeat(),
        out_beat_ms: out.beat_ms(),
        out_anchor_ms: out.anchor_ms as f64,
        in_beat_ms: inn.beat_ms(),
        in_anchor_ms: inn.anchor_ms as f64,
        ratio,
        tempo_ramp: false,
        varispeed,
        echo_delay_ms,
    }
}

/// The transition `spec` describes begun as soon as it suits from `from_ms` on the
/// outgoing song, rather than in its outro: for Mix now, and after a seek past where it
/// would have begun. Auto searches for it (`auto_plan_now`); a transition set by hand
/// keeps its lanes and begins on the next phrase (failing that, the next bar), cut to
/// the music that's left.
pub fn plan_now(out: &TrackAnalysis, inn: &TrackAnalysis, spec: TransitionSpec, from_ms: f64) -> Plan {
    plan_from(out, inn, spec, from_ms, false)
}

/// The transition `spec` describes begun at `at_ms` on the outgoing song, where the
/// listener put it (one of `mix_points`), rather than wherever suits from there on.
pub fn plan_at(out: &TrackAnalysis, inn: &TrackAnalysis, spec: TransitionSpec, at_ms: f64) -> Plan {
    plan_from(out, inn, spec, at_ms, true)
}

/// Where on the outgoing song a transition can be moved to from `from_ms` on: its
/// phrase turns with room left after them (failing phrases, every eighth bar).
pub fn mix_points(out: &TrackAnalysis, from_ms: f64) -> Vec<f64> {
    let bar = out.bar_ms().max(500.0);
    let ok = |at: f64| at >= from_ms && at + bar * 4.0 <= out.music_end_ms as f64 + 1.0;
    let mut points: Vec<f64> = out.phrases.iter().map(|&p| p as f64).filter(|&p| ok(p)).collect();
    if out.phrases.len() < 4 {
        let phrase = bar * PHRASE_BARS;
        let mut at = out.first_downbeat();
        while at <= out.music_end_ms as f64 {
            if ok(at) && !points.iter().any(|p| (p - at).abs() < bar) {
                points.push(at);
            }
            at += phrase;
        }
        points.sort_by(f64::total_cmp);
    }
    points
}

fn plan_from(out: &TrackAnalysis, inn: &TrackAnalysis, spec: TransitionSpec, from_ms: f64, pinned: bool) -> Plan {
    if spec.preset == Preset::Auto {
        let (mut p, _, _) = auto_plan_in(out, inn, Some(from_ms), pinned);
        if !spec.beatmatch {
            p.spec.beatmatch = false;
            p.ratio = 1.0;
            p.tempo_ramp = false;
            p.varispeed = false;
        }
        return p;
    }
    let mut p = plan(out, inn, spec);
    let bar = out.bar_ms().max(500.0);
    let end = out.music_end_ms as f64;
    let fits = |at: f64| at + bar * 4.0 <= end + 1.0;
    let start = if pinned && fits(from_ms) {
        from_ms
    } else {
        out.phrases
            .iter()
            .map(|&at| at as f64)
            .find(|&at| at >= from_ms && at <= from_ms + bar * (PHRASE_BARS + 1.0) && fits(at))
            .unwrap_or_else(|| out.downbeat_at_or_after(from_ms))
    };
    let room = ((end - start) / bar).floor().max(1.0);
    let bars = (p.len_ms / bar).round().min(room).max(1.0);
    p.mix_out_ms = start;
    p.len_ms = bars * bar;
    p.spec.bars = bars as u8;
    p
}

/// What one deck does at a point of the transition.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeckParams {
    pub gain: f32,
    /// The bass's gain, 0 (gone) to 1; the mids' and the highs' likewise.
    pub bass: f32,
    pub mid: f32,
    pub high: f32,
    /// Low-pass and high-pass cutoffs (Hz); `OPEN_LP` and `OPEN_HP` leave it all.
    pub lp_hz: f32,
    pub hp_hz: f32,
    /// The sweeping filters' resonance.
    pub q: f32,
    /// Tempo-synced feedback echo send (0..1).
    pub echo_send: f32,
    /// The length (beats) of the loop the outgoing deck repeats; 0 plays on.
    pub roll: f32,
    /// While true on the incoming deck, hold at sample 0 without advancing the decoder so
    /// the incoming track enters sample-exact on the outgoing downbeat at `t = 0.5`.
    pub hold_incoming: bool,
}

pub const OPEN_LP: f32 = 20_000.0;
pub const OPEN_HP: f32 = 20.0;
/// How far the filters close: the outgoing song down to its lows, the incoming from thin.
const LP_CLOSED: f32 = 250.0;
const HP_CLOSED: f32 = 1_200.0;
/// How far up the outgoing song's high-pass goes as it thins away, and under a roll.
const HP_OUT_TOP: f32 = 6_000.0;
const HP_ROLL_TOP: f32 = 900.0;
/// A little resonance on the sweeping filters, as on a DJ mixer; more where the sweep
/// is the point.
pub const FILTER_Q: f32 = 0.9;
const SWEEP_Q: f32 = 1.5;
const ROLL_Q: f32 = 1.9;
/// How little of the mids the outgoing song keeps once they've traded places.
const LAYERED_MID_LEFT: f32 = 0.3;
/// A roll starts this much of a beat early, so each loop holds its kick's whole attack.
const ROLL_LEAD: f32 = 0.02;

impl DeckParams {
    pub const UNITY: Self = Self { gain: 1.0, bass: 1.0, mid: 1.0, high: 1.0, lp_hz: OPEN_LP, hp_hz: OPEN_HP, q: FILTER_Q, echo_send: 0.0, roll: 0.0, hold_incoming: false };
}

fn smoothstep(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// 0 to 1 over the `over` before `at`: there by `at`.
fn by(t: f32, at: f32, over: f32) -> f32 {
    ((t - at) / over.max(1e-6) + 1.0).clamp(0.0, 1.0)
}

/// The volume lane's two gains at `t` (0..1 through the transition), before loudness
/// is evened out.
fn volume(spec: &TransitionSpec, t: f32) -> (f32, f32) {
    let beat = 1.0 / (spec.bars.max(1) as f32 * 4.0);
    let (out, inn) = match spec.volume {
        VolumeLane::Overlap => {
            let inn = if t < 0.25 { (t / 0.25 * FRAC_PI_2).sin() } else { 1.0 };
            let out = if t < 0.75 { 1.0 } else { ((t - 0.75) / 0.25 * FRAC_PI_2).cos() };
            (out.max(0.0), inn.max(0.0))
        }
        VolumeLane::FadeOutIn => ((t * FRAC_PI_2).cos().max(0.0), (t * FRAC_PI_2).sin().max(0.0)),
        VolumeLane::Cut | VolumeLane::EchoOut => {
            // A sixteenth of a beat: crisp downbeat handoff without a click.
            let s = ((t - 0.5) / (beat / 16.0)).clamp(0.0, 1.0);
            (1.0 - s, s)
        }
    };
    match spec.drop_point() {
        // The drop: the outgoing song is gone by it, and the next one all there.
        Some(at) if spec.overlaps() => {
            let s = by(t, at, if spec.fx == FxLane::Roll { beat * ROLL_LEAD } else { beat / 8.0 });
            (out * (1.0 - s), inn + (1.0 - inn) * s)
        }
        _ => (out, inn),
    }
}

/// Where the bass swaps over (0..1), if it does.
pub fn swap_point(eq: EqLane) -> Option<f32> {
    match eq {
        EqLane::None => None,
        EqLane::BassSwap | EqLane::Layered | EqLane::BassDrop => Some(0.75),
        EqLane::CenterBassSwap => Some(0.5),
    }
}

/// A deck's three bands (bass, mids, highs) at `t`, 0 (gone) to 1.
fn bands(spec: &TransitionSpec, t: f32, incoming: bool) -> (f32, f32, f32) {
    let beat = 1.0 / (spec.bars.max(1) as f32 * 4.0);
    let Some(at) = swap_point(spec.eq) else { return (1.0, 1.0, 1.0) };
    // Over the beat after the swap; into a drop, all at once on the one.
    let slam = by(t, at, beat / 8.0);
    let swap = if spec.drop_point().is_some() { slam } else { smoothstep((t - at) / beat) };
    match spec.eq {
        EqLane::Layered => {
            let mids = smoothstep((t - 0.375) / 0.25);
            if incoming {
                (swap, mids, 1.0)
            } else {
                (1.0 - swap, 1.0 - (1.0 - LAYERED_MID_LEFT) * mids, 1.0 - smoothstep((t - at) / (1.0 - at)))
            }
        }
        EqLane::BassDrop => {
            // A bar without either bass (half a bar in a short one), then the new one.
            let gap = if spec.bars >= 16 { 4.0 } else { 2.0 } * beat;
            if incoming { (slam, 1.0, 1.0) } else { (1.0 - smoothstep((t - (at - gap)) / (beat * 0.5)), 1.0, 1.0) }
        }
        _ => (if incoming { swap } else { 1.0 - swap }, 1.0, 1.0),
    }
}

/// Where the outgoing deck is in its roll (0..1 over the bars before the drop), if it's
/// rolling: two bars in a transition of eight or more, else one.
fn roll_at(spec: &TransitionSpec, t: f32) -> Option<(f32, bool)> {
    if spec.fx != FxLane::Roll {
        return None;
    }
    let beat = 1.0 / (spec.bars.max(1) as f32 * 4.0);
    let long = spec.bars >= 8;
    let len = if long { 8.0 } else { 4.0 } * beat;
    let x = (t + beat * ROLL_LEAD - (spec.drop_point()? - len)) / len;
    (0.0..1.0).contains(&x).then_some((x, long))
}

/// How much a deck's bands weigh in how loud it is: most of a dance track is its bass.
fn weight((bass, mid, high): (f32, f32, f32)) -> f32 {
    0.5 * bass + 0.3 * mid + 0.2 * high
}

/// What a deck does at `t` (0..1 through the transition; outside it, it's as it is
/// before or after): the outgoing deck unless `incoming`.
pub fn deck_params(spec: &TransitionSpec, t: f32, incoming: bool) -> DeckParams {
    let t = t.clamp(0.0, 1.0);
    let hold_incoming = incoming && !spec.overlaps() && t < 0.5;
    let (go, gi) = volume(spec, t);
    let (bo, bi) = (bands(spec, t, false), bands(spec, t, true));
    // Evened out by what's left of each: a song without its bass adds little.
    let power = ((go * weight(bo)).powi(2) + (gi * weight(bi)).powi(2)).sqrt();
    let even = if power > 1.0 { 1.0 / power } else { 1.0 };
    let gain = if hold_incoming { 0.0 } else if incoming { gi * even } else { go * even };
    let (bass, mid, high) = if incoming { bi } else { bo };
    let beat = 1.0 / (spec.bars.max(1) as f32 * 4.0);

    let lp = matches!(spec.filter, FilterLane::LowPassOut | FilterLane::Both) && !incoming;
    let hp = matches!(spec.filter, FilterLane::HighPassIn | FilterLane::Both) && incoming;
    let lp_hz = if lp { OPEN_LP * (LP_CLOSED / OPEN_LP).powf(smoothstep(t)) } else { OPEN_LP };
    let (mut hp_hz, mut q) = (if hp { HP_CLOSED * (OPEN_HP / HP_CLOSED).powf(smoothstep(t)) } else { OPEN_HP }, FILTER_Q);
    if spec.filter == FilterLane::HighPassOut && !incoming {
        let from = swap_point(spec.eq).unwrap_or(0.5);
        hp_hz = OPEN_HP * (HP_OUT_TOP / OPEN_HP).powf(smoothstep((t - from) / (1.0 - from)));
        q = SWEEP_Q;
    }
    let (mut roll, mut echo_send) = (0.0, 0.0);
    if !incoming {
        if let Some((x, long)) = roll_at(spec, t) {
            // One beat four times over, then halves: an eighth of a beat by the end.
            roll = match (long, x) {
                (true, x) if x < 0.5 => 1.0,
                (true, x) if x < 0.75 => 0.5,
                (false, x) if x < 0.5 => 0.5,
                (_, x) if x < 0.875 => 0.25,
                _ => 0.125,
            };
            hp_hz = hp_hz.max(OPEN_HP * (HP_ROLL_TOP / OPEN_HP).powf(x * x));
            q = ROLL_Q;
            // The last of it leaves a little echo behind.
            echo_send = smoothstep((x - 0.875) / 0.1) * 0.5;
        }
        match (spec.volume, spec.fx) {
            // Build echo send over the last beat before the cut (t in 0.25..0.50), then drop
            // send to 0 at t >= 0.50 so the dotted-eighth tail washes cleanly over the incoming intro.
            (VolumeLane::EchoOut, _) if (0.20..0.50).contains(&t) => echo_send = smoothstep((t - 0.20) / 0.22) * 0.85,
            // The last beat before the drop, thrown.
            (_, FxLane::EchoThrow) => {
                if let Some(at) = spec.drop_point().filter(|&at| t < at) {
                    echo_send = smoothstep((t - (at - beat)) / (beat * 0.5));
                }
            }
            _ => {}
        }
    }
    DeckParams { gain, bass, mid, high, lp_hz, hp_hz, q, echo_send, roll, hold_incoming }
}

/// A filter's cutoff as how far it's closed, 0 (open) to 1, for drawing its curve.
pub fn filter_closed(p: &DeckParams) -> f32 {
    let lp = (OPEN_LP / p.lp_hz).ln() / (OPEN_LP / LP_CLOSED).ln();
    let hp = (p.hp_hz / OPEN_HP).ln() / (HP_CLOSED / OPEN_HP).ln();
    lp.max(hp).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dj::analysis::{ANALYSIS_VERSION, ENV_HZ, VOCAL_HZ};

    #[test]
    fn mix_now_begins_on_a_phrase_soon_and_blends() {
        let out = synthetic(120.0, "8A", 240.0, 16.0, 180.0, 0.85, 0.4, (30.0, 150.0));
        let inn = synthetic(124.0, "8A", 240.0, 16.0, 180.0, 0.85, 0.4, (30.0, 150.0));
        let bar = out.bar_ms();
        // Asked a bar into a phrase: it waits for a turn of the music within the next
        // phrase or so, and blends there with the beats matched, not in the outro.
        let from = 3.0 * 8.0 * bar + bar + 100.0;
        let p = plan_now(&out, &inn, TransitionSpec::default(), from);
        assert!(p.mix_out_ms >= from && p.mix_out_ms <= from + 9.0 * bar, "begins at {} from {from}", p.mix_out_ms);
        assert!(((p.mix_out_ms / (bar * 4.0)).round() * bar * 4.0 - p.mix_out_ms).abs() < 1.0, "on a four-bar turn: {}", p.mix_out_ms);
        assert!(p.spec.overlaps() && p.spec.beatmatch, "{:?}", p.spec);
        assert!(p.mix_out_ms + p.len_ms <= out.music_end_ms as f64 + 1.0);
        // With the song nearly over, whatever's found fits in what's left.
        let late = plan_now(&out, &inn, TransitionSpec::default(), 230_000.0);
        assert!(late.mix_out_ms + late.len_ms <= out.music_end_ms as f64 + 1.0, "{late:?}");
        // A transition set by hand keeps its lanes and begins on the next phrase.
        let hand = plan_now(&out, &inn, TransitionSpec::preset(Preset::Blend, true), from);
        assert_eq!(hand.mix_out_ms, 4.0 * 8.0 * bar);
        assert_eq!(hand.spec.volume, TransitionSpec::preset(Preset::Blend, true).volume);
    }

    #[test]
    fn a_transition_moved_by_hand_begins_on_the_phrase_turn_it_was_put_on() {
        let out = synthetic(120.0, "8A", 240.0, 16.0, 180.0, 0.85, 0.4, (30.0, 150.0));
        let inn = synthetic(124.0, "8A", 240.0, 16.0, 180.0, 0.85, 0.4, (30.0, 150.0));
        let bar = out.bar_ms();
        // Where it can go: phrase turns from here on that leave room to mix.
        let points = mix_points(&out, 40_000.0);
        assert!(points.len() >= 8, "{points:?}");
        for &at in &points {
            assert!(at >= 40_000.0 && at + 4.0 * bar <= out.music_end_ms as f64 + 1.0);
            assert!(((at - out.first_downbeat()) / (bar * 8.0)).fract().abs() < 1e-3, "{at} isn't a phrase turn");
            // Put there, that's where it begins, whatever Auto would rather: blended, and
            // inside the song. So does a transition set by hand, with its own lanes.
            for spec in [TransitionSpec::default(), TransitionSpec::preset(Preset::Blend, true)] {
                let p = plan_at(&out, &inn, spec, at);
                assert_eq!(p.mix_out_ms, at, "{:?}", p.spec);
                assert!(p.spec.overlaps() && p.mix_out_ms + p.len_ms <= out.music_end_ms as f64 + 1.0, "{p:?}");
            }
        }
        // Mid-song, well before where it would have been left to itself.
        assert!(points[0] + 30_000.0 < auto_plan(&out, &inn).0.mix_out_ms);
        // A song whose phrases weren't found still has somewhere to put it: every eighth bar.
        let unphrased = TrackAnalysis { phrases: Vec::new(), ..out.clone() };
        let every = mix_points(&unphrased, 40_000.0);
        assert!(every.len() >= 8 && every.windows(2).all(|w| (w[1] - w[0] - bar * 8.0).abs() < 1.0), "{every:?}");
    }

    fn synthetic(bpm: f32, key: &str, secs: f32, intro_end: f32, outro_start: f32, body_bass: f32, intro_bass: f32, vocal: (f32, f32)) -> TrackAnalysis {
        let n = (secs * ENV_HZ) as usize;
        let at = |i: usize| i as f32 / ENV_HZ;
        let bass = (0..n)
            .map(|i| {
                let t = at(i);
                let v = if t < intro_end { intro_bass } else if t < outro_start { body_bass } else { body_bass * 0.9 };
                (v * 255.0) as u8
            })
            .collect();
        let flat = |v: f32| vec![(v * 255.0) as u8; n];
        let vocal = (0..(secs * VOCAL_HZ) as usize)
            .map(|i| {
                let t = i as f32 / VOCAL_HZ;
                if t >= vocal.0 && t < vocal.1 { 230 } else { 10 }
            })
            .collect();
        let bar = 240_000.0 / bpm;
        let phrases: Vec<f32> = (0..).map(|k| k as f32 * bar * 8.0).take_while(|&p| p < secs * 1000.0).collect();
        TrackAnalysis {
            version: ANALYSIS_VERSION,
            duration_ms: secs * 1000.0,
            bpm,
            anchor_ms: 0.0,
            key: key.into(),
            bass,
            mid: flat(0.5),
            high: flat(0.3),
            band_ref: [0.3, 0.1, 0.03],
            vocal,
            phrase_change: vec![0.5; phrases.len()],
            grid_sections: Vec::new(),
            phrase_confidence: vec![1.0; phrases.len()],
            phrases,
            music_start_ms: 0.0,
            music_end_ms: secs * 1000.0,
            intro_end_ms: intro_end * 1000.0,
            outro_start_ms: outro_start * 1000.0,
            grid_confidence: 1.0,
            key_confidence: 0.85,
            bars: Vec::new(),
        }
    }

    fn club(bpm: f32, key: &str) -> TrackAnalysis {
        let bar = 240.0 / bpm;
        let secs = bar * 128.0;
        synthetic(bpm, key, secs, bar * 32.0, bar * 96.0, 0.8, 0.8, (bar * 40.0, bar * 80.0))
    }

    #[test]
    fn two_bass_heavy_club_tracks_get_a_long_beatmatched_bass_swap() {
        let (a, b) = (club(124.0, "8A"), club(126.0, "9A"));
        let (spec, why) = auto_spec(&a, &b);
        assert_eq!(why, AutoReason::BothBassHeavy);
        assert_eq!(spec.volume, VolumeLane::Overlap);
        assert_ne!(spec.eq, EqLane::None);
        assert!(spec.bars >= 16);
        assert!(spec.beatmatch);
        let p = plan(&a, &b, TransitionSpec::default());
        assert!(p.varispeed, "1.6% gap should pick pure varispeed");
        assert!((p.ratio - 124.0 / 126.0).abs() < 1e-4);
    }

    #[test]
    fn far_tempos_and_clashing_keys_blend_without_their_beats_matched() {
        let (a, very_far) = (club(124.0, "8A"), club(145.0, "3B"));
        let (spec, why) = auto_spec(&a, &very_far);
        assert_eq!(why, AutoReason::FarAndClashing);
        // One song into the other, not a stop and a start: neither sped up, and only one
        // song's low end at a time.
        assert!(spec.overlaps() && !spec.beatmatch, "{spec:?}");
        assert_ne!(spec.eq, EqLane::None);
        assert_eq!(plan(&a, &very_far, TransitionSpec::default()).ratio, 1.0);
    }

    #[test]
    fn an_untrusted_grid_gets_a_blend_without_its_beats_matched() {
        let (a, mut b) = (club(124.0, "8A"), club(126.0, "9A"));
        b.grid_confidence = MIN_GRID_CONFIDENCE - 0.01;
        for (out, inn) in [(&a, &b), (&b, &a)] {
            let (spec, why) = auto_spec(out, inn);
            assert_eq!(why, AutoReason::UncertainGrid);
            assert!(spec.overlaps() && !spec.beatmatch, "{spec:?}");
            let p = plan(out, inn, TransitionSpec::default());
            assert_eq!(p.ratio, 1.0);
            assert!(!p.varispeed && !p.tempo_ramp);
            assert!(out.phrases.iter().any(|&ph| (ph as f64 - p.mix_out_ms).abs() < 1.0) || p.mix_out_ms >= out.outro_start_ms as f64 - 1.0, "from {}", p.mix_out_ms);
            assert!(!kicks_may_drift(&p, out, inn));
            // The two low ends are never heard together.
            for t in [0.1f32, 0.3, 0.45, 0.55, 0.7, 0.9] {
                let (o, i) = (deck_params(&p.spec, t, false), deck_params(&p.spec, t, true));
                assert!(o.bass.min(i.bass) < 0.6, "both low ends at {t}");
            }
        }
        b.grid_confidence = MIN_GRID_CONFIDENCE;
        assert_eq!(auto_spec(&a, &b).1, AutoReason::BothBassHeavy);
    }

    #[test]
    fn an_overlap_picked_by_hand_on_an_untrusted_grid_is_kept_and_flagged() {
        let (mut a, b) = (club(124.0, "8A"), club(126.0, "9A"));
        a.grid_confidence = 0.2;
        let p = plan(&a, &b, TransitionSpec::preset(Preset::Blend, true));
        assert_eq!((p.spec.preset, p.spec.volume, p.spec.eq), (Preset::Blend, VolumeLane::Overlap, EqLane::BassSwap));
        assert!(p.beatmatched());
        assert!(kicks_may_drift(&p, &a, &b));
        assert!(!kicks_may_drift(&plan(&a, &b, TransitionSpec::preset(Preset::Cut, true)), &a, &b));
        a.grid_confidence = 1.0;
        assert!(!kicks_may_drift(&p, &a, &b));
    }

    #[test]
    fn a_next_song_starting_in_a_breakdown_is_filtered_in_or_has_its_bass_land_on_its_drop() {
        let a = club(124.0, "8A");
        let bar = 240.0 / 124.0;
        let b = synthetic(124.0, "8A", bar * 128.0, bar * 32.0, bar * 96.0, 0.8, 0.05, (0.0, 0.0));
        // Every move that's as good as the best: the breakdown filtered in over the
        // outgoing song, or laid over it with the bass swapping as its own drop arrives.
        let moves = auto_moves(&a, &b);
        let best = moves.iter().map(|m| m.2.total).fold(f32::INFINITY, f32::min);
        for (p, _, sc) in moves.iter().filter(|m| m.2.total <= best + MOVE_SLACK) {
            let on_the_drop = swap_point(p.spec.eq).is_some_and(|at| {
                let swap_ms = p.mix_in_ms + at as f64 * p.spec.bars as f64 * b.bar_ms();
                (swap_ms - b.intro_end_ms as f64).abs() <= b.bar_ms() * 1.5
            });
            assert!(p.spec.filter == FilterLane::Both || on_the_drop, "{:?} at {:.2}", p.spec, sc.total);
            assert!(p.spec.overlaps() && p.spec.beatmatch && p.spec.fx != FxLane::Roll, "{:?}", p.spec);
        }
    }

    #[test]
    fn a_set_is_not_one_move_over_and_over_and_a_pair_is_always_mixed_the_same_way() {
        // Club tracks at nearby tempos, in keys that go together: any of them could be
        // bass-swapped into any other, and was, every time.
        let tracks: Vec<TrackAnalysis> = (0..10).map(|i| TrackAnalysis { anchor_ms: i as f32 * 7.0, ..club(122.0 + i as f32 * 0.5, "8A") }).collect();
        let mut seen = std::collections::HashSet::new();
        for a in &tracks {
            for b in &tracks {
                if a.bpm == b.bpm {
                    continue;
                }
                let (p, _, sc) = auto_plan(a, b);
                assert_eq!(auto_plan(a, b).0, p);
                assert!(p.spec.overlaps() && p.spec.beatmatch, "{:?}", p.spec);
                // Never much worse a mix than the best there was.
                let best = auto_moves(a, b).iter().map(|m| m.2.total).fold(f32::INFINITY, f32::min);
                assert!(sc.total <= best + MOVE_SLACK + 1e-4);
                seen.insert(p.spec.mov());
            }
        }
        assert!(seen.len() >= 4, "only {seen:?}");
        assert!(seen.iter().any(|m| m.3 != FxLane::None) && seen.iter().any(|m| m.3 == FxLane::None), "{seen:?}");
    }

    #[test]
    fn a_roll_halves_its_loop_into_the_drop_and_the_outgoing_song_is_gone_from_there() {
        let spec = TransitionSpec::preset(Preset::Roll, true);
        let (at, beat) = (spec.drop_point().unwrap(), 1.0 / (spec.bars as f32 * 4.0));
        assert_eq!(at, 0.5);
        let roll = |beats_before: f32| deck_params(&spec, at - beats_before * beat, false).roll;
        assert_eq!([roll(9.0), roll(7.5), roll(4.5), roll(3.0), roll(1.5), roll(0.5)], [0.0, 1.0, 1.0, 0.5, 0.25, 0.125]);
        assert_eq!(deck_params(&spec, at - 7.5 * beat, true).roll, 0.0, "only the outgoing deck rolls");
        // Layered up to the drop, the next song without its bass; then only the next song, whole.
        let (o, i) = (deck_params(&spec, at - 2.0 * beat, false), deck_params(&spec, at - 2.0 * beat, true));
        assert!(o.gain > 0.6 && i.gain > 0.6 && i.bass < 0.01 && o.bass > 0.99, "{o:?} {i:?}");
        let (o, i) = (deck_params(&spec, at, false), deck_params(&spec, at, true));
        assert!(o.gain < 1e-3 && (i.gain - 1.0).abs() < 1e-3 && i.bass > 0.99, "{o:?} {i:?}");
        // An echo throw sends the last beat and nothing after, and takes the song out too.
        let echo = TransitionSpec::preset(Preset::Echo, true);
        let at = echo.drop_point().unwrap();
        assert!(deck_params(&echo, at - 0.25 * beat, false).echo_send > 0.9);
        assert_eq!(deck_params(&echo, at - 2.0 * beat, false).echo_send, 0.0);
        assert_eq!(deck_params(&echo, at + beat, false).echo_send, 0.0);
        assert!(deck_params(&echo, at + beat, false).gain < 1e-3);
    }

    #[test]
    fn layered_brings_the_next_song_in_a_band_at_a_time() {
        let spec = TransitionSpec { preset: Preset::Custom, ..TransitionSpec::preset(Preset::Layer, true) };
        let at = |t: f32, incoming: bool| deck_params(&spec, t, incoming);
        // Its highs over the outgoing song, which is still all there and barely turned down.
        let (o, i) = (at(0.3, false), at(0.3, true));
        assert!(i.high == 1.0 && i.mid < 0.01 && i.bass < 0.01, "{i:?}");
        assert!(o.bass == 1.0 && o.mid == 1.0 && o.high == 1.0 && o.gain > 0.95, "{o:?}");
        // The mids trade places half way; the bass is still the outgoing song's.
        let (o, i) = (at(0.7, false), at(0.7, true));
        assert!(i.mid > 0.99 && o.mid < 0.35 && o.bass == 1.0 && i.bass < 0.01, "{o:?} {i:?}");
        // After the swap the outgoing song has no bass, and thins away to nothing.
        let (o, i) = (at(0.9, false), at(0.9, true));
        assert!(i.bass > 0.99 && o.bass < 0.01 && o.hp_hz > 500.0 && o.high < 0.5, "{o:?} {i:?}");
        assert!(at(1.0, false).gain < 1e-3 && (at(1.0, true).gain - 1.0).abs() < 1e-3);
        // A bass drop leaves a bar with neither bass before the new one lands.
        let drop = TransitionSpec { eq: EqLane::BassDrop, ..TransitionSpec::preset(Preset::Blend, true) };
        let beat = 1.0 / 64.0;
        let (o, i) = (deck_params(&drop, 0.75 - 2.0 * beat, false), deck_params(&drop, 0.75 - 2.0 * beat, true));
        assert!(o.bass < 0.01 && i.bass < 0.01, "{o:?} {i:?}");
        assert!(deck_params(&drop, 0.75 - 5.0 * beat, false).bass > 0.99);
        assert!(deck_params(&drop, 0.75, true).bass > 0.99);
    }

    /// What Auto would play between real songs, from their kept analyses (one JSON file
    /// each, as `dj_track_analysis.analysis_json` has them):
    /// `YTM_DJ_ANALYSES=/dir cargo test -p ytm-core -- --ignored moves_of_analyses --nocapture`
    #[test]
    #[ignore]
    fn moves_of_analyses() {
        let dir = std::env::var("YTM_DJ_ANALYSES").expect("set YTM_DJ_ANALYSES");
        let mut paths: Vec<_> = std::fs::read_dir(dir).unwrap().filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|e| e == "json")).collect();
        paths.sort();
        let tracks: Vec<(String, TrackAnalysis)> = paths
            .iter()
            .filter_map(|p| Some((p.file_stem()?.to_string_lossy().chars().take(22).collect(), serde_json::from_str(&std::fs::read_to_string(p).ok()?).ok()?)))
            .collect();
        let verbose = std::env::var("YTM_DJ_VERBOSE").is_ok();
        let mut tally: std::collections::BTreeMap<String, usize> = Default::default();
        let mut bests: std::collections::BTreeMap<String, usize> = Default::default();
        for (na, a) in &tracks {
            for (nb, b) in &tracks {
                if na == nb {
                    continue;
                }
                let name = |s: &TransitionSpec| format!("{:?}/{:?}/{:?}/{:?}{}", s.volume, s.eq, s.filter, s.fx, if s.beatmatch { "" } else { " unmatched" });
                let (p, why, sc) = auto_plan(a, b);
                let mut moves = auto_moves(a, b);
                moves.sort_by(|x, y| x.2.total.total_cmp(&y.2.total));
                *tally.entry(name(&p.spec)).or_default() += 1;
                *bests.entry(name(&moves[0].0.spec)).or_default() += 1;
                println!("{na:>22} -> {nb:<22} {:<44} {:>2}b {why:?} cost {:.2} (best {:.2})", name(&p.spec), p.spec.bars, sc.total, moves[0].2.total);
                if verbose {
                    for (mp, _, ms) in moves.iter().take(8) {
                        println!("{:>50} {:<44} {:>2}b {:.2}: bass {:.2} voc {:.2} harm {:.2} energy {:.2} stretch {:.2} pos {:.2} phrase {:.2}", "", name(&mp.spec), mp.spec.bars, ms.total, ms.bass_clash, ms.vocal_clash, ms.harmonic_clash, ms.energy_dip, ms.stretch_cost, ms.position_cost, ms.phrase_bonus);
                    }
                }
            }
        }
        println!("=== played ===");
        for (k, v) in &tally {
            println!("{v:>4}  {k}");
        }
        println!("=== best-scoring (what it would be with no variety) ===");
        for (k, v) in &bests {
            println!("{v:>4}  {k}");
        }
    }

    #[test]
    fn mix_out_avoids_singing_in_the_outro() {
        let bar = 240.0 / 124.0;
        let a = synthetic(124.0, "8A", bar * 128.0, bar * 16.0, bar * 88.0, 0.8, 0.8, (bar * 88.0, bar * 104.0));
        let p = pick_mix_out(&a, 16);
        assert!(p >= bar as f64 * 104.0 * 1000.0 - 1.0, "picked {p} inside the singing");
    }
}
