//! Discogs release search, ranking, and artwork lookup for YouTube / SoundCloud grabs.

use std::collections::HashSet;
use std::time::Duration;

use anyhow::{Context, Result};
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue, USER_AGENT};
use serde::Deserialize;
use url::Url;

use super::normalise::{DerivedTrackInfo, names_look_similar, normalise_for_compare};

const DISCOGS_API_BASE: &str = "https://api.discogs.com";
const GRAB_USER_AGENT: &str = "PeachMusicGrab/0.1 (+https://github.com/pechhe/ytm-rs)";

#[derive(Clone, Debug, Deserialize)]
pub struct DiscogsSearchResponse {
    #[serde(default)]
    pub results: Vec<DiscogsSearchResult>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct DiscogsSearchResult {
    pub id: u64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct DiscogsArtist {
    pub name: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct DiscogsTrack {
    #[serde(default)]
    pub position: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub type_: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct DiscogsImage {
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub uri: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct DiscogsVideo {
    #[serde(default)]
    pub uri: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct DiscogsCommunity {
    #[serde(default)]
    pub have: u64,
    #[serde(default)]
    pub want: u64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct DiscogsRelease {
    #[cfg_attr(not(test), allow(dead_code))]
    pub id: u64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub year: Option<u32>,
    #[serde(default)]
    pub country: Option<String>,
    #[serde(default)]
    pub genres: Vec<String>,
    #[serde(default)]
    pub styles: Vec<String>,
    #[serde(default)]
    pub artists_sort: Option<String>,
    #[serde(default)]
    pub artists: Vec<DiscogsArtist>,
    #[serde(default)]
    pub tracklist: Vec<DiscogsTrack>,
    #[serde(default)]
    pub images: Vec<DiscogsImage>,
    #[serde(default)]
    pub videos: Vec<DiscogsVideo>,
    #[serde(default)]
    pub community: Option<DiscogsCommunity>,
}

#[derive(Clone, Debug)]
pub struct RankedRelease {
    pub release: DiscogsRelease,
    pub score: i32,
    pub matched_track: Option<DiscogsTrack>,
}

#[derive(Clone, Debug)]
pub struct FetchedArtwork {
    pub bytes: Vec<u8>,
    pub mime: String,
}

/// Resolve a Discogs personal access token from app settings, environment, or legacy
/// `~/.config/grab/config.json`.
pub fn resolve_token(configured: Option<&str>) -> Option<String> {
    if let Some(t) = configured.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(t.to_owned());
    }
    for key in ["DISCOGS_USER_TOKEN", "DISCOGS_TOKEN"] {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    let home = directories::UserDirs::new()?.home_dir().to_path_buf();
    let cfg_path = home.join(".config").join("grab").join("config.json");
    let text = std::fs::read_to_string(cfg_path).ok()?;
    let json: serde_json::Value = serde_json::from_str(&text).ok()?;
    json.get("discogs")
        .and_then(|d| d.get("userToken"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn discogs_headers(token: Option<&str>) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(USER_AGENT, HeaderValue::from_static(GRAB_USER_AGENT));
    if let Some(tok) = token.map(str::trim).filter(|s| !s.is_empty())
        && let Ok(val) = HeaderValue::from_str(&format!("Discogs token={tok}"))
    {
        headers.insert(AUTHORIZATION, val);
    }
    headers
}

pub fn release_artist_name(release: &DiscogsRelease) -> Option<String> {
    if let Some(sort) = release.artists_sort.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        return Some(sort.to_owned());
    }
    if release.artists.is_empty() {
        return None;
    }
    let joined = release
        .artists
        .iter()
        .map(|a| a.name.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
    (!joined.is_empty()).then_some(joined)
}

pub fn format_release_choice(ranked: &RankedRelease) -> String {
    let artist = release_artist_name(&ranked.release).unwrap_or_else(|| "Unknown artist".to_owned());
    let year = ranked
        .release
        .year
        .map(|y| y.to_string())
        .unwrap_or_else(|| "Unknown year".to_owned());
    let country = ranked
        .release
        .country
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("Unknown country");
    format!("{artist} - {} ({year}, {country})", ranked.release.title)
}

pub async fn search_release_candidates(
    http: &reqwest::Client,
    derived: &DerivedTrackInfo,
    token: Option<&str>,
) -> Result<Vec<DiscogsSearchResult>> {
    let mut urls: Vec<String> = Vec::new();
    let build_url = |params: &[(&str, &str)]| -> Option<String> {
        let mut u = Url::parse(&format!("{DISCOGS_API_BASE}/database/search")).ok()?;
        {
            let mut pairs = u.query_pairs_mut();
            pairs.append_pair("type", "release");
            pairs.append_pair("per_page", "8");
            for (k, v) in params {
                pairs.append_pair(k, v);
            }
        }
        Some(u.to_string())
    };

    if let Some(artist) = derived.artist.as_deref() {
        if let Some(u) = build_url(&[("track", &derived.track), ("artist", artist)]) {
            urls.push(u);
        }
        let combined = format!("{artist} {}", derived.track);
        if let Some(u) = build_url(&[("q", &combined)]) {
            urls.push(u);
        }
    }
    if let Some(u) = build_url(&[("q", &derived.cleaned_title)]) {
        urls.push(u);
    }
    if let Some(u) = build_url(&[("q", &derived.track)]) {
        urls.push(u);
    }

    let headers = discogs_headers(token);
    let futs = urls.into_iter().map(|url| {
        let http = http.clone();
        let headers = headers.clone();
        async move {
            let resp = http
                .get(&url)
                .headers(headers)
                .timeout(Duration::from_secs(15))
                .send()
                .await?
                .error_for_status()?;
            resp.json::<DiscogsSearchResponse>().await
        }
    });

    let results = futures_util::future::join_all(futs).await;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut last_err = None;
    for res in results {
        match res {
            Ok(page) => {
                for item in page.results {
                    if seen.insert(item.id) {
                        out.push(item);
                    }
                }
            }
            Err(e) => last_err = Some(e),
        }
    }
    if out.is_empty()
        && let Some(err) = last_err
    {
        return Err(err).context("Discogs search failed");
    }
    Ok(out)
}

pub async fn get_release(
    http: &reqwest::Client,
    id: u64,
    token: Option<&str>,
) -> Result<DiscogsRelease> {
    let url = format!("{DISCOGS_API_BASE}/releases/{id}");
    let resp = http
        .get(&url)
        .headers(discogs_headers(token))
        .timeout(Duration::from_secs(15))
        .send()
        .await?
        .error_for_status()?;
    resp.json::<DiscogsRelease>().await.context("decoding Discogs release")
}

fn find_matched_track(release: &DiscogsRelease, derived: &DerivedTrackInfo) -> Option<DiscogsTrack> {
    let target = normalise_for_compare(&derived.track);
    if target.is_empty() {
        return None;
    }
    release
        .tracklist
        .iter()
        .find(|track| {
            if let Some(kind) = track.type_.as_deref()
                && kind != "track"
            {
                return false;
            }
            normalise_for_compare(&track.title) == target
        })
        .cloned()
}

fn has_matching_video(release: &DiscogsRelease, youtube_id: &str) -> bool {
    if youtube_id.is_empty() {
        return false;
    }
    let needle = format!("v={youtube_id}");
    release.videos.iter().any(|v| v.uri.contains(&needle))
}

pub fn rank_releases(
    releases: Vec<DiscogsRelease>,
    derived: &DerivedTrackInfo,
    youtube_id: &str,
) -> Vec<RankedRelease> {
    let target_track_norm = normalise_for_compare(&derived.track);
    let mut ranked: Vec<RankedRelease> = releases
        .into_iter()
        .map(|release| {
            let mut score: i32 = 0;
            if has_matching_video(&release, youtube_id) {
                score += 250;
            }
            let release_artist = release_artist_name(&release);
            if names_look_similar(release_artist.as_deref(), derived.artist.as_deref()) {
                score += 40;
            }
            if !target_track_norm.is_empty() && normalise_for_compare(&release.title) == target_track_norm {
                score += 55;
            }
            let matched_track = find_matched_track(&release, derived);
            if matched_track.is_some() {
                score += 75;
            }
            if let Some(comm) = &release.community {
                let popularity = ((comm.have + comm.want + 1) as f64).log10() * 10.0;
                score += (popularity.floor() as i32).min(20);
            }
            if !release.images.is_empty() {
                score += 5;
            }
            RankedRelease { release, score, matched_track }
        })
        .collect();
    ranked.sort_by_key(|a| std::cmp::Reverse(a.score));
    ranked
}

pub fn should_auto_accept(best: &RankedRelease, runner_up: Option<&RankedRelease>) -> bool {
    if best.score >= 220 {
        return true;
    }
    match runner_up {
        None => best.score >= 110,
        Some(second) => best.score >= 125 && best.score - second.score >= 25,
    }
}

pub fn infer_track_number(track: Option<&DiscogsTrack>) -> Option<u32> {
    let pos = track?.position.trim();
    let digits: String = pos
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse::<u32>().ok().filter(|&n| n > 0)
}

pub async fn fetch_remote_artwork(
    http: &reqwest::Client,
    artwork_url: Option<&str>,
    token: Option<&str>,
) -> Option<FetchedArtwork> {
    let url = artwork_url?.trim();
    if url.is_empty() {
        return None;
    }
    let resp = http
        .get(url)
        .headers(discogs_headers(token))
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let mime = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(';').next())
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();
    if !mime.starts_with("image/") {
        return None;
    }
    let bytes = resp.bytes().await.ok()?.to_vec();
    if bytes.is_empty() {
        return None;
    }
    Some(FetchedArtwork { bytes, mime })
}

pub async fn fetch_release_artwork(
    http: &reqwest::Client,
    release: &DiscogsRelease,
    token: Option<&str>,
) -> Option<FetchedArtwork> {
    let url = release
        .images
        .iter()
        .find(|img| img.kind == "primary" && !img.uri.is_empty())
        .or_else(|| release.images.iter().find(|img| !img.uri.is_empty()))
        .map(|img| img.uri.as_str());
    fetch_remote_artwork(http, url, token).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_release(id: u64, title: &str, artist: &str, video: Option<&str>, track: &str) -> DiscogsRelease {
        DiscogsRelease {
            id,
            title: title.to_owned(),
            year: Some(1994),
            country: Some("UK".to_owned()),
            genres: vec!["Electronic".to_owned()],
            styles: vec!["Techno".to_owned()],
            artists_sort: Some(artist.to_owned()),
            artists: vec![DiscogsArtist { name: artist.to_owned() }],
            tracklist: vec![DiscogsTrack {
                position: "A1".to_owned(),
                title: track.to_owned(),
                type_: Some("track".to_owned()),
            }],
            images: vec![],
            videos: video
                .map(|v| vec![DiscogsVideo { uri: format!("https://www.youtube.com/watch?v={v}") }])
                .unwrap_or_default(),
            community: Some(DiscogsCommunity { have: 100, want: 50 }),
        }
    }

    #[test]
    fn prefers_matching_youtube_video_and_auto_accepts() {
        let derived = DerivedTrackInfo {
            artist: Some("Nuron".to_owned()),
            track: "Likemind".to_owned(),
            cleaned_title: "Nuron - Likemind".to_owned(),
            uploader_hint: None,
            catalog_number: None,
        };
        let ranked = rank_releases(
            vec![
                sample_release(1, "Likemind 06", "Nuron", None, "Likemind"),
                sample_release(2, "Likemind 06", "Nuron", Some("vid123"), "Likemind"),
            ],
            &derived,
            "vid123",
        );
        assert_eq!(ranked[0].release.id, 2);
        assert!(should_auto_accept(&ranked[0], ranked.get(1)));
    }

    #[test]
    fn infers_track_number_from_vinyl_position() {
        let track = DiscogsTrack {
            position: "B2".to_owned(),
            title: "Test".to_owned(),
            type_: Some("track".to_owned()),
        };
        assert_eq!(infer_track_number(Some(&track)), Some(2));
    }
}
