//! Bandcamp release HTML parsing (tracks, albums, artwork, tags, and pre-order filtering).

use std::collections::HashSet;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use reqwest::header::{ACCEPT, ACCEPT_LANGUAGE, HeaderMap, HeaderValue, USER_AGENT};
use serde_json::Value;
use url::Url;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BandcampReleaseType {
    Track,
    Album,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BandcampTrack {
    pub canonical_url: Option<String>,
    pub title: String,
    pub track_number: Option<u32>,
    pub stream_url: Option<String>,
}

#[derive(Clone, Debug)]
pub struct BandcampMetadata {
    pub canonical_url: String,
    pub release_type: BandcampReleaseType,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub track_number: Option<u32>,
    pub year: Option<String>,
    pub artwork_url: Option<String>,
    pub tags: Vec<String>,
    pub tracks: Vec<BandcampTrack>,
}

#[derive(Clone, Debug, Default)]
pub struct FallbackRemoteMeta {
    pub artist: Option<String>,
    pub uploader: Option<String>,
    pub album: Option<String>,
    pub track_number: Option<u32>,
    pub release_year: Option<u32>,
    pub thumbnail: Option<String>,
    pub tags: Vec<String>,
}

fn decode_html_entities(value: &str) -> String {
    value
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

/// Find an HTML attribute like `data-tralbum="..."` (case-insensitive) and parse its decoded JSON.
fn parse_json_attribute(html: &str, attr_name: &str) -> Option<Value> {
    let lower = html.to_ascii_lowercase();
    let needle = format!("{}=\"", attr_name.to_ascii_lowercase());
    let idx = lower.find(&needle)?;
    let start = idx + needle.len();
    let rest = &html[start..];
    let end = rest.find('"')?;
    let decoded = decode_html_entities(&rest[..end]);
    serde_json::from_str(&decoded).ok()
}

fn parse_ld_json(html: &str) -> Option<Value> {
    let lower = html.to_ascii_lowercase();
    let needle = "<script type=\"application/ld+json\">";
    let idx = lower.find(needle)?;
    let start = idx + needle.len();
    let rest = &html[start..];
    let rest_lower = &lower[start..];
    let end = rest_lower.find("</script>")?;
    serde_json::from_str(rest[..end].trim()).ok()
}

pub(crate) fn parse_meta_content(html: &str, target_name: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let target_lower = target_name.to_ascii_lowercase();
    let mut offset = 0;
    while let Some(pos) = lower[offset..].find("<meta") {
        let tag_start = offset + pos;
        let Some(tag_end_rel) = lower[tag_start..].find('>') else {
            break;
        };
        let tag = &html[tag_start..=tag_start + tag_end_rel];
        let tag_lower = &lower[tag_start..=tag_start + tag_end_rel];
        let name_pat1 = format!("name=\"{target_lower}\"");
        let name_pat2 = format!("property=\"{target_lower}\"");
        if (tag_lower.contains(&name_pat1) || tag_lower.contains(&name_pat2))
            && let Some(c_pos) = tag_lower.find("content=\"")
        {
            let val_start = c_pos + "content=\"".len();
            if let Some(val_end) = tag[val_start..].find('"') {
                return Some(decode_html_entities(tag[val_start..val_start + val_end].trim()));
            }
        }
        offset = tag_start + tag_end_rel + 1;
    }
    None
}

fn normalise_bandcamp_url(input: &str) -> Result<String> {
    let trimmed = input.trim();
    let with_proto = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_owned()
    } else {
        format!("https://{trimmed}")
    };
    let url = Url::parse(&with_proto).context("invalid Bandcamp URL")?;
    let host_raw = url.host_str().context("Bandcamp URL missing host")?.to_ascii_lowercase();
    let host = host_raw.strip_prefix("www.").unwrap_or(&host_raw);
    let path = url.path().trim_end_matches('/');
    if path.is_empty() {
        Ok(format!("https://{host}"))
    } else {
        Ok(format!("https://{host}{path}"))
    }
}

pub fn normalise_bandcamp_release_url(input: &str) -> Result<String> {
    let canonical = normalise_bandcamp_url(input)?;
    let url = Url::parse(&canonical)?;
    if !url.path().starts_with("/track/") && !url.path().starts_with("/album/") {
        bail!("Bandcamp support expects a track or album URL (got {input})");
    }
    Ok(canonical)
}

fn extract_album_title(html: &str) -> Option<String> {
    if let Some(og_desc) = parse_meta_content(html, "og:description") {
        let lower = og_desc.to_ascii_lowercase();
        if let Some(pos) = lower.rfind("from the album ") {
            let album = og_desc[pos + "from the album ".len()..].trim();
            if !album.is_empty() {
                return Some(album.to_owned());
            }
        }
    }
    if let Some(desc) = parse_meta_content(html, "description") {
        let lower = desc.to_ascii_lowercase();
        if let Some(rel_pos) = lower.find(", released ") {
            let prefix = desc[..rel_pos].trim();
            let prefix_lower = prefix.to_ascii_lowercase();
            if let Some(by_pos) = prefix_lower.rfind(" by ") {
                let candidate = prefix[..by_pos].trim();
                if !candidate.is_empty() {
                    return Some(candidate.to_owned());
                }
            }
        }
    }
    None
}

/// Extract a 4-digit release year from Bandcamp date strings like "15 Mar 2024 00:00:00 GMT" or "2024".
fn coerce_year_str(value: Option<&str>) -> Option<String> {
    let raw = value?.trim();
    if raw.is_empty() {
        return None;
    }
    for token in raw.split(|c: char| !c.is_ascii_digit()) {
        if token.len() == 4
            && let Ok(y) = token.parse::<u32>()
            && (1900..=2199).contains(&y)
        {
            return Some(token.to_owned());
        }
    }
    None
}

fn parse_tags(html: &str, fallback_tags: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let lower = html.to_ascii_lowercase();
    let mut offset = 0;

    while let Some(pos) = lower[offset..].find("<a ") {
        let start = offset + pos;
        let Some(open_end_rel) = lower[start..].find('>') else {
            break;
        };
        let open_end = start + open_end_rel;
        let open_tag = &lower[start..=open_end];
        let is_tag_class = open_tag.find("class=\"").is_some_and(|c_idx| {
            let after = &open_tag[c_idx + "class=\"".len()..];
            after
                .find('"')
                .is_some_and(|c_end| after[..c_end].split_whitespace().any(|cls| cls == "tag"))
        });
        if is_tag_class && let Some(close_rel) = lower[open_end + 1..].find("</a>") {
            let inner = &html[open_end + 1..open_end + 1 + close_rel];
            let stripped = strip_html_tags(inner);
            let decoded = decode_html_entities(&stripped);
            let cleaned = decoded.split_whitespace().collect::<Vec<_>>().join(" ");
            if !cleaned.is_empty() && seen.insert(cleaned.clone()) {
                out.push(cleaned);
            }
            offset = open_end + 1 + close_rel + 4;
            continue;
        }
        offset = open_end + 1;
    }

    for tag in fallback_tags {
        let cleaned = tag.trim().to_owned();
        if !cleaned.is_empty() && seen.insert(cleaned.clone()) {
            out.push(cleaned);
        }
    }
    out
}

fn strip_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => {
                in_tag = true;
                out.push(' ');
            }
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

fn parse_u32(val: Option<&Value>) -> Option<u32> {
    let v = val?;
    if let Some(n) = v.as_u64() {
        return u32::try_from(n).ok();
    }
    if let Some(s) = v.as_str() {
        return s.trim().parse::<u32>().ok();
    }
    None
}

fn parse_stream_url(file: Option<&Value>) -> Option<String> {
    let map = file?.as_object()?;
    for (key, value) in map {
        let k = key.to_ascii_lowercase();
        let is_audio = k.starts_with("mp3-")
            || k.starts_with("aac-")
            || k.starts_with("opus")
            || k.starts_with("flac")
            || k.starts_with("wav")
            || k.starts_with("ogg");
        if is_audio
            && let Some(url) = value.as_str().map(str::trim).filter(|s| !s.is_empty())
        {
            return Some(decode_html_entities(url));
        }
    }
    None
}

fn parse_track_list(tralbum: &Value, canonical_url: &str) -> Vec<BandcampTrack> {
    let Some(arr) = tralbum.get("trackinfo").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let base = Url::parse(canonical_url).ok();
    arr.iter()
        .enumerate()
        .filter_map(|(idx, track)| {
            let title = track.get("title").and_then(|v| v.as_str())?.trim().to_owned();
            if title.is_empty() {
                return None;
            }
            // Only keep a per-track URL if Bandcamp gave the track a title_link of its own.
            let track_url = track
                .get("title_link")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .and_then(|link| base.as_ref()?.join(link).ok())
                .and_then(|u| normalise_bandcamp_url(u.as_str()).ok());
            let track_number = parse_u32(track.get("track_num"))
                .or_else(|| parse_u32(track.get("track_number")))
                .or(Some((idx + 1) as u32));
            let stream_url = parse_stream_url(track.get("file"));
            Some(BandcampTrack {
                canonical_url: track_url,
                title,
                track_number,
                stream_url,
            })
        })
        .collect()
}

pub fn plan_bandcamp_album(listed: &[BandcampTrack]) -> (Vec<BandcampTrack>, Vec<BandcampTrack>) {
    let mut download = Vec::new();
    let mut skipped = Vec::new();
    for track in listed {
        if track.stream_url.is_some() {
            download.push(track.clone());
        } else {
            skipped.push(track.clone());
        }
    }
    (download, skipped)
}

pub async fn fetch_bandcamp_html(http: &reqwest::Client, url: &str) -> Result<String> {
    let mut headers = HeaderMap::new();
    headers.insert(
        USER_AGENT,
        HeaderValue::from_static(
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 \
             (KHTML, like Gecko) Chrome/123.0.0.0 Safari/537.36",
        ),
    );
    headers.insert(
        ACCEPT,
        HeaderValue::from_static("text/html,application/xhtml+xml,application/xml;q=0.9,image/webp,*/*;q=0.8"),
    );
    headers.insert(ACCEPT_LANGUAGE, HeaderValue::from_static("en-GB,en;q=0.9"));

    let html = http
        .get(url)
        .headers(headers)
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .with_context(|| format!("fetching Bandcamp page {url}"))?
        .error_for_status()
        .with_context(|| format!("Bandcamp returned an error for {url}"))?
        .text()
        .await
        .context("reading Bandcamp HTML")?;

    if html.to_ascii_lowercase().contains("<title>website filtered</title>") {
        bail!("Bandcamp blocked the request for {url}");
    }
    Ok(html)
}

pub fn parse_bandcamp_metadata(
    html: &str,
    page_url: &str,
    fallback: Option<&FallbackRemoteMeta>,
) -> Result<BandcampMetadata> {
    let canonical_url = normalise_bandcamp_release_url(page_url)?;
    let tralbum = parse_json_attribute(html, "data-tralbum")
        .ok_or_else(|| anyhow::anyhow!("Bandcamp page did not include release metadata for {canonical_url}"))?;
    let ld_json = parse_ld_json(html);

    let title = tralbum
        .get("current")
        .and_then(|c| c.get("title"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("Bandcamp page did not include a title for {canonical_url}"))?
        .to_owned();

    let release_type = if tralbum.get("item_type").and_then(|v| v.as_str()) == Some("track") {
        BandcampReleaseType::Track
    } else {
        BandcampReleaseType::Album
    };

    let artist = tralbum
        .get("current")
        .and_then(|c| c.get("artist"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| tralbum.get("artist").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()))
        .or_else(|| {
            ld_json
                .as_ref()
                .and_then(|ld| ld.get("byArtist"))
                .and_then(|a| a.get("name"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| fallback.and_then(|f| f.artist.as_deref()).map(str::trim).filter(|s| !s.is_empty()))
        .or_else(|| fallback.and_then(|f| f.uploader.as_deref()).map(str::trim).filter(|s| !s.is_empty()))
        .ok_or_else(|| anyhow::anyhow!("Bandcamp page did not include an artist for {canonical_url}"))?
        .to_owned();

    let art_id = tralbum
        .get("current")
        .and_then(|c| c.get("art_id"))
        .and_then(|v| v.as_u64())
        .or_else(|| tralbum.get("art_id").and_then(|v| v.as_u64()));
    let artwork_url = parse_meta_content(html, "og:image")
        .filter(|s| !s.is_empty())
        .or_else(|| art_id.map(|id| format!("https://f4.bcbits.com/img/a{id}_10.jpg")))
        .or_else(|| fallback.and_then(|f| f.thumbnail.clone()));

    let year = coerce_year_str(tralbum.get("current").and_then(|c| c.get("release_date")).and_then(|v| v.as_str()))
        .or_else(|| coerce_year_str(tralbum.get("album_release_date").and_then(|v| v.as_str())))
        .or_else(|| coerce_year_str(tralbum.get("current").and_then(|c| c.get("publish_date")).and_then(|v| v.as_str())))
        .or_else(|| fallback.and_then(|f| f.release_year).map(|y| y.to_string()));

    let album = match release_type {
        BandcampReleaseType::Album => Some(title.clone()),
        BandcampReleaseType::Track => extract_album_title(html)
            .or_else(|| fallback.and_then(|f| f.album.as_deref()).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)),
    };

    let track_number = parse_u32(tralbum.get("current").and_then(|c| c.get("track_number")))
        .or_else(|| parse_u32(tralbum.get("current").and_then(|c| c.get("track_num"))))
        .or_else(|| fallback.and_then(|f| f.track_number));

    let tracks = parse_track_list(&tralbum, &canonical_url);
    let fallback_tags = fallback.map(|f| f.tags.as_slice()).unwrap_or(&[]);
    let tags = parse_tags(html, fallback_tags);

    Ok(BandcampMetadata {
        canonical_url,
        release_type,
        title,
        artist,
        album,
        track_number,
        year,
        artwork_url,
        tags,
        tracks,
    })
}

pub async fn read_bandcamp_metadata(
    http: &reqwest::Client,
    url: &str,
    fallback: Option<&FallbackRemoteMeta>,
) -> Result<BandcampMetadata> {
    let canonical = normalise_bandcamp_release_url(url)?;
    let html = fetch_bandcamp_html(http, &canonical).await?;
    parse_bandcamp_metadata(&html, &canonical, fallback)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_album_and_filters_unreleased_tracks() {
        let html = r#"
            <html><head>
              <meta property="og:image" content="https://f4.bcbits.com/img/a123_10.jpg">
            </head><body>
              <div data-tralbum="{&quot;item_type&quot;:&quot;album&quot;,&quot;artist&quot;:&quot;Gut Level&quot;,&quot;current&quot;:{&quot;title&quot;:&quot;Fundraiser EP&quot;,&quot;release_date&quot;:&quot;15 Mar 2024 00:00:00 GMT&quot;},&quot;trackinfo&quot;:[{&quot;title&quot;:&quot;Out Now&quot;,&quot;track_num&quot;:1,&quot;title_link&quot;:&quot;/track/out-now&quot;,&quot;file&quot;:{&quot;mp3-128&quot;:&quot;https://t4.bcbits.com/stream/1&quot;}},{&quot;title&quot;:&quot;Preorder Only&quot;,&quot;track_num&quot;:2,&quot;file&quot;:null}]}"></div>
              <a class="tag" href="/tag/techno">techno</a>
            </body></html>
        "#;
        let meta = parse_bandcamp_metadata(html, "https://gutlevel.bandcamp.com/album/fundraiser-ep", None).unwrap();
        assert_eq!(meta.release_type, BandcampReleaseType::Album);
        assert_eq!(meta.artist, "Gut Level");
        assert_eq!(meta.year.as_deref(), Some("2024"));
        assert_eq!(meta.tags, vec!["techno"]);
        let (download, skipped) = plan_bandcamp_album(&meta.tracks);
        assert_eq!(download.len(), 1);
        assert_eq!(download[0].title, "Out Now");
        assert_eq!(skipped.len(), 1);
        assert_eq!(skipped[0].title, "Preorder Only");
    }
}
