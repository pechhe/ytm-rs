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

use super::{PlaybackBadge, Snapshot, Health, HOLDS_MS, failed, playback_badge, stream_failed};

/// A reading this far from the steady value is a real move, not a step: it's taken at once.
const JUMP_MS: f64 = 10_000.0;
/// How quickly a moving value eases toward the readings, in seconds: slow enough that an
/// HLS station's live edge, read in 6 s steps, still runs at about a second a second.
const EASE_S: f64 = 2.0;
/// How quickly a still one settles on its reading (paused, it has no steps to smooth).
const SETTLE_S: f64 = 0.25;

/// A seek the output hasn't shown it reached yet: it's drawn there until a reading is within
/// this of it, or this long has passed.
const CONFIRM_MS: i64 = 1_500;
const CONFIRM_S: f64 = 2.0;

/// A moving end's reading that hasn't changed for this long isn't taken to have run on
/// further: longer than an HLS station's segments, so a stalled stream doesn't run on for ever.
const RUNS_ON_S: f64 = 8.0;
/// The playhead's reading moves with every few ms the sound card plays: one that hasn't
/// changed for this long is the output stalled, and the playhead drawn stops there too,
/// rather than running on ahead of what's heard.
const STALLS_S: f64 = 0.1;
/// Drawn further ahead of what's heard than this, the playhead goes back to it: one honest
/// correction, not seconds of waiting for the sound to catch up.
const CORRECT_MS: i64 = 2_000;
/// It's kept from going back along a bar (as the ends ease on) only while that keeps it
/// within this of what's heard: never ahead of the sound for long.
const KEEP_MS: i64 = 400;

/// One steadied value, in ms since the epoch.
#[derive(Clone, Copy, Debug, Default)]
struct Steady {
    /// The value drawn last, and when (in seconds on the UI's clock).
    last: Option<(f64, f64)>,
    /// The last reading, and when it was first read.
    read: Option<(i64, f64)>,
}

