//! Read against responses recorded from NTS on 4 December 2026 (`testdata/`, and the
//! built-in `mixtapes.json`), never live.

use super::*;

const GENRES: &str = include_str!("testdata/genres.json");
const MOODS: &str = include_str!("testdata/moods.json");
const RECENT: &str = include_str!("testdata/recently-added.json");
const BY_GENRE: &str = include_str!("testdata/search-genre-housetechno.json");
const BY_MOOD: &str = include_str!("testdata/search-mood-sedative.json");
const SEARCH: &str = include_str!("testdata/search-floating-points.json");
const EPISODE: &str = include_str!("testdata/episode-soup-to-nuts.json");

#[test]
fn every_mixtape_is_a_station_with_its_artwork_and_line() {
    let all = parse_mixtapes(include_str!("mixtapes.json")).unwrap();
    assert_eq!(all.len(), 16);
    let poolside = &all[0];
    assert_eq!(poolside.alias, "poolside");
    assert_eq!(poolside.stream, "https://stream-mixtape-geo.ntslive.net/mixtape4");
    assert!(poolside.credits.contains(&"Light In The Attic".to_owned()));
    let station = poolside.station();
    assert_eq!(station.name, "Poolside");
    assert_eq!(station.url, poolside.stream);
    assert_eq!(station.about, "Balearic, boogie, and sophisti-pop for poolsides, beaches and car stereos.");
    assert_eq!(station.logo.as_deref(), Some("https://media2.ntslive.co.uk/crop/800x800/cf5afb01-5a68-4fa0-a1c6-415b35d09ed6_1542931200.jpeg"));
    assert!(!station.added);
    // Each its own stream, all on NTS's mixtape relay, none taken for NTS 1 or 2's shows.
    let streams: std::collections::HashSet<_> = all.iter().map(|m| m.stream.as_str()).collect();
    assert_eq!(streams.len(), 16);
    for m in &all {
        assert!(m.stream.starts_with("https://stream-mixtape-geo.ntslive.net/"), "{}", m.stream);
        assert!(crate::radio::shows::source(&m.stream).is_none(), "{} read as a channel's schedule", m.title);
        assert!(m.picture.is_some(), "{} has no artwork", m.title);
    }
    assert_eq!(bundled_mixtapes(), all.as_slice());
}

#[test]
fn pictures_are_cropped_square_and_any_other_is_taken_as_it_is() {
    let media = serde_json::json!({"a": "https://media.ntslive.co.uk/resize/400x400/x_1.jpeg", "b": "https://cdn.example/x.png"});
    assert_eq!(picture(&media, &["missing", "a"], 800).as_deref(), Some("https://media.ntslive.co.uk/crop/800x800/x_1.jpeg"));
    assert_eq!(picture(&media, &["b"], 400).as_deref(), Some("https://cdn.example/x.png"));
    assert_eq!(picture(&media, &["missing"], 400), None);
}

#[test]
fn a_mixtape_without_a_stream_or_title_is_left_out() {
    let body = r#"{"results":[
        {"mixtape_alias":"a","title":"A","audio_stream_endpoint":"https://s/m1"},
        {"mixtape_alias":"b","title":"","audio_stream_endpoint":"https://s/m2"},
        {"mixtape_alias":"c","title":"C","audio_stream_endpoint":""},
        {"mixtape_alias":"d","title":"D","audio_stream_endpoint":"http://s/m4"}
    ]}"#;
    let got = parse_mixtapes(body).unwrap();
    assert_eq!(got.iter().map(|m| m.alias.as_str()).collect::<Vec<_>>(), ["a"]);
    assert_eq!(got[0].station().about, "", "no line where NTS has none");
    assert!(parse_mixtapes("<html>").is_err());
    assert!(parse_mixtapes("{}").is_err());
}

#[test]
fn a_kept_mixtape_is_told_by_its_address_and_says_what_it_plays() {
    let mut kept = Station { name: "My Poolside".into(), url: "https://STREAM-mixtape-geo.ntslive.net/mixtape4/".into(), about: "stream-mixtape-geo.ntslive.net".into(), added: true, logo: None };
    describe(&mut kept);
    assert_eq!(kept.name, "My Poolside", "its own name stays");
    assert_eq!(kept.about, "Balearic, boogie, and sophisti-pop for poolsides, beaches and car stereos.");
    assert!(kept.logo.as_deref().is_some_and(|l| l.contains("cf5afb01")));
    // Its artwork over whatever the directory found for its address; any other station
    // is left as it is.
    let mut found = Station { logo: Some("https://www.nts.live/favicon.png".into()), ..kept.clone() };
    describe(&mut found);
    assert_eq!(found.logo, kept.logo);
    let mut nts1 = Station { name: "NTS 1".into(), url: "https://stream-relay-geo.ntslive.net/stream".into(), about: "London · eclectic".into(), added: false, logo: None };
    describe(&mut nts1);
    assert_eq!(nts1.about, "London · eclectic");
    assert!(nts1.logo.is_none());
}

