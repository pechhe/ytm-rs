//! Signed-out diagnostics. Run with `cargo test --locked afterglow_live -- --ignored --nocapture`.

use super::*;

fn track(name: &str, artists: &[&str], album: Option<&str>, ms: u32) -> Track {
    Track {
        name: name.into(),
        artists: artists.iter().map(|a| (*a).into()).collect(),
        album: album.map(str::to_owned),
        duration: Some((ms + 500) / 1000),
        ..Default::default()
    }
}

pub(super) fn afterglow_tracks() -> Vec<Track> {
    // Spotify's public embed for album 0v1sQbOCM2xDdIYA0XYapM (durations in ms).
    [
        ("Love Crimes", 160564),
        ("Slushy", 213584),
        ("Wild And Alone (feat. PinkPantheress)", 245826),
        ("HARD", 214125),
        ("Cheap Hotel", 212090),
        ("Touch A Girl", 179563),
        ("Predictable Girl", 147571),
        ("Sushi", 322505),
        ("Piece Of Mine", 195424),
        ("Lost All My Friends", 224564),
        ("Stereo Boy", 291568),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (name, ms))| {
        let mut t = track(name, &["FKA twigs"], Some("EUSEXUA Afterglow"), ms);
        t.release_year = Some(2025);
        t.track_nr = Some(i as u16 + 1);
        if name.starts_with("Wild And Alone") {
            t.artists.push("PinkPantheress".into());
        }
        t
    })
    .collect()
}

#[tokio::test]
#[ignore = "uses live YouTube Music search"]
async fn afterglow_live() {
    let api = Api::new(&std::env::temp_dir().join("ytm-rs-afterglow-signed-out"));
    assert!(api.account().is_none());
    let albums = Albums::default();
    let afterglow = afterglow_tracks();
    let mixed = [
        track("How's That", &["FKA twigs"], Some("EP2"), 214141),
        track("Water Me", &["FKA twigs"], Some("EP2"), 204736),
        track("Ultraviolet", &["FKA twigs"], Some("EP2"), 187115),
        track("Come Together - Remastered 2009", &["The Beatles"], Some("Abbey Road (Remastered 2009)"), 259946),
        track("Something - Remastered 2009", &["The Beatles"], Some("Abbey Road (Remastered 2009)"), 182293),
        track("Papercut", &["Linkin Park"], Some("Hybrid Theory"), 184866),
        track("In the End", &["Linkin Park"], Some("Hybrid Theory"), 216880),
        track("Not Like Us", &["Kendrick Lamar"], Some("Not Like Us"), 274192),
        // Deliberately omit the single's album name to exercise the title-only fallback.
        track("Houdini", &["Dua Lipa"], None, 185917),
        track("Levitating (feat. DaBaby)", &["Dua Lipa", "DaBaby"], Some("Future Nostalgia"), 203064),
    ];
    let tracks = afterglow.iter().chain(&mixed);
    let results: Vec<_> = stream::iter(tracks)
        .map(|t| {
            let (api, albums) = (&api, &albums);
            async move { (t, search_song(api, albums, t).await) }
        })
        .buffered(SEARCHES)
        .collect()
        .await;
    let expected: Vec<_> = [
        "yNq9IitRyko", "4Dl9FJ2Yo94", "gul4RBQEVtA", "F2BN5kHheGQ", "1FlambHOszQ", "tckA9Sr59ak",
        "hEKlZLyIAOE", "Wxk_Y3v5yxA", "rzTahGXdr68", "MOrJHlbOojk", "Gyz2ygaTWYI",
    ].into_iter().map(|id| (id, "EUSEXUA Afterglow")).chain([
        ("uVUD-REx5hg", "EP2"), ("x6q8gWKKv3A", "EP2"), ("TrRLNmcp4NE", "EP2"),
        ("oolpPmuK2I8", "Abbey Road (Remastered 2009)"), ("VWO3nEuWo4k", "Abbey Road (Remastered 2009)"),
        ("84J_XmGkX48", "Hybrid Theory (Bonus Edition)"), ("BLZWkjBXfN8", "Hybrid Theory (Bonus Edition)"),
        ("phLb_SoPBlA", "Not Like Us"), ("cCfPDrRQp9k", "Radical Optimism"), ("5G-rzr2FxTw", "Future Nostalgia"),
    ]).collect();
    assert_eq!(results.len(), 21);
    assert_eq!(results.len(), expected.len());
    let mut unexpected = Vec::new();
    for ((t, result), (expected_id, expected_album)) in results.into_iter().zip(expected) {
        match result {
            Ok(Some((h, clean))) => {
                let kind = if h.has_video() { "video" } else { "song" };
                let confidence = if clean { "clean" } else { "review" };
                println!(
                    "{} | {} | {} | {} | {:?} | {kind} | {confidence} | {}",
                    t.name,
                    h.title,
                    h.artist_line(),
                    h.album.as_ref().map_or("—", |a| a.name.as_str()),
                    h.duration,
                    h.id
                );
                if !clean || h.has_video() || h.id != expected_id || !matches(&h, t)
                    || recording::exact_title(&h.title) != recording::exact_title(&t.name) || !artist_matches(&h, t)
                    || !gap(&h, t).is_some_and(|g| g <= 3) || h.album.as_ref().is_none_or(|a| a.name != expected_album)
                {
                    unexpected.push(format!("{}: expected Clean song {expected_id} from {expected_album} within 3 seconds", t.name));
                }
            }
            Ok(None) => {
                println!("{} | missing", t.name);
                unexpected.push(format!("{}: missing", t.name));
            }
            Err(e) => {
                println!("{} | error: {e:#}", t.name);
                unexpected.push(format!("{}: {e:#}", t.name));
            }
        }
    }
    assert!(unexpected.is_empty(), "{}", unexpected.join("\n"));
}
