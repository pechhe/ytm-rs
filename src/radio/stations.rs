//! The stations offered from the start, and finding more in the community directory at
//! radio-browser.info (free, no key).

use std::time::Duration;

pub use ytm_core::radio::{Station, presets};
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
