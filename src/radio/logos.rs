//! Station logos on the Mac: looking for one for a station the user added, and the pictures
//! themselves. Each is downloaded once, within `ytm_core::radio::logo`'s limits, checked to
//! be a logo, kept on disk under a budget, and drawn from there: egui loads it by [`URI`]
//! and the picture's own address, never from the web directly. A kept logo is written
//! whole or not at all, sealed with its digest, and checked again when it's read; one that
//! can't be kept on disk is kept in memory for the run instead.

use std::collections::HashMap;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::load::{Bytes, BytesLoadResult, BytesLoader, BytesPoll, LoadError};
use ytm_core::radio::logo;

use crate::backend::Backend;

/// What egui loads a station's logo by: this, then the logo's own address.
pub const URI: &str = "station-logo://";
/// The kept logos may take this much disk; the least recently drawn go first.
const DISK_BUDGET: u64 = 16 << 20;
/// A logo that failed in a way that may pass is tried again when it's next drawn after this.
const RETRY_AFTER: Duration = Duration::from_secs(60);
const AGENT: &str = concat!("ytm-rs/", env!("CARGO_PKG_VERSION"));

/// Why a download, or a picture, gave no logo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Miss {
    /// It isn't there, or isn't a logo: asking again won't change that.
    Gone,
    /// Offline, a timeout, a server's error: it may be there next time.
    Unsure,
}

/// Where the kept logos are.
pub fn dir(backend: &Backend) -> PathBuf {
    backend.data_dir().join("station-logos")
}

/// A logo for a station the user added: the first picture that's one, or none once every
/// place to look has said so for sure. [`Miss::Unsure`] when one couldn't say (offline,
/// most likely), so it's looked for again later. What's found is kept in `dir`, so it's
/// drawn without being downloaded again.
pub async fn find(dir: &Path, url: &str, name: &str) -> Result<Option<String>, Miss> {
    look(&client()?, dir, &logo::lookups(url, name), url, name).await
}

/// [`find`], asking the directory `lookups`.
async fn look(http: &reqwest::Client, dir: &Path, lookups: &[String], url: &str, name: &str) -> Result<Option<String>, Miss> {
    let mut lead = None;
    for q in lookups {
        match fetch(http, q, logo::MAX_ANSWER_BYTES, true).await {
            Ok((body, _)) => {
                let rows: Vec<serde_json::Value> = serde_json::from_slice(&body).map_err(|_| Miss::Unsure)?;
                lead = logo::lead(&rows, url, name);
                if lead.is_some() {
                    break;
                }
            }
            Err(Miss::Gone) => {}
            Err(Miss::Unsure) => return Err(Miss::Unsure),
        }
    }
    let Some(lead) = lead else { return Ok(None) };
    let mut unsure = false;
    // The homepage as it came, and where from (where its redirects ended), which its
    // pictures' addresses are read from.
    let mut page_at = lead.homepage.clone();
    let html = match &lead.homepage {
        Some(page) => match fetch(http, page, logo::MAX_PAGE_BYTES, false).await {
            Ok((body, answered)) if logo::page_answered(page, answered.as_str()) => {
                page_at = Some(answered.into());
                Some(String::from_utf8_lossy(&body).into_owned())
            }
            Ok(_) => {
                // Another site answered for it: a sign-in page in the way, most likely. Its
                // pictures aren't the station's, and this look can't say there's none.
                unsure = true;
                None
            }
            Err(miss) => {
                // Its icons weren't asked about.
                unsure |= miss == Miss::Unsure;
                None
            }
        },
        None => None,
    };
    for c in logo::candidates(page_at.as_deref(), html.as_deref(), lead.favicon.as_deref()) {
        match picture(http, dir, &c).await {
            Ok(_) => return Ok(Some(c)),
            Err(miss) => unsure |= miss == Miss::Unsure,
        }
    }
    if unsure { Err(Miss::Unsure) } else { Ok(None) }
}

