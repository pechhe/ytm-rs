//! The time-shift buffer: the station's compressed audio as it arrived, so playback can
//! go back to any moment still held, and song capture can listen to the stream itself.
//!
//! Chunks keep their bytes as sent (MP3 or ADTS AAC frames; decoders find the next frame
//! on their own), each stamped with when it aired. The oldest are dropped past `MAX_AGE`
//! or `MAX_BYTES`, whichever comes first.
//!
//! When it aired isn't when it arrived: stations send several seconds from the past on
//! connecting, and arrival is bursty. So chunks are laid end to end by how much audio each
//! holds, and the whole line is pinned so its newest audio aired as it arrived (moved
//! back while audio comes faster than it plays). A gap of more than a few seconds (the
//! stream dropped) is kept as a gap.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use bytes::Bytes;

/// How far back it holds at most.
pub const MAX_AGE: Duration = Duration::from_secs(3 * 60 * 60);
/// About 2.8 hours of a 128 kb/s stream, 1.1 hours at 320 kb/s.
pub const MAX_BYTES: usize = 160 * 1024 * 1024;

/// What the chunks hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    Mp3,
    /// AAC in ADTS frames (LC or HE-AAC).
    Adts,
}

#[derive(Clone)]
pub struct Chunk {
    /// Its place in the session: one more than the chunk before it.
    pub seq: u64,
    /// When it aired, in ms since the Unix epoch.
    pub at_ms: i64,
    /// Stable within a session even if a burst moves the wall-clock anchor.
    pub line_ms: i64,
    pub bytes: Bytes,
}

/// A chunk as held: where it starts on the session's line of audio.
struct Held {
    seq: u64,
    start: i64,
    bytes: Bytes,
}

/// Audio arriving this much later than it plays is a gap (a reconnection), not jitter.
const GAP_MS: i64 = 5_000;

/// Playback this near live (see [`Timeshift::live_at`]) is live; once live, it stays so
/// until it's a further half of the stream's hold-back behind (an HLS station's segment), or
/// the listener moves it. So a station heard live doesn't flicker in and out of it.
pub const LIVE_MS: i64 = 8_000;

/// Whether playback `behind_ms` behind live is live, `was` it last time, for a stream
/// holding back `hold_back_ms` (see [`Timeshift::hold_back`]). A seek, a pause or going
/// back starts from not live.
pub fn still_live(was: bool, behind_ms: i64, hold_back_ms: i64) -> bool {
    behind_ms < LIVE_MS || (was && behind_ms < LIVE_MS + hold_back_ms / 2)
}

/// A continuous stream's jitter, beyond its longest chunk, that playing live leaves room for.
const JITTER_MS: i64 = 2_000;

#[derive(Default)]
struct Inner {
    chunks: VecDeque<Held>,
    /// The line's start, in ms since the epoch: a chunk aired at `anchor + start`.
    anchor: Option<i64>,
    /// Where the newest chunk ends on the line.
    end: i64,
    next_seq: u64,
    bytes: usize,
    codec: Option<Codec>,
    /// No more will come (stopped, or the stream failed for good).
    ended: bool,
    /// The longest chunk, and (HLS) the longest segment, so far.
    longest_chunk: i64,
    longest_segment: i64,
    /// When the first audio came.
    first_ms: Option<i64>,
}

#[derive(Default)]
pub struct Timeshift {
    inner: Mutex<Inner>,
    more: Condvar,
}

impl Timeshift {
    pub fn set_codec(&self, codec: Codec) {
        self.inner.lock().unwrap().codec = Some(codec);
        self.more.notify_all();
    }

    pub fn codec(&self) -> Option<Codec> {
        self.inner.lock().unwrap().codec
    }