#[test]
fn genres_and_moods() {
    let genres = parse_genres(GENRES).unwrap();
    assert_eq!(genres.len(), 20);
    assert_eq!(genres[0], Tag { id: "ambientnewage".into(), name: "Ambient / new age".into() });
    assert!(genres.iter().any(|g| g.id == "housetechno"));
    let moods = parse_moods(MOODS).unwrap();
    assert_eq!(moods.len(), 10);
    assert_eq!(moods[0], Tag { id: "sedative".into(), name: "SEDATIVE".into() });
    assert_eq!(moods[1].name, "The Healing Place");
}

#[test]
fn browsing_addresses() {
    assert_eq!(Browse::Recent.url(0), "https://www.nts.live/api/v2/collections/recently-added?offset=0&limit=24");
    assert_eq!(Browse::Genre("housetechno".into()).url(24), "https://www.nts.live/api/v2/search/episodes?offset=24&limit=24&genres%5B%5D=housetechno");
    assert_eq!(Browse::Mood("sedative".into()).url(0), "https://www.nts.live/api/v2/search/episodes?offset=0&limit=24&moods%5B%5D=sedative");
    assert_eq!(Browse::Search(" floating points & co ".into()).url(0), "https://www.nts.live/api/v2/search?q=floating+points+%26+co&version=2&offset=0&limit=24&types%5B%5D=episode");
    assert_eq!(episode_url("/shows/soup-to-nuts/episodes/soup-to-nuts-mai-lihn-4th-december-2026").as_deref(), Some("https://www.nts.live/api/v2/shows/soup-to-nuts/episodes/soup-to-nuts-mai-lihn-4th-december-2026"));
    assert_eq!(web_url("/shows/a/episodes/b").as_deref(), Some("https://www.nts.live/shows/a/episodes/b"));
    for bad in ["/shows/a", "/shows/a/episodes/", "//evil.example/x", "/shows/../episodes/b", "/shows/a/episodes/b?x=1", "https://www.nts.live/shows/a/episodes/b"] {
        assert!(episode_url(bad).is_none(), "{bad}");
    }
    let day = 24 * 3_600_000;
    assert_eq!(fresh_for_ms(&mixtapes_url()), day);
    assert_eq!(fresh_for_ms(&genres_url()), day);
    assert_eq!(fresh_for_ms(&moods_url()), day);
    assert_eq!(fresh_for_ms(&episode_url("/shows/a/episodes/b").unwrap()), day / 4);
    assert_eq!(fresh_for_ms(&Browse::Recent.url(0)), 15 * 60_000);
}

#[test]
fn recently_added_and_searches_read_alike() {
    let recent = parse_list(RECENT, 0).unwrap();
    assert_eq!(recent.total, 92202);
    assert_eq!(recent.cards.len(), 3);
    assert_eq!(recent.cards[0], Card {
        path: "/shows/soup-to-nuts/episodes/soup-to-nuts-mai-lihn-4th-december-2026".into(),
        title: "Soup To Nuts w/ Maï-Linh".into(),
        date: Some("2026-12-04".into()),
        location: "Paris".into(),
        image: Some("https://media.ntslive.co.uk/crop/400x400/801e1388-23d9-4ab9-bef0-c0704d1f1889_1796342400.jpeg".into()),
    });
    let genre = parse_list(BY_GENRE, 0).unwrap();
    assert_eq!((genre.total, genre.cards.len()), (27873, 12));
    // The same episode, from a search: the same card.
    assert_eq!(genre.cards[0].path, recent.cards[0].path);
    assert_eq!(genre.cards[0].title, recent.cards[0].title);
    assert_eq!(genre.cards[0].date, recent.cards[0].date);
    assert_eq!(genre.cards[0].location, "Paris");
    assert!(genre.cards[0].image.as_deref().is_some_and(|i| i.contains("/crop/400x400/")));
    assert_eq!(genre.cards[2].location, "", "no place where NTS has none");
    let mood = parse_list(BY_MOOD, 0).unwrap();
    assert_eq!(mood.cards[0].title, "Image Search w/ Quiet Control");
    assert_eq!(mood.cards[0].date.as_deref(), Some("2026-11-27"));
    let search = parse_list(SEARCH, 0).unwrap();
    assert_eq!(search.total, 645);
    assert_eq!(search.cards.iter().map(|c| c.date.as_deref().unwrap()).collect::<Vec<_>>(), ["2026-09-21", "2024-06-03", "2024-03-11"]);
}

