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
        if let Some(note) = self.disambiguation.as_deref().filter(|s| !s.is_empty()) {
            parts.push(note.to_string());
        } else if parts.is_empty() && let Some(kind) = &self.label_type {
            parts.push(kind.clone());
        }
        if parts.is_empty() {
            crate::tr!("labels-badge").to_owned()
        } else {
            parts.join(" • ")
        }
    }
}

/// One release in a record label's catalogue.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelRelease {
    pub mbid: String,
    group: String,
    date: String,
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
    logo: Option<String>,
    pub remaining: usize,
    fetched: i64,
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
    #[serde(default)]
    relations: Vec<MbRelation>,
}

#[derive(Deserialize)]
struct MbRelation {
    #[serde(rename = "type")]
    kind: String,
    ended: bool,
    url: Option<MbResource>,
    label: Option<MbLabelRef>,
}

#[derive(Deserialize)]
struct MbResource {
    resource: String,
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
    #[serde(rename = "release-count", alias = "count")]
    count: usize,
    releases: Vec<MbRelease>,
}

#[derive(Deserialize)]
struct MbRelease {
    id: String,
    title: String,
    date: Option<String>,
    #[serde(rename = "cover-art-archive")]
    art: Option<MbArt>,
    #[serde(rename = "artist-credit", default)]
    artist_credit: Vec<MbArtistCredit>,
    #[serde(rename = "release-group")]
    release_group: Option<MbReleaseGroup>,
    #[serde(rename = "label-info", default)]
    label_info: Vec<MbLabelInfo>,
}

#[derive(Deserialize)]
struct MbArt { front: bool }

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

/// A browse is in database order, not release date order. Read from the
/// newest additions backwards, then sort editions by their original date.
async fn lookup<T: serde::de::DeserializeOwned>(http: &reqwest::Client, path: &str) -> Result<T> {
    for attempt in 0..3 {
        mb_pace().await;
        let resp = http.get(format!("{MB_BASE}/{path}"))
            .header(reqwest::header::USER_AGENT, user_agent())
            .timeout(Duration::from_secs(12))
            .send().await?;
        if attempt < 2 && matches!(resp.status().as_u16(), 429 | 503) {
            tokio::time::sleep(Duration::from_secs(2 << attempt)).await;
            continue;
        }
        return Ok(resp.error_for_status()?.json().await?);
    }
    unreachable!()
}

async fn profile_image(http: &reqwest::Client, detail: &MbLabel) -> Option<String> {
    // The record company sometimes has no profile, but explicitly owns
    // the same-name imprint. Borrow its image only, never its releases.
    let linked = |d: &MbLabel| d.relations.iter().find(|r| r.kind == "bandcamp" && !r.ended)
        .and_then(|r| r.url.as_ref()).map(|u| u.resource.clone());
    let site = if let Some(url) = linked(detail) {
        url
    } else {
        let base = detail.name.to_lowercase();
        let base = base.strip_suffix(" records")?;
        let child = detail.relations.iter().filter(|r| r.kind == "label ownership" && !r.ended)
            .filter_map(|r| r.label.as_ref()).find(|l| l.name.to_lowercase() == base)?;
        let id = uuid::Uuid::parse_str(&child.id).ok()?;
        let imprint: MbLabel = lookup(http, &format!("label/{id}?fmt=json&inc=url-rels")).await.ok()?;
        linked(&imprint)?
    };
    let url = url::Url::parse(&site).ok()?;
    let host = url.domain()?.strip_suffix(".bandcamp.com")?;
    if host.is_empty() || host.contains('.') { return None; }
    let html = http.get(format!("https://{host}.bandcamp.com/music"))
        .timeout(Duration::from_secs(5)).send().await.ok()?.error_for_status().ok()?.text().await.ok()?;
    let image = crate::grab::bandcamp::parse_meta_content(&html, "og:image")?;
    let url = url::Url::parse(&image).ok()?;
    (url.scheme() == "https" && url.domain()?.ends_with(".bcbits.com")).then_some(image)
}

impl LabelPage {
    pub fn artwork(&self) -> Option<&str> {
        self.logo.as_deref().or_else(|| self.releases.iter().find_map(|r| r.cover_url.as_deref()))
    }

    pub fn fresh(&self) -> bool {
        (0..86400).contains(&(crate::library_db::now_unix() - self.fetched))
    }

    pub fn cached(dir: &std::path::Path, id: &str) -> Option<Self> {
        let file = dir.join("labels").join(uuid::Uuid::parse_str(id).ok()?.to_string());
        let page: Self = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
        (page.id == id).then_some(page)
    }

    fn save(&self, dir: &std::path::Path) -> Result<()> {
        let dir = dir.join("labels");
        std::fs::create_dir_all(&dir)?;
        let file = dir.join(uuid::Uuid::parse_str(&self.id)?.to_string());
        let tmp = file.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_vec(self)?)?;
        std::fs::rename(tmp, file)?;
        Ok(())
    }
}

async fn batch(http: &reqwest::Client, id: &str, end: usize) -> Result<MbReleaseListResp> {
    if end == 0 { return Ok(MbReleaseListResp { count: 0, releases: vec![] }); }
    let offset = end.saturating_sub(100);
    let page: MbReleaseListResp = lookup(http, &format!(
        "release?label={id}&inc=artist-credits+release-groups+labels&limit={}&offset={offset}&fmt=json", end - offset
    )).await?;
    anyhow::ensure!(page.releases.len() == end - offset, "Missing label releases");
    Ok(page)
}

