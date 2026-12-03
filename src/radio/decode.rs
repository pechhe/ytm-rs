//! Turns a station's bytes into PCM, a piece at a time, from wherever they start.
//!
//! MP3 is split into frames here and decoded by Symphonia. AAC goes to the Fraunhofer
//! decoder (libfdk-aac), which, unlike Symphonia's, decodes HE-AAC (Rinse FM, say) at full
//! bandwidth; it finds the ADTS frames itself.

use symphonia::core::audio::{Channels, SampleBuffer};
use symphonia::core::codecs::{CODEC_TYPE_MP3, CodecParameters, Decoder as _, DecoderOptions};
use symphonia::core::formats::Packet;
use symphonia::default::codecs::MpaDecoder;

use ytm_core::radio::{Chunk, Codec, mp3_frame_at};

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

/// `chunks` decoded and mixed down to mono, with its rate: what song capture listens to.
pub fn mono(codec: Codec, chunks: &[Chunk]) -> Option<(Vec<f32>, u32)> {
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
