//! On-demand radio episode browsing & in-app stream resolution for NTS (SoundCloud/Mixcloud
//! via bundled `yt-dlp`) and BBC Radio 6 Music (public RMS schedules + 320kbps HTTPS HLS).

use std::collections::HashSet;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use chrono::{Duration as ChronoDuration, Utc};
use serde_json::Value;

use crate::radio::stations::Station;

pub const NTS_STATION_URL: &str = "https://stream-relay-geo.ntslive.net/stream";
pub const BBC6_STATION_URL: &str = "https://as-hls-uk-live.akamaized.net/pool_81827798/live/uk/bbc_6music/bbc_6music.isml/bbc_6music-audio%3d320000.norewind.m3u8";

const USER_AGENT: &str = concat!("PeachMusic/", env!("CARGO_PKG_VERSION"));

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EpisodeSource {
    Nts,
    Bbc6Music,
}

#[derive(Clone, Debug)]
pub struct OnDemandEpisode {
    pub source: EpisodeSource,
    pub show_title: String,
    pub episode_title: String,
    pub show_key: Option<String>,
    pub station_name: String,
    pub date_label: String,
    pub synopsis: Option<String>,
    pub image_url: Option<String>,
    pub web_url: Option<String>,
    /// NTS SoundCloud/Mixcloud URLs or BBC version PID (`vpid`).
    pub stream_hints: Vec<String>,
}

impl OnDemandEpisode {
    pub fn to_radio_show(&self) -> ytm_core::radio::shows::Show {
        let now = super::ingest::now_ms();
        ytm_core::radio::shows::Show {
            title: self.show_title.clone(),
            hosts: None,
            start_ms: now,
            end_ms: now + 3_600_000,
            about: self.synopsis.clone(),
            image: self.image_url.clone(),
            key: self.show_key.clone(),
            details: None,
        }
    }
}

#[derive(Clone, Debug)]
pub enum ResolveState {
    Idle,
    Resolving { title: String },
    Ready(Station),
    Failed { title: String, error: String, web_url: Option<String> },
}

#[derive(Default)]
struct Inner {
    bbc6_loading: bool,
    bbc6_loaded: bool,
    bbc6_episodes: Vec<OnDemandEpisode>,
    bbc6_error: Option<String>,
    resolve: Option<ResolveState>,
}

/// Non-blocking UI helper holding BBC Radio 6 Music episodes and pending in-app stream resolution.
#[derive(Clone, Default)]
pub struct OnDemand {
    inner: Arc<Mutex<Inner>>,
}

impl OnDemand {
    pub fn ensure_bbc6(&self, rt: &crate::backend::Backend) {
        {
            let mut g = self.inner.lock().unwrap();
            if g.bbc6_loaded || g.bbc6_loading {
                return;
            }
            g.bbc6_loading = true;
            g.bbc6_error = None;
        }
        let inner = self.inner.clone();
        let http = rt.http();
        rt.spawn(async move {
            match fetch_bbc6_recent_episodes(&http, 10).await {
                Ok(eps) => {
                    let mut g = inner.lock().unwrap();
                    g.bbc6_episodes = eps;
                    g.bbc6_loaded = true;
                    g.bbc6_loading = false;
                }
                Err(e) => {
                    let mut g = inner.lock().unwrap();
                    g.bbc6_error = Some(e.to_string());
                    g.bbc6_loading = false;
                }
            }
        });
    }

    pub fn refresh_bbc6(&self, rt: &crate::backend::Backend) {
        {
            let mut g = self.inner.lock().unwrap();
            g.bbc6_loaded = false;
            g.bbc6_loading = false;
        }
        self.ensure_bbc6(rt);
    }

    pub fn bbc6_snapshot(&self) -> (bool, Option<String>, Vec<OnDemandEpisode>) {
        let g = self.inner.lock().unwrap();
        (g.bbc6_loading, g.bbc6_error.clone(), g.bbc6_episodes.clone())
    }

