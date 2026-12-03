use std::ops::Range;

/// AAC's sample rates, by ADTS index.
const RATES: [u32; 13] = [96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000, 7_350];
/// The ID3 frame owner that carries a segment's start (a 33-bit, 90 kHz MPEG timestamp).
pub const TIMESTAMP_OWNER: &[u8] = b"com.apple.streaming.transportStreamTimestamp\0";

/// One ADTS frame in a segment.
#[derive(Debug, PartialEq)]
pub struct Adts {
    pub payload: Range<usize>,
    pub rate: u32,
    pub channels: u16,
    /// Where the next frame starts.
    pub next: usize,
}

pub(super) struct AdtsHeader {
    pub len: usize,
    pub header_len: usize,
    pub rate: u32,
    pub channels: u16,
    pub blocks: u8,
}

pub(super) fn adts_header(data: &[u8]) -> Option<AdtsHeader> {
    let h = data.get(..7)?;
    // Sync word, then layer 0.
    if h[0] != 0xFF || h[1] & 0xF6 != 0xF0 {
        return None;
    }
    Some(AdtsHeader {
        header_len: if h[1] & 1 == 1 { 7 } else { 9 },
        rate: *RATES.get(((h[2] >> 2) & 0xF) as usize)?,
        channels: u16::from(((h[2] & 1) << 2) | (h[3] >> 6)),
        len: ((h[3] as usize & 3) << 11) | ((h[4] as usize) << 3) | ((h[5] as usize) >> 5),
        blocks: (h[6] & 3) + 1,
    })
}

/// The ADTS frame at `off` in `data`, if one starts there and fits.
pub fn adts_at(data: &[u8], off: usize) -> Option<Adts> {
    let AdtsHeader { len, header_len, rate, channels, blocks } = adts_header(data.get(off..)?)?;
    // One AAC frame per ADTS frame, as YouTube writes them.
    if len < header_len || len > data.len() - off || blocks != 1 {
        return None;
    }
    Some(Adts { payload: off + header_len..off + len, rate, channels, next: off + len })
}

/// Where a segment's frames start (after its ID3 tag), and the start time the tag gives.
pub fn id3(data: &[u8]) -> (usize, Option<f64>) {
    if data.len() < 10 || &data[..3] != b"ID3" {
        return (0, None);
    }
    let size = data[6..10].iter().fold(0usize, |n, &b| (n << 7) | (b & 0x7F) as usize);
    let footer = if data[5] & 0x10 != 0 { 10 } else { 0 };
    let end = (10 + size + footer).min(data.len());
    let tag = &data[10..end];
    let ts = tag.windows(TIMESTAMP_OWNER.len()).position(|w| w == TIMESTAMP_OWNER).and_then(|i| {
        let b = tag.get(i + TIMESTAMP_OWNER.len()..i + TIMESTAMP_OWNER.len() + 8)?;
        let pts = u64::from_be_bytes(b.try_into().ok()?) & ((1 << 33) - 1);
        Some(pts as f64 / 90_000.0)
    });
    (end, ts)
}