/// The logo at `url`: kept in memory or on disk, else downloaded, checked and kept.
async fn picture(http: &reqwest::Client, dir: &Path, url: &str) -> Result<Arc<[u8]>, Miss> {
    if let Some(bytes) = Unkept::get(url) {
        return Ok(bytes);
    }
    let file = crate::images::disk_path(dir, url);
    let on_disk = file.clone();
    if let Ok(Some(bytes)) = tokio::task::spawn_blocking(move || read_kept(&on_disk)).await {
        return Ok(bytes);
    }
    let (bytes, answered) = fetch(http, url, logo::MAX_BYTES, true).await?;
    let kept = tokio::task::spawn_blocking(move || kept(bytes)).await.map_err(|_| Miss::Unsure)?.map_err(|bad| match bad {
        Bad::NoLogo => Miss::Gone,
        // A page where a picture should be, unless a redirect led there: it may be a
        // Wi-Fi sign-in page in the way.
        Bad::NoPicture if logo::no_picture_gone(url, answered.as_str()) => Miss::Gone,
        Bad::NoPicture => Miss::Unsure,
    })?;
    let kept: Arc<[u8]> = Arc::from(kept);
    let (dir, to_keep) = (dir.to_owned(), kept.clone());
    let on_disk = tokio::task::spawn_blocking(move || keep(&dir, &file, &to_keep).map(|()| crate::images::trim(&dir, DISK_BUDGET))).await;
    if !matches!(on_disk, Ok(Ok(()))) {
        Unkept::put(url, kept.clone());
    }
    Ok(kept)
}

/// The kept logo in `file`, checked to be whole and a logo still; one that isn't (cut
/// short, say, or kept by a build before seals) is removed, to be downloaded again.
fn read_kept(file: &Path) -> Option<Arc<[u8]>> {
    let sealed = std::fs::read(file).ok()?;
    match unsealed(&sealed).ok_or(Bad::NoPicture).and_then(|bytes| kept(bytes.to_vec())) {
        Ok(bytes) => {
            // Touch it, so trimming drops logos that aren't drawn any more.
            let _ = std::fs::File::options().write(true).open(file).and_then(|f| f.set_modified(std::time::SystemTime::now()));
            Some(Arc::from(bytes))
        }
        Err(_) => {
            let _ = std::fs::remove_file(file);
            None
        }
    }
}

/// What a half-written logo is called, until it's whole: never a kept logo's name.
const PART: &str = ".part";
/// What a kept logo's file starts with: this, then the picture's SHA-256, then the
/// picture. A picture cut short can still read as one, so its digest says it's whole.
const SEAL: &[u8; 8] = b"ytmlogo1";

fn sealed(bytes: &[u8]) -> Vec<u8> {
    use sha2::{Digest, Sha256};
    [&SEAL[..], &Sha256::digest(bytes), bytes].concat()
}

/// The picture in a kept logo's file, if it's whole.
fn unsealed(file: &[u8]) -> Option<&[u8]> {
    use sha2::{Digest, Sha256};
    let rest = file.strip_prefix(&SEAL[..])?;
    let (digest, bytes) = rest.split_at_checked(32)?;
    (!bytes.is_empty() && Sha256::digest(bytes)[..] == *digest).then_some(bytes)
}

/// Keeps `bytes` in `file`, whole or not at all: sealed, written beside it, flushed to the
/// disk, then put in its place in one step, so a write cut short (or two at once) never
/// leaves part of a logo there.
fn keep(dir: &Path, file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    keep_with(dir, file, bytes, |part, file| std::fs::rename(part, file))
}

/// [`keep`], putting the whole, flushed logo in its place with `put`.
fn keep_with(dir: &Path, file: &Path, bytes: &[u8], put: impl FnOnce(&Path, &Path) -> std::io::Result<()>) -> std::io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    std::fs::create_dir_all(dir)?;
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let part = dir.join(format!("{name}.{}.{}{PART}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let written = std::fs::File::create(&part).and_then(|mut f| {
        f.write_all(&sealed(bytes))?;
        f.sync_all()?;
        put(&part, file)
    });
    if written.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    written
}

/// Clears out the half-written logos a run that ended mid-write left, and keeps the rest
/// under their budget. At launch, before any is written.
fn tidy(dir: &Path) {
    for part in std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|f| f.file_name().to_string_lossy().ends_with(PART)) {
        let _ = std::fs::remove_file(part.path());
    }
    crate::images::trim(dir, DISK_BUDGET);
}

/// Logos that couldn't be kept on disk (it's full, or can't be written to), kept here for
/// the run instead, up to [`DISK_BUDGET`], so they aren't downloaded again.
struct Unkept;

static UNKEPT: Mutex<Vec<(String, Arc<[u8]>)>> = Mutex::new(Vec::new());

impl Unkept {
    fn get(url: &str) -> Option<Arc<[u8]>> {
        UNKEPT.lock().unwrap().iter().find(|(u, _)| u == url).map(|(_, b)| b.clone())
    }

