//! Station logos: which picture stands for a station, for one the user added. The
//! station directory (radio-browser.info) knows most stations' websites and often a
//! picture; the website's own icons are usually better. Nothing here goes online: each app
//! fetches what [`lookups`] and [`candidates`] name, and keeps the first picture
//! [`usable`] says is good enough. The presets come with theirs (see `presets`).

use url::Url;

/// A picture smaller than this on either side is a browser tab's favicon, blurry on a tile.
pub const MIN_SIDE: u32 = 64;
/// Wider (or taller) than this is a banner or a photo, not a logo.
const MAX_ASPECT: f32 = 1.6;
/// How many pictures are worth trying before giving up.
const MAX_CANDIDATES: usize = 5;

/// Whether a picture `width` × `height` px is good enough to be a station's logo.
pub fn usable(width: u32, height: u32) -> bool {
    let (short, long) = (width.min(height), width.max(height));
    short >= MIN_SIDE && long as f32 <= short as f32 * MAX_ASPECT
}

/// The directory questions to ask, in turn, until [`lead`] finds the station in an
/// answer: by its stream's address (as given, then with the other scheme, as the
/// directory keeps whichever was listed), then by name.
pub fn lookups(stream_url: &str, name: &str) -> Vec<String> {
    const API: &str = "https://all.api.radio-browser.info/json/stations";
    let mut out = Vec::new();
    let by_url = |u: &str| {
        let mut q = Url::parse(&format!("{API}/byurl")).expect("constant URL");
        q.query_pairs_mut().append_pair("url", u);
        q.to_string()
    };
    if let Ok(u) = Url::parse(stream_url.trim()) {
        out.push(by_url(u.as_str()));
        let other = match u.scheme() {
            "https" => Some("http"),
            "http" => Some("https"),
            _ => None,
        };
        if let Some(other) = other {
            out.push(by_url(&format!("{other}{}", &u.as_str()[u.scheme().len()..])));
        }
    }
    if !name.trim().is_empty() {
        let mut q = Url::parse(&format!("{API}/search")).expect("constant URL");
        q.query_pairs_mut()
            .append_pair("name", name.trim())
            .append_pair("limit", "20")
            .append_pair("order", "votes")
            .append_pair("reverse", "true");
        out.push(q.to_string());
    }
    out
}

/// What the directory knows that leads to a logo.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct Lead {
    pub favicon: Option<String>,
    pub homepage: Option<String>,
}

/// The station in a directory answer: the most liked listing of the same stream, or else
/// of the same name.
pub fn lead(rows: &[serde_json::Value], stream_url: &str, name: &str) -> Option<Lead> {
    let s = |r: &serde_json::Value, k: &str| r.get(k).and_then(|v| v.as_str()).unwrap_or_default().trim().to_owned();
    let votes = |r: &serde_json::Value| r.get("votes").and_then(|v| v.as_i64()).unwrap_or(0);
    let want = same_stream(stream_url);
    let same_url = |r: &&serde_json::Value| ["url", "url_resolved"].iter().any(|k| same_stream(&s(r, k)) == want && !want.is_empty());
    let same_name = |r: &&serde_json::Value| !name.trim().is_empty() && s(r, "name").eq_ignore_ascii_case(name.trim());
    let best = rows.iter().filter(same_url).max_by_key(|r| votes(r)).or_else(|| rows.iter().filter(same_name).max_by_key(|r| votes(r)))?;
    let http = |v: String| Some(v).filter(|v| v.starts_with("https://") || v.starts_with("http://"));
    let found = Lead { favicon: http(s(best, "favicon")), homepage: http(s(best, "homepage")) };
    (found.favicon.is_some() || found.homepage.is_some()).then_some(found)
}

/// A stream's address without what doesn't tell streams apart: its scheme, case, and a
/// trailing slash.
fn same_stream(url: &str) -> String {
    let url = url.trim().to_ascii_lowercase();
    let url = url.split_once("://").map_or(url.as_str(), |(_, rest)| rest);
    url.trim_end_matches('/').to_owned()
}

/// Where a picture came from, best first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Source {
    /// The website's own icon for home screens and tabs, at least [`MIN_SIDE`].
    Icon,
    /// The directory's picture for the station.
    Directory,
    /// `/apple-touch-icon.png`, which sites often keep without saying.
    Guess,
    /// The picture a website shows when shared: sometimes the logo, often a photo.
    Card,
}

