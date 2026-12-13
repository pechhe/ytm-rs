import SwiftUI

@main
struct YtmIOSApp: App {
    @UIApplicationDelegateAdaptor(YtmAppDelegate.self) private var appDelegate
    @StateObject private var store = YtmCoreStore(directory: Self.libraryDirectory)
    @StateObject private var client = YTMClient()
    @StateObject private var player = DjAudioEngine()
    @StateObject private var radio = RadioModel()
    @StateObject private var handoff = HandoffModel.app()
    @StateObject private var welcome = WelcomeModel()
    @ObservedObject private var alerts = RadioAlerts.shared
    @Environment(\.scenePhase) private var scenePhase

    var body: some Scene {
        WindowGroup("Peach Music") {
            root
                // The welcome the first time, and the splash at each launch, over the app.
                .overlay { WelcomeGate() }
                .environmentObject(welcome)
                .environmentObject(store)
                .environmentObject(client)
                .environmentObject(player)
                .environmentObject(player.clock)
                .environmentObject(OfflineDownloadManager.shared)
                .environmentObject(OnDemandRadioPlayer.shared)
                .environmentObject(radio)
                .environmentObject(radio.clock)
                .environmentObject(handoff)
                .environmentObject(alerts)
                .onChange(of: scenePhase, initial: true) { old, phase in
                    handoff.libraryStore = store
                    player.handoff = handoff
                    store.onLightSyncChanged = { [weak handoff] in handoff?.pushLibraryDelta(force: true) }
                    store.onListenLaterChanged = { [weak client] items in
                        guard let client else { return }
                        OfflineDownloadManager.shared.syncListenLaterAutoDownload(items: items, client: client)
                    }
                    handoff.setActive(phase != .background)
                    if phase == .active { handoff.pushLibraryDelta(force: false) }
                    // Back in the app: the followed shows' notifications are brought up to
                    // date; leaving it, background app refresh keeps them going.
                    if phase == .active, old != .active { alerts.reschedule() }
                    if phase == .background { RadioAlerts.scheduleBackgroundRefresh() }
                }
                // Library's smart playlist rows count the account's songs, as their pages do.
                .onChange(of: client.smartPlaylistAccountScope, initial: true) { _, scope in
                    store.setSmartPlaylistAccountScope(scope)
                }
                .onAppear {
                    player.bind(store: store, client: client)
                    if Self.libraryDirectory == nil { store.removeRadioFixtures() }
                    #if DEBUG
                    RadioSample.seed(store: store)
                    #endif
                    radio.bind(store: store)
                    alerts.bind(store: store, radio: radio)
                    handoff.bind(HandoffAppPlayback(player: player, radio: radio, store: store))
                    #if DEBUG
                    alerts.openAfterLaunch()
                    if ProcessInfo.processInfo.arguments.contains("--radio-debug") { return }
                    if Demo.isOn {
                        Demo.seed(store: store, client: client, player: player)
                        if Demo.radio, let station = radio.stations.first(where: { Demo.station == nil || $0.name == Demo.station }) {
                            radio.tune(Demo.broken ? Demo.brokenStation(station) : station)
                            radio.setCapturing(Demo.capture)
                            if Demo.rewind {
                                Task { try? await Task.sleep(for: .seconds(40)); radio.rewind() }
                            }
                            if Demo.scrub {
                                Task {
                                    let steps: [() -> Void] = [radio.pause, radio.resume, { radio.rewind() }, radio.pause, radio.resume, radio.goLive]
                                    try? await Task.sleep(for: .seconds(40))
                                    for step in steps {
                                        step()
                                        try? await Task.sleep(for: .seconds(5))
                                    }
                                }
                            }
                        }
                        return
                    }
                    #endif
                    if client.isSignedIn {
                        Task { await client.syncLibrary(into: store) }
                    }
                }
        }
    }

    /// The app's own library, but a separate one for a Debug run with fixtures, so they never
    /// reach the real library, nor a Release build installed over this one.
    static var libraryDirectory: URL? {
        #if DEBUG
        Fixtures.directory
        #else
        nil
        #endif
    }

    @ViewBuilder private var root: some View {
        #if DEBUG
        if ProcessInfo.processInfo.arguments.contains("--radio-debug") {
            RadioDebugView()
        } else {
            RootView()
        }
        #else
        RootView()
        #endif
    }
}

