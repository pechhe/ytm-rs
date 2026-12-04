//! Station logos on the Mac: looking for one for a station the user added, and the pictures
//! themselves. Each is downloaded once, within `ytm_core::radio::logo`'s limits, checked to
//! be a logo, kept on disk under a budget, and drawn from there: egui loads it by [`URI`]
//! and the picture's own address, never from the web directly.

use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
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
            Ok(body) => {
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
    let html = match &lead.homepage {
        Some(page) => match fetch(http, page, logo::MAX_PAGE_BYTES, false).await {
            Ok(body) => Some(String::from_utf8_lossy(&body).into_owned()),
            Err(miss) => {
                // Its icons weren't asked about.
                unsure |= miss == Miss::Unsure;
                None
            }
        },
        None => None,
    };
    for c in logo::candidates(lead.homepage.as_deref(), html.as_deref(), lead.favicon.as_deref()) {
        match picture(http, dir, &c).await {
            Ok(_) => return Ok(Some(c)),
            Err(miss) => unsure |= miss == Miss::Unsure,
        }
    }
    if unsure { Err(Miss::Unsure) } else { Ok(None) }
}

/// The logo at `url`, from the disk if it's been kept, else downloaded, checked and kept.
async fn picture(http: &reqwest::Client, dir: &Path, url: &str) -> Result<Arc<[u8]>, Miss> {
    let file = crate::images::disk_path(dir, url);
    if let Ok(bytes) = std::fs::read(&file) {
        // Touch it, so trimming drops logos that aren't drawn any more.
        let _ = std::fs::File::options().write(true).open(&file).and_then(|f| f.set_modified(std::time::SystemTime::now()));
        return Ok(Arc::from(bytes));
    }
    let bytes = fetch(http, url, logo::MAX_BYTES, true).await?;
    let kept = tokio::task::spawn_blocking(move || kept(bytes)).await.map_err(|_| Miss::Unsure)??;
    let _ = std::fs::create_dir_all(dir);
    if std::fs::write(&file, &kept).is_ok() {
        crate::images::trim(dir, DISK_BUDGET);
    }
    Ok(Arc::from(kept))
}

