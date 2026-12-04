use std::sync::Mutex;
use std::time::Duration;

use bytes::{Bytes, BytesMut};

use super::frames::{adts_frame_at, timed_mp3_frame_at};
use super::{Chunk, Codec, Icy, Timeshift, codec_of, id3, unpack_audio};

#[derive(Default)]
struct Ingest {
    icy: Icy,
    content_type: String,
    pending: BytesMut,
    block: BytesMut,
    block_us: u64,
    remainder_us: u64,
    title: Option<String>,
}

#[derive(Default)]
pub struct RadioSession {
    buffer: Timeshift,
    ingest: Mutex<Ingest>,
}

#[derive(Clone, Copy)]
pub struct RadioSpan {
    pub oldest_ms: i64,
    pub live_ms: i64,
    pub position_ms: i64,
    pub behind_ms: i64,
    pub anchor_ms: i64,
}

impl RadioSession {
    #[cfg(test)]
    pub(crate) fn poison_ingest_for_test(&self) {
        let _ = std::panic::catch_unwind(|| {
            let _lock = self.ingest.lock().unwrap();
            panic!("test: poison ingest lock");
        });
    }

    pub fn start_body(&self, content_type: &str, meta_interval: usize) {
        let mut input = self.ingest.lock().unwrap();
        let title = input.title.take();
        *input = Ingest { content_type: content_type.into(), icy: Icy::new(meta_interval), title, ..Ingest::default() };
    }

    pub fn set_title(&self, title: String) {
        self.ingest.lock().unwrap().title = Some(title);
    }

    pub fn title(&self) -> Option<String> {
        self.ingest.lock().unwrap().title.clone()
    }

    pub fn codec(&self) -> Option<Codec> {
        self.buffer.codec()
    }

    /// Arbitrary Icecast body pieces. Keep the ring's blocks frame-aligned so a new
    /// decoder (seek/capture) can start at any block, independent of network splits.
    pub fn push_body(&self, bytes: &[u8], now_ms: i64) -> anyhow::Result<()> {
        let mut input = self.ingest.lock().unwrap();
        let Ingest { icy, pending, title, .. } = &mut *input;
        if let Some(new) = icy.split(bytes, pending) {
            *title = Some(new);
        }
        if pending.len() < 4 {
            return Ok(());
        }
        let Some(codec) = codec_of(&input.content_type, &[]).or_else(|| self.codec()).or_else(|| codec_of("", &input.pending)) else {
            anyhow::bail!("unsupported stream format");
        };
        self.require_codec(codec)?;
        let Ingest { pending, block, block_us, remainder_us, .. } = &mut *input;
        let mut used = 0;
        while pending.len() - used >= 7 {
            let bytes = &pending[used..];
            let frame = match codec {
                Codec::Mp3 => timed_mp3_frame_at(bytes),
                Codec::Adts => adts_frame_at(bytes),
            };
            match frame {
                Some((len, us)) if len <= bytes.len() => {
                    block.extend_from_slice(&bytes[..len]);
                    *block_us += us;
                    used += len;
                    if *block_us >= 250_000 {
                        let us = *block_us + *remainder_us;
                        self.buffer.push(now_ms, (us / 1000) as i64, block.split().freeze());
                        *remainder_us = us % 1000;
                        *block_us = 0;
                    }
                }
                Some(_) => break,
                None => used += 1,
            }
        }
        let _ = pending.split_to(used);
        Ok(())
    }

