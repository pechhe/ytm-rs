//! Where the rewind bars draw the playhead and the ends of what's held, steadied.
//!
//! The readings come in steps: the live edge moves as each chunk of the stream arrives (an
//! HLS station's every few seconds), the playhead as each decoded frame starts, and the
//! buffer's clock is moved back when a burst shows the audio aired earlier than thought.
//! Drawn as read, the knob near the live end hopped back and forth every frame or two. So
//! each is drawn from a steady clock instead: it runs at the rate it should (a second a
//! second while it moves), eases toward the readings, and never goes back while it moves.
//! Only a seek, a new station, or a reading far from it (the stream came back after a
//! drop) moves it at once.

use super::{PlaybackBadge, Snapshot, Health, HOLDS_MS, behind_ms, failed, playback_badge, stream_failed};

/// A reading this far from the steady value is a real move, not a step: it's taken at once.
const JUMP_MS: f64 = 10_000.0;
/// How quickly a moving value eases toward the readings, in seconds: slow enough that an
/// HLS station's live edge, read in 6 s steps, still runs at about a second a second.
const EASE_S: f64 = 2.0;
/// How quickly a still one settles on its reading (paused, it has no steps to smooth).
const SETTLE_S: f64 = 0.25;

/// One steadied value, in ms since the epoch.
#[derive(Clone, Copy, Debug, Default)]
struct Steady {
    /// The value drawn last, and when (in seconds on the UI's clock).
    last: Option<(f64, f64)>,
}

impl Steady {
    /// The value to draw at `now`, from `reading`. `moving`: it runs a second a second, and
    /// so doesn't go back.
    fn follow(&mut self, reading: i64, now: f64, moving: bool) -> i64 {
        let reading = reading as f64;
        let v = match self.last {
            Some((v, t)) => {
                let dt = (now - t).max(0.0);
                let ahead = if moving { v + dt * 1000.0 } else { v };
                let err = reading - ahead;
                if err.abs() > JUMP_MS {
                    reading
                } else {
                    let eased = ahead + err * (1.0 - (-dt / if moving { EASE_S } else { SETTLE_S }).exp());
                    if moving { eased.max(v) } else { eased }
                }
            }
            None => reading,
        };
        self.last = Some((v, now));
        v.round() as i64
    }

    /// Where it is now, with no reading to go by: as it was, run on if it moves.
    fn coast(&mut self, now: f64, moving: bool) -> Option<i64> {
        let (v, t) = self.last?;
        let v = if moving { v + (now - t).max(0.0) * 1000.0 } else { v };
        self.last = Some((v, now));
        Some(v.round() as i64)
    }

    fn set(&mut self, at: i64, now: f64) {
        self.last = Some((at as f64, now));
    }
}

/// What a rewind bar draws.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Shown {
    /// The oldest moment held.
    pub from: i64,
    /// The live end.
    pub live: i64,
    /// The playhead: at the live end exactly while live.
    pub pos: i64,
    /// Live: the playhead is pinned to the live end.
    pub pinned: bool,
}

impl Shown {
    /// Where `ms` is along a bar of what's held, from 0 at its oldest to 1 live.
    pub fn ratio(&self, ms: i64) -> f32 {
        ((ms - self.from) as f64 / (self.live - self.from).max(1) as f64).clamp(0.0, 1.0) as f32
    }

    /// How fast the playhead moves along a bar `width` wide, in points a second, so it can
    /// be drawn as often as it needs to look smooth.
    pub fn speed(&self, width: f32, playing: bool) -> f32 {
        if self.pinned || !playing {
            return 0.0;
        }
        // Both the playhead and the live end run a second a second, so it's the held part
        // growing under a playhead that's behind that moves it.
        let held = (self.live - self.from).max(1) as f32;
        width * (self.live - self.pos).max(0) as f32 * 1000.0 / (held * held)
    }
}

/// The steady clocks behind a station's rewind bars, shared by the bar and the On air page.
#[derive(Debug, Default)]
pub(super) struct Timeline {
    from: Steady,
    live: Steady,
    pos: Steady,
    /// A seek since the last frame: to there, or (`None`) live.
    jumped: Option<Option<i64>>,
}

impl Timeline {
    /// A seek: the playhead goes to `at` at once (or, for live, to the next reading).
    pub fn jump(&mut self, at: Option<i64>) {
        self.jumped = Some(at);
    }

