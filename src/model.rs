//! App-side data types, parsed from YouTube Music's responses in `ytm.rs`.

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Thumb {
    pub url: String,
    pub width: u32,
    pub height: u32,
}

impl Thumb {
    /// UV rect that shows a centred square of this image, trimming the letterboxing of
    /// 4:3 video thumbnails and the sides of 16:9 ones.
    pub fn square_uv(&self) -> egui::Rect {
        use egui::{pos2, Rect};
        let ratio = if self.height > 0 { self.width as f32 / self.height as f32 } else { 1.0 };
        if ratio > 1.6 {
            let w = 1.0 / ratio;
            Rect::from_min_max(pos2(0.5 - w / 2.0, 0.0), pos2(0.5 + w / 2.0, 1.0))
        } else if ratio > 1.2 {
            // 16:9 picture inside a 4:3 frame: content is the middle 75% vertically.
            let w = 0.75 / ratio;
            Rect::from_min_max(pos2(0.5 - w / 2.0, 0.125), pos2(0.5 + w / 2.0, 0.875))
        } else {
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))
        }
    }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Link {
    pub name: String,
    /// Browse id (artist channel / album) when the name is clickable.
    pub id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artists: Vec<Link>,
    pub album: Option<Link>,
    /// Seconds; unknown for some home-feed items until playback reports it.
    pub duration: Option<u32>,
    pub thumbs: Vec<Thumb>,
    pub track_nr: Option<u16>,
    /// Play count, as YouTube Music shows it on artist pages and in search.
    pub plays: Option<u64>,
    /// An official music video (not the song), which plays its song version instead
    /// when one is found and that's switched on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub music_video: bool,
    /// A video to show, not a song: an official music video or any other upload (a
    /// channel's own video of a song, a live performance).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub video: bool,
    /// Marked explicit (the "E" badge), which can be hidden.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub explicit: bool,
    /// The video this song stands in for: a video liked on YouTube shows in Liked Music
    /// as the song YouTube Music matched it to, and the like is the video's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stands_for: Option<String>,
    /// The first credited artist's name, where the credit is kept whole as shown ("Diplo
    /// & DJ Fresh": a song kept in the library, or handed over) and its link doesn't name
    /// them: what Go to Artist looks up without an id. It counts only while the credit
    /// starts with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_artist: Option<String>,
    /// One of the account's uploads, which has no artist page on YouTube Music to find.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub upload: bool,
}

impl Track {
    pub fn artist_line(&self) -> String {
        self.artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ")
    }

    /// Whether there's a video to show. Saved before `video` was, an official music video
    /// only says `music_video`.
    pub fn has_video(&self) -> bool {
        self.video || self.music_video
    }

    /// The first credited artist's id, if they're linked: never a later one's ("DJ Fresh &
    /// Diplo" with only Diplo linked is no id, not Diplo's).
    pub fn first_artist_id(&self) -> Option<&str> {
        self.artists.first()?.id.as_deref()
    }

    /// The first credited artist's name, where it's known: the one kept beside a whole
    /// credit while the credit starts with it, else the first link's of a credit read with
    /// its links (its names are each one artist's). A credit kept without either, split at
    /// its commas, doesn't say.
    pub fn first_artist_name(&self) -> Option<&str> {
        let kept = self.first_artist.as_deref().filter(|f| ytm_core::library_db::credit_starts_with(&self.artist_line(), f));
        kept.or_else(|| self.artists.iter().any(|a| a.id.is_some()).then(|| self.artists[0].name.as_str()))
    }

    /// One of the account's uploads: marked so where it was read, or with its artist or
    /// album linked to an uploads page. The library keeps it as one, and it has no YouTube
    /// Music artist page to find.
    pub fn is_upload(&self) -> bool {
        self.upload || self.artists.iter().chain(&self.album).filter_map(|l| l.id.as_deref()).any(crate::ytm::uploaded)
    }

    /// One of the account's uploads as far as the app knows: by this track (`is_upload`), or
    /// by its video, read as an upload elsewhere and still deletable as one, though this copy
    /// of it (a playlist's row) has no uploads pages' links.
    pub fn known_upload(&self) -> bool {
        self.is_upload() || crate::ytm::upload_entity(&self.id).is_some()
    }