    fn put(url: &str, bytes: Arc<[u8]>) {
        let mut unkept = UNKEPT.lock().unwrap();
        unkept.retain(|(u, _)| u != url);
        unkept.push((url.to_owned(), bytes));
        // The oldest go first.
        while unkept.iter().map(|(_, b)| b.len() as u64).sum::<u64>() > DISK_BUDGET && unkept.len() > 1 {
            unkept.remove(0);
        }
    }
}

/// Why a download isn't a logo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Bad {
    /// It's no picture at all: a page, or broken.
    NoPicture,
    /// It's a picture, but not a logo: too small, say.
    NoLogo,
}

/// The picture to keep for a logo, if `bytes` is one: as it came if it's small enough, else
/// made [`logo::KEPT_SIDE`] a side. Its size is read before it's decoded, so a huge one never is.
fn kept(bytes: Vec<u8>) -> Result<Vec<u8>, Bad> {
    let reader = || image::ImageReader::new(Cursor::new(&bytes)).with_guessed_format().map_err(|_| Bad::NoPicture);
    let (w, h) = reader()?.into_dimensions().map_err(|_| Bad::NoPicture)?;
    if !logo::usable(w, h) {
        return Err(Bad::NoLogo);
    }
    let mut decode = reader()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(logo::MAX_SIDE);
    limits.max_image_height = Some(logo::MAX_SIDE);
    decode.limits(limits);
    // Decoded whole, so one that's cut short or broken is no logo, rather than a blank tile.
    let picture = decode.decode().map_err(|_| Bad::NoPicture)?;
    if w.max(h) <= logo::KEPT_SIDE {
        return Ok(bytes);
    }
    let smaller = picture.resize(logo::KEPT_SIDE, logo::KEPT_SIDE, image::imageops::FilterType::Lanczos3);
    let mut out = Cursor::new(Vec::new());
    smaller.write_to(&mut out, image::ImageFormat::Png).map_err(|_| Bad::NoLogo)?;
    Ok(out.into_inner())
}

/// A client for logos: through the proxy, if one's set, following redirects only to
/// `http` or `https`, and [`logo::MAX_REDIRECTS`] of them at most.
fn client() -> Result<reqwest::Client, Miss> {
    crate::proxy::apply(reqwest::Client::builder())
        .redirect(reqwest::redirect::Policy::custom(|to| {
            if to.previous().len() > logo::MAX_REDIRECTS {
                to.error("too many redirects")
            } else if !matches!(to.url().scheme(), "http" | "https") {
                to.error("redirected away from the web")
            } else {
                to.follow()
            }
        }))
        .connect_timeout(Duration::from_secs(10))
        .user_agent(AGENT)
        .build()
        .map_err(|_| Miss::Unsure)
}

/// `url`'s body, read as it comes, within [`logo::DEADLINE_SECS`] all told, and where it
/// came from (where its redirects ended). One longer than `cap`, if it has to be `whole`,
/// is a miss when its own site said so ([`logo::too_big_gone`]); else its first `cap` bytes.
async fn fetch(http: &reqwest::Client, url: &str, cap: usize, whole: bool) -> Result<(Vec<u8>, reqwest::Url), Miss> {
    let asked = url;
    let url = reqwest::Url::parse(url).map_err(|_| Miss::Gone)?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(Miss::Gone);
    }
    let get = async {
        let mut res = http.get(url).send().await.map_err(miss)?;
        let answered = res.url().clone();
        if !res.status().is_success() {
            return Err(if logo::gone(res.status().as_u16(), asked, answered.as_str()) { Miss::Gone } else { Miss::Unsure });
        }
        let kind = res.headers().get(reqwest::header::CONTENT_TYPE).and_then(|k| k.to_str().ok()).map(str::to_owned);
        // Too big: a miss if its site said so, else it may be a sign-in page in the way.
        let too_big = || if logo::too_big_gone(asked, answered.as_str(), kind.as_deref()) { Miss::Gone } else { Miss::Unsure };
        if whole && res.content_length().is_some_and(|n| n > cap as u64) {
            return Err(too_big());
        }
        let mut body = Vec::new();
        while let Some(chunk) = res.chunk().await.map_err(miss)? {
            if body.len() + chunk.len() > cap {
                if whole {
                    return Err(too_big());
                }
                body.extend_from_slice(&chunk[..cap - body.len()]);
                break;
            }
            body.extend_from_slice(&chunk);
        }
        Ok((body, answered))
    };
    tokio::time::timeout(Duration::from_secs(logo::DEADLINE_SECS), get).await.unwrap_or(Err(Miss::Unsure))
}

