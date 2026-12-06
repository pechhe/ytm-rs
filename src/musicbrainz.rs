//! MusicBrainz genres for the albums kept here (see `ytm_core::musicbrainz`), fetched off
//! the UI thread: one album at a time, one request at a time at most once a second for
//! the whole app, backing off when MusicBrainz says it's busy, and each answer (genres or
//! none) kept with when it came, so an album isn't asked about again for a while.

use std::collections::HashSet;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ytm_core::musicbrainz::{self, Lookup, RateLimit};

use crate::library_db::{LibraryDb, now_unix};

const TIMEOUT: Duration = Duration::from_secs(20);
/// The most of one answer read.
const MAX_BYTES: usize = 1 << 20;
/// Albums taken from the database at a time.
const BATCH: usize = 25;

/// Whether albums are being looked up now: one run at a time.
static RUNNING: AtomicBool = AtomicBool::new(false);
/// The next request's slot, for every lookup.
static LIMIT: Mutex<RateLimit> = Mutex::new(RateLimit::new());
/// How many answers have been kept, for what shows genres to read them again.
static FOUND: AtomicU64 = AtomicU64::new(0);
/// The albums being looked up, so none is asked about twice at once.
static ASKING: Mutex<Option<HashSet<String>>> = Mutex::new(None);

