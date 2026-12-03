import CryptoKit
import Foundation

/// YouTube Music's InnerTube API, as the Mac app talks to it (`src/webmusic.rs`,
/// `src/ytmapi.rs`, `src/innertube.rs`): signed-in web requests, every page of a library
/// list, and audio as HLS from the visionOS player, which AVPlayer plays as it is.
/// Foundation only, so it can be exercised on a Mac too.

public struct YtmPlaylistSummary: Identifiable, Hashable, Codable {
    public let id: String
    public let title: String
    public let subtitle: String
    public let artURL: String?
}

/// A song as a list row describes it.
public struct YtmTrack: Hashable, Codable {
    public let videoId: String
    public let title: String
    public let artist: String
    public let album: String?
    public let durationSecs: UInt32?
    public let artURL: String?
    /// Its entry's id in a playlist (`playlistSetVideoId`): the same song twice in one
    /// playlist is two entries, and taking one out names it.
    public let setVideoId: String?
}

/// One entry of a playlist.
public struct PlaylistEntry: Codable, Hashable {
    public let videoId: String
    /// YouTube Music's id for this entry (`setVideoId`). Nil when it isn't known (a cache
    /// from before it was kept, or an add YouTube Music didn't name): such an entry can't be
    /// taken out until a sync names it.
    public let setVideoId: String?

    public init(videoId: String, setVideoId: String?) {
        self.videoId = videoId
        self.setVideoId = setVideoId
    }

    /// Whether taking `removed` out of its playlist takes this entry with it.
    public func isTaken(by removed: PlaylistEntry) -> Bool {
        if let set = removed.setVideoId { return setVideoId == set }
        return videoId == removed.videoId
    }
}

/// A change made to a playlist here.
public enum PlaylistChange: Hashable {
    case added(PlaylistEntry, atStart: Bool)
    case removed(PlaylistEntry)
}

extension Array where Element == PlaylistEntry {
    /// The list with `change` made, unless it has it already: a list YouTube Music read
    /// after the change, or one it read before, ends the same.
    public func applying(_ change: PlaylistChange) -> [PlaylistEntry] {
        switch change {
        case let .removed(entry):
            return filter { !$0.isTaken(by: entry) }
        case let .added(entry, atStart):
            let listed = contains { e in entry.setVideoId.map { e.setVideoId == $0 } ?? (e.videoId == entry.videoId) }
            if listed { return self }
            return atStart ? [entry] + self : self + [entry]
        }
    }
}

public enum YTMError: LocalizedError {
    case signedOut
    case http(Int)
    case unplayable(String)
    case noVisitor
    case rejected

    public var errorDescription: String? {
        switch self {
        case .signedOut: return String(localized: "YouTube Music doesn't recognize this sign-in. Sign out and sign in again.")
        case let .http(code): return String(localized: "YouTube Music answered \(code).")
        case let .unplayable(why): return why
        case .noVisitor: return String(localized: "Couldn't reach YouTube Music.")
        case .rejected: return String(localized: "YouTube Music didn't make the change.")
        }
    }
}

public final class YTMAPI: @unchecked Sendable {
    static let origin = "https://music.youtube.com"
    static let webUA = "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15"
    /// The web client's version when the page doesn't say.
    static let fallbackVersion = "1.20261130.07.00"

    /// Cookies are sent as given and never stored by the system: URLSession's own cookie
    /// handling would replace the signed-in Cookie header with its jar's.
    private let session: URLSession

    private let lock = NSLock()
    /// The signed-in cookies, `name=value; …`, youtube.com's only.
    private var cookie: String?
    private var signInGeneration: UInt64 = 0
    /// Which of the browser's signed-in accounts (`X-Goog-AuthUser`), and the brand
    /// channel acted as (`X-Goog-PageId`), read from the page.
    private var sessionIndex = 0
    private var pageId: String?
    private var visitorData: String?
    private var clientVersion = YTMAPI.fallbackVersion
    private var pageReadAt: Date?
    /// Called with the cookies when Google replaces some of them, to be saved: a copy that
    /// never takes the new ones is treated as stolen. Called under the session lock;
    /// the handler must not call back into the API.
    public var onCookiesChanged: ((String) -> Void)?