fn miss(e: reqwest::Error) -> Miss {
    // An address that can't be asked. A redirect that isn't followed (off the web, round
    // and round, or past the limit) may be a sign-in page's doing: it may pass.
    if e.is_builder() { Miss::Gone } else { Miss::Unsure }
}

enum Entry {
    Pending,
    Ready(Arc<[u8]>),
    Failed(Miss, Instant),
}

/// egui's loader for [`URI`]s: the kept logo, else one downloaded and checked first. Once a
/// logo is a texture its bytes are let go (see `images::Textures`, which keeps the textures
/// under its budget); one that's no logo isn't asked for again this run.
pub struct Loader {
    backend: Backend,
    dir: PathBuf,
    cache: Arc<Mutex<HashMap<String, Entry>>>,
}

impl Loader {
    pub fn new(backend: Backend) -> Self {
        let dir = dir(&backend);
        tidy(&dir);
        Self { backend, dir, cache: Default::default() }
    }
}

impl BytesLoader for Loader {
    fn id(&self) -> &str {
        egui::generate_loader_id!(Loader)
    }

    fn load(&self, _ctx: &egui::Context, uri: &str) -> BytesLoadResult {
        let Some(url) = uri.strip_prefix(URI) else { return Err(LoadError::NotSupported) };
        let mut cache = self.cache.lock().unwrap();
        match cache.get(uri) {
            Some(Entry::Ready(bytes)) => return Ok(BytesPoll::Ready { size: None, bytes: Bytes::Shared(bytes.clone()), mime: None }),
            Some(Entry::Pending) => return Ok(BytesPoll::Pending { size: None }),
            Some(Entry::Failed(miss, at)) if *miss == Miss::Gone || at.elapsed() < RETRY_AFTER => {
                return Err(LoadError::Loading("no logo there".into()));
            }
            Some(Entry::Failed(..)) | None => {}
        }
        cache.insert(uri.to_owned(), Entry::Pending);
        drop(cache);
        let (cache, backend, dir, uri, url) = (self.cache.clone(), self.backend.clone(), self.dir.clone(), uri.to_owned(), url.to_owned());
        self.backend.spawn(async move {
            let got = match client() {
                Ok(http) => picture(&http, &dir, &url).await,
                Err(miss) => Err(miss),
            };
            let entry = got.map_or_else(|miss| Entry::Failed(miss, Instant::now()), Entry::Ready);
            // Unless it was forgotten meanwhile.
            if let Some(slot) = cache.lock().unwrap().get_mut(&uri) {
                *slot = entry;
            }
            backend.wake();
        });
        Ok(BytesPoll::Pending { size: None })
    }

    fn forget(&self, uri: &str) {
        self.cache.lock().unwrap().remove(uri);
    }

    fn forget_all(&self) {
        self.cache.lock().unwrap().clear();
    }

    fn byte_size(&self) -> usize {
        self.cache.lock().unwrap().values().map(|e| if let Entry::Ready(b) = e { b.len() } else { 0 }).sum()
    }

    fn has_pending(&self) -> bool {
        self.cache.lock().unwrap().values().any(|e| matches!(e, Entry::Pending))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(w, h).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn a_logo_is_kept_as_it_came_or_made_smaller() {
        let small = png(180, 180);
        assert_eq!(kept(small.clone()), Ok(small), "as it came");
        let big = kept(png(2048, 2048)).unwrap();
        let size = image::ImageReader::new(Cursor::new(&big)).with_guessed_format().unwrap().into_dimensions().unwrap();
        assert_eq!(size, (logo::KEPT_SIDE, logo::KEPT_SIDE));
    }

    /// A web server for one test, answering each path (given its own address too) as
    /// `answer` says: its status, its `Location` (for a redirect) and its body, said to be
    /// a web page if it starts as one.
    async fn server(answer: fn(&str, &str) -> (u16, String, Vec<u8>)) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let web = format!("http://{}", listener.local_addr().unwrap());
        let at = web.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else { return };
                let web = at.clone();
                tokio::spawn(async move {
                    let mut asked = Vec::new();
                    let mut buf = [0; 4096];
                    while !asked.windows(4).any(|w| w == b"\r\n\r\n") {
                        let Ok(n @ 1..) = socket.read(&mut buf).await else { return };
                        asked.extend_from_slice(&buf[..n]);
                    }
                    let asked = String::from_utf8_lossy(&asked);
                    let path = asked.split_whitespace().nth(1).unwrap_or("/").to_owned();
                    let (status, location, body) = answer(&path, &web);
                    let kind = if body.starts_with(b"<html") { "text/html; charset=utf-8" } else { "application/octet-stream" };
                    let head = format!("HTTP/1.1 {status} X\r\nLocation: {location}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let _ = socket.write_all(head.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                });
            }
        });
        web
    }

