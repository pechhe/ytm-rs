// Build the host Rust core with cargo build -p ytm-core --locked, then run:
// mkdir -p /tmp/ytm-artist-probe-scratch
// swiftc -I crates/ytm-core/include -L "$CARGO_TARGET_DIR/debug" -lytm_core \
//   ios/YtmIOS/Sources/{YTMClient,YTMAPI,YtmCoreBridge,SmartPlaylistDTO,RadioStream,RadioAlertPlan,RadioRecognition,RadioDecoder,ArtistTint,ArtistRoute}.swift \
//   ios/YtmIOS/Sources/Handoff/{HandoffCore,HandoffQueue}.swift \
//   ios/Tests/ArtistPageProbe.swift -o /tmp/ytm-artist-probe-scratch/probe
// /tmp/ytm-artist-probe-scratch/probe
//
// Artist pages on iPhone, against responses saved from YouTube Music (signed out, trimmed to
// a few rows each, in ios/Tests/ArtistFixtures): the ids parsed from them, a credit only partly
// linked and the first artist looked up by name, a song handed over from the Mac that's
// kept here, a radio capture's, a subscription YouTube Music refuses, searches answered out of
// order or replaced, and the page colours' contrast.
import Foundation

private let fixtures = URL(fileURLWithPath: #filePath).deletingLastPathComponent().appendingPathComponent("ArtistFixtures")

private func fixture(_ name: String) -> [String: Any] {
    let data = try! Data(contentsOf: fixtures.appendingPathComponent(name + ".json"))
    return try! JSONSerialization.jsonObject(with: data) as! [String: Any]
}

private func check(_ ok: Bool, _ what: String) {
    if !ok {
        print("FAIL: \(what)")
        exit(1)
    }
    print("ok: \(what)")
}

/// Answers the app's requests from the fixtures; a search for "slow" waits to be let go.
private final class ArtistStub: URLProtocol, @unchecked Sendable {
    static let held = AsyncStream<ArtistStub>.makeStream()
    nonisolated(unsafe) static var subscription = #"{"status":"STATUS_FAILED"}"#

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    override func startLoading() {
        let path = request.url!.path
        if path == "/" {
            reply(Data(#"{"LOGGED_IN":true,"VISITOR_DATA":"test"}"#.utf8))
            return
        }
        let body = try! JSONSerialization.jsonObject(with: Self.body(request)) as! [String: Any]
        switch path {
        case "/youtubei/v1/subscription/subscribe", "/youtubei/v1/subscription/unsubscribe":
            reply(Data(Self.subscription.utf8))
        case "/youtubei/v1/search":
            let songs = (body["params"] as? String) == "EgWKAQIIAWoMEAMQBBAJEAoQBRAV"
            switch body["query"] as? String {
            case "slow": Self.held.continuation.yield(self)
            case "songs fail" where songs: reply(Data("{}".utf8), status: 500)
            default: reply(try! JSONSerialization.data(withJSONObject: fixture(songs ? "search-songs-earfquake" : "search-artists-phoenix")))
            }
        default:
            preconditionFailure("Unexpected request: \(path)")
        }
    }

    static func body(_ request: URLRequest) -> Data {
        if let body = request.httpBody { return body }
        let stream = request.httpBodyStream!
        stream.open()
        defer { stream.close() }
        var buffer = [UInt8](repeating: 0, count: 4096), bytes = Data()
        while case let n = stream.read(&buffer, maxLength: buffer.count), n > 0 { bytes.append(contentsOf: buffer.prefix(n)) }
        return bytes
    }

    func reply(_ data: Data, status: Int = 200) {
        let response = HTTPURLResponse(url: request.url!, statusCode: status, httpVersion: nil, headerFields: nil)!
        client!.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client!.urlProtocol(self, didLoad: data)
        client!.urlProtocolDidFinishLoading(self)
    }
}

@main
struct ArtistPageProbe {
    @MainActor static func main() async throws {
        parsedIds()
        partlyLinked()
        try captured()
        try capturedToMenu()
        try namesAsTheCoreMatches()
        storedIds()
        try firstArtistKept()
        handedOver()
        tintContrast()

        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [ArtistStub.self]
        config.httpShouldSetCookies = false
        let api = YTMAPI(cookie: nil, session: URLSession(configuration: config))
        let client = YTMClient(api: api, scope: nil)
        await subscriptions(client)
        await searches(client)
        print("Artist page probe passed")
    }

    /// The ids every parsed song and page carries: a song's first credited artist's, from
    /// its runs, wherever songs are read.
    @MainActor static func parsedIds() {
        let tyler = "UCo1DYcm1IZ9v3UPkpiAcgtg"
        let songs = YTMAPI.tracks(in: fixture("search-songs-earfquake"))
        check(songs.first?.title == "EARFQUAKE" && songs.first?.artist == "Tyler, The Creator", "search: EARFQUAKE by Tyler, The Creator")
        check(songs.first?.artistId == tyler, "search: Tyler's id from the song's runs, comma and all")
        check(songs.dropFirst().first?.artist == "DJ Fresh & Diplo" && songs.dropFirst().first?.artistId == "UCetjJyVFhwFf6P8-NXDNHuQ",
              "search: two artists credited, the first one's id")
        check(YTMClient.input(songs[0]).artist_id == tyler, "the id carried into what the store keeps")
        check(YTMClient.input(songs[0], upload: true).artist_id == nil, "an upload has no artist page")

        let queue = YTMAPI.panelTracks(in: fixture("next-earfquake"))
        check(!queue.isEmpty && queue[0].artistId == tyler, "queue (next): Tyler's id from the byline")
        check(queue.allSatisfy { $0.artistId?.hasPrefix("UC") == true }, "queue (next): every song an artist's id")

        let release = YTMAPI.releaseTracks(in: fixture("release-igor"), title: "IGOR", artist: "Tyler, The Creator", artistId: tyler, artURL: "art")
        check(release.count == 3 && release.allSatisfy { $0.album == "IGOR" && $0.artistId == tyler && !$0.artist.isEmpty },
              "release page: its songs, the release's artist where a row leaves them out")

        let phoenix = YTMAPI.artists(in: fixture("search-artists-phoenix"))
        check(phoenix.count >= 2 && phoenix[0].name == "Phoenix" && phoenix[1].name == "Phoenix" && phoenix[0].id != phoenix[1].id,
              "artist search: two artists called Phoenix, two pages")
        check(YTMAPI.named("phoenix", in: phoenix)?.id == phoenix[0].id, "by name alone: the best match of that name")

        let travis = YTMAPI.artist(id: "UCf_gP4AMRSgAfyzbkeS9k4g", from: fixture("artist-travis-scott"))
        check(travis.name == "Travis Scott", "artist page: name")
        check(travis.channelId == "UCtxdfwb9wfkoGocVUAJ-Bmg", "artist page: the channel Subscribe follows (not the page's own id)")
        check(travis.radio?.playlistId.hasPrefix("RD") == true, "artist page: station playlist")
        check(travis.topSongsPlaylistId?.hasPrefix("OLAK5uy_") == true || travis.topSongsPlaylistId?.hasPrefix("PL") == true,
              "artist page: Top Songs playlist (\(travis.topSongsPlaylistId ?? "none"))")
        check(!travis.topSongs.isEmpty && travis.topSongs.allSatisfy { $0.artistId?.hasPrefix("UC") == true }, "artist page: top songs with artists' ids")
        check(!travis.albums.isEmpty && travis.albums.allSatisfy { $0.id.hasPrefix("MPREb_") }, "artist page: albums by their pages")
        check(travis.albums.contains { $0.playlistId?.hasPrefix("OLAK5uy_") == true }, "artist page: albums' playlists")
        check(travis.featured?.single == false, "artist page: an album featured")
        // A release's line: its year never last behind a long name, and on the artist's
        // page without what the shelf says.
        let album = travis.albums[0], single = travis.singles.first
        check(album.kindSaid && album.line() == album.year.map(String.init), "release line: an album on its artist's page, its year alone (\(album.line()))")
        check(album.line(artist: "Travis Scott") == "Album · \(album.year!) · Travis Scott", "release line elsewhere: kind, year, artist")
        check(single.map { !$0.kindSaid && $0.line() == "\($0.kind) · \($0.year!)" } ?? true, "release line: from Singles & EPs, its kind and year (\(single?.line() ?? "none"))")
    }

    /// A song record kept before artists' ids were still reads; one with an id keeps it.
    static func storedIds() {
        let old = #"{"video_id":"v","title":"t","artist":"a","album":null,"duration_secs":null,"art_url":null,"is_upload":false,"liked_at":null,"first_seen_at":0,"play_count":0,"skip_count":0,"last_played_at":null,"release_year":null,"bpm":null,"musical_key":null,"beat_offset_ms":null,"outro_cue_ms":null,"intro_cue_ms":null,"source":"ytm","spotify_uri":null}"#
        let record = try? JSONDecoder().decode(TrackRecordDTO.self, from: Data(old.utf8))
        check(record != nil && record?.artist_id == nil, "a stored song without an artist id decodes")
        let new = old.replacingOccurrences(of: #""spotify_uri":null"#, with: #""spotify_uri":null,"artist_id":"UCx""#)
        let withId = try? JSONDecoder().decode(TrackRecordDTO.self, from: Data(new.utf8))
        check(withId?.artist_id == "UCx" && withId?.toInput().artist_id == "UCx", "a stored song's artist id, and into a write")
        let encoded = try! JSONSerialization.jsonObject(with: JSONEncoder().encode(withId!.toInput())) as! [String: Any]
        check(encoded["artist_id"] as? String == "UCx", "the id written to the Rust store")
    }

    /// Every text colour reads (WCAG AA, 4.5:1) on every fill, resting and pressed, from any
    /// photo: hues all round, pale to dark, grey to vivid.
    static func tintContrast() {
        var worst = (99.0, "")
        for h in stride(from: 0.0, to: 1.0, by: 1.0 / 36) {
            for s in [0, 0.2, 0.5, 0.8, 1] {
                for b in stride(from: 0.0, through: 1.0, by: 0.05) {
                    let t = ArtistTint(ArtistTint.RGB(hue: h, saturation: s, brightness: b))
                    for fill in [t.background, t.raised, t.pressed] {
                        for ink in [t.text, t.secondary] {
                            let c = ink.contrast(fill)
                            if c < worst.0 { worst = (c, "h \(h) s \(s) b \(b)") }
                        }
                    }
                    if t.secondary.contrast(t.background) > t.text.contrast(t.background) * 0.95 {
                        check(false, "secondary text dimmer than text at h \(h) s \(s) b \(b)")
                    }
                }
            }
        }
        check(worst.0 >= 4.5, "tint: text and secondary text 4.5:1 or more on page, raised and pressed (worst \(String(format: "%.2f", worst.0)) at \(worst.1))")
        // Doja Cat's photo ends in a warm mid pink, the colour round 1 measured 3.57:1 on.
        let doja = ArtistTint(ArtistTint.RGB(0.78, 0.47, 0.52))
        check([doja.background, doja.raised, doja.pressed].allSatisfy { doja.secondary.contrast($0) >= 4.5 }, "tint: a mid pink's featured card")
        // The Romanian Phoenix's photo is grey: its fainter text still fainter.
        let grey = ArtistTint(ArtistTint.RGB(0.42, 0.42, 0.42))
        check(grey.secondary != grey.text, "tint: a mid grey's fainter text still fainter than its text")
    }

    /// YouTube Music answering 200 with STATUS_FAILED hasn't subscribed: the page's star
    /// goes back, with a notice. An answer without that has.
    @MainActor static func subscriptions(_ client: YTMClient) async {
        client.setCookies("SAPISID=A")
        let artist = YTMAPI.artist(id: "UCf_gP4AMRSgAfyzbkeS9k4g", from: fixture("artist-travis-scott"))
        ArtistStub.subscription = #"{"status":"STATUS_FAILED"}"#
        client.notice = nil
        check(await client.setSubscribed(artist, true) == false, "subscribe refused (STATUS_FAILED): not subscribed")
        check(client.notice?.contains("Couldn't subscribe") == true, "subscribe refused: a notice says so")
        client.notice = nil
        check(await client.setSubscribed(artist, false) == false, "unsubscribe refused (STATUS_FAILED): not changed")
        check(client.notice?.contains("Couldn't unsubscribe") == true, "unsubscribe refused: a notice says so")
        ArtistStub.subscription = #"{"actions":[]}"#
        client.notice = nil
        check(await client.setSubscribed(artist, true) == true && client.notice == nil, "subscribe accepted")
        client.signOut()
        check(await client.setSubscribed(artist, true) == false, "signed out: nothing to subscribe with")
    }

    /// "DJ Fresh & Diplo" as the fixture has it, but with DJ Fresh's link gone: the song has
    /// no artist id (never Diplo's), and DJ Fresh stays first in its credit, so a name
    /// lookup finds them, in a search row and in a queue.
    @MainActor static func partlyLinked() {
        func unlinked(_ node: Any, _ name: String) -> Any {
            if var dict = node as? [String: Any] {
                if dict["text"] as? String == name { dict["navigationEndpoint"] = nil }
                return dict.mapValues { unlinked($0, name) }
            }
            if let arr = node as? [Any] { return arr.map { unlinked($0, name) } }
            return node
        }
        let fixtureSongs = YTMAPI.tracks(in: fixture("search-songs-earfquake"))
        let songs = YTMAPI.tracks(in: unlinked(fixture("search-songs-earfquake"), "DJ Fresh"))
        let diplo = fixtureSongs.first { $0.artist == "DJ Fresh & Diplo" }
        check(diplo != nil && songs.contains { $0.videoId == diplo!.videoId }, "partly linked: the fixture's DJ Fresh & Diplo song")
        let song = songs.first { $0.videoId == diplo?.videoId }
        check(song?.artist == "DJ Fresh & Diplo" && song?.artistId == nil, "partly linked search row: no id, not Diplo's (\(song?.artistId ?? "none"))")
        check(YTMClient.input(song!).artist_id == nil, "partly linked: the store keeps no id")
        // Looked up by the first artist's name from the runs, not the credit as shown: live,
        // the whole credit's search found the linked, later artist.
        check(song?.firstArtist == "DJ Fresh" && YTMClient.input(song!).first_artist == "DJ Fresh", "partly linked: DJ Fresh's name kept")
        let route = ArtistRoute.of(YTMClient.input(song!))
        check(route?.browseId == nil && route?.name == "DJ Fresh", "partly linked: looked up as DJ Fresh (\(route?.name ?? "none"))")
        check(ArtistRoute.of(YTMClient.input(diplo!))?.browseId == "UCetjJyVFhwFf6P8-NXDNHuQ", "both linked: opened by the first one's id")
        let fresh = ["text": "DJ Fresh"] as [String: Any]
        let diploRun: [String: Any] = ["text": "Diplo", "navigationEndpoint": ["browseEndpoint": ["browseId": "UCdiplo",
            "browseEndpointContextSupportedConfigs": ["browseEndpointContextMusicConfig": ["pageType": "MUSIC_PAGE_TYPE_ARTIST"]]]]]
        let freshRun: [String: Any] = ["text": "DJ Fresh", "navigationEndpoint": ["browseEndpoint": ["browseId": "UCfresh",
            "browseEndpointContextSupportedConfigs": ["browseEndpointContextMusicConfig": ["pageType": "MUSIC_PAGE_TYPE_ARTIST"]]]]]
        let credit = YTMAPI.credit(in: [fresh, ["text": " & "], diploRun, ["text": " • "], ["text": "Earthquake"]])
        check(credit.names == ["DJ Fresh", "Diplo"] && credit.artistId == nil, "partly linked queue byline: DJ Fresh first, no id")
        check(YTMAPI.credit(in: [freshRun, ["text": " & "], diploRun]).artistId == "UCfresh", "both linked: the first one's id")
        var queue = fixture("next-earfquake")
        queue = unlinked(queue, YTMAPI.panelTracks(in: queue).first?.artist ?? "") as! [String: Any]
        let first = YTMAPI.panelTracks(in: queue).first
        check(first?.artistId == nil && first?.artist.isEmpty == false, "queue (next) with the first credit unlinked: its name, no id")
        check(ArtistRoute.of(YTMClient.input(first!))?.name == first?.firstArtist ?? first?.artist,
              "queue (next) with the first credit unlinked: looked up by its first name where the runs say, else the credit")
    }

    /// The first artist's name goes into the library and comes back out with the song, so
    /// a partly linked song kept here still looks up its first artist; and an older song,
    /// kept before either, looks up its credit's first name.
    @MainActor static func firstArtistKept() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("artist-probe-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let store = YtmCoreStore(directory: dir)
        store.upsertTrack(TrackInputDTO(video_id: "earthquake1", title: "Earthquake", artist: "Diplo & DJ Fresh", album: nil, duration_secs: nil,
                                        art_url: nil, is_upload: false, first_artist: "Diplo"))
        store.upsertTrack(TrackInputDTO(video_id: "olderkept01", title: "Old", artist: "Doja Cat, The Weeknd", album: nil, duration_secs: nil,
                                        art_url: nil, is_upload: false))
        let kept = store.tracks.first { $0.video_id == "earthquake1" }
        check(kept?.first_artist == "Diplo" && kept.flatMap { ArtistRoute.of($0.toInput()) }?.name == "Diplo",
              "kept: a partly linked song's first artist, looked up as Diplo")
        let older = store.tracks.first { $0.video_id == "olderkept01" }
        check(older?.first_artist == nil && older.flatMap { ArtistRoute.of($0.toInput()) }?.name == "Doja Cat, The Weeknd",
              "kept before: the credit, which the lookup splits at its comma")

        // An older build changed the credit and left the name: it doesn't count.
        var changed = kept!.toInput()
        changed = TrackInputDTO(video_id: changed.video_id, title: changed.title, artist: "Someone Else", album: nil, duration_secs: nil,
                                art_url: nil, is_upload: false, first_artist: "Diplo")
        check(changed.trustedFirstArtist == nil && ArtistRoute.of(changed)?.name == "Someone Else", "credit changed by an older build: its credit, not Diplo")
        check(ArtistRoute.of(TrackInputDTO(video_id: "v", title: "t", artist: "Diplomat", album: nil, duration_secs: nil, art_url: nil, is_upload: false,
                                           first_artist: "Diplo"))?.name == "Diplomat", "Diplo isn't Diplomat")
        check(ArtistName.starts("Beyonc\u{E9} & JAY-Z", with: "BEYONCE\u{301}") && ArtistName.same("Straße", "straße") && !ArtistName.same("Simon", "Simon & Garfunkel"),
              "names: case and Unicode form aside")

        // A capture of it names its first artist as parsed, and never widens the one kept.
        let partly = YtmTrack(videoId: "earthquake1", title: "Earthquake", artist: "Diplo & DJ Fresh", album: nil, durationSecs: nil, artURL: nil,
                              setVideoId: nil, artistId: nil, firstArtist: "Diplo")
        let json = try RadioRecognition.capture(partly)
        let written = try JSONSerialization.jsonObject(with: Data(json.utf8)) as? [String: Any]
        check(written?["first_artist"] as? String == "Diplo" && (written?["artists"] as? [[String: Any]])?.first?["name"] as? String == "Diplo & DJ Fresh"
              && (written?["artists"] as? [[String: Any]])?.first?["id"] == nil, "capture: the credit as shown, Diplo beside it, no id")
        let broad = #"{"id":"earthquake1","title":"Earthquake","artists":[{"name":"Diplo & DJ Fresh"}],"first_artist":"Diplo & DJ Fresh"}"#
        let older0 = #"{"id":"earthquake1","title":"Earthquake","artists":[{"name":"Diplo & DJ Fresh","id":"UCdiplo"}]}"#
        for (i, capture) in [json, broad, older0].enumerated() {
            check(store.saveRadioCapture(RadioCapture(id: "c\(i)", station: "S", heard_at_ms: Int64(i), title: "Earthquake", artist: "Diplo & DJ Fresh",
                                                      track_json: capture, sure: true)), "capture \(i) saved")
        }
        store.refresh()
        check(store.tracks.first { $0.video_id == "earthquake1" }?.first_artist == "Diplo", "captured: Diplo kept, not widened to the credit")
    }

    /// A song from the Mac that's kept here plays as kept, its plays and cues, with what the
    /// Mac knew of its first artist where it doesn't know it, whether it's the song playing
    /// or one up next; and a song goes to the Mac with its credit as shown.
    static func handedOver() {
        func local(_ id: String, _ artist: String, artistID: String? = nil, first: String? = nil) -> TrackRecordDTO {
            TrackRecordDTO(video_id: id, title: "Kept \(id)", artist: artist, album: nil, duration_secs: 200, art_url: nil, is_upload: false,
                           liked_at: nil, first_seen_at: 1, play_count: 7, skip_count: 0, last_played_at: nil, release_year: nil, bpm: 120,
                           musical_key: nil, beat_offset_ms: nil, outro_cue_ms: nil, intro_cue_ms: nil, source: "ytm", spotify_uri: nil,
                           artist_id: artistID, first_artist: first)
        }
        func sent(_ id: String, _ artists: [String], _ artistID: String?, first: String? = nil) -> HandoffTrack {
            HandoffTrack(video_id: id, title: "Sent \(id)", artists: artists, album: nil, artwork_url: nil, duration_ms: 200_000, artist_id: artistID,
                         first_artist: first)
        }
        var state = HandoffState.idle(HandoffDevice(id: "", name: "", kind: "mac"))
        state.track = sent("current0001", ["Diplo", "DJ Fresh"], "UCdiplo", first: "Diplo")
        state.upcoming = [
            sent("upcoming001", ["Tyler, The Creator"], "UCtyler"), sent("uncached001", ["Phoenix"], "UCphoenix"),
            sent("otherartist", ["Diplo"], "UCdiplo"), sent("hasitsown01", ["Doja Cat"], "UCsent"), sent("longername1", ["Diplo"], "UCdiplo"),
            sent("simongarfun", ["Simon", "Garfunkel"], "UCsimon", first: "Simon"), sent("duoitself01", ["Simon & Garfunkel"], "UCduo", first: "simon & garfunkel"),
            sent("noidsent001", ["DJ Fresh", "Diplo"], nil, first: "DJ Fresh"), sent("splitonmac1", ["Tyler", "The Creator"], nil),
            sent("stalehere01", ["Diplo", "DJ Fresh"], "UCdiplo", first: "Diplo"),
        ]
        let known = [local("current0001", "Diplo & DJ Fresh"), local("upcoming001", "Tyler, The Creator"),
                     local("otherartist", "Someone Else"), local("hasitsown01", "Doja Cat", artistID: "UCkept"), local("longername1", "Diplomat"),
                     local("simongarfun", "Simon & Garfunkel", first: "Simon & Garfunkel"), local("duoitself01", "Simon & Garfunkel", first: "Simon & Garfunkel"),
                     local("noidsent001", "DJ Fresh & Diplo"), local("splitonmac1", "Tyler, The Creator"),
                     local("stalehere01", "Diplo & DJ Fresh", first: "Someone Else")]
        let items = HandoffQueue.records(state, known: known)
        let by = Dictionary(uniqueKeysWithValues: items.map { ($0.video_id, $0) })
        check(items.map(\.video_id) == ([state.track!] + state.upcoming).map(\.video_id), "handed over: the queue in order")
        check(by["current0001"]?.artist_id == "UCdiplo" && by["current0001"]?.first_artist == "Diplo" && by["current0001"]?.play_count == 7,
              "handed over: the song playing, kept here, takes the Mac's id and name and stays as kept")
        check(by["upcoming001"]?.artist_id == "UCtyler" && by["upcoming001"]?.title == "Kept upcoming001", "handed over: a song up next, kept here, takes the Mac's id")
        check(by["uncached001"]?.artist_id == "UCphoenix" && by["uncached001"]?.source == "handoff", "handed over: one not kept here, as sent")
        check(by["otherartist"]?.artist_id == nil, "handed over: a credit that doesn't agree takes no id")
        check(by["hasitsown01"]?.artist_id == "UCkept", "handed over: one with its own id keeps it")
        check(by["longername1"]?.artist_id == nil, "handed over: Diplo isn't Diplomat")
        check(by["simongarfun"]?.artist_id == nil && by["simongarfun"]?.first_artist == "Simon & Garfunkel",
              "handed over: Simon & Garfunkel kept as one artist doesn't take Simon's id")
        check(by["duoitself01"]?.artist_id == "UCduo", "handed over: the same first artist, case aside, takes its id")
        check(by["noidsent001"]?.artist_id == nil && by["noidsent001"]?.first_artist == "DJ Fresh", "handed over: no id sent, the name kept all the same")
        check(by["splitonmac1"]?.first_artist == nil, "handed over: no id and no name sent, the names a split credit's, not taken")
        check(by["stalehere01"]?.artist_id == "UCdiplo" && by["stalehere01"]?.first_artist == "Diplo", "handed over: a name here that no longer counts gives way")
        let record = HandoffQueue.record(sent("v", ["Diplo & DJ Fresh"], nil, first: "Diplo"))
        check(record.artist == "Diplo & DJ Fresh" && record.first_artist == "Diplo", "handed over, not kept: the credit as sent, its first artist's name beside it")

        // And sent from here: the credit as shown, the name beside it while it counts.
        for credit in ["Diplo & DJ Fresh", "Simon & Garfunkel feat. Straße", "STRASSE x Diplo"] {
            var song = local("v", credit)
            song.first_artist = "Diplo"
            let out = HandoffQueue.sent(song)
            check(out.artists == [credit] && out.first_artist == (ArtistName.starts(credit, with: "Diplo") ? "Diplo" : nil),
                  "sent: \(credit) as shown (\(out.artists)), \(out.first_artist ?? "no name")")
        }
        check(HandoffQueue.sent(local("t", "Tyler, The Creator", artistID: "UCtyler")).artists == ["Tyler, The Creator"], "sent: with its id, the credit whole")
        check(HandoffQueue.sent(local("o", "Someone Else", first: "Diplo")).first_artist == nil, "sent: a name that no longer counts isn't")
    }

    /// A radio capture's song carries its first artist's id when the match has one, as the
    /// desktop Track's artist link, and none when it doesn't.
    static func captured() throws {
        let earfquake = YTMAPI.tracks(in: fixture("search-songs-earfquake"))[0]
        let json = try RadioRecognition.capture(earfquake)
        let track = try JSONSerialization.jsonObject(with: Data(json.utf8)) as? [String: Any]
        let artists = track?["artists"] as? [[String: Any]]
        check(artists?.first?["name"] as? String == "Tyler, The Creator" && artists?.first?["id"] as? String == "UCo1DYcm1IZ9v3UPkpiAcgtg",
              "radio capture: EARFQUAKE's artist with Tyler's id")
        var unlinked = earfquake
        unlinked.artistId = nil
        let none = try JSONSerialization.jsonObject(with: Data(try RadioRecognition.capture(unlinked).utf8)) as? [String: Any]
        check((none?["artists"] as? [[String: Any]])?.first?["id"] == nil, "radio capture: no id, none sent")
    }

    /// Go to Artist on a song heard on the radio (the song menu's `ArtistRoute.of` on the
    /// capture's `song`) goes to the first artist the capture kept, while its credit starts
    /// with them; else the core's fallbacks, as its `capture_input` reads a capture.
    static func capturedToMenu() throws {
        func route(_ json: String) -> ArtistRoute? {
            RadioCapture(id: "c", station: "S", heard_at_ms: 0, title: "Earthquake", artist: "Diplo & DJ Fresh", track_json: json, sure: true)
                .song.flatMap(ArtistRoute.of)
        }
        // Heard here: the credit kept whole, only DJ Fresh linked, Diplo beside it.
        let heard = try RadioRecognition.capture(YtmTrack(videoId: "earthquake1", title: "Earthquake", artist: "Diplo & DJ Fresh", album: nil,
                                                          durationSecs: nil, artURL: nil, setVideoId: nil, artistId: nil, firstArtist: "Diplo"))
        let diplo = route(heard)
        check(diplo?.name == "Diplo" && diplo?.browseId == nil, "capture to menu: Diplo, not DJ Fresh or the whole credit (\(diplo?.name ?? "none"))")
        let cases: [(String, String?, String?, String)] = [
            (#"{"id":"e","title":"E","artists":[{"name":"Diplo & DJ Fresh"}],"first_artist":"Diplo"}"#, "Diplo", nil, "the name kept"),
            (#"{"id":"e","title":"E","artists":[{"name":"Someone Else"}],"first_artist":"Diplo"}"#, "Someone Else", nil, "a name the credit doesn't start with: the credit"),
            (#"{"id":"e","title":"E","artists":[{"name":"Diplomat"}],"first_artist":"Diplo"}"#, "Diplomat", nil, "Diplo isn't Diplomat"),
            (#"{"id":"e","title":"E","artists":[{"name":"Diplo","id":"UCdiplo"},{"name":"DJ Fresh","id":"UCfresh"}]}"#, nil, "UCdiplo", "Mac's, linked: the first's id"),
            (#"{"id":"e","title":"E","artists":[{"name":"Diplo"},{"name":"DJ Fresh","id":"UCfresh"}]}"#, "Diplo", nil, "Mac's, partly linked: the first's name"),
            (#"{"id":"e","title":"E","artists":[{"name":"Diplo & DJ Fresh"}]}"#, "Diplo & DJ Fresh", nil, "an older capture: the credit"),
            (#"{"id":"e","title":"E","artists":[{"name":"Diplo & DJ Fresh","id":"UCdiplo"}],"first_artist":"Diplo"}"#, nil, "UCdiplo", "with the first's id: the id"),
        ]
        for (json, name, id, what) in cases {
            let got = route(json)
            check(got != nil && (id != nil ? got?.browseId == id : got?.browseId == nil && got?.name == name),
                  "capture to menu, \(what): \(got?.browseId ?? got?.name ?? "none")")
        }
        let shown = RadioCapture(id: "c", station: "S", heard_at_ms: 0, title: "E", artist: "A", track_json: heard, sure: true).song
        check(shown?.artist == "Diplo & DJ Fresh" && shown?.first_artist == "Diplo", "capture to menu: the credit shown as heard, Diplo beside it")
    }

    /// Names match by the table the core's tests run too (`crates/ytm-core/testdata`), so a
    /// credit keeps the same first artist on both.
    static func namesAsTheCoreMatches() throws {
        let file = URL(fileURLWithPath: #filePath).deletingLastPathComponent().appendingPathComponent("../../crates/ytm-core/testdata/artist_names.json")
        let table = try JSONSerialization.jsonObject(with: Data(contentsOf: file)) as! [String: Any]
        let starts = table["starts"] as! [[Any]], same = table["same"] as! [[Any]]
        for row in starts {
            let (credit, first, want) = (row[0] as! String, row[1] as! String, row[2] as! Bool)
            check(ArtistName.starts(credit, with: first) == want, "names: \(credit.debugDescription) starts with \(first.debugDescription): \(want)")
        }
        for row in same {
            let (a, b, want) = (row[0] as! String, row[1] as! String, row[2] as! Bool)
            check(ArtistName.same(a, b) == want && ArtistName.same(b, a) == want, "names: \(a.debugDescription) is \(b.debugDescription): \(want)")
        }
        check(starts.count >= 20 && same.count >= 5, "names: the shared table read")
    }

    /// A search answered after a newer one doesn't replace it, and songs failing leaves the
    /// artists found.
    @MainActor static func searches(_ client: YTMClient) async {
        var held = ArtistStub.held.stream.makeAsyncIterator()
        let slow = Task { await client.search(query: "slow") }
        let first = await held.next()!, second = await held.next()!
        await client.search(query: "fast")
        check(client.searchResults.first?.title == "EARFQUAKE" && client.artistResults.first?.name == "Phoenix", "the newer search's results")
        for request in [first, second] { request.reply(Data("{}".utf8)) }
        await slow.value
        check(client.searchResults.first?.title == "EARFQUAKE" && client.artistResults.first?.name == "Phoenix", "an older search answered late is dropped")

        // A new search: the last one's rows go at once, before it's answered.
        let replacing = Task { await client.search(query: "slow") }
        let pending = [await held.next()!, await held.next()!]
        check(client.searchResults.isEmpty && client.artistResults.isEmpty && client.searchedQuery == "slow",
              "a new search: none of the last search's rows stay to tap")
        for request in pending { request.reply(try! JSONSerialization.data(withJSONObject: fixture("search-songs-earfquake"))) }
        await replacing.value

        await client.search(query: "songs fail")
        check(client.searchResults.isEmpty, "songs failing: no songs (not the last search's)")
        check(client.artistResults.first?.name == "Phoenix", "songs failing: the artists found still shown")
    }
}
