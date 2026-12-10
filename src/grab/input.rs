//! Supported source URL detection and canonicalization for Grab.

use url::Url;

const YOUTUBE_HOSTS: &[&str] = &[
    "youtube.com",
    "www.youtube.com",
    "m.youtube.com",
    "youtu.be",
    "www.youtu.be",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SupportedSource {
    YouTube,
    Bandcamp,
    SoundCloud,
}

impl SupportedSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::YouTube => "YouTube",
            Self::Bandcamp => "Bandcamp",
            Self::SoundCloud => "SoundCloud",
        }
    }
}

fn trim_surrounding_punctuation(value: &str) -> &str {
    value
        .trim()
        .trim_start_matches(['<', '>', '"', '\'', '\u{0060}', '(', '[', '{'])
        .trim_end_matches(['<', '>', '"', '\'', '\u{0060}', ')', ']', '}', '.', ',', '!', '?', ';', ':'])
}

fn host_without_www(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    Some(host.strip_prefix("www.").unwrap_or(&host).to_owned())
}

pub fn detect_supported_source(raw: &str) -> Option<SupportedSource> {
    let url = Url::parse(raw.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host_full = url.host_str()?.to_ascii_lowercase();
    if YOUTUBE_HOSTS.contains(&host_full.as_str()) {
        return Some(SupportedSource::YouTube);
    }
    let host = host_full.strip_prefix("www.").unwrap_or(&host_full);
    if host == "bandcamp.com" || host.ends_with(".bandcamp.com") {
        return Some(SupportedSource::Bandcamp);
    }
    if host == "soundcloud.com" || host.ends_with(".soundcloud.com") {
        return Some(SupportedSource::SoundCloud);
    }
    None
}

fn canonicalize_youtube_url(raw: &str) -> Option<String> {
    let url = Url::parse(raw).ok()?;
    let host = url.host_str()?.to_ascii_lowercase();

    if host == "youtu.be" || host == "www.youtu.be" {
        let video_id = url.path_segments()?.find(|s| !s.is_empty())?;
        return Some(format!("https://youtu.be/{video_id}"));
    }

    if !YOUTUBE_HOSTS.contains(&host.as_str()) {
        return None;
    }

    if url.path() == "/watch" {
        let video_id = url
            .query_pairs()
            .find(|(k, _)| k == "v")
            .map(|(_, v)| v.trim().to_owned())
            .filter(|v| !v.is_empty())?;
        return Some(format!("https://www.youtube.com/watch?v={video_id}"));
    }

    if url.path() == "/playlist" {
        let list_id = url
            .query_pairs()
            .find(|(k, _)| k == "list")
            .map(|(_, v)| v.trim().to_owned())
            .filter(|v| !v.is_empty())?;
        let mut out = Url::parse("https://www.youtube.com/playlist").ok()?;
        out.query_pairs_mut().append_pair("list", &list_id);
        return Some(out.to_string());
    }

    let parts: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    if matches!(parts.first().copied(), Some("shorts" | "embed" | "live")) {
        let video_id = parts.get(1).map(|s| s.trim()).filter(|s| !s.is_empty())?;
        return Some(format!("https://www.youtube.com/watch?v={video_id}"));
    }

    None
}

fn canonicalize_bandcamp_url(raw: &str) -> Option<String> {
    let url = Url::parse(raw).ok()?;
    let host = host_without_www(&url)?;
    if host != "bandcamp.com" && !host.ends_with(".bandcamp.com") {
        return None;
    }
    let path = url.path().trim_end_matches('/');
    if path.is_empty() {
        Some(format!("https://{host}"))
    } else {
        Some(format!("https://{host}{path}"))
    }
}

fn canonicalize_soundcloud_url(raw: &str) -> Option<String> {
    let url = Url::parse(raw).ok()?;
    let host = host_without_www(&url)?;
    if host != "soundcloud.com" && !host.ends_with(".soundcloud.com") {
        return None;
    }
    let path = url.path().trim_end_matches('/');
    let mut out = Url::parse(&if path.is_empty() {
        format!("https://{host}")
    } else {
        format!("https://{host}{path}")
    })
    .ok()?;
    if let Some((_, token)) = url.query_pairs().find(|(k, _)| k == "secret_token") {
        let token = token.trim();
        if !token.is_empty() {
            out.query_pairs_mut().append_pair("secret_token", token);
        }
    }
    let s = out.to_string();
    if path.is_empty() && out.query().is_none() {
        Some(s.trim_end_matches('/').to_owned())
    } else {
        Some(s)
    }
}

pub fn canonicalize_supported_url(raw: &str) -> Option<String> {
    match detect_supported_source(raw)? {
        SupportedSource::YouTube => canonicalize_youtube_url(raw),
        SupportedSource::Bandcamp => canonicalize_bandcamp_url(raw),
        SupportedSource::SoundCloud => canonicalize_soundcloud_url(raw),
    }
}

/// Find and canonicalize the first supported URL inside freeform text or a bare URL.
pub fn extract_supported_url(text: &str) -> Option<String> {
    for token in text.split_whitespace() {
        let candidate = trim_surrounding_punctuation(token);
        if let Some(url) = canonicalize_supported_url(candidate) {
            return Some(url);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonicalizes_youtube_variants() {
        assert_eq!(
            extract_supported_url("https://www.youtube.com/watch?v=abc123&list=PL99&t=42s").as_deref(),
            Some("https://www.youtube.com/watch?v=abc123")
        );
        assert_eq!(
            extract_supported_url("check this: https://youtu.be/xyz789?si=foo!").as_deref(),
            Some("https://youtu.be/xyz789")
        );
        assert_eq!(
            extract_supported_url("https://youtube.com/shorts/short99").as_deref(),
            Some("https://www.youtube.com/watch?v=short99")
        );
        assert_eq!(
            extract_supported_url("https://www.youtube.com/playlist?list=PL12345").as_deref(),
            Some("https://www.youtube.com/playlist?list=PL12345")
        );
    }

    #[test]
    fn canonicalizes_bandcamp_and_soundcloud() {
        assert_eq!(
            extract_supported_url("https://gutlevel.bandcamp.com/track/love-at-first-sight/?from=hp").as_deref(),
            Some("https://gutlevel.bandcamp.com/track/love-at-first-sight")
        );
        assert_eq!(
            extract_supported_url("https://soundcloud.com/artist/private-track?secret_token=s-xyz&si=1").as_deref(),
            Some("https://soundcloud.com/artist/private-track?secret_token=s-xyz")
        );
        assert_eq!(extract_supported_url("https://example.com/music"), None);
    }
}