    fn http() -> reqwest::Client {
        client().unwrap()
    }

    #[tokio::test]
    async fn downloads_are_bounded_and_only_lasting_failures_are_misses() {
        let web = server(|path, _| {
            let (status, location, body) = match path {
                "/ok" => (200, "", b"hello".to_vec()),
                "/big" => (200, "", vec![0; 64]),
                "/missing" => (404, "", Vec::new()),
                "/limited" => (429, "", Vec::new()),
                "/broken" => (503, "", Vec::new()),
                "/off-the-web" => (302, "ftp://example.test/logo.png", Vec::new()),
                "/hop" => (302, "/ok", Vec::new()),
                // Round and round, never anywhere.
                "/loop/a" => (302, "/loop/b", Vec::new()),
                "/loop/b" => (302, "/loop/a", Vec::new()),
                // Redirect after redirect, to /far/10, which is /ok.
                "/far/10" => return (302, "/ok".into(), Vec::new()),
                p if p.starts_with("/far/") => return (302, format!("/far/{}", p[5..].parse::<u32>().unwrap_or(0) + 1), Vec::new()),
                _ => (404, "", Vec::new()),
            };
            (status, location.to_owned(), body)
        })
        .await;
        let get = |p: &str, cap, whole| {
            let url = format!("{web}{p}");
            async move { fetch(&http(), &url, cap, whole).await.map(|(body, _)| body) }
        };
        assert_eq!(get("/ok", 100, true).await, Ok(b"hello".to_vec()));
        assert_eq!(get("/hop", 100, true).await, Ok(b"hello".to_vec()), "a redirect on the web is followed");
        assert_eq!(get("/big", 32, true).await, Err(Miss::Gone), "too big to be a logo");
        assert_eq!(get("/big", 32, false).await, Ok(vec![0; 32]), "a page is read only so far");
        assert_eq!(get("/missing", 100, true).await, Err(Miss::Gone));
        assert_eq!(get("/limited", 100, true).await, Err(Miss::Unsure));
        assert_eq!(get("/broken", 100, true).await, Err(Miss::Unsure));
        // A redirect that isn't followed may be a sign-in page's doing.
        assert_eq!(get("/off-the-web", 100, true).await, Err(Miss::Unsure));
        assert_eq!(get("/loop/a", 100, true).await, Err(Miss::Unsure), "round and round");
        assert_eq!(get("/far/0", 100, true).await, Err(Miss::Unsure), "past the limit");
        assert_eq!(get(&format!("/far/{}", 11 - logo::MAX_REDIRECTS), 100, true).await, Ok(b"hello".to_vec()), "up to the limit");
        let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
        assert_eq!(fetch(&http(), &format!("http://{closed}/"), 100, true).await, Err(Miss::Unsure), "offline");
        assert_eq!(fetch(&http(), "file:///etc/hosts", 100, true).await, Err(Miss::Gone));
        let (_, answered) = fetch(&http(), &format!("{web}/hop"), 100, true).await.unwrap();
        assert_eq!(answered.as_str(), format!("{web}/ok"), "where it came from");
    }