#if DEBUG
/// Runs that seed fixtures (`-YtmDemo`, `-YtmRadioSample`) keep their library apart from the
/// app's own: a launch without those flags, or any Release build, never sees what they saved.
enum Fixtures {
    static var directory: URL? {
        guard Demo.isOn || RadioSample.isOn else { return nil }
        return FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first!
            .appendingPathComponent("ytm-rs-fixtures", isDirectory: true)
    }
}

/// Screenshot runs, without signing in or playing audio: `-YtmDemo YES` fills the fixtures
/// library with real songs' covers and opens Now Playing; `-YtmDemoTrack N` picks the song,
/// `-YtmDemoPanel home|library|playlist|smart|albums|albumlist|albumeditor|search|settings|radio|menu|dj|queue` what's open,
/// and `-YtmDemoRadio YES` tunes in the first station too, which plays over the song;
/// `-YtmDemoCapture YES` switches "What's this song?" on, and `-YtmDemoRewind YES` goes back
/// 30 s once 40 s are held; `-YtmDemoScrub YES` instead, from 40 s in, pauses, plays, goes
/// back 30 s, pauses, plays and goes live, 5 s apart, for the rewind bars' measurements.
/// `-YtmDemoBroken YES` makes it fail for real: a song that won't load is played, or the
/// station's stream can't be reached. `-YtmDemoAudioBusy YES` plays the song, and the
/// system refuses the audio session the first time it's asked, as when a call or another
/// app holds it; play asks again. `-YtmDemoIdle YES` queues nothing, so nothing is playing.
enum Demo {
    static var isOn: Bool { UserDefaults.standard.bool(forKey: "YtmDemo") }
    static var panel: String? { UserDefaults.standard.string(forKey: "YtmDemoPanel") }
    static var radio: Bool { UserDefaults.standard.bool(forKey: "YtmDemoRadio") }
    static var capture: Bool { UserDefaults.standard.bool(forKey: "YtmDemoCapture") }
    static var rewind: Bool { UserDefaults.standard.bool(forKey: "YtmDemoRewind") }
    static var scrub: Bool { UserDefaults.standard.bool(forKey: "YtmDemoScrub") }
    static var broken: Bool { UserDefaults.standard.bool(forKey: "YtmDemoBroken") }
    static var audioBusy: Bool { UserDefaults.standard.bool(forKey: "YtmDemoAudioBusy") }
    static var idle: Bool { UserDefaults.standard.bool(forKey: "YtmDemoIdle") }
    /// `-YtmDemoQueueHistory YES`: the queue's History holds nine songs played before, the
    /// same each run (Phoenix's two, then Late Night Drives' others, the latest last) and
    /// nothing from the library's own history; what plays next is as it would be without it.
    static var queueHistory: Bool { UserDefaults.standard.bool(forKey: "YtmDemoQueueHistory") }
    /// `-YtmDemoStation <name>`: the station `-YtmDemoRadio` tunes in, rather than the first.
    static var station: String? { UserDefaults.standard.string(forKey: "YtmDemoStation") }
    /// `-YtmDemoRadioPage stations|tape|nts`: the Radio page shown, rather than On air.
    static var radioPage: String? { UserDefaults.standard.string(forKey: "YtmDemoRadioPage") }
    /// On NTS, `-YtmDemoNts episodes` scrolls to the episodes; `-YtmDemoNts <episode path>`
    /// opens that episode, and `-YtmDemoNtsPlaylist YES` then its playlist, matched for
    /// real (signed out) and never saved.
    static var nts: String? { UserDefaults.standard.string(forKey: "YtmDemoNts") }
    static var ntsPlaylist: Bool { UserDefaults.standard.bool(forKey: "YtmDemoNtsPlaylist") }