/// The picture to keep for a logo, if `bytes` is one: as it came if it's small enough, else
/// made [`logo::KEPT_SIDE`] a side. Its size is read before it's decoded, so a huge one never is.
fn kept(bytes: Vec<u8>) -> Result<Vec<u8>, Miss> {
    let reader = || image::ImageReader::new(Cursor::new(&bytes)).with_guessed_format().map_err(|_| Miss::Gone);
    let (w, h) = reader()?.into_dimensions().map_err(|_| Miss::Gone)?;
    if !logo::usable(w, h) {
        return Err(Miss::Gone);
    }
    let mut decode = reader()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(logo::MAX_SIDE);
    limits.max_image_height = Some(logo::MAX_SIDE);
    decode.limits(limits);
    // Decoded whole, so one that's cut short or broken is no logo, rather than a blank tile.
    let picture = decode.decode().map_err(|_| Miss::Gone)?;
    if w.max(h) <= logo::KEPT_SIDE {
        return Ok(bytes);
    }
    let smaller = picture.resize(logo::KEPT_SIDE, logo::KEPT_SIDE, image::imageops::FilterType::Lanczos3);
    let mut out = Cursor::new(Vec::new());
    smaller.write_to(&mut out, image::ImageFormat::Png).map_err(|_| Miss::Gone)?;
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

/// `url`'s body, read as it comes, within [`logo::DEADLINE_SECS`] all told. One longer than
/// `cap` is a miss if it has to be `whole`, else its first `cap` bytes.
async fn fetch(http: &reqwest::Client, url: &str, cap: usize, whole: bool) -> Result<Vec<u8>, Miss> {
    let url = reqwest::Url::parse(url).map_err(|_| Miss::Gone)?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(Miss::Gone);
    }
    let get = async {
        let mut res = http.get(url).send().await.map_err(miss)?;
        if !res.status().is_success() {
            return Err(if logo::gone(res.status().as_u16()) { Miss::Gone } else { Miss::Unsure });
        }
        if whole && res.content_length().is_some_and(|n| n > cap as u64) {
            return Err(Miss::Gone);
        }
        let mut body = Vec::new();
        while let Some(chunk) = res.chunk().await.map_err(miss)? {
            if body.len() + chunk.len() > cap {
                if whole {
                    return Err(Miss::Gone);
                }
                body.extend_from_slice(&chunk[..cap - body.len()]);
                break;
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    };
    tokio::time::timeout(Duration::from_secs(logo::DEADLINE_SECS), get).await.unwrap_or(Err(Miss::Unsure))
}

fn miss(e: reqwest::Error) -> Miss {
    // A redirect off the web or past the limit, or an address that can't be asked.
    if e.is_redirect() || e.is_builder() { Miss::Gone } else { Miss::Unsure }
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
        crate::images::trim(&dir, DISK_BUDGET);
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
    /// `answer` says: its status, its `Location` (for a redirect) and its body.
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
                    let head = format!("HTTP/1.1 {status} X\r\nLocation: {location}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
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
                _ => (404, "", Vec::new()),
            };
            (status, location.to_owned(), body)
        })
        .await;
        let get = |p: &str, cap, whole| {
            let url = format!("{web}{p}");
            async move { fetch(&http(), &url, cap, whole).await }
        };
        assert_eq!(get("/ok", 100, true).await, Ok(b"hello".to_vec()));
        assert_eq!(get("/hop", 100, true).await, Ok(b"hello".to_vec()), "a redirect on the web is followed");
        assert_eq!(get("/big", 32, true).await, Err(Miss::Gone), "too big to be a logo");
        assert_eq!(get("/big", 32, false).await, Ok(vec![0; 32]), "a page is read only so far");
        assert_eq!(get("/missing", 100, true).await, Err(Miss::Gone));
        assert_eq!(get("/limited", 100, true).await, Err(Miss::Unsure));
        assert_eq!(get("/broken", 100, true).await, Err(Miss::Unsure));
        assert_eq!(get("/off-the-web", 100, true).await, Err(Miss::Gone));
        assert_eq!(get("/loop/a", 100, true).await, Err(Miss::Gone), "too many redirects");
        let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
        assert_eq!(fetch(&http(), &format!("http://{closed}/"), 100, true).await, Err(Miss::Unsure), "offline");
        assert_eq!(fetch(&http(), "file:///etc/hosts", 100, true).await, Err(Miss::Gone));
    }

    #[tokio::test]
    async fn only_definite_misses_settle_on_no_logo() {
        // The directory's answer for each path under /dir/ names /<the rest> as its picture.
        let web = server(|path, web| {
            let (status, body) = match path {
                "/dir/down" => (502, Vec::new()),
                "/dir/none" => (200, b"[]".to_vec()),
                p if p.starts_with("/dir/") => {
                    let row = serde_json::json!([{"name": "Kiosk", "url": "https://kiosk.example/stream", "favicon": format!("{web}/{}", &p[5..])}]);
                    (200, row.to_string().into_bytes())
                }
                "/logo.png" => (200, png(256, 256)),
                "/banner.png" => (200, png(1200, 630)),
                "/page.png" => (200, b"<html>".to_vec()),
                "/broken.png" => (500, Vec::new()),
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
        assert_eq!(find(&["none", "none"]).await, Ok(None), "the directory doesn't know it");
        assert_eq!(find(&["down"]).await, Err(Miss::Unsure), "the directory couldn't say");
        assert_eq!(find(&["none", "down"]).await, Err(Miss::Unsure));
        assert_eq!(find(&["missing.png"]).await, Ok(None), "its picture isn't there");
        assert_eq!(find(&["banner.png"]).await, Ok(None), "its picture is no logo");
        assert_eq!(find(&["page.png"]).await, Ok(None), "its picture is no picture");
        assert_eq!(find(&["broken.png"]).await, Err(Miss::Unsure), "its picture's server failed");
        let logo = format!("{web}/logo.png");
        assert_eq!(find(&["logo.png"]).await, Ok(Some(logo.clone())));
        let kept = std::fs::read(crate::images::disk_path(&dir, &logo)).unwrap();
        assert_eq!(kept, png(256, 256), "kept, to be drawn from the disk");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_isnt_a_logo_is_a_miss_for_good() {
        assert_eq!(kept(png(32, 32)), Err(Miss::Gone), "a tab's icon");
        assert_eq!(kept(png(1200, 630)), Err(Miss::Gone), "a banner");
        assert_eq!(kept(b"<html>".to_vec()), Err(Miss::Gone), "not a picture");
        let mut cut = png(256, 256);
        cut.truncate(cut.len() / 2);
        assert_eq!(kept(cut), Err(Miss::Gone), "cut short");
    }
}
