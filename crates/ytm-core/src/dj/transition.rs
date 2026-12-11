//! A transition between two songs: how it's set (length, volume, EQ and filter lanes,
//! beatmatching), what Auto picks from both songs' analyses, where it starts in each,
//! and the automation curves the mixer follows (and the editor draws).

use std::f32::consts::FRAC_PI_2;

use serde::{Deserialize, Serialize};

use super::analysis::{Band, TrackAnalysis};
use crate::smart_playlist::camelot_compatible;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Preset {
    /// Picked from both songs (see `auto_spec`).
    #[default]
    Auto,
    Fade,
    Rise,
    Blend,
    Wave,
    Cut,
    /// A lane changed by hand.
    Custom,
}

impl Preset {
    /// The ones offered, in order.
    pub const SHOWN: [Self; 6] = [Self::Auto, Self::Fade, Self::Rise, Self::Blend, Self::Wave, Self::Cut];
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum VolumeLane {
    /// The next song comes up over the first quarter, both play, and this one goes over
    /// the last quarter.
    #[default]
    Overlap,
    /// Equal-power crossfade over the whole length.
    FadeOutIn,
    /// Straight over on the middle downbeat.
    Cut,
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
}

impl VolumeLane {
    pub const ALL: [Self; 3] = [Self::Overlap, Self::FadeOutIn, Self::Cut];
}
impl EqLane {
    pub const ALL: [Self; 3] = [Self::None, Self::BassSwap, Self::CenterBassSwap];
}
impl FilterLane {
    pub const ALL: [Self; 4] = [Self::None, Self::LowPassOut, Self::HighPassIn, Self::Both];
}

/// Transition lengths offered, in bars.
pub const BAR_CHOICES: [u8; 4] = [4, 8, 16, 32];

/// Beatmatching stretches the next song only this far (10%).
pub const MAX_STRETCH: f64 = 0.10;

/// How a transition is set: what's saved for a pair of songs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TransitionSpec {
    pub preset: Preset,
    pub bars: u8,
    pub volume: VolumeLane,
    pub eq: EqLane,
    pub filter: FilterLane,
    pub beatmatch: bool,
}

impl Default for TransitionSpec {
    fn default() -> Self {
        Self { preset: Preset::Auto, bars: 16, volume: VolumeLane::Overlap, eq: EqLane::BassSwap, filter: FilterLane::None, beatmatch: true }
    }
}

impl TransitionSpec {
    /// A preset's lanes and length; Auto's come from the songs (`auto_spec`).
    pub fn preset(preset: Preset, beatmatch: bool) -> Self {
        let (bars, volume, eq, filter) = match preset {
            Preset::Fade => (8, VolumeLane::FadeOutIn, EqLane::None, FilterLane::None),
            Preset::Rise => (16, VolumeLane::FadeOutIn, EqLane::None, FilterLane::Both),
            Preset::Blend => (16, VolumeLane::Overlap, EqLane::BassSwap, FilterLane::None),
            Preset::Wave => (8, VolumeLane::Overlap, EqLane::CenterBassSwap, FilterLane::LowPassOut),
            Preset::Cut => (4, VolumeLane::Cut, EqLane::None, FilterLane::None),
            Preset::Auto | Preset::Custom => return Self { preset, beatmatch, ..Self::default() },
        };
        Self { preset, bars, volume, eq, filter, beatmatch }
    }

    /// Both songs' beats play on top of each other somewhere in it (all but a cut).
    pub fn overlaps(&self) -> bool {
        self.volume != VolumeLane::Cut
    }
}

/// A song's beat grid is trusted to line kicks up from this `grid_confidence` on.
pub const MIN_GRID_CONFIDENCE: f32 = 0.6;

/// Both songs' grids can be trusted to line their kicks up.
pub fn grids_trusted(out: &TrackAnalysis, inn: &TrackAnalysis) -> bool {
    out.grid_confidence >= MIN_GRID_CONFIDENCE && inn.grid_confidence >= MIN_GRID_CONFIDENCE
}

/// `plan` lays beats over each other on a grid that isn't trusted (only when it was
/// picked by hand: Auto doesn't), so the kicks may drift apart.
pub fn kicks_may_drift(plan: &Plan, out: &TrackAnalysis, inn: &TrackAnalysis) -> bool {
    plan.spec.overlaps() && !grids_trusted(out, inn)
}

