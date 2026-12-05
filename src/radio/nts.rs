//! NTS Discover's reading: what NTS publishes (see `ytm_core::nts`), fetched off the UI
//! thread, kept in memory and in the data folder's `nts` cache for as long as it stays
//! good (`fresh_for_ms`), and read again after that. Offline, what was kept is used however
//! old, and the mixtapes fall back to those built in; with nothing to show, a list says
//! NTS can't be reached and the rest of Radio carries on as before.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ytm_core::nts::{self, Browse, Episode, Listing, Mixtape, Tag};

use super::ingest::now_ms;

const USER_AGENT: &str = concat!("ytm-rs/", env!("CARGO_PKG_VERSION"));
const TIMEOUT: Duration = Duration::from_secs(15);
/// The most of one answer read: the biggest (the mixtapes, with their credits) is 62 KB.
const MAX_BYTES: usize = 2 << 20;
/// Answers kept in memory, besides those always wanted (mixtapes, genres, moods).
const KEPT: usize = 48;

/// An answer as read: its body, or why there's none.
#[derive(Clone, Debug, PartialEq)]
pub enum Read<T> {
    Loading,
    Ready(Arc<T>),
    Failed(String),
}

#[derive(Default)]
struct Slot {
    body: Option<Arc<str>>,
    /// When it's next read again, in ms since the epoch.
    due_ms: i64,
    reading: bool,
    failed: Option<String>,
    failures: u32,
    /// When it was last asked for, to keep the most recent.
    used_ms: i64,
}

/// What's been read from NTS, by address. Cheap to clone; each frame asks for what it shows.
#[derive(Clone, Default)]
pub struct Nts {
    slots: Arc<Mutex<HashMap<String, Slot>>>,
}

impl Nts {
    /// The Infinite Mixtapes: as last read, else those built in.
    pub fn mixtapes(&self, backend: &crate::backend::Backend) -> Vec<Mixtape> {
        let url = nts::mixtapes_url();
        match self.body(backend, &url) {
            Body::Ready(b) => nts::parse_mixtapes(&b).ok().filter(|m| !m.is_empty()),
            _ => None,
        }
        .unwrap_or_else(|| nts::bundled_mixtapes().to_vec())
    }

    /// The genres (or, `moods`, the moods) to browse by.
    pub fn tags(&self, backend: &crate::backend::Backend, moods: bool) -> Read<Vec<Tag>> {
        let url = if moods { nts::moods_url() } else { nts::genres_url() };
        self.read(backend, &url, |b| if moods { nts::parse_moods(b) } else { nts::parse_genres(b) })
    }

    /// The first `pages` pages of these episodes, together; loading while the next is.
    pub fn list(&self, backend: &crate::backend::Backend, browse: &Browse, pages: usize) -> Read<Listing> {
        let mut all = Listing::default();
        for page in 0..pages.max(1) {
            match self.read(backend, &browse.url(page * nts::PAGE), nts::parse_list) {
                Read::Ready(l) => {
                    all.total = l.total;
                    all.cards.extend(l.cards.iter().filter(|c| !all.cards.iter().any(|a| a.path == c.path)).cloned().collect::<Vec<_>>());
                }
                // A later page that failed leaves the earlier ones up.
                other if page == 0 => return other.map_err(),
                Read::Failed(_) => break,
                Read::Loading => return if all.cards.is_empty() { Read::Loading } else { Read::Ready(Arc::new(all)) },
            }
        }
        Read::Ready(Arc::new(all))
    }

    /// The episode at `path` (`/shows/<show>/episodes/<episode>`).
    pub fn episode(&self, backend: &crate::backend::Backend, path: &str) -> Read<Episode> {
        let Some(url) = nts::episode_url(path) else { return Read::Failed("not an episode".into()) };
        self.read(backend, &url, nts::parse_episode)
    }

    /// Asks again now for what couldn't be read.
    pub fn retry(&self) {
        for slot in self.slots.lock().unwrap().values_mut().filter(|s| s.failed.is_some()) {
            slot.due_ms = 0;
        }
    }

    /// The answer at `url`, read with `parse` (each frame: they're small).
    fn read<T>(&self, backend: &crate::backend::Backend, url: &str, parse: impl Fn(&str) -> Result<T, String>) -> Read<T> {
        match self.body(backend, url) {
            Body::Ready(b) => match parse(&b) {
                Ok(v) => Read::Ready(Arc::new(v)),
                Err(e) => Read::Failed(e),
            },
            Body::Loading => Read::Loading,
            Body::Failed(e) => Read::Failed(e),
        }
    }

