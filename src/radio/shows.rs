//! Each station's line-up (the show on, the next, the day's), kept fresh while it's shown:
//! read off the UI thread from the station's own schedule (see `ytm_core::radio::shows`),
//! again just after a show ends and otherwise every few minutes. A failed read keeps what
//! was there, or nothing, and the station's own line shows as before. An NTS episode's
//! details are read once, by its alias, however often its channel's line-up is. Each line-up
//! read is handed on as a `Schedule` to whatever's told of them (followed shows' alerts),
//! complete if the schedule's every request was read, whatever came of the pictures.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ytm_core::radio::follow::Schedule;
use ytm_core::radio::shows::{Lineup, MAX_BODY_BYTES, episode_alias, retry_in_ms, source};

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

/// The most episodes' details kept: a day or so of both NTS channels' shows.
const EPISODES_KEPT: usize = 64;

/// Told of each station's line-up read: its address, and the read.
type OnRead = Arc<dyn Fn(&str, Schedule) + Send + Sync>;

#[derive(Clone, Default)]
pub struct Shows {
    entries: Arc<Mutex<HashMap<String, Entry>>>,
    /// NTS episodes' details as read, by alias: they don't change.
    episodes: Arc<Mutex<HashMap<String, String>>>,
    on_read: Option<OnRead>,
}

impl Shows {
    /// Line-ups read, each handed to `on_read` too, off the UI thread.
    pub fn new(on_read: impl Fn(&str, Schedule) + Send + Sync + 'static) -> Self {
        Self { on_read: Some(Arc::new(on_read)), ..Self::default() }
    }

    /// The line-up of the station streaming from `url`, as last read.
    pub fn lineup(&self, url: &str) -> Option<Arc<Lineup>> {
        self.entries.lock().unwrap().get(url)?.lineup.clone()
    }

    /// Reads the line-ups of these stations that are due. Cheap enough for every frame.
    pub fn want<'a>(&self, backend: &crate::backend::Backend, urls: impl IntoIterator<Item = &'a str>) {
        let now = now_ms();
        let mut map = self.entries.lock().unwrap();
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
                let requests = src.requests(now);
                let mut bodies = Vec::new();
                fetch_all(&http, requests.clone(), &mut bodies).await;
                let read_all = |bodies: &[(String, String)]| Schedule::read(&src, &requests, bodies.iter().map(|(r, b)| (r.as_str(), b.as_str())), now);
                let mut read = read_all(&bodies);
                // Then what the listings left out (pictures), read with them: complete or
                // not is the schedule's requests' alone.
                if let Ok(more) = read.as_ref().map(|s| s.lineup.more_requests(now))
                    && !more.is_empty()
                {
                    let fetch = this.known_episodes(more, &mut bodies);
                    let before = bodies.len();
                    fetch_all(&http, fetch, &mut bodies).await;
                    this.keep_episodes(&bodies[before..]);
                    read = read_all(&bodies);
                }
                if let Ok(s) = &mut read {
                    dev_fake(&url, &mut s.lineup);
                }
                this.finish(&url, read);
                wake.wake();
            });
        }
    }

    /// Of the episodes in `more`, those read before go straight into `bodies`; the rest
    /// are returned, to fetch.
    fn known_episodes(&self, more: Vec<String>, bodies: &mut Vec<(String, String)>) -> Vec<String> {
        let known = self.episodes.lock().unwrap();
        more.into_iter()
            .filter(|r| match episode_alias(r).and_then(|a| known.get(a)) {
                Some(body) => {
                    bodies.push((r.clone(), body.clone()));
                    false
                }
                None => true,
            })
            .collect()
    }

    /// Keeps the episodes' details just read, for the next time they're asked for.
    fn keep_episodes(&self, read: &[(String, String)]) {
        let mut known = self.episodes.lock().unwrap();
        if known.len() + read.len() > EPISODES_KEPT {
            known.clear();
        }
        for (request, body) in read {
            if let Some(alias) = episode_alias(request) {
                known.insert(alias.to_owned(), body.clone());
            }
        }
    }

    fn finish(&self, url: &str, read: Result<Schedule, String>) {
        let now = now_ms();
        if let (Ok(schedule), Some(on_read)) = (&read, &self.on_read) {
            on_read(url, schedule.clone());
        }
        let mut map = self.entries.lock().unwrap();
        let entry = map.entry(url.to_owned()).or_default();
        entry.reading = false;
        match read {
            Ok(schedule) => {
                entry.due_ms = schedule.lineup.refresh_at(now);
                entry.failures = 0;
                entry.lineup = Some(Arc::new(schedule.lineup));
            }
            Err(why) => {
                entry.failures += 1;
                entry.due_ms = now + retry_in_ms(entry.failures);
                log::info!("radio shows: {}: {why}", site(url));
            }
        }
    }
}