    public convenience init(cookie: String?) {
        let c = URLSessionConfiguration.ephemeral
        c.httpShouldSetCookies = false
        c.httpCookieAcceptPolicy = .never
        c.httpCookieStorage = nil
        c.urlCache = nil
        c.timeoutIntervalForRequest = 20
        self.init(cookie: cookie, session: URLSession(configuration: c))
    }

    init(cookie: String?, session: URLSession) {
        self.cookie = cookie.map(Self.youtubeOnly)
        self.session = session
    }

    public func setCookie(_ c: String?) {
        lock.withLock {
            signInGeneration &+= 1
            cookie = c.map(Self.youtubeOnly)
            pageReadAt = nil
            visitorData = nil
            pageId = nil
            sessionIndex = 0
        }
    }

    public var currentCookie: String? { lock.withLock { cookie } }
    var currentSignInGeneration: UInt64 { lock.withLock { signInGeneration } }

    /// `name=value` pairs, once each, from a header that may hold google.com's too.
    public static func youtubeOnly(_ header: String) -> String {
        var seen = Set<String>()
        var out: [String] = []
        for pair in header.split(separator: ";") {
            let kv = pair.trimmingCharacters(in: .whitespaces)
            guard let eq = kv.firstIndex(of: "=") else { continue }
            let name = String(kv[..<eq])
            if seen.insert(name).inserted { out.append(kv) }
        }
        return out.joined(separator: "; ")
    }

    private static func value(_ name: String, in cookie: String) -> String? {
        for pair in cookie.split(separator: ";") {
            let kv = pair.trimmingCharacters(in: .whitespaces)
            if kv.hasPrefix(name + "=") { return String(kv.dropFirst(name.count + 1)) }
        }
        return nil
    }

    /// `SAPISIDHASH …` as the web clients send it (all three forms the cookies allow).
    static func authorization(cookie: String, origin: String, now: Date = Date()) -> String? {
        let ts = Int(now.timeIntervalSince1970)
        let parts: [String] = [("SAPISIDHASH", "SAPISID"), ("SAPISID1PHASH", "__Secure-1PAPISID"), ("SAPISID3PHASH", "__Secure-3PAPISID")].compactMap { scheme, name in
            guard let sid = value(name, in: cookie), !sid.isEmpty else { return nil }
            let digest = Insecure.SHA1.hash(data: Data("\(ts) \(sid) \(origin)".utf8))
            return "\(scheme) \(ts)_" + digest.map { String(format: "%02x", $0) }.joined()
        }
        return parts.isEmpty ? nil : parts.joined(separator: " ")
    }

    static func between(_ s: String, _ a: String, _ b: String) -> String? {
        guard let r = s.range(of: a) else { return nil }
        let rest = s[r.upperBound...]
        guard let e = rest.range(of: b) else { return nil }
        return String(rest[..<e.lowerBound])
    }

    /// Takes the cookies Google replaced in `response`.
    private func keep(_ response: URLResponse, generation: UInt64) {
        guard let http = response as? HTTPURLResponse, let url = http.url else { return }
        let fields = http.allHeaderFields.reduce(into: [String: String]()) { out, kv in
            if let k = kv.key as? String, let v = kv.value as? String { out[k] = v }
        }
        let set = HTTPCookie.cookies(withResponseHeaderFields: fields, for: url)
            .filter { $0.domain.hasSuffix("youtube.com") && ($0.expiresDate.map { $0 > Date() } ?? true) && !$0.value.isEmpty }
        guard !set.isEmpty else { return }
        lock.withLock {
            guard signInGeneration == generation, let old = cookie else { return }
            var pairs = old.split(separator: ";").map { $0.trimmingCharacters(in: .whitespaces) }
            var updated = false
            for c in set {
                let kv = "\(c.name)=\(c.value)"
                if let i = pairs.firstIndex(where: { $0.hasPrefix(c.name + "=") }) {
                    if pairs[i] != kv { pairs[i] = kv; updated = true }
                } else if c.name.contains("PSID") || c.name.hasPrefix("SIDCC") || c.name.contains("PAPISID") {
                    pairs.append(kv)
                    updated = true
                }
            }
            guard updated else { return }
            let changed = pairs.joined(separator: "; ")
            cookie = changed
            onCookiesChanged?(changed)
        }
    }