    pub fn start_play(&self, rt: &crate::backend::Backend, ep: OnDemandEpisode) {
        {
            let mut g = self.inner.lock().unwrap();
            g.resolve = Some(ResolveState::Resolving {
                title: ep.episode_title.clone(),
            });
        }
        let inner = self.inner.clone();
        let http = rt.http();
        let data_dir = rt.data_dir().to_owned();
        rt.spawn(async move {
            let res = match ep.source {
                EpisodeSource::Bbc6Music => resolve_bbc6_episode(&http, &ep).await,
                EpisodeSource::Nts => resolve_nts_episode(&http, &data_dir, &ep).await,
            };
            let mut g = inner.lock().unwrap();
            match res {
                Ok(stream_url) => {
                    let station = Station {
                        name: if ep.episode_title == ep.show_title {
                            ep.show_title.clone()
                        } else {
                            format!("{} — {}", ep.show_title, ep.episode_title)
                        },
                        url: stream_url,
                        about: format!("{} · {}", ep.station_name, ep.date_label),
                        added: false,
                        logo: ep.image_url.clone(),
                    };
                    g.resolve = Some(ResolveState::Ready(station));
                }
                Err(e) => {
                    g.resolve = Some(ResolveState::Failed {
                        title: ep.episode_title.clone(),
                        error: e.to_string(),
                        web_url: ep.web_url.clone(),
                    });
                }
            }
        });
    }

    pub fn take_ready(&self) -> Option<Station> {
        let mut g = self.inner.lock().unwrap();
        if matches!(g.resolve, Some(ResolveState::Ready(_)))
            && let Some(ResolveState::Ready(st)) = g.resolve.take()
        {
            return Some(st);
        }
        None
    }

    pub fn resolve_state(&self) -> ResolveState {
        self.inner
            .lock()
            .unwrap()
            .resolve
            .clone()
            .unwrap_or(ResolveState::Idle)
    }

    pub fn clear_error(&self) {
        let mut g = self.inner.lock().unwrap();
        if matches!(g.resolve, Some(ResolveState::Failed { .. })) {
            g.resolve = None;
        }
    }
}

/// Fetch the last `days` days of BBC Radio 6 Music broadcasts via BBC's public RMS API.
pub async fn fetch_bbc6_recent_episodes(http: &reqwest::Client, days: i64) -> Result<Vec<OnDemandEpisode>> {
    let now = Utc::now();
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    for offset in 0..days {
        let day = (now - ChronoDuration::days(offset)).format("%Y-%m-%d").to_string();
        let url = format!("https://rms.api.bbc.co.uk/v2/broadcasts/schedules/bbc_6music/{day}");
        let Ok(resp) = http
            .get(&url)
            .header(reqwest::header::USER_AGENT, USER_AGENT)
            .timeout(Duration::from_secs(10))
            .send()
            .await
        else {
            continue;
        };
        if !resp.status().is_success() {
            continue;
        }
        let Ok(val) = resp.json::<Value>().await else {
            continue;
        };
        let Some(rows) = val.get("data").and_then(Value::as_array) else {
            continue;
        };
        for row in rows.iter().rev() {
            let start_str = row.get("start").and_then(Value::as_str).unwrap_or("");
            if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(start_str)
                && dt.with_timezone(&Utc) > now
            {
                continue;
            }
            let primary = row
                .pointer("/titles/primary")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if primary.is_empty() {
                continue;
            }
            let secondary = row
                .pointer("/titles/secondary")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let tertiary = row
                .pointer("/titles/tertiary")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());

            let show_title = row
                .pointer("/container/title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(primary)
                .to_owned();
            let show_key = row
                .pointer("/container/id")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let vpid = row
                .pointer("/playable_item/id")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let urn = row
                .get("urn")
                .and_then(Value::as_str)
                .or_else(|| row.pointer("/playable_item/urn").and_then(Value::as_str))
                .unwrap_or("");
            let ep_pid = urn
                .rsplit(':')
                .next()
                .filter(|s| !s.is_empty())
                .or_else(|| row.get("id").and_then(Value::as_str))
                .unwrap_or("")
                .to_owned();
            if ep_pid.is_empty() || !seen.insert(ep_pid.clone()) {
                continue;
            }

            let episode_title = match (secondary, tertiary) {
                (Some(s), Some(t)) => format!("{s} — {t}"),
                (Some(s), None) => s.to_owned(),
                (None, Some(t)) => t.to_owned(),
                (None, None) => primary.to_owned(),
            };
            let synopsis = row
                .pointer("/synopses/medium")
                .and_then(Value::as_str)
                .or_else(|| row.pointer("/synopses/short").and_then(Value::as_str))
                .map(str::to_owned);
            let image_url = row
                .get("image_url")
                .and_then(Value::as_str)
                .map(|u| u.replace("{recipe}", "640x640"));

            out.push(OnDemandEpisode {
                source: EpisodeSource::Bbc6Music,
                show_title,
                episode_title,
                show_key,
                station_name: "BBC Radio 6 Music".to_owned(),
                date_label: day.clone(),
                synopsis,
                image_url,
                web_url: Some(format!("https://www.bbc.co.uk/sounds/play/{ep_pid}")),
                stream_hints: vpid.into_iter().collect(),
            });
        }
    }
    Ok(out)
}