/// Dev hook, in debug builds: `YTM_RADIO_FAKE_SHOW="<station address>|<title>|<starts in
/// seconds>|<minutes>"` adds that show to the station's line-up and its schedule ahead,
/// starting that long after the first read, to try following and its notification
/// without waiting for a real show. Its ID is `fake`; `<title> w/ <host>` gives it a host.
pub(super) fn dev_fake(url: &str, lineup: &mut Lineup) {
    if !cfg!(debug_assertions) {
        return;
    }
    static FAKE: std::sync::OnceLock<Option<(String, ytm_core::radio::shows::Show)>> = std::sync::OnceLock::new();
    let fake = FAKE.get_or_init(|| {
        let v = std::env::var("YTM_RADIO_FAKE_SHOW").ok()?;
        let mut parts = v.split('|');
        let (station, title) = (parts.next()?.to_owned(), parts.next()?);
        let secs: i64 = parts.next()?.trim().parse().ok()?;
        let mins: i64 = parts.next().and_then(|m| m.trim().parse().ok()).unwrap_or(30);
        // Whole seconds, so each read agrees on when it starts.
        let start_ms = (now_ms() / 1_000 + secs) * 1_000;
        let (title, hosts) = match title.split_once(" w/ ") {
            Some((t, h)) => (t.to_owned(), Some(h.to_owned())),
            None => (title.to_owned(), None),
        };
        log::info!("radio shows: fake show {title:?} on {station} at {start_ms}");
        Some((station, ytm_core::radio::shows::Show { title, hosts, start_ms, end_ms: start_ms + mins * 60_000, about: Some("A show added by YTM_RADIO_FAKE_SHOW.".into()), key: Some("fake".into()), ..Default::default() }))
    });
    if let Some((station, show)) = fake
        && station == url
    {
        let mut shows = std::mem::take(&mut lineup.shows);
        // In place of what it overlaps: the show on before it ends when it starts.
        shows.retain(|s| s.end_ms <= show.start_ms || s.start_ms >= show.end_ms || s.start_ms < show.start_ms);
        for s in &mut shows {
            if s.start_ms < show.start_ms && s.end_ms > show.start_ms {
                s.end_ms = show.start_ms;
            }
        }
        shows.push(show.clone());
        *lineup = Lineup::new(shows);
    }
}

/// Each of `requests`, together, into `bodies`; those that fail are left out.
pub(super) async fn fetch_all(http: &reqwest::Client, requests: Vec<String>, bodies: &mut Vec<(String, String)>) {
    let got = futures_util::future::join_all(requests.into_iter().map(|r| async move {
        let body = fetch(http, &r).await;
        (r, body)
    }))
    .await;
    for (request, body) in got {
        match body {
            Ok(body) => bodies.push((request, body)),
            Err(e) => log::info!("radio shows: {}: {e:#}", site(&request)),
        }
    }
}

/// An address as logs say it: its host alone, as a stream's address (and so its station's)
/// can carry a sign-in or a token.
fn site(url: &str) -> String {
    reqwest::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_else(|| "(an address)".into())
}

