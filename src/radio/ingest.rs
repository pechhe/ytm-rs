//! Fetches a station into the time-shift buffer: an Icecast/Shoutcast stream (MP3 or
//! AAC, with its "now on air" text taken out of the bytes), or a live HLS playlist (BBC),
//! whose MPEG-TS segments are unpacked to their AAC frames.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::{Bytes, BytesMut};

use super::buffer::{Codec, Timeshift};
use super::{Health, Live};

const USER_AGENT: &str = concat!("ytm-rs/", env!("CARGO_PKG_VERSION"));
/// Chunks this big go into the buffer: about a second of a 128 kb/s stream.
const CHUNK: usize = 16 * 1024;

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// Keeps `url` coming into `buffer` until `stop`, reconnecting when it drops.
pub async fn run(http: reqwest::Client, url: String, buffer: Arc<Timeshift>, live: Arc<Mutex<Live>>, stop: Arc<AtomicBool>, wake: impl Fn() + Send + 'static) {
    let mut failures = 0u32;
    while !stop.load(Ordering::Relaxed) {
        let result = if is_hls(&url) { hls(&http, &url, &buffer, &live, &stop, &wake).await } else { icecast(&http, &url, &buffer, &live, &stop, &wake).await };
        if stop.load(Ordering::Relaxed) {
            break;
        }
        failures += 1;
        let why = match result {
            Ok(()) => "the station ended the stream".to_owned(),
            Err(e) => format!("{e:#}"),
        };
        log::warn!("radio: {url}: {why}");
        let unsupported = why.starts_with(UNSUPPORTED);
        live.lock().unwrap().health = if failures >= 6 || unsupported { Health::Failed(why) } else { Health::Reconnecting };
        wake();
        if failures >= 6 || unsupported {
            break;
        }
        let wait = Duration::from_secs(1 << failures.min(4));
        let until = tokio::time::Instant::now() + wait;
        while tokio::time::Instant::now() < until && !stop.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
    buffer.end();
}

const UNSUPPORTED: &str = "unsupported stream";

fn is_hls(url: &str) -> bool {
    url.split(['?', '#']).next().is_some_and(|p| p.ends_with(".m3u8"))
}

fn codec_of(content_type: &str, first: &[u8]) -> Option<Codec> {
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
struct Icy {
    every: usize,
    /// Audio bytes until the next metadata block.
    left: usize,
    /// The metadata block being read: its length and what's come of it.
    meta: Option<(usize, Vec<u8>)>,
}

impl Icy {
    fn new(every: usize) -> Self {
        Self { every, left: every, meta: None }
    }

    /// The audio in `data`, and the latest title from it.
    fn split(&mut self, mut data: &[u8], audio: &mut BytesMut) -> Option<String> {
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

async fn icecast(http: &reqwest::Client, url: &str, buffer: &Timeshift, live: &Mutex<Live>, stop: &AtomicBool, wake: &impl Fn()) -> anyhow::Result<()> {
    let mut res = http
        .get(url)
        .header("Icy-MetaData", "1")
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .send()
        .await?
        .error_for_status()?;
    let header = |k: &str| res.headers().get(k).and_then(|v| v.to_str().ok()).map(str::to_owned);
    let content_type = header("content-type").unwrap_or_default();
    if content_type.contains("scpls") {
        // A .pls: its first entry.
        let base = res.url().clone();
        let text = res.text().await?;
        let next = text.lines().find_map(|l| l.trim().strip_prefix("File1=")).ok_or_else(|| anyhow::anyhow!("empty playlist"))?;
        let next = base.join(next.trim())?.to_string();
        anyhow::ensure!(next != url, "the playlist lists itself");
        return Box::pin(icecast(http, &next, buffer, live, stop, wake)).await;
    }
    if content_type.contains("mpegurl") {
        // A playlist after all (HLS behind a redirect, or an .m3u of one stream).
        let base = res.url().clone();
        let text = res.text().await?;
        if text.contains("#EXT-X-") {
            return hls(http, base.as_str(), buffer, live, stop, wake).await;
        }
        let next = text.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#')).ok_or_else(|| anyhow::anyhow!("empty playlist"))?;
        let next = base.join(next)?.to_string();
        anyhow::ensure!(next != url, "the playlist lists itself");
        return Box::pin(icecast(http, &next, buffer, live, stop, wake)).await;
    }
    let every = header("icy-metaint").and_then(|v| v.parse().ok()).unwrap_or(0);
    let name = header("icy-name");
    let mut icy = Icy::new(every);
    let mut pending = BytesMut::new();
    let mut codec = buffer.codec();
    let mut clock = codec.map(super::decode::FrameClock::new);
    // Without frames to count (an unexpected kind of stream): by its stated bitrate.
    let kbps: i64 = header("icy-br").and_then(|v| v.split(',').next()?.trim().parse().ok()).filter(|b| *b > 0).unwrap_or(128);
    {
        let mut l = live.lock().unwrap();
        l.health = Health::Connecting;
        if l.station_name.is_none() {
            l.station_name = name;
        }
    }
    while let Some(data) = tokio::time::timeout(Duration::from_secs(20), res.chunk()).await.map_err(|_| anyhow::anyhow!("the station went quiet"))?? {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        if let Some(title) = icy.split(&data, &mut pending) {
            let mut l = live.lock().unwrap();
            if l.on_air.as_deref() != Some(&title) {
                l.on_air = Some(title);
                drop(l);
                wake();
            }
        }
        if codec.is_none() && pending.len() >= 4 {
            let c = codec_of(&content_type, &pending).ok_or_else(|| anyhow::anyhow!("{UNSUPPORTED} ({content_type})"))?;
            buffer.set_codec(c);
            codec = Some(c);
            clock = Some(super::decode::FrameClock::new(c));
        }
        if pending.len() >= CHUNK {
            let chunk = pending.split().freeze();
            let counted = clock.as_mut().map_or(0, |c| c.feed(&chunk));
            let dur = if counted > 0 { counted } else { chunk.len() as i64 * 8 / kbps };
            buffer.push(now_ms(), dur, chunk);
            let mut l = live.lock().unwrap();
            if l.health != Health::Live {
                l.health = Health::Live;
                drop(l);
                wake();
            }
        }
    }
    Ok(())
}

/// A live media playlist: its first segment's number, target duration and segments.
struct Playlist {
    first: u64,
    target: f64,
    segments: Vec<(f64, reqwest::Url)>,
}

fn playlist(base: &reqwest::Url, text: &str) -> anyhow::Result<Playlist> {
    let mut first = 0;
    let mut target = 6.0;
    let mut segments = Vec::new();
    let mut pending = None;
    for line in text.lines().map(str::trim) {
        if let Some(v) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            first = v.trim().parse()?;
        } else if let Some(v) = line.strip_prefix("#EXT-X-TARGETDURATION:") {
            target = v.trim().parse()?;
        } else if let Some(v) = line.strip_prefix("#EXTINF:") {
            pending = Some(v.split(',').next().unwrap_or_default().trim().parse::<f64>()?);
        } else if line.starts_with("#EXT-X-MAP") {
            anyhow::bail!("{UNSUPPORTED} (fragmented MP4 HLS)");
        } else if !line.is_empty()
            && !line.starts_with('#')
            && let Some(d) = pending.take()
        {
            segments.push((d, base.join(line)?));
        }
    }
    Ok(Playlist { first, target, segments })
}

/// The best-sounding variant of a master playlist; `None` if it's a media playlist.
fn best_variant(base: &reqwest::Url, text: &str) -> Option<reqwest::Url> {
    let mut best: Option<(u64, reqwest::Url)> = None;
    let mut lines = text.lines().map(str::trim);
    while let Some(line) = lines.next() {
        if let Some(attrs) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            let bw = attrs.split(',').find_map(|a| a.strip_prefix("BANDWIDTH=")).and_then(|v| v.parse().ok()).unwrap_or(0);
            let Some(uri) = lines.next() else { break };
            if let Ok(u) = base.join(uri)
                && best.as_ref().is_none_or(|(b, _)| bw > *b)
            {
                best = Some((bw, u));
            }
        }
    }
    best.map(|(_, u)| u)
}

async fn get_bytes(http: &reqwest::Client, url: reqwest::Url) -> anyhow::Result<Bytes> {
    Ok(http.get(url).header(reqwest::header::USER_AGENT, USER_AGENT).timeout(Duration::from_secs(20)).send().await?.error_for_status()?.bytes().await?)
}

async fn hls(http: &reqwest::Client, url: &str, buffer: &Timeshift, live: &Mutex<Live>, stop: &AtomicBool, wake: &impl Fn()) -> anyhow::Result<()> {
    let mut url = reqwest::Url::parse(url)?;
    let text = String::from_utf8_lossy(&get_bytes(http, url.clone()).await?).into_owned();
    if let Some(v) = best_variant(&url, &text) {
        url = v;
    }
    buffer.set_codec(Codec::Adts);
    live.lock().unwrap().health = Health::Connecting;
    // The next segment's number to fetch.
    let mut next: Option<u64> = None;
    while !stop.load(Ordering::Relaxed) {
        let text = String::from_utf8_lossy(&get_bytes(http, url.clone()).await?).into_owned();
        let pl = playlist(&url, &text)?;
        let last = pl.first + pl.segments.len() as u64;
        // Start three segments behind the live edge, as players do.
        let from = next.unwrap_or(last.saturating_sub(3)).max(pl.first);
        let new: Vec<_> = pl.segments.iter().enumerate().skip((from - pl.first) as usize).map(|(i, s)| (pl.first + i as u64, s.clone())).collect();
        for (n, (dur, seg)) in new {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            let data = get_bytes(http, seg).await?;
            let audio = if data.first() == Some(&0x47) { crate::hls::unpack_audio(&data)? } else { data };
            buffer.push(now_ms(), (dur * 1000.0) as i64, audio);
            next = Some(n + 1);
            let mut l = live.lock().unwrap();
            if l.health != Health::Live {
                l.health = Health::Live;
                drop(l);
                wake();
            }
        }
        if text.contains("#EXT-X-ENDLIST") {
            return Ok(());
        }
        let wait = Duration::from_secs_f64((pl.target / 2.0).clamp(1.0, 10.0));
        let until = tokio::time::Instant::now() + wait;
        while tokio::time::Instant::now() < until && !stop.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
    Ok(())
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

    #[test]
    fn reads_live_playlists() {
        let base = reqwest::Url::parse("https://x.test/live/a.m3u8").unwrap();
        let pl = playlist(&base, "#EXTM3U\n#EXT-X-TARGETDURATION:7\n#EXT-X-MEDIA-SEQUENCE:100\n#EXTINF:6.4, no desc\nseg-100.ts\n#EXTINF:6.4,\nseg-101.ts\n").unwrap();
        assert_eq!((pl.first, pl.target, pl.segments.len()), (100, 7.0, 2));
        assert_eq!(pl.segments[1].1.as_str(), "https://x.test/live/seg-101.ts");
        let master = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=96000\nlow.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=320000\nhigh.m3u8\n";
        assert_eq!(best_variant(&base, master).unwrap().as_str(), "https://x.test/live/high.m3u8");
        assert!(best_variant(&base, "#EXTM3U\n#EXTINF:6,\na.ts\n").is_none());
    }

    #[test]
    fn tells_codecs_apart() {
        assert_eq!(codec_of("audio/mpeg", &[]), Some(Codec::Mp3));
        assert_eq!(codec_of("audio/aacp", &[]), Some(Codec::Adts));
        assert_eq!(codec_of("application/octet-stream", &[0xFF, 0xF1]), Some(Codec::Adts));
        assert_eq!(codec_of("application/ogg", b"OggS"), None);
        assert!(!is_hls("https://a/stream"));
        assert!(is_hls("https://a/b.m3u8?x=1"));
    }
}