pub async fn fetch_label_page(http: &reqwest::Client, dir: &std::path::Path, mbid: &str, more: Option<&LabelPage>) -> Result<LabelPage> {
    uuid::Uuid::parse_str(mbid)?;
    let mut page = if let Some(previous) = more {
        let mut page = previous.clone();
        let raw = batch(http, mbid, previous.remaining).await?;
        page.append(raw.releases);
        page
    } else {
        let detail: MbLabel = lookup(http, &format!("label/{mbid}?fmt=json&inc=url-rels+genres+tags+label-rels")).await?;
        anyhow::ensure!(detail.id == mbid, "Unexpected label");
        let releases = async {
            let start: MbReleaseListResp = lookup(http, &format!(
                "release?label={mbid}&inc=artist-credits+release-groups+labels&limit=100&fmt=json"
            )).await?;
            if start.count <= 100 {
                anyhow::ensure!(start.count == start.releases.len(), "Incomplete label releases");
                Ok(start)
            } else {
                batch(http, mbid, start.count).await
            }
        };
        let (logo, raw) = tokio::join!(profile_image(http, &detail), releases);
        let raw = raw?;
        let mut seen = HashSet::new();
        let genres = detail.genres.into_iter().chain(detail.tags)
            .map(|g| g.name).filter(|s| seen.insert(s.to_lowercase())).take(4).collect();
        let mut page = LabelPage {
            id: detail.id, name: detail.name, label_type: detail.label_type, country: detail.country,
            founded: year_from_date(detail.life_span.as_ref().and_then(|ls| ls.begin.as_deref())),
            disambiguation: detail.disambiguation.filter(|d| !d.trim().is_empty()),
            logo, genres, releases: vec![], remaining: raw.count, fetched: crate::library_db::now_unix(),
        };
        page.append(raw.releases);
        page
    };
    if page.logo.is_none() && let Some(old) = LabelPage::cached(dir, mbid) {
        page.logo = old.logo;
    }
    let _ = page.save(dir);
    Ok(page)
}

impl LabelPage {
    fn append(&mut self, raw_releases: Vec<MbRelease>) {
        self.remaining = self.remaining.saturating_sub(raw_releases.len());
        let mbid = &self.id;
        let releases = &mut self.releases;
        let mut seen_groups: HashSet<_> = releases.iter().map(|r| r.group.clone()).collect();
        for rel in raw_releases {
            let group_key = rel
                .release_group
                .as_ref()
                .map(|g| g.id.clone())
                .unwrap_or_else(|| format!("{}::{}", normalise_for_compare(&rel.title), normalise_for_compare(&join_artists(&rel.artist_credit))));
            if !seen_groups.insert(group_key.clone()) {
                continue;
            }
            let artist = join_artists(&rel.artist_credit);
            let date = rel.release_group.as_ref().and_then(|g| g.first_release_date.as_deref()).filter(|s| !s.is_empty()).or(rel.date.as_deref()).unwrap_or_default().to_owned();
            let year = year_from_date(Some(&date));
            let catalog_number = rel
                .label_info
                .iter()
                .find(|li| li.label.as_ref().is_some_and(|l| l.id == *mbid))
                .and_then(|li| li.catalog_number.as_ref())
                .map(|c| c.trim().to_owned())
                .filter(|c| !c.is_empty() && c != "[none]");
            let kind = rel.release_group.as_ref().and_then(|g| g.primary_type.clone());
            let cover_url = if rel.art.is_some_and(|a| a.front) {
                Some(format!("https://coverartarchive.org/release/{}/front-250", rel.id))
            } else {
                rel.release_group.map(|g| format!("https://coverartarchive.org/release-group/{}/front-250", g.id))
            };
            releases.push(LabelRelease {
                mbid: rel.id,
                group: group_key,
                date,
                title: rel.title,
                artist,
                year,
                catalog_number,
                kind,
                cover_url,
            });
        }
        releases.sort_by(|a, b| b.date.cmp(&a.date).then_with(|| a.title.cmp(&b.title)));
    }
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
    fn cached_catalog_resumes_across_duplicate_editions_and_sorts_by_release_date() {
        let id = uuid::Uuid::new_v4().to_string();
        let mut page = LabelPage {
            id: id.clone(), name: "Test".into(), country: None, label_type: None,
            disambiguation: None, founded: None, genres: Vec::new(), logo: None,
            releases: Vec::new(), remaining: 3, fetched: crate::library_db::now_unix(),
        };
        let edition = |id: &str, title: &str, date: &str| serde_json::from_value(serde_json::json!({
            "id": id, "title": title, "date": date,
            "release-group": { "id": title },
            "cover-art-archive": { "front": true }
        })).unwrap();
        page.append(vec![edition("first", "Spring", "2024-03")]);
        let dir = std::env::temp_dir().join(&id);
        page.save(&dir).unwrap();
        let mut page = LabelPage::cached(&dir, &id).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        assert!(page.fresh());
        assert_eq!(page.remaining, 2);
        page.append(vec![edition("reissue", "Spring", "2025"), edition("second", "Fall", "2024-10")]);
        assert_eq!(page.remaining, 0);
        assert_eq!(page.releases.len(), 2);
        assert_eq!(page.releases[0].title, "Fall");
        assert_eq!(page.artwork(), Some("https://coverartarchive.org/release/second/front-250"));
    }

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
        assert_eq!(hit.subtitle(), "JP • Est. 2004");
    }
}
