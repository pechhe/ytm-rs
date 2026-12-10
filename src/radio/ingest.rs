//! Fetches a station into the time-shift buffer: an Icecast/Shoutcast stream (MP3 or
//! AAC, with its "now on air" text taken out of the bytes), or a live HLS playlist (BBC),
//! whose MPEG-TS segments are unpacked to their AAC frames.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::{Bytes, BytesMut};

use ytm_core::radio::{Codec, FrameClock, Icy, Timeshift, best_variant, codec_of, playlist};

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
    let mut clock = codec.map(FrameClock::new);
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
            clock = Some(FrameClock::new(c));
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
        let vod = text.contains("#EXT-X-ENDLIST") || text.contains("#EXT-X-PLAYLIST-TYPE:VOD");
        let pl = playlist(&url, &text)?;
        let last = pl.first + pl.segments.len() as u64;
        // Live streams start three segments behind the live edge; VOD episodes start at the beginning.
        let from = next.unwrap_or(if vod { pl.first } else { last.saturating_sub(3) }).max(pl.first);
        let new: Vec<_> = pl.segments.iter().enumerate().skip((from - pl.first) as usize).map(|(i, s)| (pl.first + i as u64, s.clone())).collect();
        for (idx, (n, (dur, seg))) in new.into_iter().enumerate() {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            let data = get_bytes(http, seg).await?;
            let audio = if data.first() == Some(&0x47) { crate::hls::unpack_audio(&data)? } else { data };
            buffer.push(now_ms(), (dur * 1000.0) as i64, audio);
            buffer.note_segment((dur * 1000.0) as i64);
            next = Some(n + 1);
            let became_live = {
                let mut l = live.lock().unwrap();
                if l.health != Health::Live {
                    l.health = Health::Live;
                    true
                } else {
                    false
                }
            };
            if became_live {
                wake();
            }
            // Pace VOD downloads gently after buffering the first few segments so we don't flood memory.
            if vod && idx >= 4 {
                let pace = Duration::from_secs_f64((dur * 0.5).clamp(0.5, 3.0));
                let until = tokio::time::Instant::now() + pace;
                while tokio::time::Instant::now() < until && !stop.load(Ordering::Relaxed) {
                    tokio::time::sleep(Duration::from_millis(150)).await;
                }
            }
        }
        if vod {
            return Ok(());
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