/// A page of `n` recently added rows from `offset`, as NTS sends them when asked for
/// `PAGE`: it caps the limit, so fewer come.
fn rows(offset: usize, n: usize, count: usize) -> String {
    let rows: Vec<String> = (offset..offset + n).map(|i| format!(r#"{{"show_alias":"s","episode_alias":"e{i}","name":"E{i}"}}"#)).collect();
    format!(r#"{{"metadata":{{"resultset":{{"count":{count},"offset":{offset},"limit":{n}}}}},"results":[{}]}}"#, rows.join(","))
}

#[test]
fn the_next_page_starts_after_the_rows_nts_sent_not_the_page_asked_for() {
    // Asked for 24, NTS sends 12: the next page is from 12, not 24.
    let first = parse_list(&rows(0, 12, 30), 0).unwrap();
    assert_eq!((first.cards.len(), first.next), (12, Some(12)));
    // A search's rows that aren't episodes still count: two of three are kept, on by three.
    let mixed = r#"{"metadata":{"resultset":{"count":10,"offset":3,"limit":3}},"results":[
        {"article_type":"show","title":"A show","article":{"path":"/shows/a"}},
        {"article_type":"episode","title":"B","article":{"path":"/shows/a/episodes/b"}},
        {"article_type":"episode","title":"C","article":{"path":"/shows/a/episodes/c"}}
    ]}"#;
    assert_eq!(parse_list(mixed, 3).unwrap().next, Some(6));
    // Where NTS doesn't say where it started, where it was asked to.
    assert_eq!(parse_list(r#"{"metadata":{"resultset":{"count":40}},"results":[{"show_alias":"s","episode_alias":"x","name":"X"}]}"#, 7).unwrap().next, Some(8));
    // The last page, and an empty one: no more.
    assert_eq!(parse_list(&rows(24, 6, 30), 24).unwrap().next, None);
    assert_eq!(parse_list(&rows(12, 0, 30), 12).unwrap().next, None);
    // Pages together: each episode once, however often it's sent.
    let mut all = first;
    all.extend(&parse_list(&rows(10, 12, 30), 12).unwrap());
    assert_eq!(all.cards.len(), 22);
    assert_eq!(all.next, Some(22));
}

#[test]
fn a_page_sent_again_or_past_the_largest_offset_ends_the_list() {
    // Asked from 12, NTS sends the first page again: on from it would be 12 again, so no more.
    assert_eq!(parse_list(&rows(0, 12, 30), 12).unwrap().next, None);
    // Or a page that ends before where it was asked from.
    assert_eq!(parse_list(&rows(0, 6, 30), 12).unwrap().next, None);
    // The largest offset NTS could say, or be asked for: no next page, and no overflow.
    let max = |asked: usize, said: u64| {
        let body = format!(r#"{{"metadata":{{"resultset":{{"count":{},"offset":{said}}}}},"results":[{{"show_alias":"s","episode_alias":"x","name":"X"}}]}}"#, u64::MAX);
        parse_list(&body, asked).unwrap()
    };
    assert_eq!(max(0, u64::MAX).next, None);
    assert_eq!(max(usize::MAX, u64::MAX).next, None);
    assert_eq!(max(usize::MAX - 1, (usize::MAX - 1) as u64).next, None);
    // Asked for the largest, NTS not saying where it started.
    let unsaid = r#"{"metadata":{"resultset":{"count":40}},"results":[{"show_alias":"s","episode_alias":"x","name":"X"}]}"#;
    assert_eq!(parse_list(unsaid, usize::MAX).unwrap().next, None);
}

#[test]
fn a_search_keeps_only_episodes() {
    let body = r#"{"metadata":{"resultset":{"count":2}},"results":[
        {"article_type":"show","title":"A show","article":{"path":"/shows/a"}},
        {"article_type":"episode","title":"An &amp; episode","article":{"path":"/shows/a/episodes/b"},"local_date":"not a date"}
    ]}"#;
    let got = parse_list(body, 0).unwrap();
    assert_eq!(got.cards.len(), 1);
    assert_eq!(got.cards[0].title, "An & episode");
    assert_eq!(got.cards[0].date, None);
}

#[test]
fn an_episode_with_its_tracklist() {
    let ep = parse_episode(EPISODE).unwrap();
    assert_eq!(ep.path, "/shows/soup-to-nuts/episodes/soup-to-nuts-mai-lihn-4th-december-2026");
    assert_eq!(ep.title, "Soup To Nuts w/ Maï-Linh");
    assert_eq!(ep.date.as_deref(), Some("2026-12-04"));
    assert_eq!(ep.location, "Paris");
    assert_eq!(ep.description, "Let NTS brighten up your lunchtime hours.");
    assert_eq!(ep.genres, ["House", "Ambient Techno"]);
    assert!(ep.moods.is_empty());
    assert_eq!(ep.image.as_deref(), Some("https://media2.ntslive.co.uk/crop/800x800/801e1388-23d9-4ab9-bef0-c0704d1f1889_1796342400.jpeg"));
    assert_eq!(ep.tracklist.len(), 24);
    assert_eq!(ep.tracklist[0], TrackRow { artist: "Contours".into(), title: "01 Bike Shed (Feat Yadava)".into(), offset_s: Some(18) });
    assert_eq!(ep.tracklist[7].offset_s, Some(1962), "NTS's estimate where it has no time of its own");
    // The SoundCloud upload first, without its tracking; the episode's page after it.
    assert_eq!(ep.listen.len(), 2);
    assert_eq!(ep.listen_url().unwrap(), &Listen { source: "soundcloud".into(), url: "https://soundcloud.com/user-202286394-991268468/soup-to-nuts-w-mai-linh-041226".into() });
    assert_eq!(ep.listen[1], Listen { source: "nts".into(), url: "https://www.nts.live/shows/soup-to-nuts/episodes/soup-to-nuts-mai-lihn-4th-december-2026".into() });
    assert_eq!(ep.playlist_name(), "Soup To Nuts w/ Maï-Linh · Dec 4, 2026");
}

#[test]
fn an_episode_without_an_upload_or_tracklist_goes_to_its_page() {
    let body = r#"{"name":"Quiet","show_alias":"a","episode_alias":"b","audio_sources":[{"source":"bandcamp","url":"https://x"},{"source":"Mixcloud","url":"javascript:alert(1)"}]}"#;
    let ep = parse_episode(body).unwrap();
    assert!(ep.tracklist.is_empty());
    let timeless = r#"{"name":"Q","show_alias":"a","episode_alias":"b","embeds":{"tracklist":{"results":[{"artist":"A","title":"T","offset":null,"offset_estimate":null},{"artist":"","title":""}]}}}"#;
    assert_eq!(parse_episode(timeless).unwrap().tracklist, [TrackRow { artist: "A".into(), title: "T".into(), offset_s: None }]);
    assert_eq!(ep.listen_url().unwrap().source, "nts");
    assert_eq!(ep.playlist_name(), "Quiet");
    let mixcloud = r#"{"name":"Q","show_alias":"a","episode_alias":"b","audio_sources":[{"source":"mixcloud","url":"https://www.mixcloud.com/NTSRadio/q/?utm_source=x&a=1"}]}"#;
    assert_eq!(parse_episode(mixcloud).unwrap().listen_url().unwrap().url, "https://www.mixcloud.com/NTSRadio/q/?a=1");
    assert!(parse_episode(r#"{"name":"x","show_alias":"../a","episode_alias":"b"}"#).is_err());
    assert!(parse_episode("{}").is_err());
}

#[test]
fn a_tracklist_as_songs_to_search_for() {
    let row = |artist: &str, title: &str| TrackRow { artist: artist.into(), title: title.into(), offset_s: None };
    let song = |title: &str, artists: &[&str]| Some(Song { title: title.into(), artists: artists.iter().map(|a| (*a).to_owned()).collect() });
    assert_eq!(song_of(&row("Contours", "01 Bike Shed (Feat Yadava)")), song("Bike Shed (Feat Yadava)", &["Contours"]));
    assert_eq!(song_of(&row("Souldoubt", "4820 Sunset (Original Mix)")), song("4820 Sunset (Original Mix)", &["Souldoubt"]));
    assert_eq!(song_of(&row("Prince", "1999")), song("1999", &["Prince"]));
    assert_eq!(song_of(&row("Iron Maiden", "22 Acacia Avenue")), song("22 Acacia Avenue", &["Iron Maiden"]));
    assert_eq!(song_of(&row("X", "7. Seven")), song("Seven", &["X"]));
    assert_eq!(song_of(&row("Mr. YT", "No. 1 (Regard)")), song("No. 1 (Regard)", &["Mr. YT"]));
    assert_eq!(song_of(&row("Simon & Garfunkel", "America")), song("America", &["Simon & Garfunkel"]));
    assert_eq!(song_of(&row("A feat. B, C", "T")), song("T", &["A", "B", "C"]));
    assert_eq!(song_of(&row("A ft. a", "T")), song("T", &["A"]));
    for (artist, title) in [("ID", "ID"), ("Someone", "ID"), ("", "Untitled"), ("Unknown", "Track"), ("A", "  ")] {
        assert_eq!(song_of(&row(artist, title)), None, "{artist} – {title}");
    }
    // The recorded episode's: every row names a song.
    let ep = parse_episode(EPISODE).unwrap();
    let songs: Vec<Song> = ep.tracklist.iter().filter_map(song_of).collect();
    assert_eq!(songs.len(), 24);
    assert_eq!(songs[1], Song { title: "Renaissance".into(), artists: vec!["Vince Watson".into()] });
}