struct Candidate {
    url: String,
    source: Source,
    /// Its size as the page says, if it does.
    side: Option<u32>,
}

/// The pictures to try for a station, best first: the website's own icons (the biggest
/// first), the directory's picture, the usual home-screen icon's address, then the
/// website's share picture. `html` is the `homepage` page, if it could be had. Pictures
/// the apps can't draw (SVG, ICO) and ones the page says are small are left out.
pub fn candidates(homepage: Option<&str>, html: Option<&str>, favicon: Option<&str>) -> Vec<String> {
    let page = homepage.and_then(|h| Url::parse(h).ok()).filter(|u| matches!(u.scheme(), "http" | "https"));
    let mut all = Vec::new();
    if let (Some(page), Some(html)) = (&page, html) {
        all.extend(page_pictures(page, html));
    }
    if let Some(f) = favicon.and_then(|f| Url::parse(f.trim()).ok()) {
        all.push(Candidate { url: f.to_string(), source: Source::Directory, side: None });
    }
    if let Some(guess) = page.as_ref().and_then(|p| p.join("/apple-touch-icon.png").ok()) {
        all.push(Candidate { url: guess.to_string(), source: Source::Guess, side: Some(180) });
    }
    rank(all)
}

fn rank(mut all: Vec<Candidate>) -> Vec<String> {
    all.retain(|c| drawable(&c.url) && c.side.is_none_or(|s| s >= MIN_SIDE));
    // Bigger first within a source; one whose size isn't said after those that say.
    all.sort_by_key(|c| (c.source, std::cmp::Reverse(c.side.unwrap_or(0))));
    let mut out: Vec<String> = Vec::new();
    for c in all {
        if !out.contains(&c.url) {
            out.push(c.url);
        }
    }
    out.truncate(MAX_CANDIDATES);
    out
}

/// Whether the apps can decode it: PNG, JPEG or WebP. Pictures are seldom named for
/// what they are, so only the kinds that never are one of those are left out.
fn drawable(url: &str) -> bool {
    let Ok(u) = Url::parse(url) else { return false };
    let path = u.path().to_ascii_lowercase();
    matches!(u.scheme(), "http" | "https") && !path.ends_with(".svg") && !path.ends_with(".ico") && !path.ends_with(".gif")
}

/// The icons and share picture a page's `<head>` names.
fn page_pictures(page: &Url, html: &str) -> Vec<Candidate> {
    let mut out = Vec::new();
    let mut card_size = (None, None);
    let mut cards = Vec::new();
    for (tag, attrs) in tags(html) {
        let get = |k: &str| attrs.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        match tag.as_str() {
            "link" => {
                let rel = get("rel").unwrap_or_default().to_ascii_lowercase();
                let Some(href) = get("href").and_then(|h| page.join(h.trim()).ok()) else { continue };
                let kind = get("type").unwrap_or_default().to_ascii_lowercase();
                if kind.contains("svg") || (kind.contains("icon") && kind != "image/png") {
                    continue;
                }
                let tokens: Vec<&str> = rel.split_ascii_whitespace().collect();
                let touch = tokens.iter().any(|t| t.starts_with("apple-touch-icon"));
                // Some sites name their big icons after where they're for, as their rel.
                let named = tokens.iter().any(|t| t.starts_with("android-chrome") || t.starts_with("fluid-icon"));
                if !(touch || named || tokens.contains(&"icon")) {
                    continue;
                }
                // An apple-touch-icon is 180 px unless it says (what iPhones ask for).
                let side = get("sizes").and_then(side_of).or_else(|| side_of(href.path())).or(touch.then_some(180));
                // A tab's icon whose size isn't said is most likely 16 or 32 px.
                if side.is_none() && !touch && !named {
                    continue;
                }
                out.push(Candidate { url: href.to_string(), source: Source::Icon, side });
            }
            "meta" => {
                let key = get("property").or_else(|| get("name")).unwrap_or_default().to_ascii_lowercase();
                let content = get("content").unwrap_or_default();
                match key.as_str() {
                    "og:image" | "og:image:url" | "og:image:secure_url" | "twitter:image" => {
                        if let Ok(u) = page.join(content.trim()) {
                            cards.push(u.to_string());
                        }
                    }
                    "og:image:width" => card_size.0 = content.trim().parse::<u32>().ok(),
                    "og:image:height" => card_size.1 = content.trim().parse::<u32>().ok(),
                    _ => {}
                }
            }
            _ => {}
        }
    }
    // A share picture the page says is a banner is no logo.
    let card_side = match card_size {
        (Some(w), Some(h)) if !usable(w, h) => return out,
        (Some(w), Some(h)) => Some(w.min(h)),
        _ => None,
    };
    out.extend(cards.into_iter().map(|url| Candidate { url, source: Source::Card, side: card_side }));
    out
}

