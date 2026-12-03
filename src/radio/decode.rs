//! Turns a station's bytes into PCM, a piece at a time, from wherever they start.
//!
//! MP3 is split into frames here and decoded by Symphonia. AAC goes to the Fraunhofer
//! decoder (libfdk-aac), which, unlike Symphonia's, decodes HE-AAC (Rinse FM, say) at full
//! bandwidth; it finds the ADTS frames itself.

use symphonia::core::audio::{Channels, SampleBuffer};
use symphonia::core::codecs::{CODEC_TYPE_MP3, CodecParameters, Decoder as _, DecoderOptions};
use symphonia::core::formats::Packet;
use symphonia::default::codecs::MpaDecoder;

use super::buffer::Codec;

/// Decoded audio, interleaved.
pub struct Pcm {
    pub rate: u32,
    pub channels: u16,
    pub samples: Vec<f32>,
}

pub struct Mp3 {
    carry: Vec<u8>,
    decoder: Option<(MpaDecoder, u32, u16)>,
    buf: Option<SampleBuffer<f32>>,
}

pub enum StreamDecoder {
    Mp3(Box<Mp3>),
    Aac(fdk_aac::dec::Decoder),
}

impl StreamDecoder {
    pub fn new(codec: Codec) -> Self {
        match codec {
            Codec::Mp3 => Self::Mp3(Box::new(Mp3 { carry: Vec::new(), decoder: None, buf: None })),
            Codec::Adts => {
                let mut d = fdk_aac::dec::Decoder::new(fdk_aac::dec::Transport::Adts);
                // Stereo at most: a 5.1 station comes down to two.
                let _ = d.set_max_output_channels(2);
                Self::Aac(d)
            }
        }
    }

    /// Decodes what `bytes` completes, keeping a partial frame for next time.
    pub fn decode(&mut self, bytes: &[u8]) -> Vec<Pcm> {
        match self {
            Self::Mp3(m) => decode_mp3(&mut m.carry, &mut m.decoder, &mut m.buf, bytes),
            Self::Aac(d) => decode_aac(d, bytes),
        }
    }
}

fn decode_aac(d: &mut fdk_aac::dec::Decoder, mut bytes: &[u8]) -> Vec<Pcm> {
    let mut out = Vec::new();
    // Room for the largest frame: 2048 samples (HE-AAC) of up to 8 channels.
    let mut pcm = vec![0i16; 2048 * 8];
    while !bytes.is_empty() {
        let Ok(taken) = d.fill(bytes) else { break };
        bytes = &bytes[taken..];
        let mut made = false;
        for _ in 0..4096 {
            match d.decode_frame(&mut pcm) {
                Ok(()) => {
                    let info = d.stream_info();
                    let (rate, channels) = (info.sampleRate as u32, info.numChannels as u16);
                    let n = (d.decoded_frame_size()).min(pcm.len());
                    if rate > 0 && channels > 0 {
                        out.push(Pcm { rate, channels, samples: pcm[..n].iter().map(|&s| s as f32 / 32768.0).collect() });
                    }
                    made = true;
                }
                Err(e) if e == fdk_aac::dec::DecoderError::NOT_ENOUGH_BITS => break,
                // A damaged frame: the decoder drops it and finds the next.
                Err(e) => log::debug!("radio aac: {}", e.message()),
            }
        }
        if taken == 0 && !made {
            break;
        }
    }
    out
}

/// An MP3 frame header: its length, rate and channels.
fn mp3_frame_at(b: &[u8]) -> Option<(usize, u32, u16)> {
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

fn decode_mp3(carry: &mut Vec<u8>, decoder: &mut Option<(MpaDecoder, u32, u16)>, buf: &mut Option<SampleBuffer<f32>>, bytes: &[u8]) -> Vec<Pcm> {
    carry.extend_from_slice(bytes);
    let mut out = Vec::new();
    let mut off = 0;
    while off + 4 <= carry.len() {
        let Some((len, hz, channels)) = mp3_frame_at(&carry[off..]) else {
            off += 1;
            continue;
        };
        if off + len > carry.len() {
            break; // the rest comes next time
        }
        // A real frame runs into the next one's header; a chance 0xFF doesn't.
        if off + len + 4 <= carry.len() && mp3_frame_at(&carry[off + len..]).is_none() {
            off += 1;
            continue;
        }
        let frame = &carry[off..off + len];
        off += len;
        if decoder.as_ref().is_none_or(|(_, r, c)| (*r, *c) != (hz, channels)) {
            let mut params = CodecParameters::new();
            let layout = if channels == 1 { Channels::FRONT_LEFT } else { Channels::FRONT_LEFT | Channels::FRONT_RIGHT };
            params.for_codec(CODEC_TYPE_MP3).with_sample_rate(hz).with_channels(layout);
            match MpaDecoder::try_new(&params, &DecoderOptions::default()) {
                Ok(d) => *decoder = Some((d, hz, channels)),
                Err(e) => {
                    log::warn!("radio mp3: {e}");
                    continue;
                }
            }
        }
        let (d, _, _) = decoder.as_mut().unwrap();
        match d.decode(&Packet::new_from_slice(0, 0, 1152, frame)) {
            Ok(decoded) => {
                let (spec, cap) = (*decoded.spec(), decoded.capacity());
                if buf.as_ref().is_none_or(|sb| sb.capacity() < cap * spec.channels.count()) {
                    *buf = Some(SampleBuffer::new(cap as u64, spec));
                }
                let sb = buf.as_mut().unwrap();
                sb.copy_interleaved_ref(decoded);
                out.push(Pcm { rate: spec.rate, channels: spec.channels.count() as u16, samples: sb.samples().to_vec() });
            }
            // The first frames after a jump need ones before them (the bit reservoir).
            Err(e) => log::debug!("radio mp3: {e}"),
        }
    }
    carry.drain(..off);
    out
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
                Codec::Mp3 => mp3_frame_at(&b[off..]).map(|(len, hz, _)| (len, 1152 * 1_000_000 / hz as u64 / if hz < 32_000 { 2 } else { 1 })),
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

/// An ADTS frame header: the frame's length and how long it plays, in microseconds.
fn adts_frame_at(b: &[u8]) -> Option<(usize, u64)> {
    if b.len() < 7 || b[0] != 0xFF || b[1] & 0xF6 != 0xF0 {
        return None;
    }
    const RATES: [u64; 13] = [96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000, 7_350];
    let rate = *RATES.get(((b[2] >> 2) & 0xF) as usize)?;
    let len = ((b[3] as usize & 3) << 11) | (b[4] as usize) << 3 | (b[5] as usize) >> 5;
    let blocks = (b[6] & 3) as u64 + 1;
    (len > 7).then_some((len, blocks * 1024 * 1_000_000 / rate))
}

/// `chunks` decoded and mixed down to mono, with its rate: what song capture listens to.
pub fn mono(codec: Codec, chunks: &[super::buffer::Chunk]) -> Option<(Vec<f32>, u32)> {
    let mut d = StreamDecoder::new(codec);
    let mut out = Vec::new();
    let mut rate = None;
    for c in chunks {
        for pcm in d.decode(&c.bytes) {
            if *rate.get_or_insert(pcm.rate) != pcm.rate {
                continue;
            }
            let ch = pcm.channels.max(1) as usize;
            out.extend(pcm.samples.chunks_exact(ch).map(|f| f.iter().sum::<f32>() / ch as f32));
        }
    }
    Some((out, rate?))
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
