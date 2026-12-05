// Build the host Rust core with cargo build -p ytm-core --locked, then run from the repo root:
// mkdir -p /tmp/ytm-nts-probe-scratch
// swiftc -I crates/ytm-core/include -L "$CARGO_TARGET_DIR/debug" -lytm_core \
//   ios/YtmIOS/Sources/{NtsDiscover,RadioRecognition,RadioDecoder,RadioAlertPlan,ArtistRoute,YTMClient,YTMAPI,YtmCoreBridge,SmartPlaylistDTO,RadioStream}.swift \
//   ios/Tests/NtsPlaylistProbe.swift -o /tmp/ytm-nts-probe-scratch/probe
// /tmp/ytm-nts-probe-scratch/probe
// An NTS tracklist matched and saved as a playlist (once, however its sheet is closed and
// opened again mid-save), NTS's pages followed, and an answer that isn't one never kept:
// every request answered by the stub, so nothing reaches YouTube Music or NTS, and the
// store and cache use a temporary directory.
import Foundation

private final class NtsStub: URLProtocol, @unchecked Sendable {
    private static let lock = NSLock()
    private static var searchCookies: [String] = []
    private static var created: [([String: Any], String)] = []
    /// While held, playlists made aren't answered until `release`.
    private static var holding = false
    private static var held: [NtsStub] = []
    private static var listOffsets: [Int] = []
    /// What NTS answers for its moods.
    nonisolated(unsafe) static var moods = ""

