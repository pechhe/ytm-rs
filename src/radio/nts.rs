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
/// Answers kept on disk, and their bytes in all: past either, the oldest written go.
const KEPT_FILES: usize = 200;
const KEPT_BYTES: u64 = 16 << 20;

/// Whether a body is what NTS answers at its address: checked before it's kept or shown.
pub trait Check: Fn(&str) -> bool + Send + 'static {}
impl<F: Fn(&str) -> bool + Send + 'static> Check for F {}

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
        match self.body(backend, &url, |b| nts::parse_mixtapes(b).is_ok_and(|m| !m.is_empty())) {
            Body::Ready(b) => nts::parse_mixtapes(&b).ok().filter(|m| !m.is_empty()),
            _ => None,
        }
        .unwrap_or_else(|| nts::bundled_mixtapes().to_vec())
    }

    /// The genres (or, `moods`, the moods) to browse by.
    pub fn tags(&self, backend: &crate::backend::Backend, moods: bool) -> Read<Vec<Tag>> {
        if moods {
            self.read(backend, &nts::moods_url(), nts::parse_moods, |b| nts::parse_moods(b).is_ok())
        } else {
            self.read(backend, &nts::genres_url(), nts::parse_genres, |b| nts::parse_genres(b).is_ok())
        }
    }

    /// The first `pages` pages of these episodes, together; while a later one loads, or
    /// if it couldn't be read, those before it, and which.
    pub fn list(&self, backend: &crate::backend::Backend, browse: &Browse, pages: usize) -> Read<Pages> {
        walk(pages, |offset| self.read(backend, &browse.url(offset), |b| nts::parse_list(b, offset), move |b: &str| nts::parse_list(b, offset).is_ok()))
    }

    /// The episode at `path` (`/shows/<show>/episodes/<episode>`).
    pub fn episode(&self, backend: &crate::backend::Backend, path: &str) -> Read<Episode> {
        let Some(url) = nts::episode_url(path) else { return Read::Failed("not an episode".into()) };
        self.read(backend, &url, nts::parse_episode, |b| nts::parse_episode(b).is_ok())
    }

    /// Asks again now for what couldn't be read, or could only be read as it was kept.
    pub fn retry(&self) {
        for slot in self.slots.lock().unwrap().values_mut().filter(|s| s.failed.is_some() || s.failures > 0) {
            slot.due_ms = 0;
        }
    }

    /// The answer at `url`, read with `parse` (each frame: they're small) once `check` has
    /// passed it.
    fn read<T>(&self, backend: &crate::backend::Backend, url: &str, parse: impl Fn(&str) -> Result<T, String>, check: impl Check) -> Read<T> {
        self.body(backend, url, check).parse(parse)
    }

    fn body(&self, backend: &crate::backend::Backend, url: &str, check: impl Check) -> Body {
        let now = now_ms();
        let mut slots = self.slots.lock().unwrap();
        if !slots.contains_key(url) && slots.len() >= KEPT {
            forget_oldest(&mut slots);
        }
        let slot = slots.entry(url.to_owned()).or_default();
        slot.used_ms = now;
        if slot.ask(now) {
            let (this, http, dir, wake, url) = (self.clone(), backend.http(), backend.data_dir().join(DIR), backend.clone(), url.to_owned());
            backend.spawn(async move {
                let got = load(&http, &dir, &url, check).await;
                this.finish(&url, got);
                wake.wake();
            });
        }
        slot.shown()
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

impl Slot {
    /// Whether it's to be asked for now (its time come, and not already being): if so, it's
    /// being.
    fn ask(&mut self, now: i64) -> bool {
        let ask = !self.reading && self.due_ms <= now;
        self.reading |= ask;
        ask
    }

    /// What's shown of it: what was read; else, while it's being asked for (again, after
    /// Try again or in its own time), that it's coming; else why it couldn't be.
    fn shown(&self) -> Body {
        match (&self.body, &self.failed) {
            (Some(b), _) => Body::Ready(b.clone()),
            (None, Some(e)) if !self.reading => Body::Failed(e.clone()),
            (None, _) => Body::Loading,
        }
    }
}

enum Body {
    Loading,
    Ready(Arc<str>),
    Failed(String),
}

impl Body {
    fn parse<T>(self, parse: impl Fn(&str) -> Result<T, String>) -> Read<T> {
        match self {
            Body::Ready(b) => match parse(&b) {
                Ok(v) => Read::Ready(Arc::new(v)),
                Err(e) => Read::Failed(e),
            },
            Body::Loading => Read::Loading,
            Body::Failed(e) => Read::Failed(e),
        }
    }
}

/// A list's pages so far, and what comes after them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pages {
    pub listing: Listing,
    pub after: After,
}