/// Why Auto picked what it did, for tests and the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoReason {
    /// A song's beat grid can't be trusted: a quick cut on a phrase, filtered out
    /// before it, with no beats on top of each other.
    UncertainGrid,
    /// Tempos too far apart and keys that clash: a cut.
    FarAndClashing,
    /// Tempos too far apart: a short fade, without beatmatching.
    FarTempo,
    /// Keys that clash: a short fade.
    ClashingKeys,
    /// The next song starts in a breakdown: filtered in.
    Breakdown,
    /// Both bass-heavy: bass swap.
    BothBassHeavy,
    Plain,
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
/// Tempos further apart than this are mixed short.
const FAR_TEMPO: f64 = 0.08;

/// What Auto picks for `out` into `inn`, and why.
pub fn auto_spec(out: &TrackAnalysis, inn: &TrackAnalysis) -> (TransitionSpec, AutoReason) {
    let ratio = best_bpm_ratio(out.bpm, inn.bpm) as f64;
    let gap = (ratio - 1.0).abs();
    let keys_ok = out.key == inn.key || camelot_compatible(&out.key, &inn.key);
    // As long as both songs' ends allow: their outro and intro, in whole phrases.
    let out_room = (out.music_end_ms - out.outro_start_ms).max(0.0) as f64 / out.bar_ms();
    let in_room = (inn.intro_end_ms - inn.music_start_ms).max(0.0) as f64 / inn.bar_ms();
    let room = out_room.min(in_room);
    let bars = if room >= 32.0 { 32 } else if room >= 16.0 { 16 } else { 8 };
    let beatmatch = gap <= MAX_STRETCH;

    let mix_out = pick_mix_out(out, bars);
    let len = bars as f64 * out.bar_ms();
    let in_from = inn.first_downbeat();
    let in_to = in_from + bars as f64 * inn.bar_ms();
    let out_bass = out.mean_level(Band::Bass, mix_out, mix_out + len) / out.body_bass();
    let in_bass = inn.mean_level(Band::Bass, in_from, in_to) / inn.body_bass();
    let heavy = |rel: f32, a: &TrackAnalysis, from: f64, to: f64| rel >= BASS_HEAVY && a.bass_share(from, to) >= BASS_SHARE;
    let both_heavy = heavy(out_bass, out, mix_out, mix_out + len) && heavy(in_bass, inn, in_from, in_to);
    let breakdown = in_bass < BREAKDOWN_BASS && inn.intro_end_ms as f64 > in_from + inn.bar_ms() * 4.0;

    let spec = |bars, volume, eq, filter, beatmatch| TransitionSpec { preset: Preset::Auto, bars, volume, eq, filter, beatmatch };
    if !grids_trusted(out, inn) {
        return (spec(4, VolumeLane::Cut, EqLane::None, FilterLane::LowPassOut, false), AutoReason::UncertainGrid);
    }
    if gap > FAR_TEMPO && !keys_ok {
        return (spec(4, VolumeLane::Cut, EqLane::None, FilterLane::None, false), AutoReason::FarAndClashing);
    }
    if gap > FAR_TEMPO {
        return (spec(4, VolumeLane::FadeOutIn, EqLane::None, FilterLane::None, beatmatch), AutoReason::FarTempo);
    }
    if !keys_ok {
        let eq = if both_heavy { EqLane::CenterBassSwap } else { EqLane::None };
        return (spec(bars.min(8), VolumeLane::FadeOutIn, eq, FilterLane::None, beatmatch), AutoReason::ClashingKeys);
    }
    if breakdown {
        return (spec(bars, VolumeLane::FadeOutIn, EqLane::None, FilterLane::Both, beatmatch), AutoReason::Breakdown);
    }
    if both_heavy {
        let eq = if bars <= 8 { EqLane::CenterBassSwap } else { EqLane::BassSwap };
        return (spec(bars, VolumeLane::Overlap, eq, FilterLane::None, beatmatch), AutoReason::BothBassHeavy);
    }
    (spec(bars, VolumeLane::FadeOutIn, EqLane::None, FilterLane::None, beatmatch), AutoReason::Plain)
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
        // Into its outro is best; each bar earlier costs a little, singing a lot.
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
    /// Where the incoming song comes in from (its first downbeat).
    pub mix_in_ms: f64,
    /// Both songs' grids: beat length and a downbeat.
    pub out_beat_ms: f64,
    pub out_anchor_ms: f64,
    pub in_beat_ms: f64,
    pub in_anchor_ms: f64,
    /// How fast the incoming song plays while they're mixed, to match the outgoing's
    /// tempo (1 without beatmatching).
    pub ratio: f64,
}

