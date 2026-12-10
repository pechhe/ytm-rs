//! Record label search, label catalogue pages (via MusicBrainz), and direct
//! resolution of label releases to playable YouTube Music albums.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
fn user_agent() -> String {
    ytm_core::musicbrainz::user_agent("PeachMusic", env!("CARGO_PKG_VERSION"))
}
use ytm_core::normalize::{names_look_similar, normalise_for_compare};

use crate::model::Target;
use crate::ytm::{self, Filter};
use crate::ytmapi::Api;

const MB_BASE: &str = "https://musicbrainz.org/ws/2";
const MB_MIN_GAP: Duration = Duration::from_millis(1100);

static MB_GATE: std::sync::OnceLock<Mutex<Option<Instant>>> = std::sync::OnceLock::new();

async fn mb_pace() {
    let gate = MB_GATE.get_or_init(|| Mutex::new(None));
    let mut last = gate.lock().await;
    if let Some(prev) = *last {
        let elapsed = prev.elapsed();
        if elapsed < MB_MIN_GAP {
            tokio::time::sleep(MB_MIN_GAP - elapsed).await;
        }
    }
    *last = Some(Instant::now());
}

fn encode_query_param(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char);
            }
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// A record label hit returned from search or album lookup.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelHit {
    pub id: String,
    pub name: String,
    pub label_type: Option<String>,
    pub country: Option<String>,
    pub founded: Option<String>,
    pub disambiguation: Option<String>,
}

impl LabelHit {
    pub fn subtitle(&self) -> String {
        let mut parts = Vec::new();
        if let Some(t) = &self.label_type
            && !t.is_empty()
        {
            parts.push(t.clone());
        }
        if let Some(c) = &self.country
            && !c.is_empty()
        {
            parts.push(c.clone());
        }
        if let Some(y) = &self.founded
            && !y.is_empty()
        {
            parts.push(format!("Est. {y}"));
        }
        if parts.is_empty() {
            "Record label".to_owned()
        } else {
            parts.join(" • ")
        }
    }
}

/// One release in a record label's catalogue.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelRelease {
    pub mbid: String,
    pub title: String,
    pub artist: String,
    pub year: Option<String>,
    pub catalog_number: Option<String>,
    pub kind: Option<String>,
    pub cover_url: Option<String>,
}

/// Full data rendered on a Record Label page.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LabelPage {
    pub id: String,
    pub name: String,
    pub label_type: Option<String>,
    pub country: Option<String>,
    pub founded: Option<String>,
    pub disambiguation: Option<String>,
    pub genres: Vec<String>,
    pub releases: Vec<LabelRelease>,
}

#[derive(Deserialize)]
struct MbLabelSearchResp {
    #[serde(default)]
    labels: Vec<MbLabel>,
}

#[derive(Deserialize)]
struct MbLabel {
    id: String,
    name: String,
    #[serde(rename = "type")]
    label_type: Option<String>,
    country: Option<String>,
    disambiguation: Option<String>,
    #[serde(rename = "life-span")]
    life_span: Option<MbLifeSpan>,
    #[serde(default)]
    score: u32,
    #[serde(default)]
    genres: Vec<MbNamed>,
    #[serde(default)]
    tags: Vec<MbNamed>,
}

#[derive(Deserialize)]
struct MbLifeSpan {
    begin: Option<String>,
}

#[derive(Deserialize)]
struct MbNamed {
    name: String,
}

#[derive(Deserialize)]
struct MbReleaseListResp {
    #[serde(default)]
    releases: Vec<MbRelease>,
}

#[derive(Deserialize)]
struct MbRelease {
    id: String,
    title: String,
    date: Option<String>,
    #[serde(rename = "artist-credit", default)]
    artist_credit: Vec<MbArtistCredit>,
    #[serde(rename = "release-group")]
    release_group: Option<MbReleaseGroup>,
    #[serde(rename = "label-info", default)]
    label_info: Vec<MbLabelInfo>,
}

#[derive(Deserialize)]
struct MbArtistCredit {
    name: Option<String>,
    joinphrase: Option<String>,
    artist: Option<MbNamed>,
}

#[derive(Deserialize)]
struct MbReleaseGroup {
    id: String,
    #[serde(rename = "primary-type")]
    primary_type: Option<String>,
    #[serde(rename = "first-release-date")]
    first_release_date: Option<String>,
}