/// `url`'s body, up to [`MAX_BODY_BYTES`]: a schedule is far smaller, and anything bigger
/// isn't one. Its errors don't carry the address (see `site`).
async fn fetch(http: &reqwest::Client, url: &str) -> anyhow::Result<String> {
    let mut res = http
        .get(url)
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .timeout(TIMEOUT)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(reqwest::Error::without_url)?;
    let too_big = || anyhow::anyhow!("more than {MAX_BODY_BYTES} bytes");
    if res.content_length().is_some_and(|n| n > MAX_BODY_BYTES as u64) {
        return Err(too_big());
    }
    let mut body = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(reqwest::Error::without_url)? {
        if body.len() + chunk.len() > MAX_BODY_BYTES {
            return Err(too_big());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&body).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ytm_core::radio::shows::Show;

    #[tokio::test]
    async fn what_a_failed_read_says_carries_no_address() {
        assert_eq!(site("https://user:secret@stream.example/live?token=hunter2"), "stream.example");
        assert_eq!(site("not an address"), "(an address)");
        let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
        let e = fetch(&reqwest::Client::new(), &format!("http://{closed}/schedule?token=hunter2")).await.expect_err("nothing there");
        let said = format!("{e:#}");
        assert!(!said.contains("hunter2") && !said.contains("/schedule"), "{said}");
    }

    #[test]
    fn a_failed_read_keeps_the_last_line_up_and_tries_again_sooner() {
        let shows = Shows::default();
        let url = "https://stream-relay-geo.ntslive.net/stream";
        let now = now_ms();
        let show = Show { title: "A".into(), start_ms: now - 60_000, end_ms: now + 3_600_000, ..Default::default() };
        shows.finish(url, Ok(Schedule { lineup: Lineup::new([show]), ..Default::default() }));
        let due = shows.entries.lock().unwrap()[url].due_ms;
        assert!(due > now + 5 * 60_000);
        shows.finish(url, Err("offline".into()));
        let map = shows.entries.lock().unwrap();
        assert_eq!(map[url].lineup.as_ref().unwrap().shows[0].title, "A");
        assert!(map[url].due_ms < due && map[url].failures == 1);
    }

    #[test]
    fn an_episode_is_read_once_by_its_alias() {
        let shows = Shows::default();
        let ep = |n: usize| format!("https://www.nts.live/api/v2/shows/guests/episodes/show-{n}");
        let mut bodies = Vec::new();
        assert_eq!(shows.known_episodes(vec![ep(1), ep(2)], &mut bodies), [ep(1), ep(2)]);
        shows.keep_episodes(&[(ep(1), "one".into())]);
        // Asked again (the next refresh, or the other channel): from what was kept.
        assert_eq!(shows.known_episodes(vec![ep(1), ep(2)], &mut bodies), [ep(2)]);
        assert_eq!(bodies, [(ep(1), "one".to_owned())]);
        // Kept within bounds.
        shows.keep_episodes(&(0..EPISODES_KEPT + 5).map(|n| (ep(n), String::new())).collect::<Vec<_>>());
        assert!(shows.episodes.lock().unwrap().len() <= EPISODES_KEPT + 5);
        shows.keep_episodes(&[(ep(900), String::new())]);
        assert!(shows.episodes.lock().unwrap().len() <= EPISODES_KEPT);
    }

    #[tokio::test]
    async fn a_body_too_big_for_a_schedule_is_refused() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        async fn serve(length: bool, size: usize) -> String {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut buf = [0; 1024];
                let _ = s.read(&mut buf).await;
                let head = if length { format!("HTTP/1.1 200 OK\r\nContent-Length: {size}\r\n\r\n") } else { "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_owned() };
                let _ = s.write_all(head.as_bytes()).await;
                let _ = s.write_all(&vec![b'x'; size]).await;
            });
            format!("http://{addr}/schedule")
        }
        let http = reqwest::Client::new();
        assert_eq!(fetch(&http, &serve(true, 1000).await).await.unwrap().len(), 1000);
        // Said to be too big, or turning out so with no length given.
        assert!(fetch(&http, &serve(true, MAX_BODY_BYTES + 1).await).await.is_err());
        assert!(fetch(&http, &serve(false, MAX_BODY_BYTES + 1).await).await.is_err());
        assert_eq!(fetch(&http, &serve(false, MAX_BODY_BYTES).await).await.unwrap().len(), MAX_BODY_BYTES);
    }
}
