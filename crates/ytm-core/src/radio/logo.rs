//! Station logos: which picture stands for a station, for one the user added. The
//! station directory (radio-browser.info) knows most stations' websites and often a
//! picture, which is the one the station chose for listings, so it's tried first; then the
//! website's own icons. Nothing here goes online: each app fetches what [`lookups`] and
//! [`candidates`] name within [`MAX_BYTES`], [`MAX_REDIRECTS`] and [`DEADLINE_SECS`], and
//! keeps the first picture [`usable`] says is good enough, at most [`KEPT_SIDE`] a side.
//! Only definite misses, each from the site asked ([`gone`], [`no_picture_gone`],
//! [`too_big_gone`], or a picture that isn't a logo), settle on none, and only when the
//! station's own website answered for itself ([`page_answered`]); a failure that may pass
//! is asked again after [`retry_after`]. A Wi-Fi sign-in page put in the way (by a
//! redirect, or a proxy) is one that may pass, and so is a redirect that can't be followed
//! (round and round, past [`MAX_REDIRECTS`], or off the web). The presets come with theirs
//! (see `presets`).

use url::Url;

/// A picture smaller than this on either side is a browser tab's favicon, blurry on a tile.
pub const MIN_SIDE: u32 = 64;
/// Wider (or taller) than this is a banner or a photo, not a logo.
const MAX_ASPECT: f32 = 1.6;
/// A picture bigger than this on either side isn't decoded: 64 MB of pixels at this size.
pub const MAX_SIDE: u32 = 4096;
/// A logo is kept (on disk, and decoded) at most this big a side: sharp on the biggest
/// tile, a phone's Now Playing at 3x.
pub const KEPT_SIDE: u32 = 1024;
/// A picture's download stops here, and the picture is no logo: they're a few hundred KB.
pub const MAX_BYTES: usize = 2 << 20;
/// A web page is read this far: only its `<head>` matters, which comes first.
pub const MAX_PAGE_BYTES: usize = 1 << 20;
/// A directory answer is read this far.
pub const MAX_ANSWER_BYTES: usize = 4 << 20;
/// Redirects followed for one download, each only to `http` or `https`.
pub const MAX_REDIRECTS: usize = 5;
/// The longest one download may take, from asking to its last byte.
pub const DEADLINE_SECS: u64 = 15;
/// How many pictures are worth trying before giving up.
const MAX_CANDIDATES: usize = 5;

/// Whether a picture `width` × `height` px is good enough to be a station's logo, and
/// small enough to decode.
pub fn usable(width: u32, height: u32) -> bool {
    let (short, long) = (width.min(height), width.max(height));
    short >= MIN_SIDE && long <= MAX_SIDE && long as f32 <= short as f32 * MAX_ASPECT
}

/// Whether an answer with HTTP `status` says the picture (or page) asked for at `asked`
/// isn't there to be had, so asking again won't help: a client error from `asked`'s own
/// site (`answered` is where its redirects ended), apart from those that mean "sign in"
/// (401, 407) or "not now" (408, 425, 429). One from another site, a sign-in page's or a
/// proxy's, may pass once signed in.
pub fn gone(status: u16, asked: &str, answered: &str) -> bool {
    (400..500).contains(&status) && !matches!(status, 401 | 407 | 408 | 425 | 429) && same_site(asked, answered)
}

/// Whether an answer that's no picture at all (a page, say) says for sure that there's no
/// logo at `asked`: only when it came from there, not by way of a redirect, which may
/// have led to a sign-in page. A picture that isn't a logo (too small, say) is a miss
/// wherever it came from: a sign-in page isn't a picture.
pub fn no_picture_gone(asked: &str, answered: &str) -> bool {
    matches!((Url::parse(asked), Url::parse(answered)), (Ok(a), Ok(b)) if a == b)
}

/// Whether a download stopped at its cap ([`MAX_BYTES`], say) says for sure that what's at
/// `asked` is too big to be a logo: only when `asked`'s own site answered (`answered` is
/// where its redirects ended), and not with a web page (`content_type`, as it said). A page
/// that big, or anything from another site, may be a sign-in page in the way.
pub fn too_big_gone(asked: &str, answered: &str, content_type: Option<&str>) -> bool {
    same_site(asked, answered) && !content_type.is_some_and(is_page)
}

/// Whether the station's website answered for itself when its `homepage` was asked for:
/// `answered`, where the redirects ended, is on the same site. If not (a Wi-Fi sign-in page
/// in the way, most likely), the page isn't the station's, so its pictures aren't tried,
/// and a look that finds no logo can't say there's none: it's asked again later, even if
/// every other picture was a sure miss.
pub fn page_answered(homepage: &str, answered: &str) -> bool {
    same_site(homepage, answered)
}

