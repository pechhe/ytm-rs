//! Mixing one song into the next: each song's analysis (beat grid, key, bands,
//! phrases, intro and outro, singing), the transition between two (set by hand or
//! picked by Auto), the deck sound that plays it, and ordering a queue so songs flow
//! by key and tempo.

pub mod analysis;
pub mod dsp;
pub mod transition;

pub use analysis::{ANALYSIS_VERSION, Analyzer, Band, BarFeature, ENV_HZ, TrackAnalysis, VOCAL_HZ, analyze};
pub use dsp::{DeckDsp, FxBuffers};
pub use transition::{plan_now, plan_at, mix_points, AutoReason, BAR_CHOICES, DeckParams, EqLane, FilterLane, FxLane, MAX_RAMP_STRETCH, MAX_STRETCH, MIN_GRID_CONFIDENCE, Plan, PlanScore, Preset, TransitionSpec, VARISPEED_MAX_GAP, VolumeLane, auto_moves, auto_plan, auto_plan_now, auto_spec, best_bpm_ratio, deck_params, grids_trusted, kicks_may_drift, plan};

use crate::library_db::TrackRecord;
use crate::smart_playlist::{camelot_compatible, parse_camelot};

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
            artist_id: None,
            first_artist: None,
            energy: None,
            bass: None,
        };
        let tracks = vec![mk("t1", 124.0, "8A"), mk("t2", 95.0, "2B"), mk("t3", 126.0, "9A")];
        let ordered = order_for_dj_mix(&tracks);
        assert_eq!(ordered[0].video_id, "t1");
        assert_eq!(ordered[1].video_id, "t3");
        assert_eq!(ordered[2].video_id, "t2");
    }
}
