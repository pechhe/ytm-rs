use bytes::BytesMut;

use super::buffer::Codec;

pub fn codec_of(content_type: &str, first: &[u8]) -> Option<Codec> {
    let ct = content_type.to_ascii_lowercase();
    if ct.contains("mpeg") && !ct.contains("mpegurl") || ct.contains("mp3") {
        return Some(Codec::Mp3);
    }
    if ct.contains("aac") || ct.contains("mp4a") {
        return Some(Codec::Adts);
    }
    // Unlabeled: by its first frame.
    match first {
        [0xFF, b, ..] if b & 0xF6 == 0xF0 => Some(Codec::Adts),
        [0xFF, b, ..] if b & 0xE0 == 0xE0 => Some(Codec::Mp3),
        [b'I', b'D', b'3', ..] => Some(Codec::Mp3),
        _ => None,
    }
}

/// The text after `StreamTitle='`, up to `';`.
fn stream_title(meta: &[u8]) -> Option<String> {
    let s = String::from_utf8_lossy(meta);
    let rest = s.split_once("StreamTitle='")?.1;
    let title = rest.split_once("';").map_or(rest, |(t, _)| t).trim_end_matches(['\0', '\'']).trim();
    (!title.is_empty()).then(|| title.to_owned())
}

/// Splits an Icecast body into audio and its interleaved metadata (`icy-metaint`).
#[derive(Default)]
pub struct Icy {
    every: usize,
    /// Audio bytes until the next metadata block.
    left: usize,
    /// The metadata block being read: its length and what's come of it.
    meta: Option<(usize, Vec<u8>)>,
}

impl Icy {
    pub fn new(every: usize) -> Self {
        Self { every, left: every, meta: None }
    }

    /// The audio in `data`, and the latest title from it.
    pub fn split(&mut self, mut data: &[u8], audio: &mut BytesMut) -> Option<String> {
        if self.every == 0 {
            audio.extend_from_slice(data);
            return None;
        }
        let mut title = None;
        while !data.is_empty() {
            if let Some((len, got)) = &mut self.meta {
                let n = (*len - got.len()).min(data.len());
                got.extend_from_slice(&data[..n]);
                data = &data[n..];
                if got.len() == *len {
                    title = stream_title(got).or(title);
                    self.meta = None;
                    self.left = self.every;
                }
            } else if self.left == 0 {
                let len = data[0] as usize * 16;
                data = &data[1..];
                if len == 0 {
                    self.left = self.every;
                } else {
                    self.meta = Some((len, Vec::with_capacity(len)));
                }
            } else {
                let n = self.left.min(data.len());
                audio.extend_from_slice(&data[..n]);
                data = &data[n..];
                self.left -= n;
            }
        }
        title
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separates_icy_metadata_from_audio() {
        let mut icy = Icy::new(4);
        let meta = b"StreamTitle='Artist - Song';";
        let blocks = meta.len().div_ceil(16);
        let mut body = b"abcd".to_vec();
        body.push(blocks as u8);
        let mut padded = meta.to_vec();
        padded.resize(blocks * 16, 0);
        body.extend(padded);
        body.extend(b"efgh\0ijkl");
        let mut audio = BytesMut::new();
        // In awkward pieces, as the network hands them over.
        let mut title = None;
        for piece in body.chunks(3) {
            title = icy.split(piece, &mut audio).or(title);
        }
        assert_eq!(&audio[..], b"abcdefghijkl");
        assert_eq!(title.as_deref(), Some("Artist - Song"));
    }
}
