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
        let anchor = *s.anchor.get_or_insert(now_ms - dur_ms);
        let mut start = s.end;
        if now_ms - (start + dur_ms) > anchor + GAP_MS {
            // Arrived well after it would have played: the stream was away.
            start = now_ms - anchor - dur_ms;
        }
        let end = start + dur_ms;
        if now_ms - end < anchor {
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
}