    #[tokio::test]
    async fn only_definite_misses_settle_on_no_logo() {
        // What's asked of anywhere but the directory.
        static ASKED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        // The directory's answer for each path under /dir/ names /<the rest> as its picture.
        let web = server(|path, web| {
            if !path.starts_with("/dir/") {
                ASKED.fetch_add(1, Ordering::SeqCst);
            }
            let portal = web.replace("127.0.0.1", "localhost");
            let (status, body) = match path {
                "/dir/down" => (502, Vec::new()),
                "/dir/none" => (200, b"[]".to_vec()),
                // A listing with just a homepage, /<the rest>.
                p if p.starts_with("/dir/home/") => {
                    let row = serde_json::json!([{"name": "Kiosk", "url": "https://kiosk.example/stream", "homepage": format!("{web}/{}", &p[10..])}]);
                    (200, row.to_string().into_bytes())
                }
                p if p.starts_with("/dir/") => {
                    let row = serde_json::json!([{"name": "Kiosk", "url": "https://kiosk.example/stream", "favicon": format!("{web}/{}", &p[5..])}]);
                    (200, row.to_string().into_bytes())
                }
                "/logo.png" => (200, png(256, 256)),
                "/banner.png" => (200, png(1200, 630)),
                "/page.png" => (200, b"<html>".to_vec()),
                "/broken.png" => (500, Vec::new()),
                "/proxy.png" => (407, Vec::new()),
                "/locked.png" => (401, Vec::new()),
                "/forbidden.png" => (403, Vec::new()),
                // A Wi-Fi network's sign-in page in the way: another site (localhost isn't
                // 127.0.0.1's), reached by a redirect, saying no, or serving its page.
                "/portal.png" => return (302, web.replace("127.0.0.1", "localhost") + "/sign-in", Vec::new()),
                "/portal-says-no.png" => return (302, web.replace("127.0.0.1", "localhost") + "/forbidden", Vec::new()),
                "/moved.png" => return (302, format!("{web}/welcome"), Vec::new()),
                "/sign-in" | "/welcome" => (200, b"<html>Sign in to use the Wi-Fi</html>".to_vec()),
                // Too big to be a logo: a picture from its own site, a page, or another
                // site's sign-in page, too big as well.
                "/huge.png" => (200, vec![0; logo::MAX_BYTES + 1]),
                "/huge-page.png" | "/big-sign-in" => (200, [&b"<html>Sign in"[..], &vec![b' '; logo::MAX_BYTES]].concat()),
                "/portal-big.png" => return (302, web.replace("127.0.0.1", "localhost") + "/big-sign-in", Vec::new()),
                // Homepages: the station's own, one it moved to https, and a sign-in page
                // answering for it; its usual icon (/apple-touch-icon.png) isn't there.
                "/home" => (200, b"<html><head><title>Kiosk</title></head></html>".to_vec()),
                "/home-moved" => return (302, format!("{web}/home"), Vec::new()),
                "/home-portal" => return (302, web.replace("127.0.0.1", "localhost") + "/sign-in", Vec::new()),
                // A sign-in page sending it round and round, or on and on.
                "/home-loop" | "/portal-loop.png" => return (302, format!("{portal}/loop-a"), Vec::new()),
                "/loop-a" => return (302, format!("{portal}/loop-b"), Vec::new()),
                "/loop-b" => return (302, format!("{portal}/loop-a"), Vec::new()),
                "/home-far" => return (302, format!("{portal}/far/0"), Vec::new()),
                p if p.starts_with("/far/") => return (302, format!("{portal}/far/{}", p[5..].parse::<u32>().unwrap_or(0) + 1), Vec::new()),
                // A homepage that moved on its own site, its icon beside where it went.
                "/station" => return (302, format!("{web}/stations/kiosk/"), Vec::new()),
                "/stations/kiosk/" => (200, br#"<html><head><link rel="icon" sizes="128x128" href="logo.png"></head></html>"#.to_vec()),
                "/stations/kiosk/logo.png" | "/commented/logo.png" | "/scripted/logo.png" | "/widget/logo.png" => (200, png(128, 128)),
                // A tag only named like a template, in a template.
                "/widget/" => (200, br#"<html><head><template><template-widget></template-widget></template><link rel="icon" sizes="128x128" href="logo.png"></head></html>"#.to_vec()),
                // A script whose text looks like a closing tag, then a comment's start.
                "/scripted/" => (200, br#"<html><head><script>var s = "</scripture><!--";</script><link rel="icon" sizes="128x128" href="logo.png"></head></html>"#.to_vec()),
                // A <base> commented out, which isn't the page's.
                "/commented/" => (200, br#"<html><head><!-- <base href='/old/'> --><link rel="icon" sizes="128x128" href="logo.png"></head></html>"#.to_vec()),
                "/forbidden" => (403, Vec::new()),
                _ => (404, Vec::new()),
            };
            (status, String::new(), body)
        })
        .await;
        let dir = std::env::temp_dir().join(format!("ytm-station-logos-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let find = |paths: &[&str]| {
            let (dir, lookups) = (dir.clone(), paths.iter().map(|p| format!("{web}/dir/{p}")).collect::<Vec<_>>());
            async move { look(&http(), &dir, &lookups, "https://kiosk.example/stream", "Kiosk").await }
        };
        // The directory doesn't know it: so there's no website to look at, and nothing left
        // to try. (A station's website is known only from the directory.)
        assert_eq!(find(&["none", "none"]).await, Ok(None), "the directory doesn't know it");
        assert_eq!(ASKED.load(Ordering::SeqCst), 0, "nothing else to ask");
        assert_eq!(find(&["down"]).await, Err(Miss::Unsure), "the directory couldn't say");
        assert_eq!(find(&["none", "down"]).await, Err(Miss::Unsure));
        assert_eq!(find(&["missing.png"]).await, Ok(None), "its picture isn't there");
        assert_eq!(find(&["banner.png"]).await, Ok(None), "its picture is no logo");
        assert_eq!(find(&["page.png"]).await, Ok(None), "its picture is no picture");
        assert_eq!(find(&["broken.png"]).await, Err(Miss::Unsure), "its picture's server failed");
        assert_eq!(find(&["forbidden.png"]).await, Ok(None), "its site won't give it");
        assert_eq!(find(&["proxy.png"]).await, Err(Miss::Unsure), "a proxy wants signing in to");
        assert_eq!(find(&["locked.png"]).await, Err(Miss::Unsure), "signing in may give it");
        let portal = web.replace("127.0.0.1", "localhost");
        assert!(fetch(&http(), &format!("{portal}/sign-in"), 100, true).await.is_ok(), "the sign-in page is there");
        assert_eq!(find(&["portal.png"]).await, Err(Miss::Unsure), "a sign-in page in the way");
        assert_eq!(find(&["portal-says-no.png"]).await, Err(Miss::Unsure), "a sign-in page's site saying no");
        assert_eq!(find(&["moved.png"]).await, Err(Miss::Unsure), "a page a redirect led to");
        assert_eq!(find(&["huge.png"]).await, Ok(None), "its picture is too big to be a logo");
        assert_eq!(find(&["portal-big.png"]).await, Err(Miss::Unsure), "a big sign-in page in the way");
        assert_eq!(find(&["huge-page.png"]).await, Err(Miss::Unsure), "a page that big, where its picture should be");
        assert_eq!(find(&["home/home"]).await, Ok(None), "its website has no logo");
        assert_eq!(find(&["home/home-moved"]).await, Ok(None), "nor once it's moved itself");
        assert_eq!(find(&["home/home-portal"]).await, Err(Miss::Unsure), "a sign-in page answered for its website");
        assert_eq!(find(&["home/home-loop"]).await, Err(Miss::Unsure), "a sign-in page sent its website round and round");
        assert_eq!(find(&["home/home-far"]).await, Err(Miss::Unsure), "a sign-in page sent its website on and on");
        assert_eq!(find(&["portal-loop.png"]).await, Err(Miss::Unsure), "a sign-in page sent its picture round and round");
        let beside = format!("{web}/stations/kiosk/logo.png");
        assert_eq!(find(&["home/station"]).await, Ok(Some(beside)), "an icon beside where its homepage moved to");
        assert_eq!(find(&["home/widget/"]).await, Ok(Some(format!("{web}/widget/logo.png"))), "past a template");
        assert_eq!(find(&["home/scripted/"]).await, Ok(Some(format!("{web}/scripted/logo.png"))), "past a script's text");
        assert_eq!(find(&["home/commented/"]).await, Ok(Some(format!("{web}/commented/logo.png"))), "not where a commented-out <base> says");
        let logo = format!("{web}/logo.png");
        assert_eq!(find(&["logo.png"]).await, Ok(Some(logo.clone())));
        let kept = read_kept(&crate::images::disk_path(&dir, &logo)).unwrap();
        assert_eq!(&*kept, &png(256, 256)[..], "kept, to be drawn from the disk");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_isnt_a_logo_is_a_miss_for_good() {
        assert_eq!(kept(png(32, 32)), Err(Bad::NoLogo), "a tab's icon");
        assert_eq!(kept(png(1200, 630)), Err(Bad::NoLogo), "a banner");
        assert_eq!(kept(b"<html>".to_vec()), Err(Bad::NoPicture), "not a picture");
        let mut cut = png(256, 256);
        cut.truncate(cut.len() / 2);
        assert_eq!(kept(cut), Err(Bad::NoPicture), "cut short");
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ytm-station-logos-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(&dir);
        dir
    }

    #[test]
    fn a_logo_is_kept_whole_or_not_at_all() {
        let dir = scratch("whole");
        let file = crate::images::disk_path(&dir, "https://kiosk.example/logo.png");
        keep(&dir, &file, &png(256, 256)).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), sealed(&png(256, 256)));
        assert_eq!(read_kept(&file).as_deref(), Some(&png(256, 256)[..]));
        let names = || std::fs::read_dir(&dir).unwrap().flatten().map(|f| f.file_name().to_string_lossy().into_owned()).collect::<Vec<_>>();
        assert_eq!(names().len(), 1, "nothing half-written left beside it");
        // A run that ended mid-write left one: cleared at the next launch.
        std::fs::write(dir.join(format!("abc.1.0{PART}")), b"half").unwrap();
        tidy(&dir);
        assert_eq!(names(), [file.file_name().unwrap().to_string_lossy()]);
        // Where it can't be written, nothing is left either.
        let blocked = dir.join("a-file");
        std::fs::write(&blocked, b"").unwrap();
        assert!(keep(&blocked, &blocked.join("logo"), &png(256, 256)).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_write_cut_off_before_its_put_in_place_changes_nothing() {
        let dir = scratch("cut-off");
        let file = crate::images::disk_path(&dir, "https://kiosk.example/logo.png");
        keep(&dir, &file, &png(256, 256)).unwrap();
        let mut beside = None;
        let cut_off = keep_with(&dir, &file, &png(300, 300), |part, _| {
            beside = Some(std::fs::read(part).unwrap());
            Err(std::io::Error::other("the app quit"))
        });
        assert!(cut_off.is_err());
        assert_eq!(beside, Some(sealed(&png(300, 300))), "written whole beside it first");
        assert_eq!(std::fs::read(&file).unwrap(), sealed(&png(256, 256)), "the kept one as it was");
        assert_eq!(read_kept(&file).as_deref(), Some(&png(256, 256)[..]));
        let names = std::fs::read_dir(&dir).unwrap().flatten().map(|f| f.file_name()).collect::<Vec<_>>();
        assert_eq!(names, [file.file_name().unwrap()], "nothing half-written left beside it");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_kept_logo_thats_broken_is_downloaded_again() {
        let web = server(|path, _| match path {
            "/logo.png" => (200, String::new(), png(256, 256)),
            _ => (404, String::new(), Vec::new()),
        })
        .await;
        let dir = scratch("broken");
        let url = format!("{web}/logo.png");
        let file = crate::images::disk_path(&dir, &url);
        std::fs::create_dir_all(&dir).unwrap();
        let mut cut = sealed(&png(256, 256));
        cut.truncate(cut.len() * 3 / 4);
        let broken = [
            ("cut short", cut),
            ("empty", Vec::new()),
            ("sealed but empty", sealed(b"")),
            ("not a picture", sealed(b"<html>")),
            ("kept before seals", png(256, 256)),
        ];
        for (what, broken) in broken {
            std::fs::write(&file, &broken).unwrap();
            assert_eq!(read_kept(&file), None, "{what}");
            assert!(!file.exists(), "{what}: removed");
            std::fs::write(&file, &broken).unwrap();
            assert_eq!(&*picture(&http(), &dir, &url).await.unwrap(), &png(256, 256)[..], "{what}");
            assert_eq!(std::fs::read(&file).unwrap(), sealed(&png(256, 256)), "{what}: kept whole again");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_logo_that_cant_be_kept_on_disk_is_kept_in_memory() {
        static ASKED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let web = server(|path, _| match path {
            "/unkept.png" => {
                ASKED.fetch_add(1, Ordering::SeqCst);
                (200, String::new(), png(200, 200))
            }
            _ => (404, String::new(), Vec::new()),
        })
        .await;
        // The logos' folder is a file, so nothing can be written there.
        let dir = scratch("unwritable");
        std::fs::write(&dir, b"").unwrap();
        let url = format!("{web}/unkept.png");
        for _ in 0..2 {
            assert_eq!(&*picture(&http(), &dir, &url).await.unwrap(), &png(200, 200)[..]);
        }
        assert_eq!(ASKED.load(Ordering::SeqCst), 1, "downloaded once");
        let _ = std::fs::remove_file(&dir);
    }
}
