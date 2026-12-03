use url::Url;

/// A live media playlist: its first segment's number, target duration and segments.
pub struct Playlist {
    pub first: u64,
    pub target: f64,
    pub segments: Vec<(f64, Url)>,
}

pub fn playlist(base: &Url, text: &str) -> anyhow::Result<Playlist> {
    let mut first = 0;
    let mut target = 6.0;
    let mut segments = Vec::new();
    let mut pending = None;
    for line in text.lines().map(str::trim) {
        if let Some(v) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            first = v.trim().parse()?;
        } else if let Some(v) = line.strip_prefix("#EXT-X-TARGETDURATION:") {
            target = v.trim().parse()?;
        } else if let Some(v) = line.strip_prefix("#EXTINF:") {
            pending = Some(v.split(',').next().unwrap_or_default().trim().parse::<f64>()?);
        } else if line.starts_with("#EXT-X-MAP") {
            anyhow::bail!("unsupported stream (fragmented MP4 HLS)");
        } else if !line.is_empty()
            && !line.starts_with('#')
            && let Some(d) = pending.take()
        {
            segments.push((d, base.join(line)?));
        }
    }
    Ok(Playlist { first, target, segments })
}

/// The best-sounding variant of a master playlist; `None` if it's a media playlist.
pub fn best_variant(base: &Url, text: &str) -> Option<Url> {
    let mut best: Option<(u64, Url)> = None;
    let mut lines = text.lines().map(str::trim);
    while let Some(line) = lines.next() {
        if let Some(attrs) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            let bw = attrs.split(',').find_map(|a| a.strip_prefix("BANDWIDTH=")).and_then(|v| v.parse().ok()).unwrap_or(0);
            let Some(uri) = lines.next() else { break };
            if let Ok(u) = base.join(uri)
                && best.as_ref().is_none_or(|(b, _)| bw > *b)
            {
                best = Some((bw, u));
            }
        }
    }
    best.map(|(_, u)| u)
}
