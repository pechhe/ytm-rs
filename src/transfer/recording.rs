//! Title decorations and credits that distinguish recordings of the same song.

use std::collections::BTreeSet;

use super::{Track, YtTrack, norm};

#[derive(Default)]
struct Title {
    base: String,
    versions: BTreeSet<String>,
    guests: BTreeSet<String>,
    bare_version: bool,
}

pub(super) fn exact_title(title: &str) -> String {
    let title = Title::parse(title);
    std::iter::once(norm(&title.base))
        .chain(title.versions)
        .collect::<Vec<_>>()
        .join("|")
}

pub(super) fn same_recording(hit: &YtTrack, track: &Track) -> bool {
    let (mut source, mut result) = (Title::parse(&track.name), Title::parse(&hit.title));
    if source.versions != result.versions
        || (source.bare_version || result.bare_version) && norm(&source.base) != norm(&result.base)
    {
        return false;
    }
    let main = track
        .artists
        .first()
        .map_or_else(String::new, |name| norm(primary_name(name)));
    for (i, name) in track.artists.iter().enumerate() {
        if let Some((primary, guests)) = inline_credit(name) {
            source.guests.extend(names(guests).map(norm));
            if i > 0 {
                source.guests.insert(norm(primary));
            }
        } else if i > 0 {
            source.guests.insert(norm(name));
        }
    }
    source.guests.remove(&main);

    // A shorter name for a compound act can match, but it cannot introduce
    // guests outside that act or replace an explicitly credited guest.
    let act: BTreeSet<_> = track
        .artists
        .first()
        .into_iter()
        .flat_map(|name| artist_names(primary_name(name)))
        .map(norm)
        .collect();
    let known = |name: &str| {
        let name = norm(name);
        name == main || act.contains(&name) || source.guests.contains(&name)
    };
    let mut byline = Vec::new();
    for link in &hit.artists {
        let name = if let Some((name, guests)) = inline_credit(&link.name) {
            result.guests.extend(names(guests).map(norm));
            name
        } else {
            &link.name
        };
        let parts = credit_separators(name);
        if known(name) {
            byline.push(norm(name));
        } else if let Some((at, width)) = parts.clone().find(|&(at, _)| {
            let prefix = &name[..at];
            known(prefix)
                || hit
                    .artists
                    .iter()
                    .any(|a| norm(primary_name(&a.name)) == norm(prefix))
        }) {
            byline.push(norm(&name[..at]));
            let rest = &name[at + width..];
            if known(rest) {
                byline.push(norm(rest));
            } else {
                byline.extend(artist_names(rest).map(norm));
            }
        } else if parts.count() == 0 {
            byline.push(norm(name));
        } else {
            // Without a known prefix, a flattened credit isn't evidence of
            // the same act. Exact compound names were already kept intact.
            return false;
        }
    }
    if !byline.is_empty() {
        // The main artist can be a spelling variant, group or in another script.
        // Leave that comparison to the artist matcher, not the guest matcher.
        let primary = byline.iter().position(|name| *name == main).unwrap_or(0);
        let primary_name = byline.remove(primary);
        result.guests.extend(byline);
        result.guests.remove(&primary_name);
    }
    result.guests.remove(&main);
    result
        .guests
        .retain(|name| !act.contains(name) || source.guests.contains(name));
    source.guests == result.guests
}

fn names(s: &str) -> impl Iterator<Item = &str> {
    s.split([',', ';'])
        .flat_map(|s| s.split(" & "))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn credit_separators(name: &str) -> impl Iterator<Item = (usize, usize)> + Clone + '_ {
    name.match_indices([',', ';', '&', ' '])
        .filter_map(|(at, sep)| {
            let tail = &name[at..];
            let width = if sep != " " {
                1
            } else if tail
                .get(..5)
                .is_some_and(|s| s.eq_ignore_ascii_case(" and "))
            {
                5
            } else if tail.get(..3).is_some_and(|s| s.eq_ignore_ascii_case(" x ")) {
                3
            } else {
                return None;
            };
            Some((at, width))
        })
}

pub(super) fn artist_names(name: &str) -> impl Iterator<Item = &str> {
    credit_separators(name)
        .chain([(name.len(), 0)])
        .scan(0, move |start, (at, width)| {
            let part = name.get(*start..at).unwrap_or_default().trim();
            *start = (*start).max(at + width);
            Some(part)
        })
        .filter(|part| !part.is_empty())
}

fn credit(s: &str) -> Option<&str> {
    let end = s.find(|c: char| !c.is_alphabetic())?;
    let label = s[..end].to_ascii_lowercase();
    let names = s[end..].trim_start_matches(['.', ' ', '\t', ':']);
    (!names.is_empty() && matches!(label.as_str(), "feat" | "ft" | "featuring" | "with"))
        .then_some(names)
}

pub(super) fn primary_name(s: &str) -> &str {
    inline_credit(s).map_or(s, |(primary, _)| primary)
}

fn inline_credit(s: &str) -> Option<(&str, &str)> {
    s.match_indices(char::is_whitespace)
        .find_map(|(at, _)| Some((s[..at].trim_end(), credit(s[at..].trim_start())?)))
}

const VARIANTS: &[&str] = &[
    "remix",
    "edit",
    "mix",
    "live",
    "karaoke",
    "instrumental",
    "cover",
    "sped up",
    "slowed",
    "acoustic",
    "version",
    "made famous",
    "originally performed",
    "in the style of",
    "tribute",
    "tv size",
    "demo",
    "reprise",
    "rehearsal",
    "unplugged",
    "a cappella",
    "acapella",
    "alternate take",
    "extended",
    "radio cut",
    "re-recorded",
    "rerecorded",
    "session",
    "sessions",
];