    /// Reads music.youtube.com's page for the visitor ID, the web client's version and,
    /// signed in, which account and channel the cookies act as. True when it shows signed in.
    @discardableResult
    public func readPage(force: Bool = false) async throws -> Bool {
        let (fresh, signedCookie, generation) = lock.withLock { (pageReadAt.map { Date().timeIntervalSince($0) < 3600 } ?? false, cookie, signInGeneration) }
        if fresh && !force { return signedCookie != nil }
        var req = URLRequest(url: URL(string: Self.origin + "/")!)
        req.setValue(Self.webUA, forHTTPHeaderField: "User-Agent")
        // Past the cookie consent page, which has none of this.
        let consent = "SOCS=CAISAiAD"
        req.setValue(signedCookie.map { Self.value("SOCS", in: $0) == nil ? "\($0); \(consent)" : $0 } ?? consent, forHTTPHeaderField: "Cookie")
        let (data, resp) = try await session.data(for: req)
        if signedCookie != nil { keep(resp, generation: generation) }
        let html = String(decoding: data, as: UTF8.self)
        let loggedIn = html.contains("\"LOGGED_IN\":true")
        try lock.withLock {
            guard generation == signInGeneration else { throw YTMError.signedOut }
            visitorData = Self.between(html, "\"VISITOR_DATA\":\"", "\"").flatMap { $0.isEmpty ? nil : $0 } ?? visitorData
            clientVersion = Self.between(html, "\"INNERTUBE_CLIENT_VERSION\":\"", "\"") ?? clientVersion
            sessionIndex = Self.between(html, "\"SESSION_INDEX\":\"", "\"").flatMap(Int.init) ?? 0
            // "<page>||<user>" for a brand channel, "<user>||" for the account's own.
            if let d = Self.between(html, "\"DATASYNC_ID\":\"", "\""), let r = d.range(of: "||") {
                let page = String(d[..<r.lowerBound]), user = String(d[r.upperBound...])
                pageId = user.isEmpty ? nil : page
            }
            pageReadAt = Date()
        }
        return loggedIn
    }

    /// POSTs `body` to `/youtubei/v1/<endpoint>` as the web client, signed in when there
    /// are cookies.
    public func call(_ endpoint: String, _ body: [String: Any]) async throws -> [String: Any] {
        try await call(endpoint, body, generation: currentSignInGeneration)
    }

    private func call(_ endpoint: String, _ body: [String: Any], generation: UInt64) async throws -> [String: Any] {
        let needsPage = try lock.withLock {
            guard generation == signInGeneration else { throw YTMError.signedOut }
            return pageReadAt == nil
        }
        if needsPage {
            _ = try? await readPage()
        }
        let (cookie, index, page, visitor, version) = try lock.withLock {
            guard generation == signInGeneration else { throw YTMError.signedOut }
            return (cookie, sessionIndex, pageId, visitorData, clientVersion)
        }
        var req = URLRequest(url: URL(string: "\(Self.origin)/youtubei/v1/\(endpoint)?prettyPrint=false")!)
        req.httpMethod = "POST"
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.setValue(Self.webUA, forHTTPHeaderField: "User-Agent")
        req.setValue(Self.origin, forHTTPHeaderField: "Origin")
        req.setValue(Self.origin, forHTTPHeaderField: "X-Origin")
        req.setValue(Self.origin + "/", forHTTPHeaderField: "Referer")
        req.setValue("67", forHTTPHeaderField: "X-YouTube-Client-Name")
        req.setValue(version, forHTTPHeaderField: "X-YouTube-Client-Version")
        if let visitor { req.setValue(visitor, forHTTPHeaderField: "X-Goog-Visitor-Id") }
        if let cookie {
            req.setValue(cookie, forHTTPHeaderField: "Cookie")
            if let auth = Self.authorization(cookie: cookie, origin: Self.origin) {
                req.setValue(auth, forHTTPHeaderField: "Authorization")
            }
            req.setValue(String(index), forHTTPHeaderField: "X-Goog-AuthUser")
            if let page { req.setValue(page, forHTTPHeaderField: "X-Goog-PageId") }
        } else {
            req.setValue("SOCS=CAISAiAD", forHTTPHeaderField: "Cookie")
        }
        var payload = body
        var client: [String: Any] = ["clientName": "WEB_REMIX", "clientVersion": version, "hl": "en", "gl": "GB"]
        if let visitor { client["visitorData"] = visitor }
        payload["context"] = ["client": client]
        req.httpBody = try JSONSerialization.data(withJSONObject: payload)
        let (data, resp) = try await session.data(for: req)
        if cookie != nil { keep(resp, generation: generation) }
        guard lock.withLock({ generation == signInGeneration }) else { throw YTMError.signedOut }
        let code = (resp as? HTTPURLResponse)?.statusCode ?? 0
        guard (200..<300).contains(code) else { throw YTMError.http(code) }
        let json = (try JSONSerialization.jsonObject(with: data) as? [String: Any]) ?? [:]
        if cookie != nil, Self.loggedIn(json) == false { throw YTMError.signedOut }
        return json
    }