    /// One of the account's uploads, or a file here: neither has a YouTube Music artist page
    /// to look for by name.
    pub fn uploaded_or_local(&self) -> bool {
        self.known_upload() || !crate::jam::is_video_id(&self.id)
    }
}

/// Smallest thumbnail at least `min_px` wide (falls back to the largest).
pub fn pick_thumb(thumbs: &[Thumb], min_px: u32) -> Option<&Thumb> {
    thumbs.iter().filter(|t| t.width >= min_px).min_by_key(|t| t.width).or_else(|| thumbs.iter().max_by_key(|t| t.width))
}

/// The square region of a `w × h` image that [`Thumb::square_uv`] shows, as
/// `(x, y, side)` in pixels: `None` when the image already is that square (or close
/// enough that nothing shows). Image work that doesn't run through a texture's UV —
/// the backdrop's colours — crops with this first, so what it reads matches the
/// sleeve the sleeve crops in flight.
pub fn square_crop_px(w: u32, h: u32) -> Option<(u32, u32, u32)> {
    let ratio = if h > 0 { w as f32 / h as f32 } else { 1.0 };
    let side = if ratio > 1.6 {
        // A 16:9 picture: its middle square, the sides off.
        h
    } else if ratio > 1.2 {
        // 16:9 picture inside a 4:3 frame: content is the middle 75% vertically.
        (h as f32 * 0.75) as u32
    } else {
        return None;
    };
    Some(((w - side) / 2, (h - side) / 2, side.max(1)))
}

pub fn pick(thumbs: &[Thumb], min_px: u32) -> Option<&str> {
    pick_thumb(thumbs, min_px).map(|t| t.url.as_str())
}

/// A YouTube video thumbnail's largest size (1280×720), for one listed smaller. Not every
/// video has one that big: it fails to load, and the one listed stays.
pub fn ytimg_max(url: &str) -> Option<String> {
    let id = url.split_once("i.ytimg.com/vi/")?.1.split('/').next().filter(|id| !id.is_empty())?;
    Some(format!("https://i.ytimg.com/vi/{id}/maxresdefault.jpg"))
}

/// Ask Google's image CDN for a specific size (`=w226-h226…` / `=s120` suffixes), so
/// thumbnails are sharp at the size drawn without downloading huge originals.
pub fn sized(url: &str, px: u32) -> String {
    if (url.contains("googleusercontent.com") || url.contains("ggpht.com"))
        && let Some(i) = url.rfind('=')
    {
        // A square one that asked to be cropped to fill (`-p`, `-c`; artist photos are
        // often portrait) keeps that, or it comes back its own shape and is drawn
        // stretched into the square.
        let crop = square_crop(&url[i + 1..]);
        return format!("{}=w{px}-h{px}{}-l90-rj", &url[..i], if crop { "-p" } else { "" });
    }
    url.to_owned()
}

/// Whether image options like `w120-h120-p-l90-rj` or `s120-c-k-no` ask for a square crop.
fn square_crop(opts: &str) -> bool {
    let parts: Vec<&str> = opts.split('-').collect();
    if !parts.iter().any(|p| *p == "p" || *p == "c") {
        return false;
    }
    let num = |prefix: char| parts.iter().find_map(|p| p.strip_prefix(prefix)?.parse::<u32>().ok());
    parts.iter().any(|p| p.strip_prefix('s').is_some_and(|n| n.parse::<u32>().is_ok())) || matches!((num('w'), num('h')), (Some(w), Some(h)) if w == h)
}

