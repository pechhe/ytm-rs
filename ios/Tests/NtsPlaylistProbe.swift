// Build the host Rust core with cargo build -p ytm-core --locked, then run from the repo root:
// mkdir -p /tmp/ytm-nts-probe-scratch
// swiftc -I crates/ytm-core/include -L "$CARGO_TARGET_DIR/debug" -lytm_core \
//   ios/YtmIOS/Sources/{NtsDiscover,RadioRecognition,RadioDecoder,RadioAlertPlan,ArtistRoute,YTMClient,YTMAPI,YtmCoreBridge,SmartPlaylistDTO,RadioStream}.swift \
//   ios/Tests/NtsPlaylistProbe.swift -o /tmp/ytm-nts-probe-scratch/probe
// /tmp/ytm-nts-probe-scratch/probe
// An NTS tracklist matched and saved as a playlist, every request answered by the stub:
// nothing reaches YouTube Music or NTS, and the store uses a temporary directory.
import Foundation

private final class NtsStub: URLProtocol, @unchecked Sendable {
    private static let lock = NSLock()
    private static var searchCookies: [String] = []
    private static var created: [([String: Any], String)] = []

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
            Self.lock.withLock { Self.created.append((body, cookie)) }
            reply(Data(#"{"status":"STATUS_SUCCEEDED","playlistId":"PL-made"}"#.utf8))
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
        print("NTS playlist probe passed: \(match.rows.count) rows matched, \(created.count) private playlist made through the stub")
    }
}