    /// What to draw at `now` (seconds on the UI's clock) for `snap`; nothing while nothing's held.
    pub fn show(&mut self, snap: &Snapshot, now: f64) -> Option<Shown> {
        let Some((from, live)) = snap.span else {
            *self = Self::default();
            return None;
        };
        // The live end runs on while the stream comes in; the oldest once the buffer is full
        // and drops the oldest as fast as the newest come.
        let coming = !stream_failed(snap) && matches!(snap.live.health, Health::Live | Health::Reconnecting);
        let full = live - from >= HOLDS_MS - 2_000;
        let live_at = self.live.follow(live, now, coming);
        let from_at = self.from.follow(from, now, coming && full).min(live_at);
        match self.jumped.take() {
            Some(Some(at)) => self.pos.set(at, now),
            Some(None) => self.pos = Steady::default(),
            None => {}
        }
        let behind = snap.position_ms.map_or(0, |p| behind_ms(snap, p));
        let pinned = snap.position_ms.is_some() && playback_badge(snap, behind) == Some(PlaybackBadge::Live);
        let moving = !snap.paused && !failed(snap) && !snap.played_out;
        let pos = if pinned {
            // Followed to the live end, so it eases off it rather than hopping when it unpins.
            self.pos.set(live_at, now);
            live_at
        } else {
            match snap.position_ms {
                Some(p) => self.pos.follow(p, now, moving),
                None => self.pos.coast(now, false).unwrap_or(live_at),
            }
            .clamp(from_at, live_at)
        };
        Some(Shown { from: from_at, live: live_at, pos, pinned })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::radio::Live;

    const T0: i64 = 1_700_000_000_000;

    /// A station as the buffer reads it at `t` seconds in: the live edge steps as each
    /// `chunk_ms` chunk arrives, with the arrival jittered; the playhead steps as each 26 ms
    /// frame starts, lagging live by `behind_ms` and jumping at each chunk's own stamp.
    fn reading(t: f64, behind_ms: i64, chunk_ms: i64, paused_at: Option<f64>) -> Snapshot {
        let ms = (t * 1000.0) as i64;
        let jitter = |n: i64| (n * 7919 % 13) * 23 - 150;
        let live = T0 + 60_000 + (ms / chunk_ms) * chunk_ms + jitter(ms / chunk_ms);
        let heard = paused_at.map_or(ms, |p| (p * 1000.0) as i64);
        let frame = heard / 26 * 26;
        let pos = T0 + 60_000 + frame - behind_ms + jitter(frame / chunk_ms) / 2;
        Snapshot {
            live: Live { health: Health::Live, ..Default::default() },
            span: Some((T0, live)),
            position_ms: Some(pos),
            paused: paused_at.is_some(),
            output_ready: true,
            ..Default::default()
        }
    }

    /// Frames at 60 a second for `secs`, from `start`: what's drawn at each.
    fn run(tl: &mut Timeline, start: f64, secs: f64, snap: impl Fn(f64) -> Snapshot) -> Vec<Shown> {
        (0..(secs * 60.0) as usize).map(|i| start + i as f64 / 60.0).map(|t| tl.show(&snap(t), t).unwrap()).collect()
    }

    #[test]
    fn live_pins_the_knob_to_the_live_end() {
        let mut tl = Timeline::default();
        for s in run(&mut tl, 0.0, 10.0, |t| reading(t, 2_500, 900, None)) {
            assert!(s.pinned);
            assert_eq!(s.pos, s.live);
            assert_eq!(s.ratio(s.pos), 1.0);
        }
    }

    #[test]
    fn behind_live_the_playhead_never_goes_back_and_moves_smoothly() {
        // A minute held, 30 s behind, a 500 px bar: where the knob shook a few points.
        for chunk in [400, 900, 6_000] {
            let mut tl = Timeline::default();
            let shown = run(&mut tl, 0.0, 30.0, |t| reading(t, 30_000, chunk, None));
            for w in shown.windows(2).skip(60) {
                let (a, b) = (w[0], w[1]);
                assert!(!b.pinned);
                assert!(b.pos >= a.pos, "{chunk} ms chunks: the playhead went back ({a:?} → {b:?})");
                assert!(b.live >= a.live, "{chunk} ms chunks: the live end went back ({a:?} → {b:?})");
                let dx = (b.ratio(b.pos) - a.ratio(a.pos)) * 500.0;
                assert!(dx.abs() < 0.5, "{chunk} ms chunks: the knob hopped {dx} points ({a:?} → {b:?})");
            }
            // And it keeps up: about where it's heard.
            let last = shown.last().unwrap();
            let read = reading(29.98, 30_000, chunk, None);
            assert!((last.pos - read.position_ms.unwrap()).abs() < 1_000, "{chunk} ms chunks: {last:?}");
        }
    }

    #[test]
    fn the_scale_grows_smoothly_as_more_is_held() {
        let mut tl = Timeline::default();
        let shown = run(&mut tl, 0.0, 20.0, |t| reading(t, 30_000, 6_000, None));
        for w in shown.windows(2).skip(60) {
            let grew = (w[1].live - w[1].from) - (w[0].live - w[0].from);
            // A frame is 17 ms; easing toward a 6 s step adds a little, never a step: at most
            // four frames' worth, a tenth of a point on a minute held across 500 points.
            assert!((0..=4 * 17).contains(&grew), "the held part grew {grew} ms in a frame");
        }
    }

    #[test]
    fn paused_holds_still_and_a_seek_goes_at_once() {
        let mut tl = Timeline::default();
        run(&mut tl, 0.0, 5.0, |t| reading(t, 30_000, 900, None));
        let paused = run(&mut tl, 5.0, 5.0, |t| reading(t, 30_000, 900, Some(5.0)));
        // It settles on where it was paused within a second, and stays there.
        let held = reading(5.0, 30_000, 900, Some(5.0)).position_ms.unwrap();
        assert!(paused[60..].iter().all(|s| (s.pos - held).abs() <= 10), "paused, the playhead stays put");
        // Back 30 s: there at once, and staying there until the output has played from it.
        tl.jump(Some(held - 30_000));
        let starting = Snapshot { position_ms: None, ..reading(10.0, 30_000, 900, Some(5.0)) };
        assert_eq!(tl.show(&starting, 10.0).unwrap().pos, held - 30_000);
        assert_eq!(tl.show(&starting, 10.05).unwrap().pos, held - 30_000);
        // A reading far from it is a move too (a seek from elsewhere).
        let far = tl.show(&reading(10.1, 10_000, 900, Some(10.1)), 10.1).unwrap();
        assert_eq!(far.pos, reading(10.1, 10_000, 900, Some(10.1)).position_ms.unwrap());
    }

    #[test]
    fn going_live_after_being_behind_pins_at_once() {
        let mut tl = Timeline::default();
        run(&mut tl, 0.0, 5.0, |t| reading(t, 30_000, 900, None));
        tl.jump(None);
        let s = tl.show(&reading(5.0, 2_000, 900, None), 5.0).unwrap();
        assert!(s.pinned && s.pos == s.live);
    }
}