/// The smaller side of the biggest `NxN` in `sizes` (or a file name like
/// `android-chrome-512x512.png`), or none.
fn side_of(sizes: &str) -> Option<u32> {
    sizes
        .split(|c: char| !(c.is_ascii_digit() || c == 'x' || c == 'X'))
        .filter_map(|s| {
            let (w, h) = s.split_once(['x', 'X'])?;
            Some(w.parse::<u32>().ok()?.min(h.parse::<u32>().ok()?))
        })
        .max()
}

/// The `<link>` and `<meta>` tags in `html`, each with its attributes (names lowercased).
fn tags(html: &str) -> Vec<(String, Vec<(String, String)>)> {
    let mut out = Vec::new();
    let mut rest = html;
    while let Some(at) = rest.find('<') {
        rest = &rest[at + 1..];
        let name_end = rest.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(rest.len());
        let name = rest[..name_end].to_ascii_lowercase();
        if name == "body" {
            break;
        }
        if name != "link" && name != "meta" {
            continue;
        }
        let (attrs, after) = attributes(&rest[name_end..]);
        out.push((name, attrs));
        rest = after;
    }
    out
}

/// A tag's attributes, up to its `>`, and what follows it.
fn attributes(mut s: &str) -> (Vec<(String, String)>, &str) {
    let mut attrs = Vec::new();
    loop {
        s = s.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '/');
        if s.is_empty() || s.starts_with('>') {
            return (attrs, s.get(1..).unwrap_or_default());
        }
        let end = s.find(|c: char| c.is_ascii_whitespace() || c == '=' || c == '>' || c == '/').unwrap_or(s.len()).max(1);
        let name = s[..end].to_ascii_lowercase();
        s = s[end..].trim_start();
        let mut value = String::new();
        if let Some(v) = s.strip_prefix('=') {
            let v = v.trim_start();
            let (val, after) = match v.chars().next() {
                Some(q @ ('"' | '\'')) => match v[1..].find(q) {
                    Some(close) => (&v[1..1 + close], &v[close + 2..]),
                    None => (&v[1..], ""),
                },
                _ => {
                    let e = v.find(|c: char| c.is_ascii_whitespace() || c == '>').unwrap_or(v.len());
                    (&v[..e], &v[e..])
                }
            };
            value = unescape(val);
            s = after;
        }
        attrs.push((name, value));
    }
}

fn unescape(s: &str) -> String {
    s.replace("&amp;", "&").replace("&quot;", "\"").replace("&#39;", "'").replace("&#x2F;", "/")
}

#[cfg(test)]
mod tests {
    use super::*;

    const RINSE: &str = r#"<html><head>
        <link rel="android-chrome-512x512" href="/favicon/android-chrome-512x512.png"/>
        <link rel="apple-touch-icon" sizes="180x180" href="/favicon/apple-touch-icon.png"/>
        <link rel="icon" type="image/png" sizes="32x32" href="/favicon/favicon-32x32.png"/>
        <link rel="icon" type="image/png" sizes="16x16" href="/favicon/favicon-16x16.png"/>
        <link rel="shortcut icon" href="/favicon/favicon.ico"/>
        <meta property="og:image" content="https://www.rinse.fm/og-image.png"/>
        <meta property="og:image:width" content="1200"/><meta property="og:image:height" content="630"/>
        </head><body><link rel="icon" sizes="999x999" href="/not-in-head.png"></body></html>"#;

    #[test]
    fn the_biggest_icon_first_and_no_tab_icons_or_banners() {
        let got = candidates(Some("https://www.rinse.fm/"), Some(RINSE), None);
        assert_eq!(got, ["https://www.rinse.fm/favicon/android-chrome-512x512.png", "https://www.rinse.fm/favicon/apple-touch-icon.png", "https://www.rinse.fm/apple-touch-icon.png"]);
    }

