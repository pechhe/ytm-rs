//! Track title/artist normalization, catalogue-code extraction, and comparison keys.
//!
//! Shared between desktop `ytm-rs` (including Grab and Spotify Transfer) and native iOS
//! so messy YouTube/label uploads like:
//!   title:  "Wallace - Tokyo Street [MULEMUSIQ288]"
//!   artist: "Electronic Love Collective"
//! normalize cleanly into:
//!   title:  "Tokyo Street"
//!   artist: "Wallace"
//!   catalog_number: Some("MULEMUSIQ288")
//! while keeping legitimate musical qualifiers like `(Dub Mix)` or `(feat. X)` intact.

use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

const NOISE_SEGMENTS: &[&str] = &[
    "official video",
    "official audio",
    "official music video",
    "music video",
    "official lyric video",
    "lyric video",
    "lyrics",
    "audio",
    "video",
    "visualizer",
    "visualiser",
    "4k remaster",
    "4k",
    "hd",
    "hq",
    "remastered",
    "remaster",
    "premiere",
    "vinyl rip",
    "vinyl only",
    "free download",
    "free dl",
    "full track",
    "full length",
    "out now",
    "promo",
];

/// Keywords inside brackets/parens that indicate a genuine musical version or credit
/// and must NEVER be stripped as a catalogue code or noise tag.
const MUSICAL_QUALIFIERS: &[&str] = &[
    "mix",
    "remix",
    "dub",
    "edit",
    "version",
    "live",
    "acoustic",
    "instrumental",
    "acapella",
    "a cappella",
    "feat",
    "ft.",
    "ft ",
    "radio",
    "extended",
    "club",
    "vip",
    "rework",
    "bootleg",
    "demo",
    "session",
    "unplugged",
    "orchestral",
    "mono",
    "stereo",
    "part ",
    "pt.",
    "pt ",
    "vol.",
    "vol ",
];

const TRAILING_ARTIST_NOISE_SEGMENTS: &[&str] = &["official", "audio", "video", "hd", "hq"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DerivedTrackInfo {
    pub artist: Option<String>,
    pub track: String,
    pub cleaned_title: String,
    pub uploader_hint: Option<String>,
    pub catalog_number: Option<String>,
}

/// Cleaned display metadata derived automatically from raw YouTube / upload strings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormalizedTrack {
    pub title: String,
    pub artist: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_number: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uploader_channel: Option<String>,
    pub changed: bool,
}

/// NFKD diacritic-stripped lowercase comparison key used for release matching and
/// album-vs-title equality checks.
pub fn normalise_for_compare(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut last_space = true;
    for ch in value.nfkd() {
        if is_combining_mark(ch) {
            continue;
        }
        if ch == '&' {
            if !last_space {
                out.push(' ');
            }
            out.push_str("and ");
            last_space = true;
            continue;
        }
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            out.push(lower);
            last_space = false;
        } else if !last_space {
            out.push(' ');
            last_space = true;
        }
    }
    out.trim().to_owned()
}

fn is_combining_mark(ch: char) -> bool {
    matches!(
        ch as u32,
        0x0300..=0x036F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x20D0..=0x20FF
            | 0xFE20..=0xFE2F
    )
}