    fn body(&self, backend: &crate::backend::Backend, url: &str) -> Body {
        let now = now_ms();
        let mut slots = self.slots.lock().unwrap();
        if !slots.contains_key(url) && slots.len() >= KEPT {
            forget_oldest(&mut slots);
        }
        let slot = slots.entry(url.to_owned()).or_default();
        slot.used_ms = now;
        if !slot.reading && slot.due_ms <= now {
            slot.reading = true;
            let (this, http, dir, wake, url) = (self.clone(), backend.http(), backend.data_dir().join(DIR), backend.clone(), url.to_owned());
            backend.spawn(async move {
                let got = load(&http, &dir, &url).await;
                this.finish(&url, got);
                wake.wake();
            });
        }
        match (&slot.body, &slot.failed) {
            (Some(b), _) => Body::Ready(b.clone()),
            (None, Some(e)) => Body::Failed(e.clone()),
            (None, None) => Body::Loading,
        }
    }

    fn finish(&self, url: &str, got: Result<Loaded, String>) {
        let now = now_ms();
        let mut slots = self.slots.lock().unwrap();
        let slot = slots.entry(url.to_owned()).or_default();
        slot.reading = false;
        match got {
            Ok(Loaded { body, fresh }) => {
                slot.body = Some(body.into());
                slot.failed = None;
                if fresh {
                    slot.failures = 0;
                    slot.due_ms = now + nts::fresh_for_ms(url);
                } else {
                    // Only what was kept: NTS is asked again a little later.
                    slot.failures += 1;
                    slot.due_ms = now + ytm_core::radio::shows::retry_in_ms(slot.failures);
                }
            }
            Err(why) => {
                log::info!("nts: {why}");
                slot.failures += 1;
                slot.due_ms = now + ytm_core::radio::shows::retry_in_ms(slot.failures);
                slot.failed = Some(why);
            }
        }
    }
}

enum Body {
    Loading,
    Ready(Arc<str>),
    Failed(String),
}

impl<T> Read<T> {
    fn map_err<U>(self) -> Read<U> {
        match self {
            Read::Failed(e) => Read::Failed(e),
            _ => Read::Loading,
        }
    }
}

/// The least recently asked for of what isn't always wanted.
fn forget_oldest(slots: &mut HashMap<String, Slot>) {
    let always = [nts::mixtapes_url(), nts::genres_url(), nts::moods_url()];
    if let Some(oldest) = slots.iter().filter(|(u, s)| !s.reading && !always.contains(u)).min_by_key(|(_, s)| s.used_ms).map(|(u, _)| u.clone()) {
        slots.remove(&oldest);
    }
}

/// The cache's folder in the data folder (cleared with the rest: see `cache`).
pub const DIR: &str = "nts";

/// An answer: its body, and whether it's fresh or only what was kept.
#[derive(Debug, PartialEq)]
pub struct Loaded {
    pub body: String,
    pub fresh: bool,
}

/// The answer at `url`: as kept in `dir` while it's fresh, else from NTS (and kept); NTS
/// unreachable, as kept however old, or the mixtapes built in; else why not.
pub async fn load(http: &reqwest::Client, dir: &Path, url: &str) -> Result<Loaded, String> {
    let file = file_for(dir, url);
    let on_disk = file.clone();
    let (kept, age_ms) = tokio::task::spawn_blocking(move || (std::fs::read_to_string(&on_disk).ok(), kept_age_ms(&on_disk))).await.unwrap_or_default();
    if let (Some(body), Some(age)) = (&kept, age_ms)
        && age < nts::fresh_for_ms(url)
    {
        return Ok(Loaded { body: body.clone(), fresh: true });
    }
    match fetch(http, url).await {
        Ok(body) => {
            let (dir, to_keep) = (dir.to_owned(), body.clone());
            let _ = tokio::task::spawn_blocking(move || keep(&dir, &file, &to_keep)).await;
            Ok(Loaded { body, fresh: true })
        }
        Err(e) => {
            let why = format!("{}: {e:#}", site_path(url));
            if let Some(body) = kept {
                log::info!("nts: {why}; using what was kept");
                return Ok(Loaded { body, fresh: false });
            }
            if url == nts::mixtapes_url() || url.ends_with("/api/v2/mixtapes") {
                log::info!("nts: {why}; using the mixtapes built in");
                return Ok(Loaded { body: BUILT_IN_MIXTAPES.to_owned(), fresh: false });
            }
            Err(why)
        }
    }
}

/// The episode at `path`, for a playlist made of its tracklist: as kept in the data
/// folder's cache while fresh (the episode's page read it a moment ago), else from NTS.
pub async fn read_episode(http: &reqwest::Client, data_dir: &Path, path: &str) -> anyhow::Result<Episode> {
    let read = async {
        let url = nts::episode_url(path).ok_or("not an episode")?;
        let loaded = load(http, &data_dir.join(DIR), &url).await?;
        nts::parse_episode(&loaded.body)
    };
    read.await.map_err(|why: String| anyhow::anyhow!(why).context(crate::tr!("transfer-error-read-tracklist")))
}

const BUILT_IN_MIXTAPES: &str = include_str!("../../crates/ytm-core/src/nts/mixtapes.json");

/// Kept whole or not at all: written aside, then put in place.
fn keep(dir: &Path, file: &Path, body: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let part = file.with_extension("part");
    std::fs::write(&part, body)?;
    std::fs::rename(part, file)
}