/// A release card's subtitle in the order a cut-off end loses least: its kind, its year,
/// then the rest, its artists ("Album • 2025 • Charli XCX", where YouTube Music writes
/// "Album • Charli XCX • 2025" and a long name hid the year). On an artist's page `own`,
/// their name, goes, and so does the kind when `heading`, the shelf's, is that kind's one
/// word ("2025" under Albums; "Single • 2025" under Singles & EPs, which holds two kinds).
/// The first part is the kind unless it's a year or an artist the card links.
pub fn release_subtitle(subtitle: &str, links: &[Link], own: Option<&str>, heading: Option<&str>) -> String {
    let fold = |s: &str| s.to_lowercase();
    let is_own = |s: &str| own.is_some_and(|o| fold(o) == fold(s));
    let year = |s: &str| s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit());
    let parts: Vec<&str> = subtitle.split(" • ").map(str::trim).filter(|s| !s.is_empty()).collect();
    let kind = parts.first().copied().filter(|&k| !year(k) && !is_own(k) && !links.iter().any(|l| l.name == k));
    let said = |k: &str| heading.map(str::trim).is_some_and(|h| !h.contains(char::is_whitespace) && fold(h).starts_with(&fold(k)));
    let rest = &parts[usize::from(kind.is_some())..];
    let years = rest.iter().copied().filter(|&p| year(p));
    let others = rest.iter().copied().filter(|&p| !year(p) && !is_own(p));
    kind.filter(|&k| !said(k)).into_iter().chain(years).chain(others).collect::<Vec<_>>().join(" • ")
}

#[cfg(test)]
mod release_subtitle_tests {
    use super::{Link, release_subtitle};

    #[test]
    fn a_release_subtitle_keeps_its_year_and_drops_what_its_place_says() {
        let charli = [Link { name: "Charli XCX".into(), id: Some("UCI4YNnmHjXFaaKvfdmpWvJQ".into()) }];
        let sub = |s: &str, own: Option<&str>, heading: Option<&str>| release_subtitle(s, &charli, own, heading);
        // Elsewhere: kind, year, then artists, so a cut-off end takes the artist.
        assert_eq!(sub("Album • Charli XCX • 2025", None, None), "Album • 2025 • Charli XCX");
        assert_eq!(sub("Album • Charli XCX & Troye Sivan • 2025", None, None), "Album • 2025 • Charli XCX & Troye Sivan");
        assert_eq!(sub("Album • Charli XCX", None, None), "Album • Charli XCX");
        assert_eq!(sub("Charli XCX • 2025", None, None), "2025 • Charli XCX");
        assert_eq!(sub("Album • 2025 • Charli XCX", None, None), "Album • 2025 • Charli XCX", "as it is already");
        // On their page: not their name, nor the kind its heading names alone.
        assert_eq!(sub("Album • Charli XCX • 2025", Some("Charli XCX"), Some("Albums")), "2025");
        assert_eq!(sub("Single • Charli xcx • 2026", Some("Charli XCX"), Some("Singles")), "2026");
        assert_eq!(sub("Single • Charli XCX • 2026", Some("Charli XCX"), Some("Singles & EPs")), "Single • 2026");
        assert_eq!(sub("EP • Charli XCX • 2023", Some("Charli XCX"), Some("Singles & EPs")), "EP • 2023");
        assert_eq!(sub("Álbum • Charli XCX • 2025", Some("Charli XCX"), Some("Álbumes")), "2025", "in another language");
        assert_eq!(sub("Album • Charli XCX & Troye Sivan • 2025", Some("Charli XCX"), Some("Albums")), "2025 • Charli XCX & Troye Sivan");
        // Applied twice, the same.
        let once = sub("Single • Charli XCX • 2026", Some("Charli XCX"), Some("Singles & EPs"));
        assert_eq!(sub(&once, None, None), once);
        assert_eq!(sub("2026", None, None), "2026");
    }
}

#[cfg(test)]
mod sized_tests {
    use super::{sized, ytimg_max};

    #[test]
    fn a_video_thumbnail_has_a_biggest_size() {
        let listed = "https://i.ytimg.com/vi/3JBKp0YbSEc/hq720.jpg?sqp=-oaymwEKCNUGEN8DIABIWg&rs=AMzJL3mWm";
        assert_eq!(ytimg_max(listed).as_deref(), Some("https://i.ytimg.com/vi/3JBKp0YbSEc/maxresdefault.jpg"));
        assert_eq!(ytimg_max("https://lh3.googleusercontent.com/abc=w544-h544"), None);
    }