impl Steady {
    /// The value to draw at `now`, from `reading`. `moving`: it runs a second a second, and
    /// so doesn't go back, taking a reading to have run on as long as `runs_on` after it
    /// was read; `heard`: never past that, so it stops when the readings do (the playhead,
    /// which mustn't run on ahead of the sound).
    fn follow(&mut self, reading: i64, now: f64, moving: bool, runs_on: f64, heard: bool) -> i64 {
        let since = match self.read {
            Some((r, t)) if r == reading => now - t,
            _ => {
                self.read = Some((reading, now));
                0.0
            }
        };
        // Moving, a reading that steps (each chunk, each segment) has run on since it was
        // read: eased toward where it'll be by now, it doesn't sway with each step.
        let reading = reading as f64 + if moving { since.clamp(0.0, runs_on) * 1000.0 } else { 0.0 };
        let v = match self.last {
            Some((v, t)) => {
                let dt = (now - t).max(0.0);
                let ahead = if moving { v + dt * 1000.0 } else { v };
                let err = reading - ahead;
                if err.abs() > JUMP_MS {
                    reading
                } else {
                    let eased = ahead + err * (1.0 - (-dt / if moving { EASE_S } else { SETTLE_S }).exp());
                    let eased = if heard { eased.min(reading) } else { eased };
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

    /// It stopped (paused): its reading not changing isn't a stall, however long; that's
    /// timed from when it moves again.
    fn halt(&mut self) {
        self.read = None;
    }

    /// How long its reading has been what it is.
    fn unchanged(&self, now: f64) -> f64 {
        self.read.map_or(0.0, |(_, t)| now - t)
    }
}

/// Where `ms` is along a bar of what's held, from `from` at 0 to `live` at 1.
fn along(from: i64, live: i64, ms: i64) -> f64 {
    ((ms - from) as f64 / (live - from).max(1) as f64).clamp(0.0, 1.0)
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
    /// Where `ms` is along a bar of what's held, from 0 at its oldest to 1 live: the
    /// player bar's mapping.
    pub fn ratio(&self, ms: i64) -> f32 {
        along(self.from, self.live, ms) as f32
    }

    /// Where `ms` is along a bar of the three hours the buffer can hold, from 0 three hours
    /// before the live end to 1 at it: On air's and the Tape's one mapping, for the playhead,
    /// what's held, the songs, the clock and the shows alike.
    pub fn hours(&self, ms: i64) -> f32 {
        ((ms - (self.live - HOLDS_MS)) as f32 / HOLDS_MS as f32).clamp(0.0, 1.0)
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

/// A seek: to there, or (`None`) live.
#[derive(Clone, Copy, Debug)]
struct Seek {
    to: Option<i64>,
    /// When it was first drawn; `None` until then.
    since: Option<f64>,
}

/// The steady clocks behind a station's rewind bars, shared by the bar, the On air page and
/// the Tape: anything drawn along them (pins, the playhead, the shows' blocks) goes by the
/// one `Shown`, and the raw span only says where a seek may go.
#[derive(Debug, Default)]
pub(super) struct Timeline {
    from: Steady,
    live: Steady,
    pos: Steady,
    seek: Option<Seek>,
    /// Where the playhead was last frame along both kinds of bar, while it played behind
    /// live: what's held (`ratio`) and the last three hours (how far behind live it was). It
    /// doesn't go back from there on either.
    knob: Option<Knob>,
    /// The output stalled, and the sound hasn't yet got back to where the playhead stopped:
    /// till then it isn't kept from going back along the bars, which would keep it ahead.
    stalled: bool,
}

#[derive(Clone, Copy, Debug)]
struct Knob {
    ratio: f64,
    behind: i64,
}

impl Timeline {
    /// A seek: the playhead goes to `at` (or live) at once, and is drawn there until the
    /// output shows it got there.
    pub fn jump(&mut self, at: Option<i64>) {
        self.seek = Some(Seek { to: at, since: None });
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
        let live_at = self.live.follow(live, now, coming, RUNS_ON_S, false);
        let from_at = self.from.follow(from, now, coming && full, RUNS_ON_S, false).min(live_at);
        let moving = !snap.paused && !failed(snap) && !snap.played_out;
        // Paused, it isn't live, however near it stopped.
        let live_now = moving && snap.position_ms.is_some() && playback_badge(snap, snap.at_live) == Some(PlaybackBadge::Live);
        let mut fresh = false;
        if let Some(seek) = &mut self.seek
            && seek.since.is_none()
        {
            seek.since = Some(now);
            fresh = true;
            self.pos.set(seek.to.unwrap_or(live_at), now);
        }
        let (pos, pinned) = if let Some(seek) = self.seek {
            // Not there yet: where it was asked to go, run on as it plays, until the output
            // shows it's there (the readings till then are the old playhead's).
            // Paused before it got there, it stays where it was drawn (going live too: only
            // the live end runs on).
            let pos = match seek.to {
                Some(_) => self.pos.coast(now, moving).unwrap_or(live_at),
                None if moving => {
                    self.pos.set(live_at, now);
                    live_at
                }
                None => self.pos.coast(now, false).unwrap_or(live_at),
            };
            let there = match seek.to {
                Some(_) => snap.position_ms.is_some_and(|p| (p - pos).abs() <= CONFIRM_MS),
                None => live_now,
            };
            if there {
                self.seek = None;
                (pos, seek.to.is_none() && moving)
            } else if now - seek.since.unwrap_or(now) >= CONFIRM_S
                && let Some(p) = snap.position_ms
            {
                // It never got there (refused, or paused before it did): what's read is
                // what's heard, from here on. (Nothing read yet, it waits for a reading.)
                self.seek = None;
                fresh = true;
                self.pos.set(p, now);
                (p, false)
            } else {
                (pos, seek.to.is_none() && moving)
            }
        } else if live_now {
            // Followed to the live end, so it eases off it rather than hopping when it unpins.
            self.pos.set(live_at, now);
            (live_at, true)
        } else if !moving {
            // Paused (or played out): it stays where it was drawn, neither run on nor eased
            // back to the reading; only a reading far from it (a seek from elsewhere) moves it.
            self.pos.halt();
            let pos = match (self.pos.coast(now, false), snap.position_ms) {
                (Some(v), Some(p)) if (p - v).abs() as f64 > JUMP_MS => {
                    self.pos.set(p, now);
                    p
                }
                (Some(v), _) => v,
                (None, Some(p)) => {
                    self.pos.set(p, now);
                    p
                }
                (None, None) => live_at,
            };
            (pos, false)
        } else {
            let pos = match snap.position_ms {
                Some(p) => {
                    let v = self.pos.follow(p, now, moving, STALLS_S, true);
                    if self.pos.unchanged(now) >= STALLS_S {
                        self.stalled = true;
                    } else if v <= p {
                        self.stalled = false;
                    }
                    if v - p > CORRECT_MS {
                        // Well ahead of the sound (it stalled, or its clock moved back): where it is.
                        self.pos.set(p, now);
                        fresh = true;
                        p
                    } else {
                        v
                    }
                }
                None => self.pos.coast(now, false).unwrap_or(live_at),
            };
            (pos, false)
        };
        let mut pos = pos.clamp(from_at, live_at);
        // While it plays behind live, the playhead only goes forward along either kind of
        // bar: along what's held (the player bar) and along the last three hours (On air and
        // the Tape), which is how far behind live it is. The ends easing onto a step can
        // outrun it for a frame, and after a pause it's drawn where it stopped while playback
        // starts from a little before. From a seek on too, while it waits for the output
        // (the readings till then are the old playhead's): only the jump itself goes back.
        // Only while that keeps it about where it's heard: further ahead is a stall, and the
        // playhead stops with the sound, however the ends move, so it never stays ahead.
        if fresh || self.seek.is_some() || !moving {
            self.stalled = false;
        }
        if moving && !pinned {
            if !fresh && !self.stalled && let Some(last) = self.knob {
                let mut want = from_at + (last.ratio * (live_at - from_at) as f64).ceil() as i64;
                while want < live_at && along(from_at, live_at, want) < last.ratio {
                    want += 1;
                }
                let want = want.max(live_at - last.behind).min(live_at);
                let heard = if self.seek.is_some() { pos } else { snap.position_ms.unwrap_or(pos) };
                if want > pos && want - heard <= KEEP_MS {
                    pos = want;
                    self.pos.set(want, now);
                }
            }
            self.knob = Some(Knob { ratio: along(from_at, live_at, pos), behind: live_at - pos });
        } else {
            self.knob = None;
        }
        Some(Shown { from: from_at, live: live_at, pos, pinned })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::radio::Live;
    use ytm_core::radio::{LIVE_MS, Timeshift};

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
            // Live as the radio says (here without its hysteresis).
            at_live: paused_at.is_none() && live - pos < LIVE_MS,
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
                // Along the bar: never back while it plays, and never a hop forward.
                let dx = (b.ratio(b.pos) - a.ratio(a.pos)) * 500.0;
                assert!(dx >= 0.0, "{chunk} ms chunks: the knob went back {dx} points ({a:?} → {b:?})");
                assert!(dx < 0.5, "{chunk} ms chunks: the knob hopped {dx} points ({a:?} → {b:?})");
                // Along On air's and the Tape's three hours too: never back.
                let hx = b.hours(b.pos) - a.hours(a.pos);
                assert!(hx >= 0.0, "{chunk} ms chunks: the three-hour playhead went back ({a:?} → {b:?})");
                assert!(b.live - b.pos <= a.live - a.pos, "{chunk} ms chunks: it fell further behind live ({a:?} → {b:?})");
            }
            // And it keeps up: about where it's heard, every frame (it runs a little ahead of
            // the frame being read, never by much).
            for (i, s) in shown.iter().enumerate().skip(60) {
                let heard = reading(i as f64 / 60.0, 30_000, chunk, None).position_ms.unwrap();
                assert!((s.pos - heard).abs() < 400, "{chunk} ms chunks: drawn {} ms from where it's heard", s.pos - heard);
            }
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
        let playing = run(&mut tl, 0.0, 5.0, |t| reading(t, 30_000, 900, None));
        let paused = run(&mut tl, 5.0, 5.0, |t| reading(t, 30_000, 900, Some(5.0)));
        // Where it was drawn when paused, every frame: not run on, nor eased back.
        let at = playing.last().unwrap().pos;
        assert!(paused.iter().all(|s| s.pos == at && !s.pinned), "paused, the playhead stays put");
        let held = reading(5.0, 30_000, 900, Some(5.0)).position_ms.unwrap();
        assert!((at - held).abs() < 300, "and about where it was heard ({at} vs {held})");
        // Back 30 s: there at once, and staying there until the output has played from it.
        tl.jump(Some(held - 30_000));
        let starting = Snapshot { position_ms: None, ..reading(10.0, 30_000, 900, Some(5.0)) };
        assert_eq!(tl.show(&starting, 10.0).unwrap().pos, held - 30_000);
        assert_eq!(tl.show(&starting, 10.05).unwrap().pos, held - 30_000);
        // Once it's settled, a reading far from it is a move too (a seek from elsewhere).
        // (The output never confirmed it: after `CONFIRM_S` the readings are believed again.)
        let far = reading(13.0, 10_000, 900, Some(13.0));
        tl.show(&far, 13.0);
        assert_eq!(tl.show(&far, 13.05).unwrap().pos, far.position_ms.unwrap());
    }

    #[test]
    fn paused_near_live_is_neither_pinned_nor_run_on() {
        // Live, 2.5 s behind the newest audio, then paused: the stream keeps coming in.
        let mut tl = Timeline::default();
        let live = run(&mut tl, 0.0, 5.0, |t| reading(t, 2_500, 900, None));
        assert!(live.last().unwrap().pinned);
        let at = live.last().unwrap().pos;
        let paused = run(&mut tl, 5.0, 5.0, |t| Snapshot { paused: true, ..reading(t, 2_500, 900, Some(5.0)) });
        for s in &paused {
            assert!(!s.pinned, "paused isn't live: {s:?}");
            assert_eq!(s.pos, at, "paused, the playhead stays where it was: {s:?}");
        }
        // Played again, it goes on from there, never back.
        let again = run(&mut tl, 10.0, 5.0, |t| reading(t, 7_500, 900, None));
        for w in std::iter::once(paused.last().unwrap()).chain(&again).collect::<Vec<_>>().windows(2) {
            assert!(w[1].pos >= w[0].pos, "played again, it went back ({:?} → {:?})", w[0], w[1]);
        }
    }

    #[test]
    fn a_seek_is_drawn_there_until_the_output_gets_there() {
        let mut tl = Timeline::default();
        run(&mut tl, 0.0, 5.0, |t| reading(t, 2_500, 900, None));
        let to = reading(5.0, 32_500, 900, None).position_ms.unwrap();
        tl.jump(Some(to));
        // The output still says the old playhead for a few frames, then plays from there.
        let shown = run(&mut tl, 5.0, 3.0, |t| if t < 5.3 { reading(t, 2_500, 900, None) } else { reading(t, 32_500, 900, None) });
        assert_eq!(shown[0].pos, to);
        assert!(shown.iter().all(|s| !s.pinned && (s.pos - to) < 4_000), "never back to the old playhead");
        for w in shown.windows(2) {
            assert!(w[1].pos >= w[0].pos, "after the seek it went back ({:?} → {:?})", w[0], w[1]);
            assert!(w[1].ratio(w[1].pos) >= w[0].ratio(w[0].pos), "the knob went back ({:?} → {:?})", w[0], w[1]);
        }
    }

    #[test]
    fn a_seek_the_output_never_reaches_gives_way_to_what_is_read() {
        // Playing 30 s behind, then 6 s forward; paused before the output gets there, so the
        // readings stay at the old playhead.
        let mut tl = Timeline::default();
        run(&mut tl, 0.0, 5.0, |t| reading(t, 30_000, 900, None));
        let old = reading(5.0, 30_000, 900, Some(5.0)).position_ms.unwrap();
        tl.jump(Some(old + 6_000));
        let shown = run(&mut tl, 5.0, 20.0, |t| reading(t, 30_000, 900, Some(5.0)));
        assert_eq!(shown[0].pos, old + 6_000, "drawn where it went, at once");
        // Within 2 s it's what's read again, and stays so.
        assert!(shown[(CONFIRM_S * 60.0) as usize + 1..].iter().all(|s| s.pos == old), "{:?}", shown.last());
    }

    #[test]
    fn from_a_seek_on_the_playhead_never_goes_back_while_it_waits_for_the_output() {
        // 6 s segments, so the live end eases on faster than a second a second at times. 5 s
        // forward; the output lands 4 s past it (on a segment's start) a second later, so
        // the seek is waited on for 2 s, then drawn where it's heard.
        for chunk in [900, 6_000] {
            let mut tl = Timeline::default();
            run(&mut tl, 0.0, 20.0, |t| reading(t, 30_000, chunk, None));
            let heard = reading(20.0, 30_000, chunk, None).position_ms.unwrap();
            tl.jump(Some(heard + 5_000));
            let shown = run(&mut tl, 20.0, 6.0, |t| reading(t, if t < 21.0 { 30_000 } else { 21_000 }, chunk, None));
            assert_eq!(shown[0].pos, heard + 5_000);
            for (a, b) in shown.iter().zip(&shown[1..]) {
                assert!(b.live - b.pos <= a.live - a.pos, "{chunk} ms chunks: it fell further behind live ({a:?} → {b:?})");
                assert!(b.hours(b.pos) >= a.hours(a.pos) && b.ratio(b.pos) >= a.ratio(a.pos), "{chunk} ms chunks: went back ({a:?} → {b:?})");
            }
            let last = shown.last().unwrap();
            let now_heard = reading(25.98, 21_000, chunk, None).position_ms.unwrap();
            assert!((last.pos - now_heard).abs() < 1_000, "{chunk} ms chunks: drawn where it's heard ({} ms off)", last.pos - now_heard);
        }
    }

    #[test]
    fn going_live_after_being_behind_pins_at_once() {
        let mut tl = Timeline::default();
        run(&mut tl, 0.0, 5.0, |t| reading(t, 30_000, 900, None));
        tl.jump(None);
        let s = tl.show(&reading(5.0, 2_000, 900, None), 5.0).unwrap();
        assert!(s.pinned && s.pos == s.live);
    }

    #[test]
    fn after_the_output_stalls_the_playhead_is_drawn_where_it_is_heard_again() {
        // Playing 30 s behind; the output stalls for 6 s at 10 s (its reading stops) while the
        // stream keeps coming in, then plays on from where it stopped, 36 s behind.
        let heard = |t: f64| if t < 10.0 { t } else if t < 16.0 { 10.0 } else { t - 6.0 };
        let snap = |t: f64| Snapshot { position_ms: reading(heard(t), 30_000, 900, None).position_ms, ..reading(t, 30_000, 900, None) };
        let mut tl = Timeline::default();
        // 20 minutes on, at 60 frames a second for the first minute, then 10.
        let mut shown = run(&mut tl, 0.0, 60.0, snap);
        shown.extend((0..1_140 * 10).map(|i| 60.0 + i as f64 / 10.0).map(|t| tl.show(&snap(t), t).unwrap()));
        let at = |i: usize| if i < 3_600 { i as f64 / 60.0 } else { 60.0 + (i - 3_600) as f64 / 10.0 };
        let mut lead = 0;
        for (i, w) in shown.windows(2).enumerate().skip(60) {
            let (a, b, t) = (w[0], w[1], at(i + 1));
            assert!(b.pos >= a.pos, "at {t:.2} s the playhead went back ({a:?} → {b:?})");
            // Stalled, it falls behind the live end as the sound does, and waits (within a
            // second) for the sound to get back to where it stopped; otherwise never back.
            if !(10.0..16.5).contains(&t) {
                assert!(b.ratio(b.pos) >= a.ratio(a.pos) && b.hours(b.pos) >= a.hours(a.pos), "at {t:.2} s the knob went back ({a:?} → {b:?})");
            }
            // It stops with the sound (a moment after: a reading's not new for a frame or
            // two), and from 3 s after it plays again it's where it's heard.
            if (10.5..16.0).contains(&t) {
                assert_eq!(b.pos, a.pos, "at {t:.2} s, stalled, it ran on");
            }
            let off = b.pos - snap(t).position_ms.unwrap();
            if t >= 19.0 {
                assert!(off.abs() < 400, "at {t:.2} s it's drawn {off} ms from where it's heard");
                lead = lead.max(off);
            }
        }
    }

    #[test]
    fn played_again_after_a_pause_behind_live_the_knob_never_goes_back() {
        // 30 s behind; paused at 5 s for 5 s. As on the Mac, the output stops a few frames
        // before the radio says it's paused, and played again, its reading moves a few frames
        // after: it's unchanged for 5 s, but that's the pause, not a stall (which would let
        // the knob go back as the live end runs on).
        let heard = |t: f64| if t < 4.95 { t } else if t < 10.05 { 4.95 } else { t - 5.1 };
        let snap = |t: f64| Snapshot {
            position_ms: reading(heard(t), 30_000, 900, None).position_ms,
            paused: (5.0..10.0).contains(&t),
            ..reading(t, 30_000, 900, None)
        };
        let mut tl = Timeline::default();
        let shown = run(&mut tl, 0.0, 20.0, snap);
        for (i, w) in shown.windows(2).enumerate().skip(60) {
            let (a, b, t) = (w[0], w[1], (i + 1) as f64 / 60.0);
            if !(5.0..10.0 + 1.0 / 60.0).contains(&t) {
                assert!(b.ratio(b.pos) >= a.ratio(a.pos) && b.hours(b.pos) >= a.hours(a.pos), "at {t:.2} s the knob went back ({a:?} → {b:?})");
            }
        }
        let last = shown.last().unwrap();
        let off = last.pos - snap(19.98).position_ms.unwrap();
        assert!(off.abs() < 400, "drawn {off} ms from where it's heard");
    }

    #[test]
    fn going_live_then_pausing_before_the_output_gets_there_holds_the_playhead() {
        let mut tl = Timeline::default();
        run(&mut tl, 0.0, 5.0, |t| reading(t, 30_000, 900, None));
        tl.jump(None);
        // The output was sent live and hasn't played yet (nothing heard), and it's paused.
        let going = |t: f64| Snapshot { position_ms: None, paused: t >= 5.2, at_live: t < 5.2, ..reading(t, 30_000, 900, None) };
        let shown = run(&mut tl, 5.0, 3.0, going);
        assert!(shown[0].pinned && shown[0].pos == shown[0].live, "drawn live at once");
        let paused: Vec<_> = shown.iter().skip(13).collect();
        let at = paused[0].pos;
        for s in &paused {
            assert!(!s.pinned, "paused isn't live: {s:?}");
            assert_eq!(s.pos, at, "paused, the playhead stays put while the live end runs on: {s:?}");
        }
        assert!(paused.last().unwrap().live > at + 2_000, "the live end ran on");
    }

    /// BBC Radio 6 Music as the radio reads it, `t` s after tuning in: 6 s segments, three
    /// at once on tuning in, then each fetched 0.4 to 1.4 s after it's published, into the
    /// radio's own buffer; heard steadily `lag_ms` behind the station's present. Live and
    /// whether playback is live as the radio has them (`live_reading`), from `was`.
    fn hls(buffer: &Timeshift, t: f64, lag_ms: i64, was: &std::cell::Cell<bool>) -> Snapshot {
        let late = |k: i64| 400 + (k * 7919 % 11) * 100;
        let now = T0 + (t * 1000.0) as i64;
        // Segment k (from 1) is published at 6k s and arrives `late(k)` after.
        let held = buffer.edges().map_or(0, |(_, newest, _)| (newest - T0 - 400) / 6_000);
        if buffer.span().is_none() {
            for _ in 0..3 {
                buffer.push(T0 + 400, 6_000, bytes::Bytes::from_static(b"x"));
                buffer.note_segment(6_000);
            }
        }
        for k in held + 1.. {
            if T0 + k * 6_000 + late(k) > now {
                break;
            }
            buffer.push(T0 + k * 6_000 + late(k), 6_000, bytes::Bytes::from_static(b"x"));
        }
        let heard = T0 + ((t * 1000.0) as i64 / 26 * 26) - lag_ms;
        let (span, live) = crate::radio::live_reading(buffer, now, Some(heard), was.get(), true);
        was.set(live);
        Snapshot {
            live: Live { health: Health::Live, ..Default::default() },
            span,
            position_ms: Some(heard),
            at_live: live,
            output_ready: true,
            ..Default::default()
        }
    }

    #[test]
    fn an_hls_station_heard_live_stays_live_and_its_knob_never_goes_back() {
        // Heard 8 to 15 s behind the newest segment, which steps 6 s at a time: by the newest
        // audio held, Live flickered off and on with each segment and the knob dropped back.
        let buffer = Timeshift::default();
        let was = std::cell::Cell::new(true);
        let read = std::cell::RefCell::new(Vec::new());
        let mut tl = Timeline::default();
        let shown = run(&mut tl, 0.5, 120.0, |t| {
            let s = hls(&buffer, t, 15_000, &was);
            read.borrow_mut().push((t, s.clone(), buffer.edges().unwrap().1));
            s
        });
        for (w, (t, s, newest)) in shown.windows(2).zip(read.borrow().iter().skip(1)) {
            let (a, b) = (w[0], w[1]);
            assert_eq!(playback_badge(s, s.at_live), Some(PlaybackBadge::Live), "at {t:.2} s the badge says behind ({} ms behind the newest)", newest - s.position_ms.unwrap());
            assert!(b.pinned, "at {t:.2} s it's not pinned live: {b:?}");
            assert!(b.ratio(b.pos) >= a.ratio(a.pos) && b.hours(b.pos) >= a.hours(a.pos), "at {t:.2} s the knob went back ({a:?} → {b:?})");
            assert!(b.pos >= a.pos && b.live >= a.live, "at {t:.2} s ({a:?} → {b:?})");
        }
        // The scene is the one that flickered: the newest segment 8 to 15 s ahead.
        let ahead: Vec<_> = read.borrow().iter().skip(60).map(|(_, s, newest)| newest - s.position_ms.unwrap()).collect();
        let (nearest, furthest) = (*ahead.iter().min().unwrap(), *ahead.iter().max().unwrap());
        assert!(nearest <= 8_100 && furthest >= 14_900, "{nearest}..{furthest} ms behind the newest segment");
    }
}