/// What comes after a list's pages so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum After {
    /// Nothing: that's all of them.
    #[default]
    End,
    /// More, from this offset (Show more).
    More(usize),
    /// The next page, on its way.
    Loading,
    /// The page from this offset, which couldn't be read: it's asked for again in a while,
    /// or now by Try again, and added after those shown.
    Failed(usize),
}

/// The first `pages` pages, each read with `page` from its offset: the first from 0, each
/// after from where the one before says the next starts. Each episode once.
fn walk(pages: usize, mut page: impl FnMut(usize) -> Read<Listing>) -> Read<Pages> {
    let mut listing = Listing::default();
    let mut offset = 0;
    for n in 0..pages.max(1) {
        let after = match page(offset) {
            Read::Ready(l) => {
                listing.extend(&l);
                match l.next {
                    Some(next) => {
                        offset = next;
                        continue;
                    }
                    None => After::End,
                }
            }
            Read::Loading if n == 0 => return Read::Loading,
            Read::Failed(e) if n == 0 => return Read::Failed(e),
            // A later page loading, or failed: those before stay up, with what's become of it.
            Read::Loading => After::Loading,
            Read::Failed(_) => After::Failed(offset),
        };
        return Read::Ready(Arc::new(Pages { listing, after }));
    }
    Read::Ready(Arc::new(Pages { listing, after: After::More(offset) }))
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

/// The answer at `url`: as kept in `dir` while it's fresh, else from NTS (and kept, if
/// `check` passes it: else it's no answer); NTS unreachable or its answer not one, as kept
/// however old, or the mixtapes built in; else why not.
pub async fn load(http: &reqwest::Client, dir: &Path, url: &str, check: impl Check) -> Result<Loaded, String> {
    let file = file_for(dir, url);
    let on_disk = file.clone();
    let (kept, age_ms) = tokio::task::spawn_blocking(move || (std::fs::read_to_string(&on_disk).ok(), kept_age_ms(&on_disk))).await.unwrap_or_default();
    // One kept by an older build, or broken, is as good as none.
    let kept = kept.filter(|b| check(b));
    if let (Some(body), Some(age)) = (&kept, age_ms)
        && age < nts::fresh_for_ms(url)
    {
        return Ok(Loaded { body: body.clone(), fresh: true });
    }
    let fetched = fetch(http, url).await.and_then(|body| {
        anyhow::ensure!(check(&body), "not an NTS answer");
        Ok(body)
    });
    match fetched {
        Ok(body) => {
            let (dir, to_keep) = (dir.to_owned(), body.clone());
            let _ = tokio::task::spawn_blocking(move || {
                keep(&dir, &file, &to_keep)?;
                trim(&dir, KEPT_FILES, KEPT_BYTES)
            })
            .await;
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
        let loaded = load(http, &data_dir.join(DIR), &url, |b| nts::parse_episode(b).is_ok()).await?;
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

/// Keeps what's in `dir` to `files` answers and `bytes` in all, the oldest written going
/// first (a file's time is when it was read from NTS: see `kept_age_ms`).
fn trim(dir: &Path, files: usize, bytes: u64) -> std::io::Result<()> {
    let mut kept: Vec<(std::time::SystemTime, u64, PathBuf)> = std::fs::read_dir(dir)?
        .filter_map(|e| {
            let e = e.ok()?;
            let meta = e.metadata().ok()?;
            // Not one being written (see `keep`).
            (meta.is_file() && e.path().extension().is_some_and(|x| x == "json")).then(|| (meta.modified().unwrap_or(std::time::UNIX_EPOCH), meta.len(), e.path()))
        })
        .collect();
    // Newest first: what's past either limit goes.
    kept.sort_by_key(|k| std::cmp::Reverse(k.0));
    let mut total = 0;
    for (n, (_, len, path)) in kept.into_iter().enumerate() {
        total += len;
        if n >= files || total > bytes {
            std::fs::remove_file(path)?;
        }
    }
    Ok(())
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
    // Too big by its own say, before any of it is read; else as it comes.
    anyhow::ensure!(res.content_length().is_none_or(|n| n <= MAX_BYTES as u64), "more than {MAX_BYTES} bytes");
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

    fn moods(b: &str) -> bool {
        nts::parse_moods(b).is_ok()
    }

    #[tokio::test]
    async fn an_answer_that_is_not_one_is_neither_kept_nor_shown_and_is_asked_again() {
        let (http, dir) = (reqwest::Client::new(), temp_dir());
        // Nothing kept: a sign-in page where the moods should be is a failure, kept nowhere.
        let page = serving("/api/v2/moods", "<html>Sign in to the Wi-Fi</html>").await;
        assert!(load(&http, &dir, &page, moods).await.unwrap_err().contains("not an NTS answer"));
        assert!(!file_for(&dir, &page).exists());
        // Kept and past its time: the page doesn't replace it, and what was kept is shown.
        let good = r#"{"results":[{"id":"calm","name":"Calm"}]}"#;
        let page = serving("/api/v2/moods", "<html>Sign in to the Wi-Fi</html>").await;
        let file = file_for(&dir, &page);
        keep(&dir, &file, good).unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(2 * 24 * 3600);
        std::fs::File::options().write(true).open(&file).unwrap().set_modified(old).unwrap();
        assert_eq!(load(&http, &dir, &page, moods).await.unwrap(), Loaded { body: good.into(), fresh: false });
        assert_eq!(std::fs::read_to_string(&file).unwrap(), good);
        // One kept that isn't an answer (an older build's) is as good as none.
        let unreachable = offline("/api/v2/moods").await;
        std::fs::write(file_for(&dir, &unreachable), "<html>").unwrap();
        assert!(load(&http, &dir, &unreachable, moods).await.is_err());
        let _ = std::fs::remove_dir_all(dir);

        // In memory: what was shown stays, the failure is said, and Try again asks now.
        let nts = Nts::default();
        let url = nts::moods_url();
        nts.finish(&url, Ok(Loaded { body: good.into(), fresh: true }));
        nts.finish(&url, Err("/api/v2/moods: not an NTS answer".into()));
        nts.retry();
        let slots = nts.slots.lock().unwrap();
        assert_eq!((slots[&url].body.as_deref(), slots[&url].failed.is_some(), slots[&url].due_ms), (Some(good), true, 0));
    }

    #[test]
    fn what_was_only_kept_is_asked_for_again_by_try_again() {
        let nts = Nts::default();
        let url = nts::moods_url();
        nts.finish(&url, Ok(Loaded { body: "{}".into(), fresh: false }));
        assert!(nts.slots.lock().unwrap()[&url].due_ms > 0);
        nts.retry();
        assert_eq!(nts.slots.lock().unwrap()[&url].due_ms, 0);
    }

    /// NTS's pages as it sends them: `sent` rows from each offset asked for (fewer than
    /// `PAGE`), out of `count`, overlapping the page before by `overlap`.
    fn stub_page(offset: usize, sent: usize, overlap: usize, count: usize) -> Listing {
        let from = offset.saturating_sub(overlap);
        let rows: Vec<String> = (from..(offset + sent).min(count)).map(|i| format!(r#"{{"show_alias":"s","episode_alias":"e{i}","name":"E{i}"}}"#)).collect();
        let body = format!(r#"{{"metadata":{{"resultset":{{"count":{count},"offset":{from},"limit":{sent}}}}},"results":[{}]}}"#, rows.join(","));
        nts::parse_list(&body, offset).unwrap()
    }

    #[test]
    fn pages_follow_the_rows_nts_sent_and_each_episode_is_listed_once() {
        // Asked for 24 a page, NTS sends 12: three pages are rows 0-35, none skipped.
        let mut asked = Vec::new();
        let Read::Ready(all) = walk(3, |offset| {
            asked.push(offset);
            Read::Ready(Arc::new(stub_page(offset, 12, 0, 100)))
        }) else {
            panic!("ready")
        };
        assert_eq!(asked, [0, 12, 24]);
        assert_eq!(all.listing.cards.len(), 36);
        assert_eq!(all.listing.cards.last().unwrap().path, "/shows/s/episodes/e35");
        assert_eq!(all.after, After::More(36));
        // Pages that repeat rows: each once, and the next page after what was sent.
        let Read::Ready(all) = walk(2, |offset| Read::Ready(Arc::new(stub_page(offset, 10, 3, 100)))) else { panic!("ready") };
        assert_eq!((all.listing.cards.len(), all.after), (20, After::More(20)));
        // The end: no more asked for, and none to show.
        let Read::Ready(all) = walk(5, |offset| Read::Ready(Arc::new(stub_page(offset, 12, 0, 15)))) else { panic!("ready") };
        assert_eq!((all.listing.cards.len(), all.after), (15, After::End));
        // A later page still loading: those before, with Show more waiting for it.
        let Read::Ready(all) = walk(2, |offset| if offset == 0 { Read::Ready(Arc::new(stub_page(0, 12, 0, 100))) } else { Read::Loading }) else { panic!("ready") };
        assert_eq!((all.listing.cards.len(), all.after), (12, After::Loading));
        assert_eq!(walk(1, |_| Read::<Listing>::Failed("offline".into())), Read::Failed("offline".into()));
    }

    #[test]
    fn while_try_again_asks_a_page_again_it_shows_as_coming_not_failed() {
        let nts = Nts::default();
        let page = |from: usize| {
            let rows: Vec<String> = (from..from + 12).map(|i| format!(r#"{{"show_alias":"s","episode_alias":"e{i}","name":"E{i}"}}"#)).collect();
            format!(r#"{{"metadata":{{"resultset":{{"count":100,"offset":{from},"limit":12}}}},"results":[{}]}}"#, rows.join(","))
        };
        let url = |offset: usize| format!("https://nts.test/list?offset={offset}");
        let shown = || walk(2, |offset| nts.slots.lock().unwrap().get(&url(offset)).map_or(Body::Loading, Slot::shown).parse(|b| nts::parse_list(b, offset)));
        let ask = |offset: usize| nts.slots.lock().unwrap().get_mut(&url(offset)).unwrap().ask(now_ms());

        // The first page: failed, Try again, being asked for again: coming, then read.
        nts.finish(&url(0), Err("503".into()));
        assert_eq!(shown(), Read::Failed("503".into()));
        assert!(!ask(0), "not before its time");
        nts.retry();
        assert!(ask(0));
        assert_eq!(shown(), Read::Loading);
        nts.finish(&url(0), Ok(Loaded { body: page(0), fresh: true }));

        // A later page: those before stay up, with the same.
        nts.finish(&url(12), Err("503".into()));
        let Read::Ready(p) = shown() else { panic!("page one") };
        assert_eq!((p.listing.cards.len(), p.after), (12, After::Failed(12)));
        nts.retry();
        assert!(ask(12));
        let Read::Ready(p) = shown() else { panic!("page one") };
        assert_eq!((p.listing.cards.len(), p.after), (12, After::Loading));
        // It fails again: Try again again.
        nts.finish(&url(12), Err("503".into()));
        let Read::Ready(p) = shown() else { panic!("page one") };
        assert_eq!(p.after, After::Failed(12));
    }

    /// An address that answers each of `answers` (status, body) in turn, one a request.
    async fn answering(path: &str, answers: Vec<(u16, String)>) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            for (status, body) in answers {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut buf = [0; 1024];
                let _ = s.read(&mut buf).await;
                let _ = s.write_all(format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
            }
        });
        format!("http://{addr}{path}")
    }

    #[tokio::test]
    async fn a_later_page_that_fails_keeps_those_before_and_try_again_adds_it() {
        let (http, dir, nts) = (reqwest::Client::new(), temp_dir(), Nts::default());
        let page = |from: usize| {
            let rows: Vec<String> = (from..from + 12).map(|i| format!(r#"{{"show_alias":"s","episode_alias":"e{i}","name":"E{i}"}}"#)).collect();
            format!(r#"{{"metadata":{{"resultset":{{"count":100,"offset":{from},"limit":12}}}},"results":[{}]}}"#, rows.join(","))
        };
        // Page one reads; page two, from 12, answers 503 and then (asked again) itself.
        let urls = [answering("/p0", vec![(200, page(0))]).await, answering("/p12", vec![(503, "busy".into()), (200, page(12))]).await];
        let url = |offset: usize| urls[offset / 12].clone();
        let check = |offset: usize| move |b: &str| nts::parse_list(b, offset).is_ok();
        for offset in [0, 12] {
            nts.finish(&url(offset), load(&http, &dir, &url(offset), check(offset)).await);
        }
        // Each frame shows what's been read, page after page (`body`, less its asking).
        let mut asked = Vec::new();
        let mut shown = || {
            walk(2, |offset| {
                asked.push(offset);
                nts.slots.lock().unwrap()[&url(offset)].shown().parse(|b| nts::parse_list(b, offset))
            })
        };
        let Read::Ready(first) = shown() else { panic!("page one shown") };
        assert_eq!((first.listing.cards.len(), first.after), (12, After::Failed(12)));
        // Not asked for again until its time has come; Try again brings it now.
        assert!(nts.slots.lock().unwrap()[&url(12)].due_ms > now_ms());
        nts.retry();
        let slot_due = |offset: usize| {
            let slots = nts.slots.lock().unwrap();
            (slots[&url(offset)].due_ms <= now_ms(), slots[&url(offset)].reading)
        };
        assert_eq!((slot_due(12), slot_due(0)), ((true, false), (false, false)));
        nts.finish(&url(12), load(&http, &dir, &url(12), check(12)).await);
        let Read::Ready(both) = shown() else { panic!("both shown") };
        assert_eq!(both.listing.cards.len(), 24);
        assert_eq!(both.listing.cards[12].path, "/shows/s/episodes/e12");
        assert_eq!(both.after, After::More(24));
        assert_eq!(asked, [0, 12, 0, 12]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_disk_keeps_the_newest_answers_within_its_limits() {
        let dir = temp_dir();
        let now = std::time::SystemTime::now();
        for i in 0..6_u64 {
            let file = dir.join(format!("{i}.json"));
            std::fs::write(&file, vec![b'x'; 100]).unwrap();
            std::fs::File::options().write(true).open(&file).unwrap().set_modified(now - Duration::from_secs(600 - i * 60)).unwrap();
        }
        std::fs::write(dir.join("w.part"), "being written").unwrap();
        let left = |dir: &Path| {
            let mut names: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
            names.sort();
            names
        };
        trim(&dir, 4, 10_000).unwrap();
        assert_eq!(left(&dir), ["2.json", "3.json", "4.json", "5.json", "w.part"]);
        trim(&dir, 10, 250).unwrap();
        assert_eq!(left(&dir), ["4.json", "5.json", "w.part"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn offline_what_was_kept_is_used_and_the_mixtapes_fall_back_to_those_built_in() {
        let (http, dir) = (reqwest::Client::new(), temp_dir());
        // Nothing kept, and NTS can't be reached: a list says why, the mixtapes are built in.
        let list = offline("/api/v2/collections/recently-added?offset=0&limit=24").await;
        let why = load(&http, &dir, &list, |b| nts::parse_list(b, 0).is_ok()).await.unwrap_err();
        assert!(why.starts_with("/api/v2/collections/recently-added"), "{why}");
        assert!(!why.contains("127.0.0.1"), "{why}");
        let mixtapes = load(&http, &dir, &offline("/api/v2/mixtapes").await, |b| nts::parse_mixtapes(b).is_ok()).await.unwrap();
        assert!(!mixtapes.fresh);
        assert_eq!(nts::parse_mixtapes(&mixtapes.body).unwrap().len(), 16);
        // Read once while online, kept; later, offline and past its time, still there.
        let online = serving("/api/v2/moods", r#"{"results":[{"id":"calm","name":"Calm"}]}"#).await;
        let got = load(&http, &dir, &online, moods).await.unwrap();
        assert!(got.fresh);
        // Within its time, it's what was kept, without asking (nothing serves it twice).
        assert_eq!(load(&http, &dir, &online, moods).await.unwrap(), got);
        let file = file_for(&dir, &online);
        let old = std::time::SystemTime::now() - Duration::from_secs(2 * 24 * 3600);
        std::fs::File::options().write(true).open(&file).unwrap().set_modified(old).unwrap();
        let stale = load(&http, &dir, &online, moods).await.unwrap();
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