#[derive(Deserialize)]
struct MbLabelInfo {
    #[serde(rename = "catalog-number")]
    catalog_number: Option<String>,
    label: Option<MbLabelRef>,
}

#[derive(Deserialize)]
struct MbLabelRef {
    id: String,
    name: String,
}

fn year_from_date(d: Option<&str>) -> Option<String> {
    let s = d?.trim();
    if s.len() >= 4 && s[..4].chars().all(|c| c.is_ascii_digit()) {
        Some(s[..4].to_owned())
    } else {
        None
    }
}

fn join_artists(credits: &[MbArtistCredit]) -> String {
    let mut out = String::new();
    for c in credits {
        let name = c
            .name
            .as_deref()
            .or_else(|| c.artist.as_ref().map(|a| a.name.as_str()))
            .unwrap_or("");
        out.push_str(name);
        if let Some(j) = &c.joinphrase {
            out.push_str(j);
        }
    }
    out.trim().to_owned()
}

/// Search MusicBrainz for record labels matching `query`.
pub async fn search_labels(http: &reqwest::Client, query: &str) -> Result<Vec<LabelHit>> {
    let q = query.trim();
    if q.len() < 2 {
        return Ok(Vec::new());
    }
    mb_pace().await;
    let url = format!("{MB_BASE}/label?query={}&limit=8&fmt=json", encode_query_param(q));
    let resp = http
        .get(&url)
        .header(reqwest::header::USER_AGENT, user_agent())
        .header(reqwest::header::ACCEPT, "application/json")
        .timeout(Duration::from_secs(6))
        .send()
        .await?;
    if !resp.status().is_success() {
        return Ok(Vec::new());
    }
    let parsed: MbLabelSearchResp = resp.json().await?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for l in parsed.labels {
        if l.score < 60 && !names_look_similar(Some(&l.name), Some(q)) {
            continue;
        }
        let key = (normalise_for_compare(&l.name), l.country.clone().unwrap_or_default());
        if !seen.insert(key) {
            continue;
        }
        out.push(LabelHit {
            id: l.id,
            name: l.name,
            label_type: l.label_type,
            country: l.country,
            founded: year_from_date(l.life_span.as_ref().and_then(|ls| ls.begin.as_deref())),
            disambiguation: l.disambiguation.filter(|d| !d.trim().is_empty()),
        });
        if out.len() >= 6 {
            break;
        }
    }
    Ok(out)
}

/// Fetch full details and deduplicated catalogue releases for a MusicBrainz record label.
pub async fn fetch_label_page(http: &reqwest::Client, mbid: &str) -> Result<LabelPage> {
    mb_pace().await;
    let detail_url = format!("{MB_BASE}/label/{mbid}?inc=genres+tags&fmt=json");
    let detail: MbLabel = http
        .get(&detail_url)
        .header(reqwest::header::USER_AGENT, user_agent())
        .header(reqwest::header::ACCEPT, "application/json")
        .timeout(Duration::from_secs(10))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    mb_pace().await;
    let rel_url = format!(
        "{MB_BASE}/release?label={mbid}&inc=artist-credits+release-groups+labels&limit=75&fmt=json"
    );
    let rel_resp = http
        .get(&rel_url)
        .header(reqwest::header::USER_AGENT, user_agent())
        .header(reqwest::header::ACCEPT, "application/json")
        .timeout(Duration::from_secs(12))
        .send()
        .await?;
    let raw_releases = if rel_resp.status().is_success() {
        rel_resp.json::<MbReleaseListResp>().await.map(|r| r.releases).unwrap_or_default()
    } else {
        Vec::new()
    };

    let mut seen_groups = HashSet::new();
    let mut releases = Vec::new();
    for rel in raw_releases {
        let group_key = rel
            .release_group
            .as_ref()
            .map(|g| g.id.clone())
            .unwrap_or_else(|| format!("{}::{}", normalise_for_compare(&rel.title), normalise_for_compare(&join_artists(&rel.artist_credit))));
        if !seen_groups.insert(group_key) {
            continue;
        }
        let artist = join_artists(&rel.artist_credit);
        let year = year_from_date(
            rel.release_group
                .as_ref()
                .and_then(|g| g.first_release_date.as_deref())
                .or(rel.date.as_deref()),
        );
        let catalog_number = rel
            .label_info
            .iter()
            .find(|li| li.label.as_ref().is_some_and(|l| l.id == mbid))
            .or_else(|| rel.label_info.first())
            .and_then(|li| li.catalog_number.as_ref())
            .map(|c| c.trim().to_owned())
            .filter(|c| !c.is_empty() && c != "[none]");
        let kind = rel.release_group.as_ref().and_then(|g| g.primary_type.clone());
        let cover_url = Some(format!("https://coverartarchive.org/release/{}/front-250", rel.id));
        releases.push(LabelRelease {
            mbid: rel.id,
            title: rel.title,
            artist,
            year,
            catalog_number,
            kind,
            cover_url,
        });
    }
    // Newest releases first, falling back to title order.
    releases.sort_by(|a, b| {
        b.year
            .as_deref()
            .unwrap_or("")
            .cmp(a.year.as_deref().unwrap_or(""))
            .then_with(|| a.title.cmp(&b.title))
    });

    let mut genres: Vec<String> = detail
        .genres
        .into_iter()
        .chain(detail.tags)
        .map(|g| g.name)
        .collect();
    let mut gseen = HashSet::new();
    genres.retain(|g| gseen.insert(g.to_ascii_lowercase()));
    genres.truncate(8);

    Ok(LabelPage {
        id: detail.id,
        name: detail.name,
        label_type: detail.label_type,
        country: detail.country,
        founded: year_from_date(detail.life_span.as_ref().and_then(|ls| ls.begin.as_deref())),
        disambiguation: detail.disambiguation.filter(|d| !d.trim().is_empty()),
        genres,
        releases,
    })
}