    /// A complete MPEG-TS or packed ADTS HLS segment (possibly beginning with ID3).
    pub fn push_segment(&self, segment: &[u8], ms: i64, now_ms: i64) -> anyhow::Result<()> {
        anyhow::ensure!((1..=600_000).contains(&ms), "invalid HLS segment duration");
        let audio = if segment.first() == Some(&0x47) {
            unpack_audio(segment)?
        } else {
            let (off, _) = id3(segment);
            anyhow::ensure!(adts_frame_at(&segment[off..]).is_some(), "no ADTS in HLS segment");
            Bytes::copy_from_slice(&segment[off..])
        };
        // Keep segment reads bounded like Icecast reads, but use EXTINF for the
        // total duration so rounding and HE-AAC signaling do not drift across HLS.
        let mut cuts = Vec::new();
        let (mut offset, mut total, mut last) = (0, 0, 0);
        while offset < audio.len() {
            let Some((len, us)) = adts_frame_at(&audio[offset..]) else { anyhow::bail!("invalid HLS audio frame") };
            offset += len;
            anyhow::ensure!(offset <= audio.len(), "partial HLS audio frame");
            total += us;
            if total - last >= 250_000 || offset == audio.len() {
                cuts.push((offset, total));
                last = total;
            }
        }
        self.require_codec(Codec::Adts)?;
        let (mut start, mut start_ms) = (0, 0);
        for (end, us) in cuts {
            let end_ms = (us * ms as u64 / total) as i64;
            self.buffer.push(now_ms - ms + end_ms, end_ms - start_ms, audio.slice(start..end));
            start = end;
            start_ms = end_ms;
        }
        self.buffer.note_segment(ms);
        Ok(())
    }

    fn require_codec(&self, codec: Codec) -> anyhow::Result<()> {
        anyhow::ensure!(self.codec().is_none_or(|old| old == codec), "radio codec changed");
        if self.codec().is_none() {
            self.buffer.set_codec(codec);
        }
        Ok(())
    }

    pub fn span_at(&self, position_ms: i64) -> Option<RadioSpan> {
        let (oldest_ms, live_ms, anchor_ms) = self.buffer.edges()?;
        let position_ms = position_ms.clamp(oldest_ms, live_ms);
        Some(RadioSpan { oldest_ms, live_ms, position_ms, behind_ms: live_ms - position_ms, anchor_ms })
    }

    /// Live at `now_ms`, and the stream's hold-back (see [`Timeshift::live_at`]).
    pub fn live_at(&self, now_ms: i64) -> Option<(i64, i64)> {
        Some((self.buffer.live_at(now_ms)?, self.buffer.hold_back()))
    }

    pub fn seek(&self, position_ms: i64) -> Option<u64> {
        self.buffer.seq_before(position_ms)
    }

    pub fn read(&self, seq: u64) -> Option<Chunk> {
        self.buffer.get(seq, Duration::ZERO)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arbitrary_body_splits_are_stored_as_whole_frames_and_seek_clamps() {
        let mut mp3 = vec![0; 417];
        mp3[..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x44]);
        let t = RadioSession::default();
        t.start_body("audio/mpeg", 0);
        for block in mp3.repeat(20).chunks(3) {
            t.push_body(block, 1_000).unwrap();
        }
        let span = t.span_at(700).unwrap();
        assert_eq!((span.oldest_ms, span.live_ms, span.position_ms, span.behind_ms), (478, 1_000, 700, 300));
        assert_eq!(t.seek(i64::MIN), Some(0));
        assert_eq!(t.seek(i64::MAX), Some(1));
        assert_eq!(t.read(0).unwrap().bytes, mp3.repeat(10));
        assert_eq!(t.read(1).unwrap().at_ms, 739);
        assert!(t.read(2).is_none());
    }

    #[test]
    fn packed_hls_strips_id3_and_keeps_the_declared_segment_duration() {
        let mut aac = vec![0; 300];
        aac[..7].copy_from_slice(&[0xff, 0xf1, 0x50, 0x80, 37, 0x9f, 0xfc]);
        let t = RadioSession::default();
        let body = [b"ID3\x04\0\0\0\0\0\0".as_slice(), &aac.repeat(30)].concat();
        t.push_segment(&body, 700, 10_000).unwrap();
        let span = t.span_at(9_650).unwrap();
        assert_eq!((span.oldest_ms, span.live_ms, span.behind_ms), (9_300, 10_000, 350));
        let seq = t.seek(9_650).unwrap();
        assert_eq!(seq, 1);
        assert_eq!(t.read(seq).unwrap().bytes, aac.repeat(11));
        assert!(t.push_segment(&body[..body.len() - 1], 700, 10_700).is_err());
        assert_eq!(t.span_at(i64::MAX).unwrap().live_ms, 10_000);
        // Live holds back two segments from the present, but never past what's held.
        assert_eq!(t.live_at(10_000), Some((9_300, 1_400)));
        assert_eq!(t.live_at(11_000), Some((9_600, 1_400)));
        assert_eq!(t.live_at(20_000), Some((10_000, 1_400)));
    }
}