impl Plan {
    pub fn beatmatched(&self) -> bool {
        self.ratio != 1.0
    }

    /// The songs' tempos are too far apart for beatmatching to stretch one to the other.
    pub fn tempos_too_far(&self) -> bool {
        let bpm = |beat_ms: f64| (60_000.0 / beat_ms.max(1.0)) as f32;
        (best_bpm_ratio(bpm(self.out_beat_ms), bpm(self.in_beat_ms)) as f64 - 1.0).abs() > MAX_STRETCH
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

/// The transition `spec` describes, from `out` into `inn`. Auto's lanes come from the songs.
pub fn plan(out: &TrackAnalysis, inn: &TrackAnalysis, spec: TransitionSpec) -> Plan {
    let spec = if spec.preset == Preset::Auto { TransitionSpec { beatmatch: spec.beatmatch && auto_spec(out, inn).0.beatmatch, ..auto_spec(out, inn).0 } } else { spec };
    let bars = if BAR_CHOICES.contains(&spec.bars) { spec.bars } else { 16 };
    // A cut lands on the phrase picked (the end of the one before), half way through.
    let picked = pick_mix_out(out, bars);
    let mix_out_ms = if spec.volume == VolumeLane::Cut { (picked - bars as f64 * out.bar_ms() / 2.0).max(0.0) } else { picked };
    // A song shorter than the transition has it cut to what's left.
    let len_ms = (bars as f64 * out.bar_ms()).min((out.music_end_ms as f64 - mix_out_ms).max(out.bar_ms()));
    let ratio = best_bpm_ratio(out.bpm, inn.bpm) as f64;
    let ratio = if spec.beatmatch && (ratio - 1.0).abs() <= MAX_STRETCH { ratio } else { 1.0 };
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
    }
}

/// Plan an immediate or re-armed beat-aligned transition starting on the next downbeat
/// at or after `from_ms`. Used both for the user's "Mix Next" trigger (mid-song) and
/// when scrubbing past the natural `mix_out_ms` so a smooth mix still happens instead of a cut.
pub fn plan_from(
    out: &TrackAnalysis,
    inn: &TrackAnalysis,
    spec: TransitionSpec,
    from_ms: f64,
    max_bars: u8,
) -> Plan {
    let spec = if spec.preset == Preset::Auto { auto_spec(out, inn).0 } else { spec };
    let bar_ms = out.bar_ms().max(500.0);
    let anchor = out.anchor_ms as f64;
    // Snap `from_ms` forward to the next bar boundary aligned with `out.anchor_ms`.
    let n = ((from_ms - anchor) / bar_ms).ceil().max(0.0);
    let mut mix_out_ms = (anchor + n * bar_ms).max(0.0);
    let end_ms = out.music_end_ms as f64;
    if mix_out_ms + bar_ms * 2.0 > end_ms {
        mix_out_ms = (end_ms - bar_ms * 4.0).max(from_ms.min(end_ms - bar_ms).max(0.0));
    }
    let remaining_bars = ((end_ms - mix_out_ms).max(bar_ms) / bar_ms).floor() as u8;
    let target = spec.bars.min(max_bars.max(4)).max(4);
    let bars = if remaining_bars >= target {
        target
    } else if remaining_bars >= 16 {
        16
    } else if remaining_bars >= 8 {
        8
    } else {
        remaining_bars.max(4)
    };
    let len_ms = (bars as f64 * bar_ms).min((end_ms - mix_out_ms).max(bar_ms));
    let ratio = best_bpm_ratio(out.bpm, inn.bpm) as f64;
    let ratio = if spec.beatmatch && (ratio - 1.0).abs() <= MAX_STRETCH { ratio } else { 1.0 };
    Plan {
        spec: TransitionSpec { bars, ..spec },
        mix_out_ms,
        len_ms,
        mix_in_ms: inn.first_downbeat(),
        out_beat_ms: out.beat_ms(),
        out_anchor_ms: anchor,
        in_beat_ms: inn.beat_ms(),
        in_anchor_ms: inn.anchor_ms as f64,
        ratio,
    }
}

/// What one deck does at a point of the transition.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeckParams {
    pub gain: f32,
    /// The bass's gain, 0 (gone) to 1.
    pub bass: f32,
    /// Low-pass and high-pass cutoffs (Hz); `OPEN_LP` and `OPEN_HP` leave it all.
    pub lp_hz: f32,
    pub hp_hz: f32,
}