    func searchSongs(_ query: String) async throws -> [YtmTrack] {
        let json = try await call("search", ["query": query, "params": "EgWKAQIIAWoMEAMQBBAJEAoQBRAV"])
        return Self.tracks(in: json)
    }

    /// What the response says of the sign-in (`logged_in` in its tracking parameters).
    static func loggedIn(_ json: [String: Any]) -> Bool? {
        let services = ((json["responseContext"] as? [String: Any])?["serviceTrackingParams"] as? [[String: Any]]) ?? []
        for s in services {
            for p in (s["params"] as? [[String: Any]]) ?? [] where p["key"] as? String == "logged_in" {
                return (p["value"] as? String) == "1"
            }
        }
        return nil
    }

    /// `obj` followed down `path`: dictionary keys, and array indexes (-1 the last).
    static func dig(_ obj: Any?, _ path: [Any]) -> Any? {
        var cur = obj
        for step in path {
            if let k = step as? String {
                cur = (cur as? [String: Any])?[k]
            } else if let i = step as? Int, let a = cur as? [Any] {
                let j = i < 0 ? a.count + i : i
                cur = a.indices.contains(j) ? a[j] : nil
            } else {
                return nil
            }
        }
        return cur
    }

    /// A list's rows on one page and the next page's token: the list itself only, not
    /// the suggestions or other shelves beside it. Playlists (two columns), library pages
    /// (one column: a song shelf or a grid of playlists) and their continuations.
    static func listPage(_ json: [String: Any]) -> (rows: [Any], token: String?) {
        var shelf: [String: Any]?
        var rows: [Any] = []
        if let actions = json["onResponseReceivedActions"] as? [[String: Any]] {
            rows = actions.compactMap { dig($0, ["appendContinuationItemsAction", "continuationItems"]) as? [Any] }.flatMap { $0 }
        } else if let cont = json["continuationContents"] as? [String: Any] {
            shelf = ["musicPlaylistShelfContinuation", "musicShelfContinuation", "gridContinuation"].lazy.compactMap { cont[$0] as? [String: Any] }.first
        } else {
            let sections = (dig(json, ["contents", "twoColumnBrowseResultsRenderer", "secondaryContents", "sectionListRenderer", "contents"])
                ?? dig(json, ["contents", "singleColumnBrowseResultsRenderer", "tabs", 0, "tabRenderer", "content", "sectionListRenderer", "contents"])) as? [Any] ?? []
            shelf = sections.lazy.compactMap { s -> [String: Any]? in
                guard let s = s as? [String: Any] else { return nil }
                return ["musicPlaylistShelfRenderer", "musicShelfRenderer", "gridRenderer"].lazy.compactMap { s[$0] as? [String: Any] }.first
                    ?? dig(s, ["itemSectionRenderer", "contents", 0, "gridRenderer"]) as? [String: Any]
            }.first
        }
        if let shelf {
            rows = (shelf["contents"] as? [Any]) ?? (shelf["items"] as? [Any]) ?? []
        }
        let token = (dig(rows.last, ["continuationItemRenderer", "continuationEndpoint", "continuationCommand", "token"]) as? String)
            ?? (dig(shelf, ["continuations", 0, "nextContinuationData", "continuation"]) as? String)
        return (rows, token)
    }