    #[test]
    fn a_square_share_picture_is_the_last_resort_and_svg_never() {
        let html = r#"<meta property="og:image" content="https://cdn.example/blocks_600x600.png" data-x="">
            <meta property="og:image:width" content="600"><meta property="og:image:height" content="600">
            <link rel=icon href=/favicon.svg type="image/svg+xml">
            <link rel='apple-touch-icon' href='/favicon.svg'>
            <link rel="mask-icon" href="/pinned.svg" color="black">
            <link rel="icon" href="/favicon-16x16.png">"#;
        let got = candidates(Some("https://www.bbc.co.uk/6music"), Some(html), Some("https://img.example/logo.jpg"));
        assert_eq!(got, ["https://img.example/logo.jpg", "https://www.bbc.co.uk/apple-touch-icon.png", "https://cdn.example/blocks_600x600.png"]);
    }

    #[test]
    fn the_directory_picture_alone_when_there_is_no_website() {
        assert_eq!(candidates(None, None, Some("https://img.example/logo.png")), ["https://img.example/logo.png"]);
        assert_eq!(candidates(None, None, Some("https://img.example/favicon.ico")), Vec::<String>::new());
        assert!(candidates(None, None, None).is_empty(), "nothing to try: the tile stays");
    }

    #[test]
    fn a_page_that_fails_still_offers_the_usual_icon() {
        assert_eq!(candidates(Some("https://www.nts.live/schedule"), None, None), ["https://www.nts.live/apple-touch-icon.png"]);
    }

    #[test]
    fn only_square_enough_pictures_of_some_size_are_logos() {
        assert!(usable(180, 180));
        assert!(usable(600, 400));
        assert!(!usable(32, 32), "a tab's favicon");
        assert!(!usable(1200, 630), "a banner");
        assert!(!usable(0, 0));
    }

    #[test]
    fn the_directory_listing_of_the_same_stream_wins_over_the_same_name() {
        let rows: Vec<serde_json::Value> = serde_json::from_str(
            r#"[
                {"name":"NTS 2","url":"https://elsewhere/stream","favicon":"https://elsewhere/logo.png","homepage":"https://elsewhere/","votes":900},
                {"name":"NTS Radio 2","url":"http://stream-relay-geo.ntslive.net/stream2/","url_resolved":"","favicon":"http://www.nts.live/apple-touch-icon.png","homepage":"http://www.nts.live/","votes":3},
                {"name":"NTS Radio 2 (low)","url":"https://STREAM-relay-geo.ntslive.net/stream2","favicon":"","homepage":"https://www.nts.live/","votes":2}
            ]"#,
        )
        .unwrap();
        let got = lead(&rows, "https://stream-relay-geo.ntslive.net/stream2", "NTS 2").unwrap();
        assert_eq!(got, Lead { favicon: Some("http://www.nts.live/apple-touch-icon.png".into()), homepage: Some("http://www.nts.live/".into()) });
        let by_name = lead(&rows, "https://other/stream", "nts 2").unwrap();
        assert_eq!(by_name.homepage.as_deref(), Some("https://elsewhere/"));
        assert_eq!(lead(&rows, "https://other/stream", "Kiosk"), None);
        let bare: Vec<serde_json::Value> = serde_json::from_str(r#"[{"name":"Kiosk","url":"https://k/s","favicon":"","homepage":""}]"#).unwrap();
        assert_eq!(lead(&bare, "https://k/s", "Kiosk"), None, "a listing that leads nowhere");
    }

    #[test]
    fn asks_by_address_both_ways_then_by_name() {
        let got = lookups("https://admin.stream.rinse.fm/proxy/rinse_uk/stream", "Rinse FM");
        assert_eq!(
            got,
            [
                "https://all.api.radio-browser.info/json/stations/byurl?url=https%3A%2F%2Fadmin.stream.rinse.fm%2Fproxy%2Frinse_uk%2Fstream",
                "https://all.api.radio-browser.info/json/stations/byurl?url=http%3A%2F%2Fadmin.stream.rinse.fm%2Fproxy%2Frinse_uk%2Fstream",
                "https://all.api.radio-browser.info/json/stations/search?name=Rinse+FM&limit=20&order=votes&reverse=true",
            ]
        );
        assert!(lookups("not a url", " ").is_empty());
    }
}
