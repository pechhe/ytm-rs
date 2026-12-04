//! Each station's line-up (the show on, the next, the day's), kept fresh while it's shown:
//! read off the UI thread from the station's own schedule (see `ytm_core::radio::shows`),
//! again just after a show ends and otherwise every few minutes. A failed read keeps what
//! was there, or nothing, and the station's own line shows as before.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ytm_core::radio::shows::{Lineup, retry_in_ms, source};

use super::ingest::now_ms;

const USER_AGENT: &str = concat!("ytm-rs/", env!("CARGO_PKG_VERSION"));
/// Each request's limit, the slowest schedule (Rinse FM's week) included.
const TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Default)]
struct Entry {
    lineup: Option<Arc<Lineup>>,
    /// When to read it again, in ms since the epoch.
    due_ms: i64,
    reading: bool,
    failures: u32,
}

#[derive(Clone, Default)]
pub struct Shows(Arc<Mutex<HashMap<String, Entry>>>);

impl Shows {
    /// The line-up of the station streaming from `url`, as last read.
    pub fn lineup(&self, url: &str) -> Option<Arc<Lineup>> {
        self.0.lock().unwrap().get(url)?.lineup.clone()
    }

    /// Reads the line-ups of these stations that are due. Cheap enough for every frame.
    pub fn want<'a>(&self, backend: &crate::backend::Backend, urls: impl IntoIterator<Item = &'a str>) {
        let now = now_ms();
        let mut map = self.0.lock().unwrap();
        for url in urls {
            let entry = map.entry(url.to_owned()).or_default();
            if entry.reading || entry.due_ms > now {
                continue;
            }
            let Some(src) = source(url) else {
                // Nothing to read for this one: never ask again.
                entry.due_ms = i64::MAX;
                continue;
            };
            entry.reading = true;
            let (this, http, wake, url) = (self.clone(), backend.http(), backend.clone(), url.to_owned());
            backend.spawn(async move {
                let mut bodies = Vec::new();
                fetch_all(&http, src.requests(now), &mut bodies).await;
                let mut read = Lineup::from_responses(&src, bodies.iter().map(|(r, b)| (r.as_str(), b.as_str())));
                // Then what the listings left out (pictures), read with them.
                if let Ok(more) = read.as_ref().map(|l| l.more_requests(now))
                    && !more.is_empty()
                {
                    fetch_all(&http, more, &mut bodies).await;
                    read = Lineup::from_responses(&src, bodies.iter().map(|(r, b)| (r.as_str(), b.as_str())));
                }
                this.finish(&url, read);
                wake.wake();
            });
        }
    }

    fn finish(&self, url: &str, read: Result<Lineup, String>) {
        let now = now_ms();
        let mut map = self.0.lock().unwrap();
        let entry = map.entry(url.to_owned()).or_default();
        entry.reading = false;
        match read {
            Ok(lineup) => {
                entry.due_ms = lineup.refresh_at(now);
                entry.failures = 0;
                entry.lineup = Some(Arc::new(lineup));
            }
            Err(why) => {
                entry.failures += 1;
                entry.due_ms = now + retry_in_ms(entry.failures);
                log::info!("radio shows: {url}: {why}");
            }
        }
    }
}

/// Each of `requests`, together, into `bodies`; those that fail are left out.
async fn fetch_all(http: &reqwest::Client, requests: Vec<String>, bodies: &mut Vec<(String, String)>) {
    let got = futures_util::future::join_all(requests.into_iter().map(|r| async move {
        let body = fetch(http, &r).await;
        (r, body)
    }))
    .await;
    for (request, body) in got {
        match body {
            Ok(body) => bodies.push((request, body)),
            Err(e) => log::info!("radio shows: {request}: {e:#}"),
        }
    }
}

async fn fetch(http: &reqwest::Client, url: &str) -> anyhow::Result<String> {
    Ok(http.get(url).header(reqwest::header::USER_AGENT, USER_AGENT).timeout(TIMEOUT).send().await?.error_for_status()?.text().await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ytm_core::radio::shows::Show;

    #[test]
    fn a_failed_read_keeps_the_last_line_up_and_tries_again_sooner() {
        let shows = Shows::default();
        let url = "https://stream-relay-geo.ntslive.net/stream";
        let now = now_ms();
        let show = Show { title: "A".into(), start_ms: now - 60_000, end_ms: now + 3_600_000, ..Default::default() };
        shows.finish(url, Ok(Lineup::new([show])));
        let due = shows.0.lock().unwrap()[url].due_ms;
        assert!(due > now + 5 * 60_000);
        shows.finish(url, Err("offline".into()));
        let map = shows.0.lock().unwrap();
        assert_eq!(map[url].lineup.as_ref().unwrap().shows[0].title, "A");
        assert!(map[url].due_ms < due && map[url].failures == 1);
    }
}