/// Sanitize a track/album name for filesystem paths (cross-platform safe, capped at 180 chars).
pub fn safe_filename(value: &str) -> String {
    let filtered: String = value
        .chars()
        .filter(|&c| !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') && !c.is_control())
        .collect();
    let collapsed = collapse_spaces(&filtered);
    collapsed.chars().take(180).collect()
}

fn collapse_spaces(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn has_musical_qualifier(lower: &str) -> bool {
    MUSICAL_QUALIFIERS.iter().any(|q| lower.contains(q))
}

/// Heuristic: does a bracketed token like `MULEMUSIQ288`, `PERLON 112`, `KDJ-45`,
/// `OSTGUT 042`, `R&S1502`, or `TRESOR288` look like a record-label catalogue code?
pub fn looks_like_catalog_code(inside: &str) -> bool {
    let trimmed = inside.trim();
    if trimmed.len() < 3 || trimmed.len() > 28 {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if has_musical_qualifier(&lower) {
        return false;
    }
    // Reject pure years like "1994" or "2023" or "12\"" or "7\"".
    if trimmed.chars().all(|c| c.is_ascii_digit() || c == '"') {
        return false;
    }
    // At most 3 whitespace-separated parts (e.g. "MULE MUSIQ 288" or "MULEMUSIQ288").
    let parts: Vec<&str> = trimmed.split_whitespace().collect();
    if parts.is_empty() || parts.len() > 3 {
        return false;
    }
    let letters = trimmed.chars().filter(|c| c.is_ascii_alphabetic()).count();
    let digits = trimmed.chars().filter(|c| c.is_ascii_digit()).count();
    if letters < 2 || digits == 0 {
        return false;
    }
    // All characters must be typical catalogue-code characters.
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.' | '&' | '/'))
    {
        return false;
    }
    // Must end in a digit (or digit + single side letter like "012A") or have a digit-only final token,
    // and avoid plain year tags like "Warp 1998" unless all-caps or hyphenated/joined like "WARP1998".
    let last = parts.last().copied().unwrap_or("");
    let last_is_year = last.len() == 4
        && last.chars().all(|c| c.is_ascii_digit())
        && matches!(last.parse::<u32>(), Ok(1950..=2035));
    if last_is_year && parts.len() > 1 {
        return false;
    }
    last.chars().last().is_some_and(|c| c.is_ascii_digit())
        || (last.len() >= 2
            && last.chars().rev().nth(1).is_some_and(|c| c.is_ascii_digit())
            && last.chars().last().is_some_and(|c| c.is_ascii_alphabetic()))
}

fn strip_bracketed_noise_and_catalog(
    value: &str,
    open: char,
    close: char,
    allow_catalog: bool,
    catalog_out: &mut Option<String>,
) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find(open) {
        out.push_str(&rest[..start]);
        let after_open = &rest[start + open.len_utf8()..];
        if let Some(end) = after_open.find(close) {
            let inside = &after_open[..end];
            let lower = inside.to_ascii_lowercase();
            let is_noise = !has_musical_qualifier(&lower)
                && NOISE_SEGMENTS.iter().any(|noise| lower.contains(noise));
            let is_cat = allow_catalog && looks_like_catalog_code(inside);
            if is_cat {
                if catalog_out.is_none() {
                    *catalog_out = Some(collapse_spaces(inside.trim()));
                }
                out.push(' ');
            } else if is_noise {
                out.push(' ');
            } else {
                out.push(open);
                out.push_str(inside);
                out.push(close);
            }
            rest = &after_open[end + close.len_utf8()..];
        } else {
            out.push(open);
            rest = after_open;
            break;
        }
    }
    out.push_str(rest);
    out
}

fn strip_known_noise_with_catalog(value: &str) -> (String, Option<String>) {
    let mut catalog = None;
    let s = strip_bracketed_noise_and_catalog(value, '[', ']', true, &mut catalog);
    // Parentheses can hold noise tags like "(Official Audio)" or "(MULEMUSIQ288)" at end.
    let s = strip_bracketed_noise_and_catalog(&s, '(', ')', false, &mut catalog);
    (collapse_spaces(&s), catalog)
}

fn clean_uploader(value: Option<&str>) -> Option<String> {
    let raw = value?.trim();
    if raw.is_empty() {
        return None;
    }
    let mut s = raw.to_owned();
    if let Some(pos) = s.to_ascii_lowercase().rfind("- topic") {
        let prefix = s[..pos].trim_end();
        let suffix = s[pos + "- topic".len()..].trim();
        if suffix.is_empty() {
            s = prefix.to_owned();
        }
    }
    if s.to_ascii_lowercase().ends_with("vevo") && s.len() > 4 {
        s.truncate(s.len() - 4);
    }
    let words: Vec<&str> = s
        .split_whitespace()
        .filter(|w| !w.eq_ignore_ascii_case("official"))
        .collect();
    let cleaned = words.join(" ").trim().to_owned();
    (!cleaned.is_empty()).then_some(cleaned)
}

fn trim_decorative(value: &str) -> &str {
    value.trim_matches(|c: char| !c.is_alphanumeric() && !matches!(c, ')' | ']' | '?' | '!'))
}

fn clean_artist_segment(value: &str) -> String {
    let mut out = collapse_spaces(trim_decorative(value));
    for noise in TRAILING_ARTIST_NOISE_SEGMENTS {
        let lower = out.to_ascii_lowercase();
        if lower == *noise {
            out.clear();
            break;
        }
        let suffix = format!(" {noise}");
        if lower.ends_with(&suffix) {
            out.truncate(out.len() - suffix.len());
            out = out.trim().to_owned();
        }
    }
    out
}

fn clean_track_segment(value: &str) -> String {
    collapse_spaces(trim_decorative(value))
}

fn split_title_segments(value: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut current = String::new();
    let chars: Vec<char> = value.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if i + 2 < chars.len()
            && chars[i].is_whitespace()
            && matches!(chars[i + 1], '-' | '\u{2013}' | '\u{2014}')
            && chars[i + 2].is_whitespace()
        {
            let trimmed = current.trim();
            if !trimmed.is_empty() {
                segments.push(trimmed.to_owned());
            }
            current.clear();
            i += 3;
            continue;
        }
        current.push(chars[i]);
        i += 1;
    }
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        segments.push(trimmed.to_owned());
    }
    segments
}