    #[test]
    fn square_crops_stay_cropped() {
        let base = "https://yt3.ggpht.com/abc";
        assert_eq!(sized(&format!("{base}=w120-h120-p-l90-rj"), 544), format!("{base}=w544-h544-p-l90-rj"));
        assert_eq!(sized(&format!("{base}=s88-c-k-c0x00ffffff-no-rj"), 544), format!("{base}=w544-h544-p-l90-rj"));
        // Album art doesn't ask, and a wide banner isn't squared.
        assert_eq!(sized("https://lh3.googleusercontent.com/x=w120-h120-l90-rj", 544), "https://lh3.googleusercontent.com/x=w544-h544-l90-rj");
        assert_eq!(sized("https://lh3.googleusercontent.com/x=w1440-h600-p-l90-rj", 544), "https://lh3.googleusercontent.com/x=w544-h544-l90-rj");
    }
}

/// What a card or shelf item opens.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Target {
    Song(Track),
    Album(String),
    Playlist(String),
    Artist(String),
    SmartSeries(String),
    /// An album list (kept here), by its id.
    AlbumList(String),
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum CoverKind {
    #[default]
    Image,
    Mosaic(Vec<String>),
}

impl CoverKind {
    fn is_image(&self) -> bool {
        matches!(self, Self::Image)
    }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Card {
    pub title: String,
    pub subtitle: String,
    pub thumbs: Vec<Thumb>,
    #[serde(default, skip_serializing_if = "CoverKind::is_image")]
    pub cover_kind: CoverKind,
    pub target: Target,
    /// Artists are shown as circles.
    pub round: bool,
    /// Artists named in the subtitle; clicking one opens their page.
    pub links: Vec<Link>,
    /// A song card's album, from its menu: the card's own text doesn't name it, so its
    /// song doesn't have it (an album without a name would show blank wherever it went).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ShelfKind {
    /// Square/round cards in one horizontal row.
    Cards(Vec<Card>),
    /// Song rows laid out in columns of `rows` (Quick picks).
    Songs { tracks: Vec<Track>, rows: usize },
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Shelf {
    pub title: String,
    /// Small line above the title ("GRAPE JUICE" on Listen again).
    pub strapline: Option<String>,
    pub strap_thumb: Option<String>,
    /// Listen again: its thumbnail is the account's own channel. Told by that, not the
    /// title, which comes in the language asked for.
    #[serde(default)]
    pub own: bool,
    pub kind: ShelfKind,
}

/// Which of Home's shelves is Quick picks: by its title in English (`hl`, Settings › Song
/// info), and in another language ("Schnellauswahl", "曲のミックス") as the first shelf of song rows.
pub fn quick_picks(shelves: &[Shelf], hl: &str) -> Option<usize> {
    let rows = |s: &Shelf| matches!(s.kind, ShelfKind::Songs { .. });
    if hl == crate::locale::ENGLISH.hl {
        return shelves.iter().position(|s| s.title == "Quick picks");
    }
    shelves.iter().position(rows)
}

#[cfg(test)]
mod quick_picks_tests {
    use super::{quick_picks, Shelf, ShelfKind};

    fn shelf(title: &str, songs: bool) -> Shelf {
        let kind = if songs { ShelfKind::Songs { tracks: vec![], rows: 4 } } else { ShelfKind::Cards(vec![]) };
        Shelf { title: title.into(), strapline: None, strap_thumb: None, own: false, kind }
    }

    #[test]
    fn quick_picks_by_title_or_else_the_first_song_rows() {
        assert_eq!(quick_picks(&[shelf("Listen again", false), shelf("Covers", true), shelf("Quick picks", true)], "en"), Some(2));
        // In English, song rows by another name aren't it.
        assert_eq!(quick_picks(&[shelf("Listen again", false), shelf("Covers", true)], "en"), None);
        assert_eq!(quick_picks(&[shelf("もう一度聴く", false), shelf("曲のミックス", true), shelf("カバー", true)], "ja"), Some(1));
        assert_eq!(quick_picks(&[shelf("Mixed for you", false)], "ja"), None);
    }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Chip {
    pub title: String,
    /// Browse params selecting this mood; `None` clears the filter.
    pub params: Option<String>,
    pub selected: bool,
}
