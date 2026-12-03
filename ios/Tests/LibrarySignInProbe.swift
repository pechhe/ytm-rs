// Build the host Rust core with cargo build -p ytm-core --locked, then run:
// mkdir -p /tmp/ytm-library-probe-scratch
// swiftc -I crates/ytm-core/include -L "$CARGO_TARGET_DIR/debug" -lytm_core \
//   ios/YtmIOS/Sources/{YTMClient,YTMAPI,YtmCoreBridge,SmartPlaylistDTO}.swift \
//   ios/Tests/LibrarySignInProbe.swift -o /tmp/ytm-library-probe-scratch/probe
// /tmp/ytm-library-probe-scratch/probe
// The stub handles all requests and the store uses a temporary directory.
import Foundation

private final class LibraryStub: URLProtocol, @unchecked Sendable {
    static let held = AsyncStream<LibraryStub>.makeStream()

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    override func startLoading() {
        let path = request.url!.path
        if path == "/" {
            reply(Data(#"{"LOGGED_IN":true,"VISITOR_DATA":"test"}"#.utf8))
            return
        }
        if path == "/youtubei/v1/like/like" {
            Self.held.continuation.yield(self)
            return
        }
        precondition(path == "/youtubei/v1/browse", "Unexpected request: \(path)")
        let data: Data
        if let body = request.httpBody {
            data = body
        } else {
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
            data = bytes
        }
        let body = try! JSONSerialization.jsonObject(with: data) as! [String: Any]
        switch body["browseId"] as? String {
        case "FEmusic_liked_playlists":
            replyRows([["musicTwoRowItemRenderer": [
                "navigationEndpoint": ["browseEndpoint": ["browseId": "VLLM"]],
                "title": ["runs": [["text": "Liked Music"]]],
            ]]])
        case "VLLM":
            if request.value(forHTTPHeaderField: "Cookie") == "SAPISID=A" {
                Self.held.continuation.yield(self)
            } else {
                replyTrack("account-b")
            }
        case "FEmusic_liked_videos", "FEmusic_library_privately_owned_tracks":
            replyRows([])
        default:
            preconditionFailure("Unexpected browse: \(body)")
        }
    }

    func replyTrack(_ id: String, headers: [String: String]? = nil) {
        replyRows([["musicResponsiveListItemRenderer": [
            "playlistItemData": ["videoId": id],
            "flexColumns": [["musicResponsiveListItemFlexColumnRenderer": ["text": ["runs": [["text": id]]]]]],
        ]]], headers: headers)
    }

    private func replyRows(_ items: [[String: Any]], headers: [String: String]? = nil) {
        let json = ["contents": ["twoColumnBrowseResultsRenderer": ["secondaryContents": ["sectionListRenderer": ["contents": [
            ["musicPlaylistShelfRenderer": ["contents": items]],
        ]]]]]]
        reply(try! JSONSerialization.data(withJSONObject: json), headers: headers)
    }

    func reply(_ data: Data, headers: [String: String]? = nil) {
        let response = HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: nil, headerFields: headers)!
        client!.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client!.urlProtocol(self, didLoad: data)
        client!.urlProtocolDidFinishLoading(self)
    }
}

@main
struct LibrarySignInProbe {
    @MainActor static func main() async throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent("ytm-sign-in-\(UUID())-scratch")
        defer { try? FileManager.default.removeItem(at: directory) }
        let store = YtmCoreStore(directory: directory)
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [LibraryStub.self]
        config.httpShouldSetCookies = false
        let api = YTMAPI(cookie: nil, session: URLSession(configuration: config))
        let client = YTMClient(api: api, scope: nil)
        var held = LibraryStub.held.stream.makeAsyncIterator()

        client.setCookies("SAPISID=A")
        let a = Task { await client.syncLibrary(into: store) }
        let pending = await held.next()!
        client.setCookies("SAPISID=B")
        pending.replyTrack("account-a", headers: ["Set-Cookie": "SAPISID=stale; Path=/; Domain=.youtube.com"])
        await a.value
        precondition(store.tracks.isEmpty, "Stale Liked Music response entered the library")
        precondition(client.playlistEntries.isEmpty, "Stale response entered the playlist cache")
        precondition(api.currentCookie == "SAPISID=B", "A late cookie refresh overwrote the new sign-in")

        await client.syncLibrary(into: store)
        precondition(store.tracks.map(\.video_id) == ["account-b"], "Current sign-in should sync normally")
        precondition(store.tracks[0].liked_at != nil, "Liked Music should keep its liked flag")

        let track = TrackInputDTO(video_id: "late-like", title: "Late like", artist: "", album: nil, duration_secs: nil, art_url: nil, is_upload: false)
        let like = Task { await client.setLiked(track, true, store: store) }
        let pendingLike = await held.next()!
        client.signOut()
        pendingLike.reply(Data(#"{"status":"STATUS_SUCCEEDED"}"#.utf8))
        await like.value
        precondition(store.tracks.map(\.video_id) == ["account-b"], "Stale like response entered the library")
        print("Library sign-in probe passed")
    }
}