    /// The station, at an address that can't resolve.
    static func brokenStation(_ station: RadioStation) -> RadioStation {
        RadioStation(name: station.name, url: "https://stream.invalid/live", about: station.about, added: false, logo: station.logo)
    }
    static let searchQuery = "e"
    /// `-YtmDemoArtist <UC… id or name>`: the artist page opened over the area;
    /// `-YtmDemoArtist song:<video id>`, one of `twoNamesakes`' artist, as Go to Artist opens it.
    @MainActor static func artist(in store: YtmCoreStore) -> ArtistRoute? {
        guard isOn, let a = UserDefaults.standard.string(forKey: "YtmDemoArtist"), !a.isEmpty else { return nil }
        if a.hasPrefix("song:") {
            store.upsertTracks(twoNamesakes)
            return store.tracks.first { $0.video_id == a.dropFirst(5) }.flatMap { ArtistRoute.of($0.toInput()) }
        }
        return a.hasPrefix("UC") && !a.contains(" ") ? ArtistRoute(browseId: a, name: "") : ArtistRoute(browseId: nil, name: a)
    }

    /// Songs by two artists both called Phoenix (the French band, a Romanian one), kept
    /// with their artists' ids as a search or a library sync keeps them.
    static let twoNamesakes = [
        TrackInputDTO(video_id: "QXtfX050l9k", title: "Lisztomania", artist: "Phoenix", album: "Wolfgang Amadeus Phoenix", duration_secs: 242,
                      art_url: "https://yt3.googleusercontent.com/atX0HYZyj-i1Wce_xYDBQN0RpA4bd2ae-eiF5ovyAVvJSACnVLnAn2Q5Yi1ulA0ON4PCrOlCrN3h0kI=w120-h120-l90-rj",
                      is_upload: false, artist_id: "UCAoGVyUtK3AHYwjJ0xDFbFw"),
        TrackInputDTO(video_id: "hyPohAVa980", title: "Numai una", artist: "Phoenix", album: "În umbra marelui urs", duration_secs: 344,
                      art_url: "https://yt3.googleusercontent.com/4JBoHTr3faDhvqEg1J5DHh7Ph5HrkriCEevaDmLzFrJVMqRYY7RIO5DJCoc8JQrC1-P2aoNoMx-NSqSzPQ=w120-h120-l90-rj",
                      is_upload: false, artist_id: "UCoeZmQNRj50SU1ggwNQR5bA"),
    ]

    /// Now Playing opens over the area unless the panel is an area or a playlist.
    static var opensNowPlaying: Bool {
        isOn && [nil, "menu", "dj", "queue"].contains(panel)
    }

    static var area: Area? {
        guard isOn else { return nil }
        switch panel {
        case "home": return .home
        case "search": return .search
        case "radio": return .radio
        default: return .library
        }
    }

    private static let songs: [(String, String, String, String, UInt32, String)] = [
        ("NMRhx71bGo4", "Let It Happen", "Tame Impala", "Currents", 468, "J67cuSWAzGMlj8d9orcAZjPHsl8RWcXIXkT1d8mGmx9jmXPvXkYpFzuLnucmaqJwVMqxPlSq1GbqPeQy"),
        ("NSTUVHsb9xw", "Happier Than Ever", "Billie Eilish", "Happier Than Ever", 299, "pWO2rD8Q-ewDGhzt6_WU4ML9IVEdSxys8ENJMKr1msKrGC1PDIFycSNbwhoT9zoDdTp4X7ioo2T42S0"),
        ("wU26xVT_vBU", "One More Time (Radio Edit)", "Daft Punk", "One More Time", 321, "_pY9BvNbeIpT2PUw_hQszOM3PZzmBRdi5uGNL8U6ZVE8AvApw7WqgMotzoGg7kk_ip8yj9VBkAJlgwv7_A"),
        ("Q6MhT4n9nKI", "Delilah (pull me out of this)", "Fred again.. & Delilah Montagu", "Actual Life 3", 251, "-Z36hDM3qPoz7zOQN0npbjGB1tAhuSNqmuKSGq_LmX7hzcqPOwf7HZTGfFq0dH4jevzJ5pL_GxwzfcbX"),
        ("JFaNw765L2E", "10% (feat. Kali Uchis)", "KAYTRANADA", "BUBBA", 187, "2N3HPOLUebBuocb-Qb-yx7VxPEg20RyFmOtA7pgoHJVxIyWbIkea5P5R1N5rIhLPg0ZeBxGOb7_TBOMGOQ"),
        ("VNg3MxYKSi0", "Latch (feat. Sam Smith)", "Disclosure", "Latch", 257, "G05aLusDwl3E2LE3jVnIQ_GERNgkzhhyUDU9tViR9Ajbl_QyQcg-2ucWf_EsibIV8z3ST7Y4OoijiZL9"),
        ("lXc8EHmFXOM", "Glue", "Bicep", "Bicep", 270, "z1XbjaEeIeXgmAsR3HuBZa9euPyg6LfqxsXhBRTCMWnqTJ7cj8-5kkztsnlfXFHllFdF_RUZP5Kxc7ZK"),
        ("J7p4bzqLvCw", "Blinding Lights", "The Weeknd", "Blinding Lights", 202, "R_cjQK3wwLPEzri1jerx-79zgzGocoKvwGU3NMONaTsaMM0Idd641pfB8r5jgfpn6I8JAoFtf9RBIcI"),
    ]