    /// Adds `bytes`, holding `dur_ms` of audio, which arrived at `now_ms`.
    pub fn push(&self, now_ms: i64, dur_ms: i64, bytes: Bytes) {
        if bytes.is_empty() {
            return;
        }
        let dur_ms = dur_ms.max(1);
        let mut s = self.inner.lock().unwrap();
        s.longest_chunk = s.longest_chunk.max(dur_ms);
        let anchor = *s.anchor.get_or_insert(now_ms - dur_ms);
        let first = *s.first_ms.get_or_insert(now_ms);
        // An HLS station's segments keep their own clock: each is as long as it says, one
        // after another, however unevenly they're fetched (its playlist is read every few
        // seconds, and a CDN serves one seconds late at times).
        let segment = s.longest_segment;
        let mut start = s.end;
        if now_ms - (start + dur_ms) > anchor + GAP_MS + 2 * segment {
            // Arrived well after it would have played: the stream was away (for HLS,
            // longer than a late playlist and a publish).
            start = now_ms - anchor - dur_ms;
        }
        let end = start + dur_ms;
        // An HLS station's clock is set by the segments it's tuned in with, fetched at once.
        // A later one fetched sooner after it's published than those were doesn't move it:
        // that would step everything held, and the playhead, seconds back, unasked.
        let tuning_in = segment == 0 || now_ms - first < segment;
        if tuning_in && now_ms - end < anchor {
            // Faster than it plays: all of it aired earlier than thought.
            s.anchor = Some(now_ms - end);
        }
        s.end = end;
        let seq = s.next_seq;
        s.next_seq += 1;
        s.bytes += bytes.len();
        s.chunks.push_back(Held { seq, start, bytes });
        let oldest_kept = end - MAX_AGE.as_millis() as i64;
        while s.chunks.len() > 1 && (s.bytes > MAX_BYTES || s.chunks.front().is_some_and(|c| c.start < oldest_kept)) {
            let c = s.chunks.pop_front().unwrap();
            s.bytes -= c.bytes.len();
        }
        drop(s);
        self.more.notify_all();
    }

    pub fn ended(&self) -> bool {
        self.inner.lock().unwrap().ended
    }

    pub fn end(&self) {
        self.inner.lock().unwrap().ended = true;
        self.more.notify_all();
    }

    /// The oldest and newest moments held, in ms since the epoch.
    pub fn span(&self) -> Option<(i64, i64)> {
        let s = self.inner.lock().unwrap();
        let a = s.anchor?;
        Some((a + s.chunks.front()?.start, a + s.chunks.back()?.start))
    }

    /// An HLS station's segment of `ms` arrived: it publishes a segment at a time, and live
    /// holds back for that (see [`Timeshift::hold_back`]).
    pub fn note_segment(&self, ms: i64) {
        let mut s = self.inner.lock().unwrap();
        s.longest_segment = s.longest_segment.max(ms);
    }

    /// An HLS station's segments, rather than a continuous stream.
    pub fn segmented(&self) -> bool {
        self.inner.lock().unwrap().longest_segment > 0
    }

    /// How far behind the station's present live plays: what a player holds back so the
    /// next audio is in before it's needed. For HLS, two segments (one being published, half
    /// a segment till the playlist is read again, and the fetch); for a continuous stream,
    /// its longest chunk and a little jitter.
    pub fn hold_back(&self) -> i64 {
        let s = self.inner.lock().unwrap();
        if s.longest_segment > 0 { 2 * s.longest_segment } else { s.longest_chunk + JITTER_MS }
    }

    /// Live at `now_ms`: where playing live plays, and what everything that says live, how
    /// far behind it, or goes there, goes by. The station's present (on the buffer's clock,
    /// which puts the newest audio when it arrived) held back by [`Timeshift::hold_back`];
    /// never past the newest audio held, so a stalled stream's is its newest moment, nor
    /// before the oldest. Between an HLS station's segments it runs on smoothly rather
    /// than stepping with each.
    pub fn live_at(&self, now_ms: i64) -> Option<i64> {
        let hold = self.hold_back();
        let s = self.inner.lock().unwrap();
        let a = s.anchor?;
        let oldest = a + s.chunks.front()?.start;
        Some((now_ms - hold).min(a + s.end).max(oldest))
    }

    /// Full audio interval, including the end (rather than start) of the last chunk.
    pub fn edges(&self) -> Option<(i64, i64, i64)> {
        let s = self.inner.lock().unwrap();
        let a = s.anchor?;
        Some((a + s.chunks.front()?.start, a + s.end, a))
    }

    /// The chunk overlapping a position, or the first held when seeking before it.
    pub fn seq_before(&self, at_ms: i64) -> Option<u64> {
        let s = self.inner.lock().unwrap();
        let at = at_ms.saturating_sub(s.anchor?);
        let i = s.chunks.partition_point(|c| c.start <= at).saturating_sub(1);
        s.chunks.get(i).map(|c| c.seq)
    }