/// Whether `b` is `a`'s site: the same host, give or take a leading `www.`, and port, over
/// `http` or `https`. A site that moves itself to `https` or `www.` is still itself; a
/// sign-in page in the way is on a host of its own.
fn same_site(a: &str, b: &str) -> bool {
    let site = |u: &str| {
        let u = Url::parse(u).ok().filter(|u| matches!(u.scheme(), "http" | "https"))?;
        let host = u.host_str()?;
        Some((host.strip_prefix("www.").unwrap_or(host).to_owned(), u.port()))
    };
    matches!((site(a), site(b)), (Some(a), Some(b)) if a == b)
}

fn is_page(content_type: &str) -> bool {
    let kind = content_type.split(';').next().unwrap_or_default().trim();
    kind.eq_ignore_ascii_case("text/html") || kind.eq_ignore_ascii_case("application/xhtml+xml")
}

/// How long to wait, in seconds, before looking again for a logo whose last look failed in
/// a way that may pass (offline, a timeout, a server error), after `attempt` such looks
/// (from 1): none once a run has tried enough, and the next launch tries again.
pub fn retry_after(attempt: u32) -> Option<u64> {
    [60, 10 * 60, 60 * 60].get(attempt.checked_sub(1)? as usize).copied()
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
    /// The directory's picture for the station, the one it chose to be listed with.
    Directory,
    /// The website's own icon for home screens and tabs, at least [`MIN_SIDE`].
    Icon,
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

/// The pictures to try for a station, best first: the directory's picture, the website's
/// own icons (the biggest first), the usual home-screen icon's address, then the
/// website's share picture. `html` is the `homepage` page, if it could be had, and then
/// `homepage` is where it came from (where its redirects ended), so the addresses it gives
/// are read as a browser reads them. Pictures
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

/// The icons and share picture a page's `<head>` names, read from `page`'s address (or
/// the one its `<base href>` gives).
fn page_pictures(page: &Url, html: &str) -> Vec<Candidate> {
    let mut out = Vec::new();
    let mut card_size = (None, None);
    let mut cards = Vec::new();
    let tags = tags(html);
    let base = tags.iter().filter(|(tag, _)| tag == "base").find_map(|(_, attrs)| attrs.iter().find(|(n, _)| n == "href"));
    let based = base.and_then(|(_, href)| page.join(href.trim()).ok()).filter(|b| matches!(b.scheme(), "http" | "https"));
    let page = based.as_ref().unwrap_or(page);
    for (tag, attrs) in tags.iter() {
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

/// The `<base>`, `<link>` and `<meta>` tags in `html`, each with its attributes (names
/// lowercased), as a browser would apply them. Every tag's attributes are read past, quotes
/// and all, so what's in a value is never taken for markup. What's in a comment (`<!-- …
/// -->`, to its first `-->`, or the page's end if it has none) isn't the page's; nor is
/// what a `<script>`, `<style>`, `<title>` or `<textarea>` holds, as far as its own closing
/// tag; nor what's in a `<template>`, which a browser leaves inert.
fn tags(html: &str) -> Vec<(String, Vec<(String, String)>)> {
    let mut out = Vec::new();
    let mut rest = html;
    // How many `<template>`s deep.
    let mut inert = 0usize;
    while let Some(at) = rest.find('<') {
        rest = &rest[at + 1..];
        if let Some(comment) = rest.strip_prefix("!--") {
            // `<!-->` and `<!--->` end as soon as they begin.
            let end = ["->", ">"].iter().find_map(|e| comment.strip_prefix(e)).or_else(|| comment.find("-->").map(|e| &comment[e + 3..]));
            let Some(after) = end else { break };
            rest = after;
            continue;
        }
        if let Some(closing) = rest.strip_prefix('/') {
            if after_name(closing, "template").is_some() {
                inert = inert.saturating_sub(1);
            }
            continue;
        }
        if !rest.starts_with(|c: char| c.is_ascii_alphabetic()) {
            continue;
        }
        let name_end = rest.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(rest.len());
        let name = rest[..name_end].to_ascii_lowercase();
        let (attrs, after) = attributes(&rest[name_end..]);
        rest = after;
        match name.as_str() {
            "body" if inert == 0 => break,
            "template" => inert += 1,
            "script" | "style" | "title" | "textarea" => {
                let Some(after) = closed(rest, &name) else { break };
                rest = after;
            }
            "base" | "link" | "meta" if inert == 0 => out.push((name, attrs)),
            _ => {}
        }
    }
    out
}

/// What follows the first `</name` in `text` that closes a `name` tag (not `</names`, say).
fn closed<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    text.match_indices("</").find_map(|(at, _)| after_name(&text[at + 2..], name))
}

/// What follows `name` at the start of `tag`, if `tag` is named that: it ends there, at a
/// space, `/` or `>`. Any case.
fn after_name<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let after = tag.get(name.len()..)?;
    let ends = after.starts_with(|c: char| c.is_ascii_whitespace() || c == '/' || c == '>');
    (tag[..name.len()].eq_ignore_ascii_case(name) && ends).then_some(after)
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
    fn the_directory_picture_comes_before_the_websites_icons() {
        let got = candidates(Some("https://www.rinse.fm/"), Some(RINSE), Some("https://img.example/rinse.png"));
        assert_eq!(
            got,
            [
                "https://img.example/rinse.png",
                "https://www.rinse.fm/favicon/android-chrome-512x512.png",
                "https://www.rinse.fm/favicon/apple-touch-icon.png",
                "https://www.rinse.fm/apple-touch-icon.png",
            ]
        );
        // One the apps can't draw is passed over, for the website's.
        let ico = candidates(Some("https://www.rinse.fm/"), Some(RINSE), Some("https://www.rinse.fm/favicon.ico"));
        assert_eq!(ico[0], "https://www.rinse.fm/favicon/android-chrome-512x512.png");
    }

    #[test]
    fn only_client_errors_that_wont_pass_are_misses() {
        let at = "https://kexp.org/favicon.png";
        let gone = |status| gone(status, at, at);
        assert!(gone(404) && gone(403) && gone(410) && gone(400));
        assert!(!gone(408) && !gone(429), "not now");
        assert!(!gone(401) && !gone(407), "sign in first");
        assert!(!gone(500) && !gone(503) && !gone(200) && !gone(302));
        assert!(super::gone(404, at, "https://kexp.org/icons/logo.png"), "moved on its own site");
    }

    #[test]
    fn a_sign_in_page_in_the_way_is_no_miss() {
        let at = "https://kexp.org/favicon.png";
        // A Wi-Fi network's sign-in page, reached by a redirect.
        let portal = "http://login.hotspot.example/?from=kexp";
        assert!(!gone(403, at, portal) && !gone(404, at, portal), "its errors aren't the site's");
        assert!(!no_picture_gone(at, portal), "its page isn't the site's answer");
        assert!(!no_picture_gone(at, "https://kexp.org/welcome"), "nor any page a redirect led to");
        assert!(no_picture_gone(at, at), "the site's own page where its picture should be");
        assert!(!no_picture_gone(at, "not an address"));
        // The site moving itself to https, or to www., is still the site.
        assert!(gone(404, "http://kexp.org/favicon.png", "https://www.kexp.org/favicon.png"));
        assert!(!gone(404, at, "https://kexp.org:8443/favicon.png"), "another port");
        assert!(!gone(404, at, "https://kexp.org.hotspot.example/"), "another host");
    }

    #[test]
    fn an_icon_redirected_to_a_big_sign_in_page_is_no_miss() {
        let at = "https://kexp.org/favicon.png";
        let portal = "http://login.hotspot.example/?from=kexp";
        assert!(!too_big_gone(at, portal, Some("image/png")), "too big, but from elsewhere");
        assert!(!too_big_gone(at, portal, None));
        assert!(!too_big_gone(at, at, Some("text/html; charset=utf-8")), "a page that big, even its own");
        assert!(!too_big_gone(at, at, Some("Application/XHTML+XML")));
        assert!(too_big_gone(at, at, Some("image/png")), "its own picture, too big to be a logo");
        assert!(too_big_gone(at, at, None));
        assert!(too_big_gone(at, "https://www.kexp.org/icons/huge.png", Some("image/jpeg")), "moved on its own site");
    }

    #[test]
    fn a_homepage_redirected_to_a_sign_in_page_settles_nothing() {
        let home = "http://kexp.org/";
        assert!(!page_answered(home, "http://login.hotspot.example/?from=kexp"), "a sign-in page answered for it");
        assert!(!page_answered(home, "http://192.168.1.1/login"));
        assert!(page_answered(home, home));
        assert!(page_answered(home, "https://www.kexp.org/"), "it moved itself to https and www.");
        assert!(!page_answered(home, "not an address"));
    }

    #[test]
    fn looks_again_later_then_next_launch() {
        assert_eq!(retry_after(0), None);
        assert_eq!([1, 2, 3].map(retry_after), [Some(60), Some(600), Some(3600)]);
        assert_eq!(retry_after(4), None, "enough for one run");
    }

    #[test]
    fn a_pages_icons_are_read_from_where_it_came_from() {
        let html = r#"<head><link rel="icon" sizes="128x128" href="logo.png"></head>"#;
        // /station redirected here: its icon is beside it, not at the site's root.
        let moved = "https://kiosk.example/stations/kiosk/";
        assert_eq!(candidates(Some(moved), Some(html), None)[0], "https://kiosk.example/stations/kiosk/logo.png");
        let based = r#"<head><base href="/static/"><link rel="icon" sizes="128x128" href="logo.png"></head>"#;
        assert_eq!(candidates(Some(moved), Some(based), None)[0], "https://kiosk.example/static/logo.png", "as its <base> says");
        let odd = r#"<head><base href="javascript:void(0)"><link rel="icon" sizes="128x128" href="logo.png"></head>"#;
        assert_eq!(candidates(Some(moved), Some(odd), None)[0], "https://kiosk.example/stations/kiosk/logo.png", "a <base> off the web isn't");
    }

    #[test]
    fn whats_commented_out_isnt_the_pages() {
        let page = Some("https://kiosk.example/stations/kiosk/");
        let first = |html: &str| candidates(page, Some(html), None).into_iter().next();
        let icon = r#"<link rel="icon" sizes="128x128" href="logo.png">"#;
        let beside = Some("https://kiosk.example/stations/kiosk/logo.png".to_owned());
        assert_eq!(first(&format!("<head><!-- <base href='/old/'> -->{icon}</head>")), beside, "a commented-out <base>");
        assert_eq!(
            first(&format!(r#"<head><!-- <link rel="icon" sizes="512x512" href="/old.png"> -->{icon}</head>"#)),
            beside,
            "a commented-out icon"
        );
        assert_eq!(first(&format!("<head><!--><!---><base href='/static/'>{icon}</head>")).as_deref(), Some("https://kiosk.example/static/logo.png"), "comments that end as they begin");
        // A comment that never ends runs to the end of the page.
        assert_eq!(first(&format!("<head>{icon}<!-- <base href='/old/'> <link rel=\"icon\" sizes=\"512x512\" href=\"/old.png\">")), beside);
        assert_eq!(first(&format!("<head><!--{icon}")), Some("https://kiosk.example/apple-touch-icon.png".to_owned()), "only the usual icon");
        assert_eq!(first("<head><!--"), Some("https://kiosk.example/apple-touch-icon.png".to_owned()));
        assert_eq!(first("<head><!-"), Some("https://kiosk.example/apple-touch-icon.png".to_owned()));
        // "-->" in a tag's value is just part of it, and a comment ends at its first "-->".
        let arrow = r#"<link rel="icon" sizes="128x128" href="a-->b.png">"#;
        assert_eq!(first(&format!("<head>{arrow}</head>")).as_deref(), Some("https://kiosk.example/stations/kiosk/a--%3Eb.png"));
        assert_eq!(first(&format!("<head><!-- x --> {icon} --></head>")), beside);
        // Nor is what a script holds, a comment's start included.
        assert_eq!(first(&format!(r#"<head><script>var s = "<!--"; var b = "<base href='/old/'>";</SCRIPT>{icon}</head>"#)), beside);
        assert_eq!(first(&format!("<head><script>{icon}")), Some("https://kiosk.example/apple-touch-icon.png".to_owned()), "a script that never ends");
        // A script or style ends only at its own closing tag, of any case.
        assert_eq!(first(&format!(r#"<head><script>var s = "</scripture><!--";</script>{icon}</head>"#)), beside, "</scripture>");
        assert_eq!(first(&format!("<head><style>/* </stylesheet><!-- */</style>{icon}</head>")), beside, "</stylesheet>");
        assert_eq!(first(&format!("<head><script>a<b</SCRIPT >{icon}<script>x</script/>{icon}</head>")), beside);
        assert_eq!(first(&format!("<head><title>Kiosk <!-- live</title>{icon}</head>")), beside, "a title's text");
        // What's in any tag's quoted values is never markup.
        assert_eq!(first(&format!(r#"<html data-note="<!-- old"><head><div title='<!--'>{icon}</head>"#)), beside, "<!-- in a value");
        assert_eq!(first(&format!(r#"<head><script src="a</script><!--.js"></script>{icon}</head>"#)), beside);
        // A <template> is inert: its <base> and icons aren't the page's.
        let held = r#"<template><base href='/old/'><template></template><link rel="icon" sizes="512x512" href="/old.png"></template>"#;
        assert_eq!(first(&format!("<head>{held}{icon}</head>")), beside, "a template's");
        assert_eq!(first(&format!("<head><TEMPLATE><body></Template >{icon}</head>")), beside, "a template's <body> ends nothing");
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
        assert!(usable(4096, 4096));
        assert!(!usable(8000, 8000), "too big to decode");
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
