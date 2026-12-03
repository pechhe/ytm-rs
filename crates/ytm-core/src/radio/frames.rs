use super::buffer::Codec;
use super::packed::adts_header;

/// An MP3 frame header: its length, rate and channels.
pub fn mp3_frame_at(b: &[u8]) -> Option<(usize, u32, u16)> {
    if b.len() < 4 || b[0] != 0xFF || b[1] & 0xE0 != 0xE0 {
        return None;
    }
    let version = (b[1] >> 3) & 3; // 0: MPEG 2.5, 2: MPEG 2, 3: MPEG 1
    let layer = (b[1] >> 1) & 3; // 1: Layer III
    let bitrate = (b[2] >> 4) as usize;
    let rate = ((b[2] >> 2) & 3) as usize;
    if version == 1 || layer != 1 || bitrate == 0 || bitrate == 15 || rate == 3 {
        return None;
    }
    const MPEG1: [u32; 15] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
    const MPEG2: [u32; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
    let kbps = if version == 3 { MPEG1[bitrate] } else { MPEG2[bitrate] };
    let hz = [44_100, 48_000, 32_000][rate] >> match version {
        3 => 0,
        2 => 1,
        _ => 2,
    };
    let padding = ((b[2] >> 1) & 1) as usize;
    let per = if version == 3 { 144_000 } else { 72_000 };
    let len = (per * kbps / hz) as usize + padding;
    let channels = if b[3] >> 6 == 3 { 1 } else { 2 };
    Some((len, hz, channels))
}

/// How much audio a stream's bytes hold, from their frame headers, without decoding them.
/// Frames run across the bytes handed to it, so it keeps its place from one call to the next.
pub struct FrameClock {
    codec: Codec,
    /// Bytes of a frame begun earlier still to come.
    skip: usize,
    /// Microseconds counted but not yet given out as whole milliseconds.
    us: u64,
}

impl FrameClock {
    pub fn new(codec: Codec) -> Self {
        Self { codec, skip: 0, us: 0 }
    }

    /// Milliseconds of audio in the frames that start in `b`.
    pub fn feed(&mut self, b: &[u8]) -> i64 {
        let mut off = self.skip.min(b.len());
        self.skip -= off;
        while off + 7 <= b.len() {
            let frame = match self.codec {
                Codec::Mp3 => timed_mp3_frame_at(&b[off..]),
                Codec::Adts => adts_frame_at(&b[off..]),
            };
            match frame {
                Some((len, us)) if len > 0 => {
                    self.us += us;
                    if off + len > b.len() {
                        self.skip = off + len - b.len();
                    }
                    off += len;
                }
                _ => off += 1,
            }
        }
        let ms = self.us / 1000;
        self.us %= 1000;
        ms as i64
    }
}

pub(super) fn timed_mp3_frame_at(b: &[u8]) -> Option<(usize, u64)> {
    mp3_frame_at(b).map(|(len, hz, _)| (len, 1152 * 1_000_000 / u64::from(hz) / if hz < 32_000 { 2 } else { 1 }))
}

/// An ADTS frame header: the frame's length and how long it plays, in microseconds.
pub(super) fn adts_frame_at(b: &[u8]) -> Option<(usize, u64)> {
    let h = adts_header(b)?;
    (h.len > 7).then_some((h.len, u64::from(h.blocks) * 1024 * 1_000_000 / u64::from(h.rate)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_mp3_frame_headers() {
        // MPEG 1 Layer III, 128 kb/s, 44.1 kHz, no padding, joint stereo.
        assert_eq!(mp3_frame_at(&[0xFF, 0xFB, 0x90, 0x44]), Some((417, 44_100, 2)));
        // With padding, mono.
        assert_eq!(mp3_frame_at(&[0xFF, 0xFB, 0x92, 0xC4]), Some((418, 44_100, 1)));
        // MPEG 2, 64 kb/s, 22.05 kHz.
        assert_eq!(mp3_frame_at(&[0xFF, 0xF3, 0x80, 0x44]), Some((208, 22_050, 2)));
        assert_eq!(mp3_frame_at(&[0xFF, 0xFB, 0xF0, 0x44]), None);
        assert_eq!(mp3_frame_at(&[0x12, 0xFB, 0x90, 0x44]), None);
    }

    #[test]
    fn times_frames_across_pieces() {
        // Two 128 kb/s 44.1 kHz MP3 frames (26.12 ms each), split mid-frame.
        let mut frame = vec![0u8; 417];
        frame[..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x44]);
        let two = [frame.clone(), frame].concat();
        let mut clock = FrameClock::new(Codec::Mp3);
        let ms = clock.feed(&two[..500]) + clock.feed(&two[500..]);
        assert_eq!(ms, 52);
        // An ADTS frame at 44.1 kHz: 1024 samples, 23.2 ms.
        let mut adts = vec![0u8; 300];
        adts[..7].copy_from_slice(&[0xFF, 0xF1, 0x50, 0x80, (300 >> 3) as u8, ((300 & 7) << 5) as u8, 0xFC]);
        assert_eq!(adts_frame_at(&adts), Some((300, 23_219)));
    }
}