fn kept_age_ms(file: &Path) -> Option<i64> {
    let modified = std::fs::metadata(file).ok()?.modified().ok()?;
    Some(modified.elapsed().map_or(0, |d| d.as_millis() as i64))
}

/// Keeps `body` as what NTS answered at `url`, as if just read: for tests that mustn't ask NTS.
#[cfg(test)]
pub(crate) fn keep_for_test(data_dir: &Path, url: &str, body: &str) {
    let dir = data_dir.join(DIR);
    keep(&dir, &file_for(&dir, url), body).unwrap();
}

/// Where the answer at `url` is kept: named by a hash of the address.
fn file_for(dir: &Path, url: &str) -> PathBuf {
    // FNV-1a: the same name every run, whatever the build.
    let hash = url.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
    dir.join(format!("{hash:016x}.json"))
}

/// An address as logs say it: its path alone (a search's words are the user's own).
fn site_path(url: &str) -> String {
    reqwest::Url::parse(url).map_or_else(|_| "(an address)".into(), |u| u.path().to_owned())
}

async fn fetch(http: &reqwest::Client, url: &str) -> anyhow::Result<String> {
    let mut res = http
        .get(url)
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .timeout(TIMEOUT)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(reqwest::Error::without_url)?;
    let mut body = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(reqwest::Error::without_url)? {
        anyhow::ensure!(body.len() + chunk.len() <= MAX_BYTES, "more than {MAX_BYTES} bytes");
        body.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&body).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ytm-nts-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// An address nothing answers at: offline, as far as a fetch can tell.
    async fn offline(path: &str) -> String {
        let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
        format!("http://{closed}{path}")
    }

    /// An address that answers `body` once.
    async fn serving(path: &str, body: &'static str) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = [0; 1024];
            let _ = s.read(&mut buf).await;
            let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
        });
        format!("http://{addr}{path}")
    }

    #[tokio::test]
    async fn offline_what_was_kept_is_used_and_the_mixtapes_fall_back_to_those_built_in() {
        let (http, dir) = (reqwest::Client::new(), temp_dir());
        // Nothing kept, and NTS can't be reached: a list says why, the mixtapes are built in.
        let list = offline("/api/v2/collections/recently-added?offset=0&limit=24").await;
        let why = load(&http, &dir, &list).await.unwrap_err();
        assert!(why.starts_with("/api/v2/collections/recently-added"), "{why}");
        assert!(!why.contains("127.0.0.1"), "{why}");
        let mixtapes = load(&http, &dir, &offline("/api/v2/mixtapes").await).await.unwrap();
        assert!(!mixtapes.fresh);
        assert_eq!(nts::parse_mixtapes(&mixtapes.body).unwrap().len(), 16);
        // Read once while online, kept; later, offline and past its time, still there.
        let online = serving("/api/v2/moods", r#"{"results":[{"id":"calm","name":"Calm"}]}"#).await;
        let got = load(&http, &dir, &online).await.unwrap();
        assert!(got.fresh);
        // Within its time, it's what was kept, without asking (nothing serves it twice).
        assert_eq!(load(&http, &dir, &online).await.unwrap(), got);
        let file = file_for(&dir, &online);
        let old = std::time::SystemTime::now() - Duration::from_secs(2 * 24 * 3600);
        std::fs::File::options().write(true).open(&file).unwrap().set_modified(old).unwrap();
        let stale = load(&http, &dir, &online).await.unwrap();
        assert_eq!(stale, Loaded { body: got.body, fresh: false });
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn what_was_kept_stays_up_while_nts_is_asked_again() {
        let nts = Nts::default();
        let url = nts::moods_url();
        nts.finish(&url, Ok(Loaded { body: "{}".into(), fresh: true }));
        let due = nts.slots.lock().unwrap()[&url].due_ms;
        assert!(due >= now_ms() + nts::fresh_for_ms(&url) - 1_000);
        // Offline: what was kept stays, and NTS is asked again sooner.
        nts.finish(&url, Err("offline".into()));
        let slots = nts.slots.lock().unwrap();
        assert_eq!(slots[&url].body.as_deref(), Some("{}"));
        assert!(slots[&url].due_ms < due);
    }

    #[test]
    fn the_memory_keeps_what_is_always_wanted() {
        let mut slots: HashMap<String, Slot> = HashMap::new();
        slots.insert(nts::mixtapes_url(), Slot { used_ms: 0, ..Default::default() });
        slots.insert("a".into(), Slot { used_ms: 5, ..Default::default() });
        slots.insert("b".into(), Slot { used_ms: 9, ..Default::default() });
        forget_oldest(&mut slots);
        assert!(slots.contains_key(&nts::mixtapes_url()) && slots.contains_key("b") && !slots.contains_key("a"));
        assert_ne!(file_for(Path::new("/x"), "a"), file_for(Path::new("/x"), "b"));
        assert_eq!(file_for(Path::new("/x"), "a"), file_for(Path::new("/x"), "a"));
    }
}