    @MainActor
    static func seed(store: YtmCoreStore, client: YTMClient, player: DjAudioEngine) {
        let inputs = songs.map { id, title, artist, album, secs, art in
            TrackInputDTO(video_id: id, title: title, artist: artist, album: album, duration_secs: secs,
                          art_url: "https://yt3.googleusercontent.com/\(art)=w120-h120-l90-rj", is_upload: false)
        }
        store.upsertTracks(Array(inputs.prefix(3)), liked: true)
        store.upsertTracks(Array(inputs.dropFirst(3)))
        func entries(_ ids: [String], _ list: String) -> [PlaylistEntry] {
            ids.enumerated().map { PlaylistEntry(videoId: $1, setVideoId: "\(list)-\($0)") }
        }
        let ids = inputs.map(\.video_id)
        let lateNight = entries(ids, "PLdemo1")
        client.showDemoPlaylists([
            YtmPlaylistSummary(id: "LM", title: "Liked Music", subtitle: "Auto playlist", artURL: nil),
            YtmPlaylistSummary(id: "PLdemo1", title: "Late Night Drives", subtitle: "Henry · 8 songs", artURL: inputs[0].art_url),
            YtmPlaylistSummary(id: "PLdemo2", title: "Warm-up", subtitle: "Henry · 5 songs", artURL: inputs[4].art_url),
        ], entries: ["LM": entries(Array(ids.prefix(3)), "LM"), "PLdemo1": lateNight, "PLdemo2": entries(Array(ids.suffix(5)), "PLdemo2")])
        let byId = Dictionary(store.tracks.map { ($0.video_id, $0) }, uniquingKeysWith: { a, _ in a })
        // Playing from Late Night Drives, as a tap on one of its songs would.
        let queue = lateNight.compactMap { entry in
            byId[entry.videoId].map { QueueItem($0, from: PlaylistOrigin(playlistId: "PLdemo1", entry: entry)) }
        }
        if !idle {
            // `-YtmDemoQueued YES`: two songs queued by hand, in "Next in queue".
            let queued = UserDefaults.standard.bool(forKey: "YtmDemoQueued")
                ? ids.suffix(2).compactMap { byId[$0].map { QueueItem($0) } } : []
            let start = UserDefaults.standard.integer(forKey: "YtmDemoTrack")
            let showing = queue.indices.contains(start) ? queue[start].track.video_id : nil
            let history = queueHistory
                ? twoNamesakes.map { QueueItem(TrackRecordDTO(queued: $0)) }
                    + queue.reversed().filter { $0.track.video_id != showing }.map { QueueItem($0.track) }
                : []
            player.showDemoQueue(queue, at: start, context: .playlist("PLdemo1", name: "Late Night Drives"),
                                 queued: queued, history: history)
            if audioBusy { player.startDemoSong() }
        }
        if broken, !radio {
            let wontLoad = TrackInputDTO(video_id: "zzzzzzzzzzz", title: "Won't Load", artist: "Sample", album: nil,
                                         duration_secs: 200, art_url: inputs[0].art_url, is_upload: false)
            store.upsertTracks([wontLoad])
            if let track = store.tracks.first(where: { $0.video_id == wontLoad.video_id }) {
                player.playList([track], startAt: 0, context: .playlist("PLdemo1", name: "Late Night Drives"))
            }
        }
        client.showDemoSearch(Array(inputs.reversed().prefix(5)))
        seedHome(client: client, inputs: inputs)
        store.upsertSmartPlaylist(SmartPlaylistDTO(
            id: "smart-demo", name: "Loved Lately", match_all: true,
            rules: [SmartRuleNodeDTO(SmartRuleDTO(field: "PlayCount", op: "GreaterOrEqual", value: "0"))],
            sort_by: "Title", sort_desc: false, limit: 100, ytm_mirror_playlist_id: nil, created_at: 0, updated_at: 0
        ))
        seedAlbums(store: store)
    }