pub const OPEN_LP: f32 = 20_000.0;
pub const OPEN_HP: f32 = 20.0;
/// How far the filters close: the outgoing song down to its lows, the incoming from thin.
const LP_CLOSED: f32 = 250.0;
const HP_CLOSED: f32 = 1_200.0;

impl DeckParams {
    pub const UNITY: Self = Self { gain: 1.0, bass: 1.0, lp_hz: OPEN_LP, hp_hz: OPEN_HP };
}

fn smoothstep(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// The volume lane's two gains at `t` (0..1 through the transition), before loudness
/// is evened out.
fn volume(spec: &TransitionSpec, t: f32) -> (f32, f32) {
    let beat = 1.0 / (spec.bars.max(1) as f32 * 4.0);
    match spec.volume {
        VolumeLane::Overlap => {
            let inn = if t < 0.25 { (t / 0.25 * FRAC_PI_2).sin() } else { 1.0 };
            let out = if t < 0.75 { 1.0 } else { ((t - 0.75) / 0.25 * FRAC_PI_2).cos() };
            (out.max(0.0), inn.max(0.0))
        }
        VolumeLane::FadeOutIn => ((t * FRAC_PI_2).cos().max(0.0), (t * FRAC_PI_2).sin().max(0.0)),
        VolumeLane::Cut => {
            // A sixteenth of a beat: too short to hear as a fade, long enough not to click.
            let s = ((t - 0.5) / (beat / 16.0)).clamp(0.0, 1.0);
            (1.0 - s, s)
        }
    }
}

/// Where the bass swaps over (0..1), if it does.
pub fn swap_point(eq: EqLane) -> Option<f32> {
    match eq {
        EqLane::None => None,
        EqLane::BassSwap => Some(0.75),
        EqLane::CenterBassSwap => Some(0.5),
    }
}

/// What a deck does at `t` (0..1 through the transition; outside it, it's as it is
/// before or after): the outgoing deck unless `incoming`.
pub fn deck_params(spec: &TransitionSpec, t: f32, incoming: bool) -> DeckParams {
    let t = t.clamp(0.0, 1.0);
    let (go, gi) = volume(spec, t);
    // Equal loudness: both at full together would be 3 dB louder (and could clip).
    let power = (go * go + gi * gi).sqrt();
    let even = if power > 1.0 { 1.0 / power } else { 1.0 };
    let gain = if incoming { gi } else { go } * even;
    let beat = 1.0 / (spec.bars.max(1) as f32 * 4.0);
    let bass = match swap_point(spec.eq) {
        Some(at) => {
            let s = smoothstep((t - at) / beat);
            if incoming { s } else { 1.0 - s }
        }
        None => 1.0,
    };
    let lp = matches!(spec.filter, FilterLane::LowPassOut | FilterLane::Both) && !incoming;
    let hp = matches!(spec.filter, FilterLane::HighPassIn | FilterLane::Both) && incoming;
    let lp_hz = if lp { OPEN_LP * (LP_CLOSED / OPEN_LP).powf(smoothstep(t)) } else { OPEN_LP };
    let hp_hz = if hp { HP_CLOSED * (OPEN_HP / HP_CLOSED).powf(smoothstep(t)) } else { OPEN_HP };
    DeckParams { gain, bass, lp_hz, hp_hz }
}

/// A filter's cutoff as how far it's closed, 0 (open) to 1, for drawing its curve.
pub fn filter_closed(p: &DeckParams) -> f32 {
    let lp = (OPEN_LP / p.lp_hz).ln() / (OPEN_LP / LP_CLOSED).ln();
    let hp = (p.hp_hz / OPEN_HP).ln() / (HP_CLOSED / OPEN_HP).ln();
    lp.max(hp).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    #[test]
    fn plan_from_snaps_to_next_bar_and_fits_remaining_room() {
        let out = synthetic(120.0, "8A", 240.0, 16.0, 180.0, 0.85, 0.4, (30.0, 150.0));
        let inn = synthetic(124.0, "8A", 240.0, 16.0, 180.0, 0.85, 0.4, (30.0, 150.0));
        // Mid-song Mix Now at 45_100ms snaps forward to bar boundary 46_000ms and caps to <= 12 bars
        let p = plan_from(&out, &inn, TransitionSpec::default(), 45_100.0, 12);
        assert!((p.mix_out_ms - 46_000.0).abs() < 1.0, "mix_out_ms={}", p.mix_out_ms);
        assert!(p.spec.bars <= 12 && p.spec.bars >= 4);
        assert!(p.mix_out_ms + p.len_ms <= out.music_end_ms as f64 + 1.0);
        // Late scrub at 230_000ms (only 10s = 5 bars left) fits cleanly inside remaining room
        let late = plan_from(&out, &inn, TransitionSpec::default(), 230_000.0, 12);
        assert!(late.mix_out_ms + late.len_ms <= out.music_end_ms as f64 + 1.0);
        assert!(late.len_ms >= 2_000.0);
    }

    use super::*;
    use crate::dj::analysis::{ANALYSIS_VERSION, ENV_HZ, VOCAL_HZ};

    /// A made-up analysis: `secs` long at `bpm`, its body from `intro_end` to
    /// `outro_start` (s) with bass at `body_bass` and the intro's at `intro_bass` (0..1),
    /// singing from `vocal.0` to `vocal.1` s.
    fn synthetic(bpm: f32, key: &str, secs: f32, intro_end: f32, outro_start: f32, body_bass: f32, intro_bass: f32, vocal: (f32, f32)) -> TrackAnalysis {
        let n = (secs * ENV_HZ) as usize;
        let at = |i: usize| i as f32 / ENV_HZ;
        let bass = (0..n).map(|i| {
            let t = at(i);
            let v = if t < intro_end { intro_bass } else if t < outro_start { body_bass } else { body_bass * 0.9 };
            (v * 255.0) as u8
        }).collect();
        let flat = |v: f32| vec![(v * 255.0) as u8; n];
        let vocal = (0..(secs * VOCAL_HZ) as usize).map(|i| {
            let t = i as f32 / VOCAL_HZ;
            if t >= vocal.0 && t < vocal.1 { 230 } else { 10 }
        }).collect();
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
            phrases,
            music_start_ms: 0.0,
            music_end_ms: secs * 1000.0,
            intro_end_ms: intro_end * 1000.0,
            outro_start_ms: outro_start * 1000.0,
            grid_confidence: 1.0,
        }
    }

    fn club(bpm: f32, key: &str) -> TrackAnalysis {
        // 128 bars at 120 BPM is 256 s; the outro and intro are 32 bars each.
        let bar = 240.0 / bpm;
        let secs = bar * 128.0;
        synthetic(bpm, key, secs, bar * 32.0, bar * 96.0, 0.8, 0.8, (bar * 40.0, bar * 80.0))
    }

    #[test]
    fn two_bass_heavy_club_tracks_get_a_long_beatmatched_bass_swap() {
        let (a, b) = (club(124.0, "8A"), club(126.0, "9A"));
        let (spec, why) = auto_spec(&a, &b);
        assert_eq!(why, AutoReason::BothBassHeavy);
        assert_eq!((spec.volume, spec.eq, spec.bars), (VolumeLane::Overlap, EqLane::BassSwap, 32));
        assert!(spec.beatmatch);
        let p = plan(&a, &b, spec);
        // Mixes out at the outro's first phrase, on a downbeat; in from the first downbeat.
        assert!((p.mix_out_ms - a.outro_start_ms as f64).abs() < 1.0, "{} vs {}", p.mix_out_ms, a.outro_start_ms);
        assert_eq!(p.mix_in_ms, 0.0);
        assert!((p.ratio - 124.0 / 126.0).abs() < 1e-4);
    }

    #[test]
    fn far_tempos_mix_short_and_unstretched_and_clashing_keys_too_cut() {
        let (a, far) = (club(124.0, "8A"), club(140.0, "9A"));
        let (spec, why) = auto_spec(&a, &far);
        assert_eq!(why, AutoReason::FarTempo);
        assert_eq!((spec.volume, spec.bars), (VolumeLane::FadeOutIn, 4));
        assert_eq!(plan(&a, &far, spec).ratio, 1.0, "12% apart is past what beatmatching stretches");

        let clash = club(140.0, "3B");
        let (spec, why) = auto_spec(&a, &clash);
        assert_eq!(why, AutoReason::FarAndClashing);
        assert_eq!((spec.volume, spec.bars), (VolumeLane::Cut, 4));

        let near_clash = club(125.0, "3B");
        let (spec, why) = auto_spec(&a, &near_clash);
        assert_eq!(why, AutoReason::ClashingKeys);
        assert!(spec.bars <= 8 && spec.volume == VolumeLane::FadeOutIn);
    }

    #[test]
    fn an_untrusted_grid_gets_a_cut_on_a_phrase_with_no_beats_on_top_of_each_other() {
        let (a, mut b) = (club(124.0, "8A"), club(126.0, "9A"));
        b.grid_confidence = MIN_GRID_CONFIDENCE - 0.01;
        for (out, inn) in [(&a, &b), (&b, &a)] {
            let (spec, why) = auto_spec(out, inn);
            assert_eq!(why, AutoReason::UncertainGrid);
            assert_eq!((spec.volume, spec.eq, spec.bars, spec.beatmatch), (VolumeLane::Cut, EqLane::None, 4, false));
            assert!(!spec.overlaps());
            // Auto, beatmatching asked for or not: unstretched, and cut on a phrase start.
            let p = plan(out, inn, TransitionSpec::default());
            assert_eq!(p.spec.volume, VolumeLane::Cut);
            assert_eq!(p.ratio, 1.0);
            let cut = p.mix_out_ms + p.len_ms / 2.0;
            assert!(out.phrases.iter().any(|&ph| (ph as f64 - cut).abs() < 1.0), "cut at {cut}");
            assert!(!kicks_may_drift(&p, out, inn));
            // Unstretched because of the grid, not the tempos.
            assert!(!p.tempos_too_far());
            // Never both at once, but for the sixteenth of a beat the cut takes.
            let after = 0.5 + 1.0 / (p.spec.bars as f32 * 4.0 * 16.0);
            assert_eq!(deck_params(&p.spec, 0.499, true).gain, 0.0);
            assert_eq!(deck_params(&p.spec, after, false).gain, 0.0);
        }
        // Just trusted: Auto mixes as before.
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
        // A cut picked by hand has nothing to drift.
        assert!(!kicks_may_drift(&plan(&a, &b, TransitionSpec::preset(Preset::Cut, true)), &a, &b));
        // Trusted grids are never flagged.
        a.grid_confidence = 1.0;
        assert!(!kicks_may_drift(&p, &a, &b));
    }

    #[test]
    fn a_next_song_starting_in_a_breakdown_is_filtered_in() {
        let a = club(124.0, "8A");
        let bar = 240.0 / 124.0;
        let b = synthetic(124.0, "8A", bar * 128.0, bar * 32.0, bar * 96.0, 0.8, 0.05, (0.0, 0.0));
        let (spec, why) = auto_spec(&a, &b);
        assert_eq!(why, AutoReason::Breakdown);
        assert_eq!(spec.filter, FilterLane::Both);
    }

    #[test]
    fn mix_out_avoids_singing_in_the_outro() {
        let bar = 240.0 / 124.0;
        // Singing through the outro's first 16 bars: the transition starts after it.
        let a = synthetic(124.0, "8A", bar * 160.0, bar * 32.0, bar * 96.0, 0.8, 0.8, (bar * 90.0, bar * 112.0));
        let p = pick_mix_out(&a, 16);
        let p_bars = p / 1000.0 / bar as f64;
        assert!((p_bars - 112.0).abs() < 0.01, "mixes out at bar {p_bars}");
        assert!(a.vocal_mean(p, p + 16.0 * bar as f64 * 1000.0) < 0.1);
    }

    #[test]
    fn automation_swaps_bass_on_a_bar_and_keeps_loudness_even() {
        let spec = TransitionSpec::preset(Preset::Blend, true);
        for i in 0..=400 {
            let t = i as f32 / 400.0;
            let (o, n) = (deck_params(&spec, t, false), deck_params(&spec, t, true));
            // One bass line at a time, but for the one beat the swap takes.
            let beat = 1.0 / (spec.bars as f32 * 4.0);
            if (t - 0.75).abs() > beat * 1.01 {
                assert!(o.bass.min(n.bass) < 0.01, "both basses at t={t}");
            }
            let power = o.gain * o.gain + n.gain * n.gain;
            assert!(power <= 1.0001, "louder than one song at t={t}: {power}");
        }
        assert_eq!(deck_params(&spec, 0.0, false), DeckParams::UNITY);
        assert_eq!(deck_params(&spec, 1.0, true), DeckParams::UNITY);
    }
}