    /// Every row of a list, page after page (`maxPages` at most).
    public func browseList(_ browseId: String, maxPages: Int = 100) async throws -> [Any] {
        try await browsePages(browseId, maxPages: maxPages).rows
    }

    /// A list's first page as it came, and every row of it.
    private func browsePages(_ browseId: String, maxPages: Int = 100) async throws -> (first: [String: Any], rows: [Any]) {
        let generation = currentSignInGeneration
        let first = try await call("browse", ["browseId": browseId], generation: generation)
        var (rows, token) = Self.listPage(first)
        var seen = Set<String>()
        for _ in 1..<maxPages {
            guard let t = token, seen.insert(t).inserted else { break }
            let next = Self.listPage(try await call("browse", ["continuation": t], generation: generation))
            rows += next.rows
            token = next.token
        }
        return (first, rows)
    }

    /// The songs of a playlist (`LM`: Liked Music), in order, and whether it's the
    /// account's own (its page has the editable header), so songs can come out of it.
    public func playlistTracks(_ id: String) async throws -> (tracks: [YtmTrack], own: Bool) {
        let (first, rows) = try await browsePages("VL" + id)
        let own = Self.dig(first, ["contents", "twoColumnBrowseResultsRenderer", "tabs", 0, "tabRenderer", "content", "sectionListRenderer", "contents", 0, "musicEditablePlaylistDetailHeaderRenderer"]) != nil
        return (Self.tracks(in: rows), own)
    }

    // MARK: - Library edits (`src/ytm.rs`: `set_like`, `add_videos`, `remove_videos`)

    #if YTM_LIBRARY_SIGN_IN_PROBE
    // Pause the probe after the client's executor hop, before building the request.
    var pauseBeforeEdit: (@Sendable () async -> Void)?
    #endif

    /// A change the response says didn't happen.
    @discardableResult
    private func edit(_ endpoint: String, _ body: [String: Any], generation: UInt64) async throws -> [String: Any] {
        #if YTM_LIBRARY_SIGN_IN_PROBE
        await pauseBeforeEdit?()
        #endif
        let json = try await call(endpoint, body, generation: generation)
        if let status = json["status"] as? String, !status.contains("SUCCEEDED") {
            throw YTMError.rejected
        }
        return json
    }

    /// Likes or un-likes a song for the signed-in account.
    func setLike(videoId: String, like: Bool, generation: UInt64) async throws {
        try await edit(like ? "like/like" : "like/removelike", ["target": ["videoId": videoId]], generation: generation)
    }

    /// Adds a song to a playlist, unless it's there already. The new entry's
    /// `setVideoId`, when the response names one.
    func addToPlaylist(_ playlistId: String, videoId: String, generation: UInt64) async throws -> String? {
        let json = try await edit("browse/edit_playlist", ["playlistId": playlistId, "actions": [
            ["action": "ACTION_ADD_VIDEO", "addedVideoId": videoId, "dedupeOption": "DEDUPE_OPTION_DROP_DUPLICATE"],
        ]], generation: generation)
        return Self.addedSetVideoId(json, videoId: videoId)
    }

    /// The entry an add made, from `playlistEditResults`.
    static func addedSetVideoId(_ json: [String: Any], videoId: String) -> String? {
        let results = (json["playlistEditResults"] as? [[String: Any]]) ?? []
        return results.lazy.compactMap { r -> String? in
            guard let added = r["playlistEditVideoAddedResultData"] as? [String: Any],
                  (added["videoId"] as? String).map({ $0 == videoId }) ?? true
            else { return nil }
            return added["setVideoId"] as? String
        }.first
    }

    /// Takes one entry out of a playlist, as the desktop app's `remove_videos` does. Only
    /// that entry: the same song elsewhere in the playlist stays.
    func removeFromPlaylist(_ playlistId: String, videoId: String, setVideoId: String, generation: UInt64) async throws {
        try await edit("browse/edit_playlist", ["playlistId": playlistId, "actions": [
            ["action": "ACTION_REMOVE_VIDEO", "removedVideoId": videoId, "setVideoId": setVideoId],
        ]], generation: generation)
    }

