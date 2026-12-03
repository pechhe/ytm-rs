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
    .map(|(name, ms)| {
        let mut t = track(name, &["FKA twigs"], Some("EUSEXUA Afterglow"), ms);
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
    let mut afterglow_clean = 0;
    for (i, (t, result)) in results.into_iter().enumerate() {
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
                afterglow_clean += usize::from(i < afterglow.len() && clean && !h.has_video() && h.album.is_some_and(|a| a.name == "EUSEXUA Afterglow"));
            }
            Ok(None) => println!("{} | missing", t.name),
            Err(e) => println!("{} | error: {e:#}", t.name),
        }
    }
    assert_eq!(afterglow_clean, afterglow.len());
}