    /// Home as YouTube Music fills it for an account (`-YtmDemoPanel home`): mood chips,
    /// Listen again's songs, release, playlist and artist, Quick picks' songs, and mixes.
    @MainActor private static func seedHome(client: YTMClient, inputs: [TrackInputDTO]) {
        let tracks = inputs.map { t in
            YtmTrack(videoId: t.video_id, title: t.title, artist: t.artist, album: t.album, durationSecs: t.duration_secs,
                     artURL: t.art_url, setVideoId: nil)
        }
        func big(_ url: String?) -> String? { url.map { Artwork.sized($0, px: 544) } }
        func card(_ track: YtmTrack) -> YtmHomeCard {
            YtmHomeCard(title: track.title, subtitle: "Song • \(track.artist)", artURL: big(track.artURL), target: .song(track),
                        artist: track.artist, artistId: nil)
        }
        let titles = ["Relax", "Energize", "Party", "Focus", "Feel good", "Workout"]
        // As YouTube Music sends them: a selected chip's params are the ones that clear it.
        func chips(selected: String?) -> [YtmHomeChip] {
            titles.map { title in
                let params = "demo-\(title.lowercased())"
                return YtmHomeChip(title: title, params: params == selected ? nil : params, selected: params == selected)
            }
        }
        let listenAgain: [YtmHomeCard] = [
            card(tracks[0]),
            YtmHomeCard(title: tracks[2].album ?? "", subtitle: "Single • \(tracks[2].artist) • 2000", artURL: big(tracks[2].artURL),
                        target: .album(browseId: "MPREb_demo2", playlistId: nil), artist: tracks[2].artist, artistId: nil),
            YtmHomeCard(title: tracks[4].artist, subtitle: "Artist", artURL: big(tracks[4].artURL), target: .artist("UCdemoKaytranada"),
                        artist: nil, artistId: nil),
            YtmHomeCard(title: "Late Night Drives", subtitle: "Playlist • Henry", artURL: big(tracks[0].artURL), target: .playlist("PLdemo1"),
                        artist: nil, artistId: nil),
            card(tracks[5]),
            card(tracks[6]),
        ]
        let mixes: [YtmHomeCard] = [
            YtmHomeCard(title: "Warm-up", subtitle: "Playlist • Henry • 5 songs", artURL: big(tracks[4].artURL), target: .playlist("PLdemo2"),
                        artist: nil, artistId: nil),
            YtmHomeCard(title: "Liked Music", subtitle: "Auto playlist", artURL: big(tracks[1].artURL), target: .playlist("LM"),
                        artist: nil, artistId: nil),
            YtmHomeCard(title: "Late Night Drives", subtitle: "Playlist • Henry • 8 songs", artURL: big(tracks[7].artURL), target: .playlist("PLdemo1"),
                        artist: nil, artistId: nil),
        ]
        let shelves = [
            YtmHomeShelf(id: "listen-again", title: "Listen again", strapline: "HENRY", kind: .cards(listenAgain)),
            YtmHomeShelf(id: "quick-picks", title: "Quick picks", strapline: nil, kind: .songs(tracks, rows: 4)),
            YtmHomeShelf(id: "mixes", title: "Your playlists", strapline: nil, kind: .cards(mixes)),
        ]
        // Read as YouTube Music's pages are, after a moment: more shelves after the first
        // page; Focus has none; Party fails the first time it's asked for (Try Again then
        // brings it); Relax comes quickly and Energize slowly, so one tapped before the other
        // is an earlier load ending first.
        var partyAsked = false
        client.showDemoHome { params, continuation in
            let wait: Duration = params == "demo-energize" ? .seconds(3) : params == "demo-relax" ? .seconds(1) : .milliseconds(400)
            try await Task.sleep(for: wait)
            if continuation != nil {
                return YtmHomePage(chips: [], shelves: [
                    YtmHomeShelf(id: "mixed-for-you", title: "Mixed for you", strapline: nil, kind: .cards(mixes.reversed())),
                ], continuation: nil)
            }
            switch params {
            case nil:
                return YtmHomePage(chips: chips(selected: nil), shelves: shelves, continuation: "demo-more")
            case "demo-focus":
                return YtmHomePage(chips: chips(selected: params), shelves: [], continuation: nil)
            case "demo-party" where !partyAsked:
                partyAsked = true
                throw URLError(.notConnectedToInternet)
            default:
                return YtmHomePage(chips: chips(selected: params), shelves: Array(shelves.reversed()), continuation: nil)
            }
        }
    }