    /// The playlists saved in the library, Liked Music among them.
    public func libraryPlaylists() async throws -> [YtmPlaylistSummary] {
        Self.playlists(in: try await browseList("FEmusic_liked_playlists"))
    }

    // MARK: - Reading list rows

    static func runsText(_ node: Any?) -> String {
        ((node as? [String: Any])?["runs"] as? [[String: Any]] ?? []).compactMap { $0["text"] as? String }.joined()
    }

    static func secs(_ s: String) -> UInt32? {
        let parts = s.split(separator: ":").compactMap { UInt32($0) }
        guard !parts.isEmpty, parts.count == s.split(separator: ":").count else { return nil }
        return parts.reduce(0) { $0 * 60 + $1 }
    }

    /// The songs in a response, in order: each of a playlist's entries (a song can be in
    /// one twice), other lists' songs once each.
    public static func tracks(in node: Any) -> [YtmTrack] {
        var out: [YtmTrack] = []
        var seen = Set<String>()
        func walk(_ obj: Any) {
            if let dict = obj as? [String: Any] {
                if let item = dict["musicResponsiveListItemRenderer"] as? [String: Any] {
                    if let t = track(item), seen.insert(t.setVideoId ?? t.videoId).inserted { out.append(t) }
                    return
                }
                for v in dict.values { walk(v) }
            } else if let arr = obj as? [Any] {
                for v in arr { walk(v) }
            }
        }
        walk(node)
        return out
    }

    static func track(_ item: [String: Any]) -> YtmTrack? {
        let overlayId = ((((((item["overlay"] as? [String: Any])?["musicItemThumbnailOverlayRenderer"] as? [String: Any])?["content"] as? [String: Any])?["musicPlayButtonRenderer"] as? [String: Any])?["playNavigationEndpoint"] as? [String: Any])?["watchEndpoint"] as? [String: Any])?["videoId"] as? String
        let itemData = item["playlistItemData"] as? [String: Any]
        guard let videoId = (itemData?["videoId"] as? String) ?? overlayId, !videoId.isEmpty else { return nil }
        let cols = (item["flexColumns"] as? [[String: Any]]) ?? []
        func col(_ i: Int) -> [[String: Any]] {
            guard i < cols.count else { return [] }
            return (((cols[i]["musicResponsiveListItemFlexColumnRenderer"] as? [String: Any])?["text"] as? [String: Any])?["runs"] as? [[String: Any]]) ?? []
        }
        let title = col(0).compactMap { $0["text"] as? String }.joined()
        guard !title.isEmpty else { return nil }
        // A library row: artists, then the album in a column of its own. A search row:
        // "Song • Artist • Album • 3:45" in one.
        let second = col(1)
        let pieces = second.compactMap { $0["text"] as? String }.joined().components(separatedBy: " • ")
        var artist = pieces.first ?? ""
        var album: String? = col(2).compactMap { $0["text"] as? String }.joined()
        var duration: UInt32?
        if pieces.count > 1 {
            // A search row: the third column is a play count, not an album.
            var rest = pieces
            if ["Song", "Video", "Episode"].contains(rest.first ?? "") { rest.removeFirst() }
            artist = rest.first ?? ""
            if let last = rest.last, let s = secs(last) { duration = s; rest.removeLast() }
            album = rest.count > 1 ? rest[1] : nil
        }
        if album?.isEmpty == true { album = nil }
        if duration == nil, let fixed = (item["fixedColumns"] as? [[String: Any]])?.first {
            duration = secs(runsText((fixed["musicResponsiveListItemFixedColumnRenderer"] as? [String: Any])?["text"]))
        }
        let thumbs = ((((item["thumbnail"] as? [String: Any])?["musicThumbnailRenderer"] as? [String: Any])?["thumbnail"] as? [String: Any])?["thumbnails"] as? [[String: Any]]) ?? []
        let setVideoId = (itemData?["playlistSetVideoId"] as? String).flatMap { $0.isEmpty ? nil : $0 }
        return YtmTrack(videoId: videoId, title: title, artist: artist, album: album, durationSecs: duration, artURL: thumbs.last?["url"] as? String, setVideoId: setVideoId)
    }