fn words(s: &str) -> Vec<&str> {
    s.split(|c: char| !c.is_alphanumeric() && !unicode_normalization::char::is_combining_mark(c))
        .filter(|w| !w.is_empty())
        .collect()
}

fn has_variant(words: &[&str]) -> bool {
    (0..words.len()).any(|i| starts_variant(&words[i..]))
}

fn starts_variant(words: &[&str]) -> bool {
    remix_by(words).is_some()
        || VARIANTS.iter().any(|v| {
            let mut words = words.iter();
            v.split([' ', '-'])
                .all(|marker| words.next() == Some(&marker))
        })
        || matches!(words, ["take", n, ..] if part_number(n).is_some())
        || part(words).is_some()
}

fn part_number(s: &str) -> Option<u32> {
    const ROMAN: &[&str] = &["i", "ii", "iii", "iv", "v", "vi", "vii", "viii", "ix", "x"];
    s.parse()
        .ok()
        .or_else(|| ROMAN.iter().position(|n| *n == s).map(|i| i as u32 + 1))
}

fn part(words: &[&str]) -> Option<(u32, String)> {
    match words {
        ["part" | "pt", n, rest @ ..] => Some((part_number(n)?, norm(&rest.join(" ")))),
        _ => None,
    }
}

fn remix_by<'a>(words: &'a [&'a str]) -> Option<&'a [&'a str]> {
    match words {
        ["remix" | "remixed", "by", name @ ..] if !name.is_empty() => Some(name),
        _ => None,
    }
}

fn version_key(words: &[&str]) -> String {
    if let Some(name) = remix_by(words) {
        return format!("{}remix", norm(&name.join(" ")));
    }
    part(words).map_or_else(
        || norm(&words.join(" ")),
        |(n, subtitle)| format!("part{n}:{subtitle}"),
    )
}

fn strip_remaster(words: &mut Vec<&str>) {
    let year = |s: &str| s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit());
    while let Some(at) = words
        .iter()
        .position(|w| matches!(*w, "remaster" | "remastered"))
    {
        let mut start = at;
        let mut end = at + 1;
        if start > 0 && matches!(words[start - 1], "digitally" | "digital") {
            start -= 1;
        }
        if words.get(end).is_some_and(|s| year(s)) {
            end += 1;
        } else if start > 0 && year(words[start - 1]) {
            start -= 1;
        }
        words.drain(start..end);
    }
}

impl Title {
    fn parse(s: &str) -> Self {
        let mut out = Self::default();
        let mut rest = s.trim();
        let mut plain = String::new();
        // A credited artist or version may precede another suffix (or vice versa).
        while let Some(open) = rest.find(['(', '[']) {
            let close = if rest.as_bytes()[open] == b'(' {
                ')'
            } else {
                ']'
            };
            let Some(end) = rest[open + 1..].find(close).map(|i| i + open + 1) else {
                break;
            };
            if open == 0 && plain.is_empty() || !out.decoration(&rest[open + 1..end]) {
                plain.push_str(&rest[..=end]);
            } else {
                plain.push_str(rest[..open].trim_end());
            }
            rest = &rest[end + 1..];
        }
        plain.push_str(rest);
        let mut pieces = plain.split(" - ");
        out.base = pieces.next().unwrap_or_default().trim().to_owned();
        for suffix in pieces {
            if !out.decoration(suffix) {
                out.base.push_str(" - ");
                out.base.push_str(suffix.trim());
            }
        }
        if let Some((base, guests)) = inline_credit(&out.base) {
            out.guests.extend(names(guests).map(norm));
            out.base.truncate(base.len());
        }
        // Bare "Pt. 2" and bare recording labels are also used in search results.
        let unqualified = out.base.trim_end();
        let tail = unqualified
            .match_indices(char::is_whitespace)
            .find_map(|(at, _)| {
                let suffix = unqualified[at..].trim();
                let lower = suffix.to_lowercase();
                let words = words(&lower);
                starts_variant(&words).then(|| {
                    (
                        at,
                        version_key(&words),
                        remix_by(&words).map(|name| norm(&name.join(" "))),
                    )
                })
            });
        if let Some((at, version, remixer)) = tail {
            // Keep the preceding title, so two unlabelled remix names do not collapse.
            out.versions.insert(version);
            out.guests.extend(remixer);
            out.base.truncate(at);
            out.bare_version = true;
        }
        out
    }

    fn decoration(&mut self, suffix: &str) -> bool {
        let suffix = suffix.trim();
        let lower = suffix.to_lowercase();
        let all_words = words(&lower);
        if credit(suffix).is_none()
            && !all_words
                .iter()
                .any(|w| matches!(*w, "remaster" | "remastered"))
            && !has_variant(&all_words)
        {
            return false;
        }
        for piece in lower.split(" / ").map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(guest) = credit(piece) {
                self.guests.extend(names(guest).map(norm));
                continue;
            }
            let mut words = words(piece);
            strip_remaster(&mut words);
            if !words.is_empty() {
                self.versions.insert(version_key(&words));
                if let Some(name) = remix_by(&words) {
                    self.guests.insert(norm(&name.join(" ")));
                } else if let Some(i) = words
                    .iter()
                    .position(|w| matches!(*w, "remix" | "edit" | "mix"))
                    .filter(|&i| i > 0)
                    && !matches!(
                        words[0],
                        "radio"
                            | "extended"
                            | "original"
                            | "album"
                            | "single"
                            | "club"
                            | "short"
                            | "long"
                            | "instrumental"
                            | "acoustic"
                            | "live"
                    )
                {
                    self.guests.insert(norm(&words[..i].join(" ")));
                }
            }
        }
        true
    }
}
