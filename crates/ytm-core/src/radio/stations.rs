#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Station {
    pub name: String,
    pub url: String,
    /// A line about it (where it's from, what it plays).
    pub about: String,
    /// Added by the user: can be removed.
    pub added: bool,
}

impl Station {
    fn preset(name: &str, url: &str, about: &str) -> Self {
        Self { name: name.to_owned(), url: url.to_owned(), about: about.to_owned(), added: false }
    }
}

pub fn presets() -> Vec<Station> {
    vec![
        Station::preset("Rinse FM", "https://admin.stream.rinse.fm/proxy/rinse_uk/stream", "London · electronic"),
        Station::preset("NTS 1", "https://stream-relay-geo.ntslive.net/stream", "London · eclectic"),
        Station::preset("NTS 2", "https://stream-relay-geo.ntslive.net/stream2", "London · eclectic"),
        Station::preset(
            "BBC Radio 6 Music",
            "https://as-hls-uk-live.akamaized.net/pool_81827798/live/uk/bbc_6music/bbc_6music.isml/bbc_6music-audio%3d320000.norewind.m3u8",
            "UK · alternative",
        ),
        Station::preset("Worldwide FM", "https://worldwide-fm.radiocult.fm/stream", "London · global"),
    ]
}

pub fn parse_directory(rows: &[serde_json::Value]) -> Vec<Station> {
    let mut out: Vec<Station> = Vec::new();
    for r in rows {
        let s = |k: &str| r.get(k).and_then(|v| v.as_str()).unwrap_or_default().trim().to_owned();
        let (name, url, codec) = (s("name"), s("url_resolved"), s("codec").to_ascii_uppercase());
        let url = if url.is_empty() { s("url") } else { url };
        let playable = matches!(codec.as_str(), "MP3" | "AAC" | "AAC+" | "") || (codec.is_empty() && url.ends_with(".m3u8"));
        if name.is_empty() || url.is_empty() || !playable || out.iter().any(|o| o.url == url) {
            continue;
        }
        let mut about = vec![s("country"), s("tags").split(',').take(2).collect::<Vec<_>>().join(", ")];
        if let Some(br) = r.get("bitrate").and_then(|v| v.as_u64()).filter(|b| *b > 0) {
            about.push(format!("{br} kb/s"));
        }
        about.retain(|a| !a.is_empty());
        out.push(Station { name, url, about: about.join(" · "), added: true });
    }
    out
}