    fn out(s: &Inner, h: &Held) -> Chunk {
        Chunk { seq: h.seq, at_ms: s.anchor.unwrap_or(0) + h.start, line_ms: h.start, bytes: h.bytes.clone() }
    }

    /// The first chunk that arrived at or after `at_ms` (the oldest held, if it's older
    /// than all; the newest, if it's newer).
    pub fn seq_at(&self, at_ms: i64) -> Option<u64> {
        let s = self.inner.lock().unwrap();
        let at = at_ms - s.anchor?;
        let i = s.chunks.partition_point(|c| c.start < at);
        s.chunks.get(i).or(s.chunks.back()).map(|c| c.seq)
    }

    /// Chunk `seq`, waiting up to `wait` for it to arrive. A chunk dropped already gives
    /// the oldest held instead. `None`: not here in time, or never coming.
    pub fn get(&self, seq: u64, wait: Duration) -> Option<Chunk> {
        let mut s = self.inner.lock().unwrap();
        let deadline = std::time::Instant::now() + wait;
        loop {
            if let Some(front) = s.chunks.front() {
                let i = seq.saturating_sub(front.seq) as usize;
                if let Some(c) = s.chunks.get(i) {
                    return Some(Self::out(&s, c));
                }
            }
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if s.ended || left.is_zero() {
                return None;
            }
            s = self.more.wait_timeout(s, left).unwrap().0;
        }
    }