    /// The songs' albums saved over the last year, with stars and genres as a Mac sync
    /// brings them, a hand-picked list and a smart one a season (`-YtmDemoPanel albums`,
    /// `albumlist`, `albumeditor`).
    @MainActor private static func seedAlbums(store: YtmCoreStore) {
        let now = Int64(Date().timeIntervalSince1970)
        let day: Int64 = 86_400
        let genres = [["psychedelic rock", "neo-psychedelia"], ["pop", "alternative pop"], ["house", "french house"], ["house", "electronic"],
                      ["electronic", "r&b"], ["uk garage", "house"], ["electronic", "breakbeat"], ["synth-pop", "r&b"]]
        let years = [2015, 2021, 2000, 2022, 2019, 2012, 2017, 2019]
        let stars = [5, 4, 5, 3, 4, 0, 5, 3]
        var albums: [[String: Any]] = []
        var ratings: [[String: Any]] = []
        for (i, song) in songs.enumerated() {
            let id = "MPREb_demo\(i)"
            albums.append([
                "browse_id": id, "title": song.3, "artist": song.2, "year": years[i],
                "art_url": "https://yt3.googleusercontent.com/\(song.5)=w544-h544-l90-rj",
                "saved_at": now - Int64(i) * 45 * day, "genres": ["musicbrainz": genres[i]], "genres_fetched_at": now,
            ])
            if stars[i] > 0 {
                ratings.append(["browse_id": id, "title": song.3, "artist": song.2, "stars": stars[i], "rated_at": now])
            }
        }
        func list(_ id: String, _ name: String, kind: String, rules: [[String: Any]] = [], series: [String: Any]? = nil, items: [Int] = [], made: Int64) -> [String: Any] {
            var l: [String: Any] = [
                "id": id, "name": name, "kind": kind, "match_all": true, "rules": rules, "sort_by": "Stars", "sort_desc": true,
                "items": items.map { ["album_id": "MPREb_demo\($0)", "added_at": now] }, "created_at": made, "updated_at": now,
            ]
            if let series { l["series"] = series }
            return l
        }
        let december = Calendar.current.component(.month, from: Date()) == 12
        let anchorYear = Calendar.current.component(.year, from: Date()) - (december ? 0 : 1)
        let snapshot: [String: Any] = [
            "version": 1, "exported_at": now, "tracks": [], "smart_playlists": [], "folders": [],
            "saved_albums": albums, "album_ratings": ratings,
            "album_lists": [
                list("al-demo-desert", "Desert Island", kind: "manual", items: [2, 0, 6, 4], made: 1),
                list("al-demo-seasons", "Dance Floor by Season", kind: "smart", rules: [
                    ["field": "Stars", "op": "GreaterOrEqual", "value": "3", "value2": ""],
                    ["field": "Genre", "op": "IsAnyOf", "value": "house, electronic, uk garage", "value2": ""],
                    ["field": "SavedDate", "op": "InLastDays", "value": "1 year", "value2": ""],
                    // Made on the Mac: a group, kept as it is on the phone.
                    ["match_all": false, "negate": true, "rules": [["field": "Genre", "op": "Contains", "value": "ambient", "value2": ""]]],
                ], series: [
                    "field": "SavedDate", "length": 3, "unit": "months", "anchor": "\(anchorYear)-12-01",
                    "labels": ["Winter", "Spring", "Summer", "Fall"], "name_template": "{label} {year}", "year_rule": "midpoint",
                ], made: 2),
            ],
        ]
        guard let data = try? JSONSerialization.data(withJSONObject: snapshot) else { return }
        _ = store.mergeSyncSnapshotJSON(String(decoding: data, as: UTF8.self))
    }
}
#endif