fn is_vinyl_position(seg: &str) -> bool {
    let mut chars = seg.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let rest: String = chars.collect();
    matches!(first.to_ascii_uppercase(), 'A'..='H')
        && !rest.is_empty()
        && rest.chars().all(|c| c.is_ascii_digit())
}

/// Derive artist, track title, and optional catalogue number from a raw YouTube / upload title.
pub fn derive_track_info(title: &str, uploader: Option<&str>) -> DerivedTrackInfo {
    let (cleaned_title, mut catalog_number) = strip_known_noise_with_catalog(title);
    let uploader_hint = clean_uploader(uploader);
    let split = split_title_segments(&cleaned_title);

    // Common vinyl upload format: "LIKEMIND06 - A1 - Nuron - Likemind"
    if split.len() >= 4 && is_vinyl_position(&split[1]) {
        if catalog_number.is_none() && looks_like_catalog_code(&split[0]) {
            catalog_number = Some(split[0].clone());
        }
        let artist = clean_artist_segment(&split[2]);
        let track = clean_track_segment(&split[3..].join(" - "));
        if !artist.is_empty() && !track.is_empty() {
            return DerivedTrackInfo {
                artist: Some(artist),
                track,
                cleaned_title,
                uploader_hint,
                catalog_number,
            };
        }
    }

    // Also handle "A1 - Artist - Track" or "A1. Artist - Track"
    if split.len() >= 3 && is_vinyl_position(&split[0]) {
        let artist = clean_artist_segment(&split[1]);
        let track = clean_track_segment(&split[2..].join(" - "));
        if !artist.is_empty() && !track.is_empty() {
            return DerivedTrackInfo {
                artist: Some(artist),
                track,
                cleaned_title,
                uploader_hint,
                catalog_number,
            };
        }
    }

    if split.len() >= 2 {
        let artist = clean_artist_segment(&split[0]);
        let track = clean_track_segment(&split[1..].join(" - "));
        if !artist.is_empty() && !track.is_empty() {
            return DerivedTrackInfo {
                artist: Some(artist),
                track,
                cleaned_title,
                uploader_hint,
                catalog_number,
            };
        }
    }

    DerivedTrackInfo {
        artist: uploader_hint.clone(),
        track: cleaned_title.clone(),
        cleaned_title,
        uploader_hint,
        catalog_number,
    }
}

