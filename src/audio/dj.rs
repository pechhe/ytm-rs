//! Desktop adapter over `ytm_core::dj` (shared single source of truth with iOS).
//!
//! Adds `analyze_shared` which decodes a desktop `stream::Shared` audio buffer into mono PCM
//! and delegates to `ytm_core::dj::analyze_mono`.

use std::sync::Arc;
use std::time::Duration;

use crate::library_db::DjAnalysis;
use crate::stream::{self, Shared};

pub use ytm_core::dj::*;

/// Decode up to 40 seconds of a track from `Shared` and estimate BPM, beat grid,
/// Camelot musical key, and intro/outro cues. Runs quickly on a background thread.
pub fn analyze_shared(shared: Arc<Shared>, duration: Duration) -> Option<DjAnalysis> {
    let mut d = stream::decoder(shared, true).ok()?;
    let ch = rodio::Source::channels(&d).get() as usize;
    let rate = rodio::Source::sample_rate(&d).get();
    if ch == 0 || rate == 0 {
        return None;
    }
    let start_offset = if duration > Duration::from_secs(75) {
        Duration::from_secs(15)
    } else {
        Duration::ZERO
    };
    if !start_offset.is_zero() {
        let _ = rodio::Source::try_seek(&mut d, start_offset);
    }
    let max_frames = (rate as usize) * 40;
    let mut mono = Vec::with_capacity(max_frames);
    let mut frame_acc = 0.0f32;
    let mut ch_i = 0usize;
    for sample in d {
        frame_acc += sample;
        ch_i += 1;
        if ch_i == ch {
            mono.push(frame_acc / ch as f32);
            frame_acc = 0.0;
            ch_i = 0;
            if mono.len() >= max_frames {
                break;
            }
        }
    }
    if mono.len() < (rate as usize) * 4 {
        return None;
    }
    Some(analyze_mono(&mono, rate, duration.as_millis() as f32))
}