    /// The playlists in a library page (Liked Music among them).
    public static func playlists(in node: Any) -> [YtmPlaylistSummary] {
        var out: [YtmPlaylistSummary] = []
        var seen = Set<String>()
        func walk(_ obj: Any) {
            if let dict = obj as? [String: Any] {
                if let r = dict["musicTwoRowItemRenderer"] as? [String: Any],
                   let bid = (((r["navigationEndpoint"] as? [String: Any])?["browseEndpoint"] as? [String: Any])?["browseId"] as? String),
                   bid.hasPrefix("VL"), seen.insert(bid).inserted {
                    let title = runsText(r["title"])
                    let thumbs = ((((r["thumbnailRenderer"] as? [String: Any])?["musicThumbnailRenderer"] as? [String: Any])?["thumbnail"] as? [String: Any])?["thumbnails"] as? [[String: Any]]) ?? []
                    if !title.isEmpty {
                        out.append(YtmPlaylistSummary(id: String(bid.dropFirst(2)), title: title, subtitle: runsText(r["subtitle"]), artURL: thumbs.last?["url"] as? String))
                    }
                    return
                }
                for v in dict.values { walk(v) }
            } else if let arr = obj as? [Any] {
                for v in arr { walk(v) }
            }
        }
        walk(node)
        return out
    }

    // MARK: - Audio

    /// Where `videoId`'s audio plays from: AAC as HLS (itag 234), from the visionOS
    /// player, which serves it without a PO token.
    public func audioURL(videoId: String) async throws -> URL {
        if lock.withLock({ visitorData == nil }) { _ = try? await readPage() }
        guard let visitor = lock.withLock({ visitorData }) else { throw YTMError.noVisitor }
        let ua = Self.webUA
        var req = URLRequest(url: URL(string: "https://www.youtube.com/youtubei/v1/player?prettyPrint=false")!)
        req.httpMethod = "POST"
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.setValue(ua, forHTTPHeaderField: "User-Agent")
        req.setValue("101", forHTTPHeaderField: "X-YouTube-Client-Name")
        req.setValue("1.02", forHTTPHeaderField: "X-YouTube-Client-Version")
        req.setValue(visitor, forHTTPHeaderField: "X-Goog-Visitor-Id")
        req.setValue("https://www.youtube.com", forHTTPHeaderField: "Origin")
        let client: [String: Any] = [
            "clientName": "VISIONOS", "clientVersion": "1.02", "deviceMake": "Apple", "deviceModel": "RealityDevice17,1",
            "userAgent": ua, "osName": "visionOS", "osVersion": "26.5.23O471", "hl": "en", "gl": "GB", "visitorData": visitor,
        ]
        req.httpBody = try JSONSerialization.data(withJSONObject: ["videoId": videoId, "contentCheckOk": true, "racyCheckOk": true, "context": ["client": client]])
        let (data, resp) = try await session.data(for: req)
        let code = (resp as? HTTPURLResponse)?.statusCode ?? 0
        guard (200..<300).contains(code) else { throw YTMError.http(code) }
        let json = (try JSONSerialization.jsonObject(with: data) as? [String: Any]) ?? [:]
        let status = json["playabilityStatus"] as? [String: Any]
        guard status?["status"] as? String == "OK" else {
            throw YTMError.unplayable((status?["reason"] as? String) ?? "YouTube Music won't play this song.")
        }
        guard let master = (json["streamingData"] as? [String: Any])?["hlsManifestUrl"] as? String, let masterURL = URL(string: master) else {
            throw YTMError.unplayable("No audio for this song.")
        }
        let (m, _) = try await session.data(from: masterURL)
        let text = String(decoding: m, as: UTF8.self)
        // The AAC-LC rendition, the original-language one when a video has dubs.
        let renditions = text.split(separator: "\n").map(String.init).filter { $0.hasPrefix("#EXT-X-MEDIA:") && $0.contains("TYPE=AUDIO") && $0.contains("GROUP-ID=\"234\"") && $0.contains("URI=\"") }
        let pick = renditions.first { $0.contains("DEFAULT=YES") } ?? renditions.first
        guard let line = pick, let uri = Self.between(line, "URI=\"", "\""), let url = URL(string: uri) else {
            // Without an audio-only rendition, the whole thing (AVPlayer picks a variant).
            return masterURL
        }
        return url
    }
}