/// Normalize display title and artist for a track shown in Peach Music.
///
/// - For official album tracks (`has_album == true`), stays conservative: only strips
///   leading `Artist - ` if it duplicates `raw_artist`, plus obvious upload noise brackets.
///   It does NOT split arbitrary song titles containing dashes (like `"Part 1 - Intro"`).
/// - For non-album YouTube uploads / community / label videos (`has_album == false`),
///   strips catalogue codes like `[MULEMUSIQ288]`, upload tags like `(Official Audio)` or
///   `[PREMIERE]`, and splits `Artist - Track` when present (preserving the original
///   channel name in `uploader_channel` if it differed from the extracted artist).
pub fn normalize_track_display(raw_title: &str, raw_artist: &str, has_album: bool) -> NormalizedTrack {
    let raw_t = raw_title.trim();
    let raw_a = raw_artist.trim();
    if raw_t.is_empty() {
        return NormalizedTrack {
            title: raw_t.to_owned(),
            artist: raw_a.to_owned(),
            catalog_number: None,
            uploader_channel: None,
            changed: false,
        };
    }

    if has_album {
        let (mut clean_t, catalog) = strip_known_noise_with_catalog(raw_t);
        let split = split_title_segments(&clean_t);
        if split.len() >= 2 && names_look_similar(Some(&split[0]), Some(raw_a)) {
            let rest = clean_track_segment(&split[1..].join(" - "));
            if !rest.is_empty() {
                clean_t = rest;
            }
        }
        let clean_a = clean_uploader(Some(raw_a)).unwrap_or_else(|| raw_a.to_owned());
        let changed = clean_t != raw_t || clean_a != raw_a;
        return NormalizedTrack {
            title: clean_t,
            artist: clean_a,
            catalog_number: catalog,
            uploader_channel: None,
            changed,
        };
    }

    let derived = derive_track_info(raw_t, (!raw_a.is_empty()).then_some(raw_a));
    let title = if derived.track.is_empty() { raw_t.to_owned() } else { derived.track };
    let artist = derived
        .artist
        .filter(|a| !a.is_empty())
        .unwrap_or_else(|| raw_a.to_owned());
    let uploader_channel = (!raw_a.is_empty() && !names_look_similar(Some(&artist), Some(raw_a)))
        .then(|| raw_a.to_owned());
    let changed = title != raw_t || artist != raw_a;
    NormalizedTrack {
        title,
        artist,
        catalog_number: derived.catalog_number,
        uploader_channel,
        changed,
    }
}

pub fn names_look_similar(left: Option<&str>, right: Option<&str>) -> bool {
    let (Some(left), Some(right)) = (left, right) else {
        return false;
    };
    let nl = normalise_for_compare(left);
    let nr = normalise_for_compare(right);
    if nl.is_empty() || nr.is_empty() {
        return false;
    }
    nl == nr || nl.contains(&nr) || nr.contains(&nl)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_electronic_label_upload() {
        let n = normalize_track_display(
            "Wallace - Tokyo Street [MULEMUSIQ288]",
            "Electronic Love Collective",
            false,
        );
        assert_eq!(n.artist, "Wallace");
        assert_eq!(n.title, "Tokyo Street");
        assert_eq!(n.catalog_number.as_deref(), Some("MULEMUSIQ288"));
        assert_eq!(n.uploader_channel.as_deref(), Some("Electronic Love Collective"));
        assert!(n.changed);
    }

    #[test]
    fn keeps_musical_mix_qualifiers_intact() {
        let n = normalize_track_display(
            "Moodymann - Shades of Jae (Original Mix) [KDJ012]",
            "Deep House Vinyl",
            false,
        );
        assert_eq!(n.artist, "Moodymann");
        assert_eq!(n.title, "Shades of Jae (Original Mix)");
        assert_eq!(n.catalog_number.as_deref(), Some("KDJ012"));
    }

    #[test]
    fn conservative_on_official_album_tracks() {
        let n = normalize_track_display("Part 1 - Intro", "Four Tet", true);
        assert_eq!(n.artist, "Four Tet");
        assert_eq!(n.title, "Part 1 - Intro");
        assert!(!n.changed);
    }

    #[test]
    fn strips_video_noise_and_splits_artist_track() {
        let info = derive_track_info(
            "Daft Punk - Digital Love (Official Audio) [HD]",
            Some("Daft Punk - Topic"),
        );
        assert_eq!(info.artist.as_deref(), Some("Daft Punk"));
        assert_eq!(info.track, "Digital Love");
        assert_eq!(info.uploader_hint.as_deref(), Some("Daft Punk"));
    }

    #[test]
    fn parses_vinyl_catalog_prefix() {
        let info = derive_track_info("LIKEMIND06 - A1 - Nuron - Likemind", None);
        assert_eq!(info.artist.as_deref(), Some("Nuron"));
        assert_eq!(info.track, "Likemind");
        assert_eq!(info.catalog_number.as_deref(), Some("LIKEMIND06"));
    }

    #[test]
    fn normalises_diacritics_and_ampersands() {
        assert_eq!(normalise_for_compare("Andrés & Friends!"), "andres and friends");
        assert!(names_look_similar(Some("Andrés"), Some("Andres")));
    }

    #[test]
    fn sanitizes_filenames() {
        assert_eq!(safe_filename("Artist: Track / Mix?"), "Artist Track Mix");
    }
}