fn user_agent() -> String {
    musicbrainz::user_agent("PeachMusic", env!("CARGO_PKG_VERSION"))
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// How many answers have been kept so far.
pub fn generation() -> u64 {
    FOUND.load(Ordering::Relaxed)
}

/// Look up the albums due a lookup, in the background, unless that's under way already.
pub fn enrich(backend: &crate::backend::Backend, db: Arc<LibraryDb>) {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    let (http, wake) = (backend.http(), backend.clone());
    backend.spawn(async move {
        let fetch = |url: String| {
            let http = http.clone();
            async move { fetch(&http, &url).await }
        };
        let sleep = |ms: u64| tokio::time::sleep(Duration::from_millis(ms));
        let kept = run(&db, &fetch, &sleep, &LIMIT, now_ms, || {
            FOUND.fetch_add(1, Ordering::Relaxed);
            wake.wake();
        })
        .await;
        if kept > 0 {
            log::info!("musicbrainz: genres looked up for {kept} albums");
        }
        RUNNING.store(false, Ordering::SeqCst);
    });
}

/// Look up every album due one, a batch at a time, until none is or MusicBrainz can't be
/// reached. How many answers were kept.
async fn run<F, Fut, S, SFut>(db: &LibraryDb, fetch: &F, sleep: &S, limit: &Mutex<RateLimit>, clock: fn() -> u64, found: impl Fn()) -> usize
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = Result<Answer, String>>,
    S: Fn(u64) -> SFut,
    SFut: Future<Output = ()>,
{
    let mut kept = 0;
    loop {
        let due = match db.albums_needing_genres(now_unix(), BATCH) {
            Ok(due) => due,
            Err(e) => {
                log::warn!("musicbrainz: {e:#}");
                return kept;
            }
        };
        let mut asked = 0;
        for album in due {
            if !ASKING.lock().unwrap().get_or_insert_default().insert(album.browse_id.clone()) {
                continue;
            }
            let got = lookup(fetch, sleep, limit, clock, &album.title, &album.artist).await;
            ASKING.lock().unwrap().get_or_insert_default().remove(&album.browse_id);
            let Some(genres) = got else { return kept };
            if let Err(e) = db.set_musicbrainz_genres(&album.browse_id, &genres, now_unix()) {
                log::warn!("musicbrainz: {e:#}");
                return kept;
            }
            asked += 1;
            kept += 1;
            found();
        }
        if asked == 0 {
            return kept;
        }
    }
}

/// An answer: its status, how long it asked to be left (`Retry-After`), and its body.
#[derive(Clone, Debug, Default)]
struct Answer {
    status: u16,
    retry_after_secs: Option<u64>,
    body: String,
}

/// One album's genres (perhaps none, when MusicBrainz doesn't know it), or None if it
/// couldn't be asked (offline, or busy however long it was left), to be tried again later.
async fn lookup<F, Fut, S, SFut>(fetch: &F, sleep: &S, limit: &Mutex<RateLimit>, clock: fn() -> u64, title: &str, artist: &str) -> Option<Vec<String>>
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = Result<Answer, String>>,
    S: Fn(u64) -> SFut,
    SFut: Future<Output = ()>,
{
    let mut lookup = Lookup::new(title, artist);
    while let Some(url) = lookup.url() {
        let mut attempt = 0;
        let body = loop {
            attempt += 1;
            let wait = limit.lock().unwrap().reserve(clock());
            sleep(wait).await;
            let answer = match fetch(url.clone()).await {
                Ok(a) => a,
                Err(e) => {
                    log::info!("musicbrainz: {e}");
                    return None;
                }
            };
            match answer.status {
                s if musicbrainz::should_retry(s) => {
                    if attempt >= musicbrainz::MAX_ATTEMPTS {
                        return None;
                    }
                    limit.lock().unwrap().back_off(clock(), answer.retry_after_secs, attempt);
                }
                // Not there: nothing to find.
                404 => break String::new(),
                200..=299 => break answer.body,
                s => {
                    log::info!("musicbrainz: status {s}");
                    return None;
                }
            }
        };
        lookup.read(&body);
    }
    lookup.genres().map(<[String]>::to_vec)
}

async fn fetch(http: &reqwest::Client, url: &str) -> Result<Answer, String> {
    let mut res = http
        .get(url)
        .header(reqwest::header::USER_AGENT, user_agent())
        .header(reqwest::header::ACCEPT, "application/json")
        .timeout(TIMEOUT)
        .send()
        .await
        .map_err(|e| e.without_url().to_string())?;
    let status = res.status().as_u16();
    let retry_after_secs = res.headers().get(reqwest::header::RETRY_AFTER).and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse().ok());
    let mut body = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(|e| e.without_url().to_string())? {
        if body.len() + chunk.len() > MAX_BYTES {
            return Err(format!("more than {MAX_BYTES} bytes"));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Answer { status, retry_after_secs, body: String::from_utf8_lossy(&body).into_owned() })
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;

    use super::*;
    use ytm_core::album_list::AlbumInput;

    const SEARCH: &str = r#"{"release-groups":[{"id":"rg1","score":100,"title":"Blue Lines","artist-credit":[{"name":"Massive Attack","artist":{"id":"ar1","name":"Massive Attack"}}]}]}"#;
    const GENRES: &str = r#"{"id":"rg1","genres":[{"name":"trip hop","count":9},{"name":"Electronic","count":4}]}"#;

    fn answer(status: u16, body: &str) -> Result<Answer, String> {
        Ok(Answer { status, retry_after_secs: (status == 503).then_some(3), body: body.to_owned() })
    }

    /// Answers given in turn, the addresses asked, and the waits slept: no network.
    struct Fake {
        answers: RefCell<VecDeque<Result<Answer, String>>>,
        asked: RefCell<Vec<String>>,
        slept: RefCell<Vec<u64>>,
    }

    impl Fake {
        fn new(answers: Vec<Result<Answer, String>>) -> Self {
            Fake { answers: RefCell::new(answers.into()), asked: RefCell::default(), slept: RefCell::default() }
        }
        async fn fetch(&self, url: String) -> Result<Answer, String> {
            self.asked.borrow_mut().push(url);
            self.answers.borrow_mut().pop_front().unwrap_or_else(|| Err("no more answers".into()))
        }
        async fn sleep(&self, ms: u64) {
            self.slept.borrow_mut().push(ms);
        }
    }

    fn block_on<T>(f: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(f)
    }

    #[test]
    fn busy_answers_back_off_then_the_genres_are_read() {
        let fake = Fake::new(vec![answer(200, SEARCH), answer(503, ""), answer(200, GENRES)]);
        let limit = Mutex::new(RateLimit::new());
        let genres = block_on(lookup(&|u| fake.fetch(u), &|ms| fake.sleep(ms), &limit, || 0, "Blue Lines", "Massive Attack"));
        assert_eq!(genres, Some(vec!["trip hop".to_owned(), "electronic".to_owned()]));
        let asked = fake.asked.borrow();
        assert_eq!(asked.len(), 3);
        assert!(asked[0].contains("/release-group/?query=") && asked[1].ends_with("/release-group/rg1?inc=genres&fmt=json") && asked[2] == asked[1], "asked again after the 503");
        // A second apart, then the three seconds it asked for.
        assert_eq!(*fake.slept.borrow(), [0, musicbrainz::MIN_GAP_MS, 3_000]);
    }

    #[test]
    fn offline_or_always_busy_leaves_the_album_for_later_and_unknown_is_an_answer() {
        let limit = Mutex::new(RateLimit::new());
        let offline = Fake::new(vec![Err("offline".into())]);
        assert_eq!(block_on(lookup(&|u| offline.fetch(u), &|ms| offline.sleep(ms), &limit, || 0, "A", "B")), None);
        let busy = Fake::new((0..musicbrainz::MAX_ATTEMPTS).map(|_| answer(429, "")).collect());
        assert_eq!(block_on(lookup(&|u| busy.fetch(u), &|ms| busy.sleep(ms), &limit, || 0, "A", "B")), None);
        assert_eq!(busy.asked.borrow().len(), musicbrainz::MAX_ATTEMPTS as usize);
        let unknown = Fake::new(vec![answer(200, r#"{"release-groups":[]}"#)]);
        assert_eq!(block_on(lookup(&|u| unknown.fetch(u), &|ms| unknown.sleep(ms), &limit, || 0, "A", "B")), Some(vec![]));
    }

    #[test]
    fn a_run_keeps_each_answer_and_asks_no_album_twice() {
        let dir = std::env::temp_dir().join(format!("ytm-musicbrainz-{}-scratch", uuid::Uuid::new_v4()));
        let db = LibraryDb::open(&dir).unwrap();
        let album = |id: &str, title: &str| AlbumInput { browse_id: id.into(), title: title.into(), artist: "Massive Attack".into(), ..Default::default() };
        db.sync_saved_albums(&[album("MPREb_1", "Blue Lines"), album("MPREb_2", "Unknown")], now_unix()).unwrap();
        let fake = Fake::new(vec![answer(200, SEARCH), answer(200, GENRES), answer(200, r#"{"release-groups":[]}"#)]);
        let limit = Mutex::new(RateLimit::new());
        let found = RefCell::new(0);
        let kept = block_on(run(&db, &|u| fake.fetch(u), &|ms| fake.sleep(ms), &limit, || 0, || *found.borrow_mut() += 1));
        assert_eq!((kept, *found.borrow()), (2, 2));
        let albums = db.saved_albums().unwrap();
        let blue = albums.iter().find(|a| a.browse_id == "MPREb_1").unwrap();
        assert_eq!(blue.genres.musicbrainz, ["trip hop", "electronic"]);
        assert!(albums.iter().all(|a| a.genres_fetched_at.is_some()), "a miss is kept too");
        // Nothing due now: a second run asks nothing.
        let again = Fake::new(Vec::new());
        assert_eq!(block_on(run(&db, &|u| again.fetch(u), &|ms| again.sleep(ms), &limit, || 0, || {})), 0);
        assert!(again.asked.borrow().is_empty());
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }
}
