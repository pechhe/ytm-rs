//! The stations offered from the start, and finding more in the community directory at
//! radio-browser.info (free, no key).

use std::time::Duration;

pub use ytm_core::radio::{Station, presets};
use ytm_core::radio::logo;
use ytm_core::radio::parse_directory as parse;

const AGENT: &str = concat!("ytm-rs/", env!("CARGO_PKG_VERSION"));

/// Stations whose name matches `query`, the most liked first; only the kinds this plays
/// (MP3 and AAC).
pub async fn search(http: &reqwest::Client, query: &str) -> anyhow::Result<Vec<Station>> {
    let mut url = reqwest::Url::parse("https://all.api.radio-browser.info/json/stations/search")?;
    url.query_pairs_mut()
        .append_pair("name", query.trim())
        .append_pair("limit", "40")
        .append_pair("hidebroken", "true")
        .append_pair("order", "votes")
        .append_pair("reverse", "true");
    let res = http.get(url).header(reqwest::header::USER_AGENT, AGENT).timeout(Duration::from_secs(10)).send().await?.error_for_status()?;
    let rows: Vec<serde_json::Value> = res.json().await?;
    Ok(parse(&rows))
}

/// A logo for a station the user added (see `ytm_core::radio::logo`): the first picture
/// that loads and is big and square enough, or none. An error when the directory couldn't
/// be asked (offline, most likely), so it's looked for again next time.
pub async fn find_logo(http: &reqwest::Client, url: &str, name: &str) -> anyhow::Result<Option<String>> {
    let mut lead = None;
    for q in logo::lookups(url, name) {
        let rows: Vec<serde_json::Value> = serde_json::from_slice(&fetch(http, &q, 4 << 20).await?)?;
        lead = logo::lead(&rows, url, name);
        if lead.is_some() {
            break;
        }
    }
    let Some(lead) = lead else { return Ok(None) };
    // Only its <head> matters, which comes first.
    let html = match &lead.homepage {
        Some(page) => fetch(http, page, 1 << 20).await.ok().map(|b| String::from_utf8_lossy(&b).into_owned()),
        None => None,
    };
    for c in logo::candidates(lead.homepage.as_deref(), html.as_deref(), lead.favicon.as_deref()) {
        let Ok(bytes) = fetch(http, &c, 4 << 20).await else { continue };
        let size = image::ImageReader::new(std::io::Cursor::new(&bytes)).with_guessed_format().ok().and_then(|r| r.into_dimensions().ok());
        if size.is_some_and(|(w, h)| logo::usable(w, h)) {
            return Ok(Some(c));
        }
    }
    Ok(None)
}

/// `url`'s body, its first `cap` bytes at most.
async fn fetch(http: &reqwest::Client, url: &str, cap: usize) -> anyhow::Result<Vec<u8>> {
    let mut res = http.get(url).header(reqwest::header::USER_AGENT, AGENT).timeout(Duration::from_secs(10)).send().await?.error_for_status()?;
    let mut body = Vec::new();
    while let Some(chunk) = res.chunk().await? {
        body.extend_from_slice(&chunk);
        if body.len() >= cap {
            body.truncate(cap);
            break;
        }
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_playable_stations_once() {
        let rows: Vec<serde_json::Value> = serde_json::from_str(
            r#"[
                {"name":"Rinse FM","url":"x","url_resolved":"https://a/stream","codec":"AAC+","bitrate":128,"country":"UK","tags":"electronic,house,grime","favicon":"https://a/logo.png"},
                {"name":"Rinse FM (copy)","url":"https://a/stream","url_resolved":"","codec":"AAC+","favicon":"https://a/favicon.ico"},
                {"name":"Opus Only","url_resolved":"https://b/opus","codec":"OGG"},
                {"name":"","url_resolved":"https://c"}
            ]"#,
        )
        .unwrap();
        let got = parse(&rows);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].about, "UK · electronic, house · 128 kb/s");
        assert_eq!(got[0].logo.as_deref(), Some("https://a/logo.png"));
    }
}