    /// The chunks that arrived from `from_ms` to `to_ms`, for song capture.
    pub fn window(&self, from_ms: i64, to_ms: i64) -> Vec<Chunk> {
        let s = self.inner.lock().unwrap();
        let a = s.anchor.unwrap_or(0);
        s.chunks.iter().filter(|c| a + c.start >= from_ms && a + c.start <= to_ms).map(|c| Self::out(&s, c)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_chunks_by_time_and_follows_dropped_ones() {
        let t = Timeshift::default();
        for i in 0..5 {
            t.push(1_000 * (i + 1), 1_000, Bytes::from(vec![i as u8; 4]));
        }
        assert_eq!(t.span(), Some((0, 4_000)));
        assert_eq!(t.seq_at(2_500), Some(3));
        assert_eq!(t.seq_at(-5), Some(0));
        assert_eq!(t.seq_at(99_000), Some(4));
        assert_eq!(t.get(2, Duration::ZERO).unwrap().bytes[0], 2);
        assert!(t.get(9, Duration::from_millis(10)).is_none());
        assert_eq!(t.window(1_000, 3_000).len(), 3);
    }

    #[test]
    fn drops_the_oldest_past_its_age() {
        let t = Timeshift::default();
        t.push(1_000, 1_000, Bytes::from_static(b"old"));
        let later = MAX_AGE.as_millis() as i64 + 10_000;
        t.push(later, 1_000, Bytes::from_static(b"new"));
        assert_eq!(t.span().unwrap().0, later - 1_000);
        // Asking for the dropped one gives the oldest held.
        assert_eq!(&t.get(0, Duration::ZERO).unwrap().bytes[..], b"new");
    }

    #[test]
    fn a_burst_on_connecting_aired_before_it_arrived() {
        let t = Timeshift::default();
        // Ten seconds of audio arrive at once, then a second each second.
        for _ in 0..10 {
            t.push(100_000, 1_000, Bytes::from_static(b"x"));
        }
        for i in 1..=3 {
            t.push(100_000 + 1_000 * i, 1_000, Bytes::from_static(b"x"));
        }
        // The newest second started airing a second before it arrived; the first, 13 s before it.
        assert_eq!(t.span(), Some((90_000, 102_000)));
    }

    #[test]
    fn keeps_a_reconnection_as_a_gap() {
        let t = Timeshift::default();
        t.push(1_000, 1_000, Bytes::from_static(b"a"));
        t.push(2_000, 1_000, Bytes::from_static(b"b"));
        // Back 30 s later.
        t.push(32_000, 1_000, Bytes::from_static(b"c"));
        assert_eq!(t.span(), Some((0, 31_000)));
        assert_eq!(t.seq_at(10_000), Some(2));
    }

    #[test]
    fn live_runs_on_between_hls_segments_held_back_two_of_them() {
        // 6 s segments, three at once on tuning in, then one every 6 s, each read up to 3 s
        // after it's published.
        let t = Timeshift::default();
        let t0 = 1_000_000;
        for _ in 0..3 {
            t.push(t0, 6_000, Bytes::from_static(b"x"));
            t.note_segment(6_000);
        }
        assert_eq!(t.hold_back(), 12_000);
        assert_eq!(t.live_at(t0), Some(t0 - 12_000));
        let mut last = t.live_at(t0).unwrap();
        for ms in (t0..t0 + 60_000).step_by(100) {
            let n = (ms - t0) / 6_000;
            // Segment n arrives 0 to 3 s late.
            if ms - t0 == n * 6_000 + (n * 7 % 4) * 1_000 && n > 0 && t.span().unwrap().1 < t0 + (n - 1) * 6_000 {
                t.push(ms, 6_000, Bytes::from_static(b"x"));
            }
            let live = t.live_at(ms).unwrap();
            assert_eq!(live, ms - 12_000, "at {ms}: a second a second, not in steps");
            assert!(live >= last);
            last = live;
            assert!(live <= t.edges().unwrap().1, "never past what's held");
        }
    }

    #[test]
    fn a_stalled_streams_live_is_its_newest_audio() {
        let t = Timeshift::default();
        t.push(10_000, 1_000, Bytes::from_static(b"x"));
        t.push(11_000, 1_000, Bytes::from_static(b"x"));
        assert_eq!(t.hold_back(), 3_000, "a continuous stream: its longest chunk and 2 s");
        assert_eq!(t.live_at(11_000), Some(9_000));
        // Nothing comes for a minute.
        assert_eq!(t.live_at(71_000), Some(11_000));
        assert_eq!(t.live_at(0), Some(9_000), "nor before the oldest held");
    }

    #[test]
    fn live_holds_with_hysteresis() {
        // 6 s segments: in within 8 s, out past 14 s (or by a seek, pause or going back).
        let hold = 12_000;
        assert!(still_live(false, 7_999, hold) && !still_live(false, 8_000, hold));
        assert!(still_live(true, 13_999, hold) && !still_live(true, 14_000, hold));
        // The newest segment 8 to 15 s ahead of the playhead, by the old reckoning, never
        // flickers: by this one it's a steady few seconds.
        let mut live = true;
        for behind in [0, 3_000, 6_500, 9_000, 12_000, 13_500, 9_000, 4_000] {
            live = still_live(live, behind, hold);
            assert!(live, "{behind} ms behind");
        }
    }

    #[test]
    fn an_hls_stations_audio_keeps_its_clock_however_unevenly_it_is_fetched() {
        // 6.4 s segments: three at once on tuning in, then one each 6.4 s, fetched anywhere
        // from 8 s sooner than the first were (relative to when they're published) to 9 s
        // later, as BBC Radio 6 Music's playlist comes.
        let t = Timeshift::default();
        let t0 = 1_000_000;
        for i in 0..3 {
            t.push(t0 + i * 150, 6_400, Bytes::from_static(b"x"));
            t.note_segment(6_400);
        }
        let first = t.get(0, Duration::ZERO).unwrap().at_ms;
        for k in 1..60 {
            let late = [-4_000, 9_000, 500, -1_500, 3_000, -8_000][k as usize % 6];
            t.push(t0 + k * 6_400 + late, 6_400, Bytes::from_static(b"x"));
        }
        // Not moved (the playhead would step back), and no gaps: one stretch of audio.
        assert_eq!(t.get(0, Duration::ZERO).unwrap().at_ms, first);
        let (from, to, _) = t.edges().unwrap();
        assert_eq!(to - from, 62 * 6_400);
        // A catch-up still moves it: tuning in, the first segments came at once.
        assert_eq!(first, t0 + 300 - 3 * 6_400);
    }

    #[test]
    fn a_continuous_stream_still_learns_its_clock_and_its_gaps() {
        let t = Timeshift::default();
        t.push(10_000, 1_000, Bytes::from_static(b"x"));
        // A connect burst: 4 s more at once, all aired earlier than thought.
        for _ in 0..4 {
            t.push(10_050, 1_000, Bytes::from_static(b"x"));
        }
        assert_eq!(t.edges().map(|(from, to, _)| (from, to)), Some((5_050, 10_050)));
        // Away 10 s: a gap.
        t.push(21_000, 1_000, Bytes::from_static(b"x"));
        assert_eq!(t.edges().unwrap().1, 21_000);
    }
}
