//! Track title normalization, comparison keys, and safe filename sanitization.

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
];

const TRAILING_ARTIST_NOISE_SEGMENTS: &[&str] = &["official", "audio", "video", "hd", "hq"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DerivedTrackInfo {
    pub artist: Option<String>,
    pub track: String,
    pub cleaned_title: String,
    pub uploader_hint: Option<String>,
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

fn strip_bracketed_noise(value: &str, open: char, close: char) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find(open) {
        out.push_str(&rest[..start]);
        let after_open = &rest[start + open.len_utf8()..];
        if let Some(end) = after_open.find(close) {
            let inside = &after_open[..end];
            let lower = inside.to_ascii_lowercase();
            if NOISE_SEGMENTS.iter().any(|noise| lower.contains(noise)) {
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

fn strip_known_noise(value: &str) -> String {
    let s = strip_bracketed_noise(value, '(', ')');
    let s = strip_bracketed_noise(&s, '[', ']');
    collapse_spaces(&s)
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
    value.trim_matches(|c: char| !c.is_alphanumeric())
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
            && matches!(chars[i + 1], '-' | '\u{2013}')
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
    matches!(first.to_ascii_uppercase(), 'A'..='H') && chars.all(|c| c.is_ascii_digit())
}

pub fn derive_track_info(title: &str, uploader: Option<&str>) -> DerivedTrackInfo {
    let cleaned_title = strip_known_noise(title);
    let uploader_hint = clean_uploader(uploader);
    let split = split_title_segments(&cleaned_title);

    // Common vinyl upload format: "Label - A1 - Artist - Track"
    if split.len() >= 4 && is_vinyl_position(&split[1]) {
        let artist = clean_artist_segment(&split[2]);
        let track = clean_track_segment(&split[3..].join(" - "));
        if !artist.is_empty() && !track.is_empty() {
            return DerivedTrackInfo {
                artist: Some(artist),
                track,
                cleaned_title,
                uploader_hint,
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
            };
        }
    }

    DerivedTrackInfo {
        artist: uploader_hint.clone(),
        track: cleaned_title.clone(),
        cleaned_title,
        uploader_hint,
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
    fn strips_video_noise_and_splits_artist_track() {
        let info = derive_track_info("Daft Punk - Digital Love (Official Audio) [HD]", Some("Daft Punk - Topic"));
        assert_eq!(info.artist.as_deref(), Some("Daft Punk"));
        assert_eq!(info.track, "Digital Love");
        assert_eq!(info.uploader_hint.as_deref(), Some("Daft Punk"));
    }

    #[test]
    fn parses_vinyl_catalog_prefix() {
        let info = derive_track_info("LIKEMIND06 - A1 - Nuron - Likemind", None);
        assert_eq!(info.artist.as_deref(), Some("Nuron"));
        assert_eq!(info.track, "Likemind");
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