async fn resolve_bbc6_episode(http: &reqwest::Client, ep: &OnDemandEpisode) -> Result<String> {
    for vpid in &ep.stream_hints {
        for mediaset in ["audio-syndication", "apple-ipad-hls", "pc"] {
            let url = format!(
                "https://open.live.bbc.co.uk/mediaselector/6/select/version/2.0/mediaset/{mediaset}/vpid/{vpid}/format/json"
            );
            let Ok(resp) = http
                .get(&url)
                .header(reqwest::header::USER_AGENT, USER_AGENT)
                .timeout(Duration::from_secs(10))
                .send()
                .await
            else {
                continue;
            };
            if !resp.status().is_success() {
                continue;
            }
            let Ok(val) = resp.json::<Value>().await else {
                continue;
            };
            let Some(media) = val.get("media").and_then(Value::as_array) else {
                continue;
            };
            let mut audio_media: Vec<&Value> = media
                .iter()
                .filter(|m| m.get("kind").and_then(Value::as_str) == Some("audio"))
                .collect();
            audio_media.sort_by_key(|m| {
                std::cmp::Reverse(
                    m.get("bitrate")
                        .and_then(Value::as_str)
                        .and_then(|b| b.parse::<u32>().ok())
                        .unwrap_or(0),
                )
            });
            for m in audio_media {
                let Some(conns) = m.get("connection").and_then(Value::as_array) else {
                    continue;
                };
                if let Some(href) = conns
                    .iter()
                    .find(|c| {
                        c.get("protocol").and_then(Value::as_str) == Some("https")
                            && c.get("transferFormat").and_then(Value::as_str) == Some("hls")
                    })
                    .and_then(|c| c.get("href").and_then(Value::as_str))
                {
                    return Ok(href.to_owned());
                }
                if let Some(href) = conns
                    .iter()
                    .find(|c| c.get("protocol").and_then(Value::as_str) == Some("https"))
                    .and_then(|c| c.get("href").and_then(Value::as_str))
                {
                    return Ok(href.to_owned());
                }
            }
        }
    }
    Err(anyhow!(
        "Couldn't load the BBC stream directly (UK BBC Sounds may require login)."
    ))
}

async fn resolve_nts_episode(
    http: &reqwest::Client,
    data_dir: &std::path::Path,
    ep: &OnDemandEpisode,
) -> Result<String> {
    let (bin, runtime) = crate::ytdlp::ensure_for_grab(http, data_dir)
        .await
        .context("yt-dlp unavailable for NTS stream resolution")?;
    for hint in &ep.stream_hints {
        let bin = bin.clone();
        let runtime = runtime.clone();
        let url = hint.clone();
        let out = tokio::task::spawn_blocking(move || ytdlp_direct_audio_url(&bin, runtime.as_deref(), &url))
            .await
            .context("yt-dlp task join failed")?;
        if let Ok(direct) = out {
            return Ok(direct);
        }
    }
    Err(anyhow!(
        "Couldn't resolve a direct audio stream for this NTS episode."
    ))
}

fn ytdlp_direct_audio_url(bin: &PathBuf, runtime: Option<&str>, page_url: &str) -> Result<String> {
    let mut cmd = Command::new(bin);
    cmd.args([
        "--no-playlist",
        "-f",
        "bestaudio[ext=mp3]/bestaudio[ext=m4a]/bestaudio/best",
        "--get-url",
    ]);
    if let Some(rt) = runtime {
        cmd.args(["--js-runtimes", rt]);
    }
    cmd.arg(page_url);
    let output = cmd.output().context("running yt-dlp --get-url")?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(anyhow!("yt-dlp failed: {}", err.trim()));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("http://") || line.starts_with("https://"))
        .map(str::to_owned)
        .ok_or_else(|| anyhow!("yt-dlp returned no stream URL"))
}