/// Look up the record label for an album (`artist`, `album_title`) via MusicBrainz.
pub async fn lookup_album_label(
    http: &reqwest::Client,
    artist: &str,
    album_title: &str,
) -> Result<Option<LabelHit>> {
    let a = artist.trim();
    let t = album_title.trim();
    if a.is_empty() || t.is_empty() {
        return Ok(None);
    }
    mb_pace().await;
    let query = format!("release:\"{t}\" AND artist:\"{a}\"");
    let url = format!("{MB_BASE}/release?query={}&limit=5&fmt=json", encode_query_param(&query));
    let resp = http
        .get(&url)
        .header(reqwest::header::USER_AGENT, user_agent())
        .header(reqwest::header::ACCEPT, "application/json")
        .timeout(Duration::from_secs(6))
        .send()
        .await?;
    if !resp.status().is_success() {
        return Ok(None);
    }
    let parsed: MbReleaseListResp = resp.json().await?;
    for rel in parsed.releases {
        for info in rel.label_info {
            if let Some(l) = info.label
                && !l.id.is_empty()
                && !l.name.is_empty()
                && !l.name.eq_ignore_ascii_case("[no label]")
            {
                return Ok(Some(LabelHit {
                    id: l.id,
                    name: l.name,
                    label_type: None,
                    country: None,
                    founded: None,
                    disambiguation: None,
                }));
            }
        }
    }
    Ok(None)
}

/// Resolve a label release (`artist`, `title`) to a playable YouTube Music album target.
pub async fn resolve_release_on_ytm(api: &Api, artist: &str, title: &str) -> Result<Option<Target>> {
    let query = if artist.trim().is_empty() {
        title.trim().to_owned()
    } else {
        format!("{} {}", artist.trim(), title.trim())
    };
    let albums = ytm::search_cards(api, &query, Filter::Albums, false).await?;
    let target_title = normalise_for_compare(title);
    let mut fallback_target = None;
    for card in albums {
        let Target::Album(id) = card.target else {
            continue;
        };
        let title_matches = normalise_for_compare(&card.title) == target_title
            || names_look_similar(Some(&card.title), Some(title));
        let artist_matches = artist.trim().is_empty()
            || names_look_similar(Some(&card.subtitle), Some(artist))
            || card.links.iter().any(|l| names_look_similar(Some(&l.name), Some(artist)));
        if title_matches && artist_matches {
            return Ok(Some(Target::Album(id)));
        }
        if fallback_target.is_none() && title_matches {
            fallback_target = Some(Target::Album(id));
        }
    }
    Ok(fallback_target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_subtitle_formats_cleanly() {
        let hit = LabelHit {
            id: "mb1".into(),
            name: "Mule Musiq".into(),
            label_type: Some("Original Production".into()),
            country: Some("JP".into()),
            founded: Some("2004".into()),
            disambiguation: None,
        };
        assert_eq!(hit.subtitle(), "Original Production • JP • Est. 2004");
    }
}