    static func hold() { lock.withLock { holding = true } }
    static var heldCount: Int { lock.withLock { held.count } }
    static func release() {
        let waiting = lock.withLock { defer { held.removeAll(); holding = false }; return held }
        for stub in waiting { stub.reply(Data(#"{"status":"STATUS_SUCCEEDED","playlistId":"PL-made"}"#.utf8)) }
    }
    static func takeOffsets() -> [Int] { lock.withLock { defer { listOffsets.removeAll() }; return listOffsets } }

    static func take() -> (searches: [String], created: [([String: Any], String)]) {
        lock.withLock {
            defer { searchCookies.removeAll(); created.removeAll() }
            return (searchCookies, created)
        }
    }

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    override func startLoading() {
        let path = request.url!.path
        if request.url!.host == "www.nts.live" { return nts(path) }
        if path == "/" { return reply(Data(#"{"LOGGED_IN":true,"VISITOR_DATA":"test"}"#.utf8)) }
        let body = try! JSONSerialization.jsonObject(with: Self.body(request)) as! [String: Any]
        let cookie = request.value(forHTTPHeaderField: "Cookie") ?? "(none)"
        switch path {
        case "/youtubei/v1/search":
            Self.lock.withLock { Self.searchCookies.append(cookie) }
            let query = body["query"] as? String ?? ""
            // A sure hit, a cover (unsure), the same song again (unsure), and nothing else.
            let hits: [(String, String, String)] = [
                ("Renaissance", "v-renaissance", "Vince Watson"), ("Urban Haze", "v-haze-cover", "Someone Else"),
                ("Solitude", "v-renaissance", "Vince Watson"),
            ].filter { query.contains($0.0) }.map { q, id, artist in (id, q == "Urban Haze" ? "Urban Haze (Cover)" : q == "Solitude" ? "Renaissance" : q, artist) }
            replyShelf(hits.map(Self.row))
        case "/youtubei/v1/playlist/create":
            let held = Self.lock.withLock {
                Self.created.append((body, cookie))
                if Self.holding { Self.held.append(self) }
                return Self.holding
            }
            if !held { reply(Data(#"{"status":"STATUS_SUCCEEDED","playlistId":"PL-made"}"#.utf8)) }
        default:
            preconditionFailure("Unexpected request: \(path)")
        }
    }

    /// NTS: its recently added in pages of 12 whatever's asked for, each repeating the
    /// last two of the page before, out of 30; and its moods.
    private func nts(_ path: String) {
        switch path {
        case "/api/v2/collections/recently-added":
            let query = URLComponents(url: request.url!, resolvingAgainstBaseURL: false)?.queryItems ?? []
            let offset = Int(query.first { $0.name == "offset" }?.value ?? "") ?? 0
            Self.lock.withLock { Self.listOffsets.append(offset) }
            let from = max(0, offset - 2), to = max(from, min(30, offset + 12))
            let rows = (from..<to).map { #"{"show_alias":"s","episode_alias":"e\#($0)","name":"E\#($0)"}"# }
            reply(Data(#"{"metadata":{"resultset":{"count":30,"offset":\#(from),"limit":12}},"results":[\#(rows.joined(separator: ","))]}"#.utf8))
        case "/api/v2/moods":
            reply(Data(Self.moods.utf8))
        default:
            preconditionFailure("Unexpected request: \(path)")
        }
    }

    private static func row(_ hit: (id: String, title: String, artist: String)) -> [String: Any] {
        ["musicResponsiveListItemRenderer": [
            "playlistItemData": ["videoId": hit.id],
            "flexColumns": [
                ["musicResponsiveListItemFlexColumnRenderer": ["text": ["runs": [["text": hit.title]]]]],
                ["musicResponsiveListItemFlexColumnRenderer": ["text": ["runs": [["text": "Song • \(hit.artist) • Album • 3:58"]]]]],
            ],
        ]]
    }

    private static func body(_ request: URLRequest) -> Data {
        if let body = request.httpBody { return body }
        let stream = request.httpBodyStream!
        stream.open()
        defer { stream.close() }
        var buffer = [UInt8](repeating: 0, count: 1024)
        var bytes = Data()
        while true {
            let count = stream.read(&buffer, maxLength: buffer.count)
            precondition(count >= 0)
            if count == 0 { break }
            bytes.append(contentsOf: buffer.prefix(count))
        }
        return bytes
    }

    private func replyShelf(_ items: [[String: Any]]) {
        let json = ["contents": ["tabbedSearchResultsRenderer": ["tabs": [["tabRenderer": ["content": ["sectionListRenderer": ["contents": [
            ["musicShelfRenderer": ["contents": items]],
        ]]]]]]]]]
        reply(try! JSONSerialization.data(withJSONObject: json))
    }

    private func reply(_ data: Data) {
        let response = HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!
        client!.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client!.urlProtocol(self, didLoad: data)
        client!.urlProtocolDidFinishLoading(self)
    }
}

@main
struct NtsPlaylistProbe {
    @MainActor static func main() async throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent("ytm-nts-\(UUID())-scratch")
        defer { try? FileManager.default.removeItem(at: directory) }
        let fixture = try String(contentsOfFile: "crates/ytm-core/src/nts/testdata/episode-soup-to-nuts.json", encoding: .utf8)
        guard let episode = NtsCore.episode(fixture) else { fatalError("The core didn't read the episode") }
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [NtsStub.self]
        config.httpShouldSetCookies = false
        let session = URLSession(configuration: config)

        // Matched signed out, rows filling in, a few at a time.
        let match = NtsPlaylistMatch(episode: episode, api: YTMAPI(cookie: nil, session: session))
        precondition(match.rows.count == episode.songCount && match.rows.allSatisfy { $0.found == .looking }, "Every row naming a song is looked for")
        await match.run()
        let searches = NtsStub.take().searches
        precondition(searches.count == match.rows.count && searches.allSatisfy { !$0.contains("SAPISID") }, "Each row searched once, signed out: \(searches)")
        func row(_ title: String) -> NtsPlaylistMatch.Row { match.rows.first { $0.row.title == title }! }
        let sure = row("Renaissance"), cover = row("Urban Haze"), again = row("Solitude"), absent = row("Muse Di Bronzo")
        precondition(sure.found == .song(sure.track!, sure: true) && sure.picked, "A sure match is picked: \(sure)")
        precondition(cover.track?.video_id == "v-haze-cover" && !cover.picked, "A closest match is there, not picked: \(cover)")
        precondition(absent.found == .missing && !absent.picked, "A song not found is listed: \(absent)")
        precondition(match.picked.map(\.video_id) == ["v-renaissance"], "Only sure matches start picked: \(match.picked.map(\.video_id))")
        match.toggle(again.id)
        match.toggle(cover.id)
        match.toggle(absent.id)
        precondition(match.picked.map(\.video_id) == ["v-renaissance", "v-haze-cover"], "Picked in order, each song once: \(match.picked.map(\.video_id))")

        // Signed out, nothing is made.
        let store = YtmCoreStore(directory: directory)
        let client = YTMClient(api: YTMAPI(cookie: nil, session: session), scope: nil)
        await match.save(client: client, store: store)
        precondition(NtsStub.take().created.isEmpty && match.savedId == nil, "Signed out, no playlist is made")

        // Signed in: one private playlist, named for the episode, of what's picked.
        client.setCookies("SAPISID=A")
        await match.save(client: client, store: store)
        let created = NtsStub.take().created
        precondition(created.count == 1, "One playlist made: \(created.count)")
        let (body, cookie) = created[0]
        precondition(cookie == "SAPISID=A", "Made on the account signed in")
        precondition(body["privacyStatus"] as? String == "PRIVATE", "Private: \(body)")
        precondition(body["title"] as? String == "Soup To Nuts w/ Maï-Linh · Dec 4, 2026" && episode.playlist_name == body["title"] as? String, "Named for the episode: \(body)")
        precondition(body["videoIds"] as? [String] == ["v-renaissance", "v-haze-cover"], "Of the songs picked: \(body)")
        precondition(match.savedId == "PL-made" && client.playlists.first?.id == "PL-made", "Listed in the library at once")

        // Closed while saving, opened again and saved: still one playlist.
        NtsStub.hold()
        let first = Task { await match.save(client: client, store: store) }
        try await until { NtsStub.heldCount == 1 && NtsSaves.shared.saving.contains(episode.path) }
        let reopened = NtsPlaylistMatch(episode: episode, api: YTMAPI(cookie: nil, session: session))
        await reopened.run()
        precondition(!reopened.picked.isEmpty, "The sheet opened again has songs to save")
        await reopened.save(client: client, store: store)
        precondition(reopened.savedId == nil, "Not saved again while the first save is under way")
        NtsStub.release()
        await first.value
        let once = NtsStub.take().created
        precondition(once.count == 1 && match.savedId == "PL-made", "One playlist made, by the first save: \(once.count)")
        precondition(NtsSaves.shared.saving.isEmpty, "Nothing left saving")

        // NTS sends 12 a page whatever's asked for, repeating two each time: pages follow
        // where NTS says the next starts, and each episode is listed once.
        let reader = NtsReader(dir: directory.appendingPathComponent("nts"), session: session)
        var pages = NtsPages()
        while let offset = pages.next {
            let url = NtsCore.url("recent", offset: offset)!
            pages.add(try await reader.read(url) { NtsCore.listing($0, offset: offset) })
        }
        precondition(NtsStub.takeOffsets() == [0, 12, 24], "Each page from where the one before ended")
        precondition(pages.cards.map(\.path) == (0..<30).map { "/shows/s/episodes/e\($0)" }, "Every episode once, in order: \(pages.cards.count)")
        // A page sent again from further on, or past the largest offset: the end, not the
        // same page asked for forever (nor a crash).
        let row = #"{"show_alias":"s","episode_alias":"x","name":"X"}"#
        let repeated = #"{"metadata":{"resultset":{"count":30,"offset":0}},"results":[\#(row)]}"#
        precondition(NtsCore.listing(repeated, offset: 12).map { $0.next == nil } == true, "A repeated page ends the list")
        let largest = #"{"metadata":{"resultset":{"count":100,"offset":18446744073709551615}},"results":[\#(row)]}"#
        precondition(NtsCore.listing(largest, offset: Int.max).map { $0.next == nil } == true, "The largest offset ends the list")

        // A page where the moods should be: not taken, and what was read before is used.
        let moodsURL = NtsCore.url("moods")!
        let moods: @Sendable (String) -> [NtsTag]? = { NtsCore.tags($0, moods: true) }
        NtsStub.moods = "<html>Sign in to the Wi-Fi</html>"
        do {
            _ = try await reader.read(moodsURL, moods)
            preconditionFailure("A page isn't moods")
        } catch {}
        let file = try FileManager.default.contentsOfDirectory(atPath: directory.appendingPathComponent("nts").path)
        precondition(file.count == 3, "Only the list's pages kept, not the page: \(file)")
        NtsStub.moods = #"{"results":[{"id":"calm","name":"Calm"}]}"#
        let calm = try await reader.read(moodsURL, moods)
        precondition(calm.map(\.id) == ["calm"], "Moods read: \(calm)")
        // Past its time, the page again: the moods read before, kept on disk too.
        let stale = NtsReader(dir: directory.appendingPathComponent("nts"), session: session)
        for name in try FileManager.default.contentsOfDirectory(atPath: directory.appendingPathComponent("nts").path) {
            try FileManager.default.setAttributes([.modificationDate: Date.distantPast], ofItemAtPath: directory.appendingPathComponent("nts/\(name)").path)
        }
        NtsStub.moods = "<html>Sign in to the Wi-Fi</html>"
        let fromDisk = try await stale.read(moodsURL, moods)
        precondition(fromDisk.map(\.id) == ["calm"], "What was read before stays")
        let kept = try FileManager.default.contentsOfDirectory(at: directory.appendingPathComponent("nts"), includingPropertiesForKeys: nil).compactMap { try? String(contentsOf: $0, encoding: .utf8) }
        precondition(kept.contains { $0.contains("calm") } && !kept.contains { $0.contains("<html>") }, "The page never replaced what was kept")

        // Memory keeps only the most recently used.
        for offset in 0..<40 {
            _ = try await reader.read(NtsCore.url("recent", offset: 100 + offset)!) { NtsCore.listing($0, offset: 100 + offset) }
        }
        _ = NtsStub.takeOffsets()
        let remembered = await reader.remembered
        precondition(remembered == 32, "Memory bounded: \(remembered)")
        print("NTS playlist probe passed: \(match.rows.count) rows matched, \(created.count) private playlist made through the stub, once while closed and opened mid-save; 3 pages of 12 followed, 30 episodes once each, a repeated page and the largest offset ending the list; a page in place of an answer neither kept nor shown")
    }

    /// Waits until `condition` holds, for up to five seconds.
    @MainActor static func until(_ condition: () -> Bool) async throws {
        let deadline = ContinuousClock.now + .seconds(5)
        while !condition() {
            precondition(ContinuousClock.now < deadline, "Timed out waiting")
            try await Task.sleep(for: .milliseconds(10))
        }
    }
}
