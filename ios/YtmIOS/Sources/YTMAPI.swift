import CryptoKit
import Foundation

enum DownloadQuality: String, Sendable {
    case saver, standard, high, best

    static let key = "downloadQuality"
    static var current: Self {
        UserDefaults.standard.string(forKey: key).flatMap(Self.init(rawValue:)) ?? .best
    }

    var target: Int? {
        switch self {
        case .saver: 48_000
        case .standard: 128_000
        case .high: 256_000
        case .best: nil
        }
    }

    func prefers(_ rate: Int?, over other: Int?) -> Bool {
        guard let rate else { return false }
        guard let other else { return true }
        if let target {
            let a = abs(rate - target), b = abs(other - target)
            if a != b { return a < b }
        }
        return rate > other
    }
}

struct DownloadAudio {
    let url: URL
    let rate: Int?

    // The service's AAC tiers, only when the manifest or format lacks a measured rate.
    private static func nominalRate(_ itag: Int?) -> Int? {
        switch itag {
        case 139, 233: DownloadQuality.saver.target
        case 140, 234: DownloadQuality.standard.target
        case 141: DownloadQuality.high.target
        default: nil
        }
    }

    private static func validURL(_ raw: String?, relativeTo base: URL? = nil) -> URL? {
        guard let raw, !raw.isEmpty, let url = URL(string: raw, relativeTo: base)?.absoluteURL,
              url.scheme == "https", url.host != nil else { return nil }
        return url
    }

    static func select(_ data: [String: Any], quality: DownloadQuality,
                       hls: [DownloadAudio], player: WebMusicSolver.PlayerInfo? = nil) async -> DownloadAudio? {
        var best = hls.max { quality.prefers($1.rate, over: $0.rate) }
        let formats = (data["adaptiveFormats"] as? [[String: Any]] ?? []) + (data["formats"] as? [[String: Any]] ?? [])
        for format in formats {
            let mime = (format["mimeType"] as? String ?? "").lowercased()
            let itag = format["itag"] as? Int
            guard mime.hasPrefix("audio/mp4") || mime.hasPrefix("audio/aac") || mime.hasPrefix("audio/mpeg")
                    || (mime.isEmpty && nominalRate(itag) != nil),
                  !mime.contains("codecs") || mime.contains("mp4a") || mime.contains("mp3") else { continue }
            let rate = [format["averageBitrate"], format["bitrate"]].compactMap { $0 as? Int }.first { $0 > 0 }
                ?? nominalRate(itag)
            guard best == nil || quality.prefers(rate, over: best?.rate) else { continue }
            let raw: String?
            if let player {
                raw = try? await WebMusicSolver.shared.resolveFormatURL(format, player: player)?.absoluteString
            } else {
                raw = format["url"] as? String
            }
            if let url = validURL(raw) { best = DownloadAudio(url: url, rate: rate) }
        }
        return best
    }

    static func renditions(_ text: String, base: URL) -> [DownloadAudio] {
        var result = [DownloadAudio]()
        var variant: [String: String]?
        for line in text.split(whereSeparator: \.isNewline).map({ $0.trimmingCharacters(in: .whitespaces) }) {
            if line.hasPrefix("#EXT-X-MEDIA:") || line.hasPrefix("#EXT-X-STREAM-INF:") {
                var fields = [String: String]()
                // Quoted URI, NAME and CODECS values can themselves contain commas.
                for match in line.matches(of: #/([A-Z0-9-]+)=("[^"]*"|[^,]*)/#) {
                    fields[String(match.1)] = match.2.trimmingCharacters(in: CharacterSet(charactersIn: "\""))
                }
                if line.hasPrefix("#EXT-X-STREAM-INF:") {
                    variant = fields
                } else if fields["TYPE"] == "AUDIO", let url = validURL(fields["URI"], relativeTo: base) {
                    let rate = nominalRate(fields["GROUP-ID"].flatMap(Int.init))
                    let audio = DownloadAudio(url: url, rate: rate)
                    if fields["DEFAULT"] == "YES" { result.insert(audio, at: 0) }
                    else { result.append(audio) }
                }
            } else if !line.isEmpty && !line.hasPrefix("#"), let fields = variant {
                variant = nil
                // A video variant's BANDWIDTH includes video; never attribute it to its AUDIO group.
                guard fields["RESOLUTION"] == nil, fields["VIDEO"] == nil,
                      let codecs = fields["CODECS"]?.lowercased(), codecs.hasPrefix("mp4a"), !codecs.contains(","),
                      let url = validURL(line, relativeTo: base) else { continue }
                let rate = [fields["AVERAGE-BANDWIDTH"], fields["BANDWIDTH"]].compactMap { $0.flatMap(Int.init) }.first { $0 > 0 }
                result.append(DownloadAudio(url: url, rate: rate))
            }
        }
        if result.isEmpty && text.contains("#EXTINF:") {
            return [DownloadAudio(url: base, rate: nil)]
        }
        return result
    }
}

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
    /// The first credited artist's page (`UC…`), from the row's runs.
    public var artistId: String? = nil
    /// The first credited artist's name, from the row's runs: what to look them up by
    /// without `artistId` ("Diplo & DJ Fresh" with only DJ Fresh linked: Diplo).
    public var firstArtist: String? = nil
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
        let (first, rows) = try await browsePages(Self.playlistPage(id))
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

    /// Makes a private playlist of `videoIds`, as the desktop app's `create_playlist_with`
    /// does: its id.
    func createPlaylist(_ title: String, videoIds: [String], generation: UInt64) async throws -> String {
        // YouTube Music refuses titles with these in.
        let title = String(title.filter { $0 != "<" && $0 != ">" })
        let json = try await edit("playlist/create", ["title": title, "description": "", "privacyStatus": "PRIVATE", "videoIds": videoIds], generation: generation)
        guard let id = json["playlistId"] as? String, !id.isEmpty else { throw YTMError.rejected }
        return id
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
        let credit = credit(in: cols.indices.dropFirst().flatMap { col($0) })
        return YtmTrack(videoId: videoId, title: title, artist: artist, album: album, durationSecs: duration, artURL: thumbs.last?["url"] as? String,
                        setVideoId: setVideoId, artistId: credit.artistId, firstArtist: credit.names.first)
    }

    /// The first credited artist's page (`UC…`) in a row's runs, if they're linked.
    static func artistId(in runs: [[String: Any]]) -> String? { credit(in: runs).artistId }

    /// The artists a song's credit names, in order, linked or not, and the first one's page
    /// (`UC…`) only if that one is linked: the part of the runs between "•"s with an artist's
    /// link in it. "DJ Fresh & Diplo" with only Diplo linked has no id, never Diplo's. As the
    /// core's `credit_links`, a run between names (",", "&", or a word between two linked
    /// names) isn't one.
    static func credit(in runs: [[String: Any]]) -> (names: [String], artistId: String?) {
        let isArtist = { (run: [String: Any]) in browse(run)?.type == "MUSIC_PAGE_TYPE_ARTIST" }
        let parts = runs.split { ($0["text"] as? String)?.trimmingCharacters(in: .whitespaces) == "•" }
        guard let part = parts.first(where: { $0.contains(where: isArtist) }).map(Array.init) else { return ([], nil) }
        let linked = { (i: Int) in part.indices.contains(i) && part[i]["navigationEndpoint"] != nil }
        let names = part.indices.filter { i in
            let text = part[i]["text"] as? String ?? ""
            let joins = !linked(i) && (!text.contains { $0.isLetter || $0.isNumber } || (linked(i - 1) && linked(i + 1)))
            return !joins && !text.trimmingCharacters(in: .whitespaces).isEmpty
        }
        let id = names.first.flatMap { isArtist(part[$0]) ? browse(part[$0])?.id : nil }.flatMap { $0.hasPrefix("UC") ? $0 : nil }
        return (names.compactMap { (part[$0]["text"] as? String)?.trimmingCharacters(in: .whitespaces) }, id)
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

    /// The albums saved in the library (Library › Albums), newest saved first.
    public func libraryAlbums() async throws -> [AlbumInputDTO] {
        Self.albums(in: try await browseList("FEmusic_liked_albums"))
    }

    /// The albums in a response, each once: a card's page (`MPREb_…`), title, artist and
    /// year from its line ("Album • Artist • 2019", or "Artist • 2019").
    public static func albums(in node: Any) -> [AlbumInputDTO] {
        var out: [AlbumInputDTO] = []
        var seen = Set<String>()
        func walk(_ obj: Any) {
            if let dict = obj as? [String: Any] {
                if let r = dict["musicTwoRowItemRenderer"] as? [String: Any],
                   let bid = (((r["navigationEndpoint"] as? [String: Any])?["browseEndpoint"] as? [String: Any])?["browseId"] as? String),
                   bid.hasPrefix("MPREb"), seen.insert(bid).inserted {
                    let title = runsText(r["title"])
                    let thumbs = ((((r["thumbnailRenderer"] as? [String: Any])?["musicThumbnailRenderer"] as? [String: Any])?["thumbnail"] as? [String: Any])?["thumbnails"] as? [[String: Any]]) ?? []
                    let parts = runsText(r["subtitle"]).components(separatedBy: "•").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
                    let year = parts.reversed().compactMap { Int32($0) }.first { (1000...2999).contains($0) }
                    let words = parts.filter { Int32($0) == nil }
                    let artist = words.count > 1 ? words[1] : (words.first ?? "")
                    if !title.isEmpty {
                        out.append(AlbumInputDTO(browse_id: bid, title: title, artist: artist, art_url: thumbs.last?["url"] as? String, year: year))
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

    private func extractAudioURL(from json: [String: Any]) async throws -> URL? {
        let status = json["playabilityStatus"] as? [String: Any]
        guard status?["status"] as? String == "OK" else { return nil }
        guard let sd = json["streamingData"] as? [String: Any] else { return nil }

        // 1. Prefer HLS audio-only AAC rendition (itag 234) when present
        if let master = sd["hlsManifestUrl"] as? String, let masterURL = URL(string: master) {
            if let (m, _) = try? await session.data(from: masterURL) {
                let text = String(decoding: m, as: UTF8.self)
                let renditions = text.split(separator: "\n").map(String.init).filter {
                    $0.hasPrefix("#EXT-X-MEDIA:") && $0.contains("TYPE=AUDIO") && $0.contains("GROUP-ID=\"234\"") && $0.contains("URI=\"")
                }
                let pick = renditions.first { $0.contains("DEFAULT=YES") } ?? renditions.first
                if let line = pick, let uri = Self.between(line, "URI=\"", "\""), let url = URL(string: uri) {
                    return url
                }
            }
            return masterURL
        }

        // 2. Direct unscrambled AAC / MP4 / M4A adaptiveFormats (how YouTube Music serves private uploads!)
        let formats = (sd["adaptiveFormats"] as? [[String: Any]] ?? []) + (sd["formats"] as? [[String: Any]] ?? [])
        let preferredItags = [141, 140, 139]
        for itag in preferredItags {
            if let f = formats.first(where: { ($0["itag"] as? Int) == itag && ($0["url"] as? String) != nil }),
               let raw = f["url"] as? String, let u = URL(string: raw) {
                return u
            }
        }
        if let f = formats.first(where: {
            let mime = ($0["mimeType"] as? String) ?? ""
            return (mime.hasPrefix("audio/mp4") || mime.hasPrefix("audio/mpeg") || mime.hasPrefix("audio/aac")) && ($0["url"] as? String) != nil
        }), let raw = f["url"] as? String, let u = URL(string: raw) {
            return u
        }
        return nil
    }

    private func playerRequest(
        videoId: String,
        origin: String,
        clientNameHeader: String,
        clientVersion: String,
        clientObj: [String: Any],
        userAgent: String,
        authenticated: Bool
    ) async throws -> [String: Any] {
        var req = URLRequest(url: URL(string: "\(origin)/youtubei/v1/player?prettyPrint=false")!)
        req.httpMethod = "POST"
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.setValue(userAgent, forHTTPHeaderField: "User-Agent")
        req.setValue(clientNameHeader, forHTTPHeaderField: "X-YouTube-Client-Name")
        req.setValue(clientVersion, forHTTPHeaderField: "X-YouTube-Client-Version")
        req.setValue(origin, forHTTPHeaderField: "Origin")
        req.setValue(origin, forHTTPHeaderField: "X-Origin")

        let (visitor, signedCookie, authUser, page) = lock.withLock { (visitorData, cookie, sessionIndex, pageId) }
        if let visitor { req.setValue(visitor, forHTTPHeaderField: "X-Goog-Visitor-Id") }
        if authenticated, let c = signedCookie {
            req.setValue(c, forHTTPHeaderField: "Cookie")
            if let auth = Self.authorization(cookie: c, origin: origin) {
                req.setValue(auth, forHTTPHeaderField: "Authorization")
            }
            req.setValue(String(authUser), forHTTPHeaderField: "X-Goog-AuthUser")
            if let page { req.setValue(page, forHTTPHeaderField: "X-Goog-PageId") }
        }
        req.httpBody = try JSONSerialization.data(withJSONObject: [
            "videoId": videoId,
            "contentCheckOk": true,
            "racyCheckOk": true,
            "context": ["client": clientObj],
        ])
        let (data, resp) = try await session.data(for: req)
        let code = (resp as? HTTPURLResponse)?.statusCode ?? 0
        guard (200..<300).contains(code) else { throw YTMError.http(code) }
        return (try JSONSerialization.jsonObject(with: data) as? [String: Any]) ?? [:]
    }

    /// Where `videoId`'s audio plays from.
    /// Public tracks use the fast unauthenticated visionOS client; private uploads,
    /// age-restricted tracks, and Premium-only tracks fall back seamlessly to authenticated
    /// visionOS, iOS Music, and Web Music players (supporting both HLS and direct AAC streams).
    public func audioURL(videoId: String) async throws -> URL {
        try await audioURL(videoId: videoId, download: nil)
    }

    func audioURL(videoId: String, download quality: DownloadQuality?) async throws -> URL {
        if lock.withLock({ visitorData == nil }) { _ = try? await readPage() }
        let (visitor, hasCookie, webVer) = lock.withLock { (visitorData, cookie != nil, clientVersion) }
        guard let visitor else { throw YTMError.noVisitor }
        let ua = Self.webUA
        let visionClient: [String: Any] = [
            "clientName": "VISIONOS", "clientVersion": "1.02", "deviceMake": "Apple", "deviceModel": "RealityDevice17,1",
            "userAgent": ua, "osName": "visionOS", "osVersion": "26.5.23O471", "hl": "en", "gl": "GB", "visitorData": visitor,
        ]

        var fallback: DownloadAudio?
        var playlists = [URL: [DownloadAudio]]()
        func consider(_ json: [String: Any], player: WebMusicSolver.PlayerInfo? = nil) async throws -> URL? {
            guard let quality else { return try await extractAudioURL(from: json) }
            try Task.checkCancellation()
            guard (json["playabilityStatus"] as? [String: Any])?["status"] as? String == "OK",
                  let sd = json["streamingData"] as? [String: Any] else { return nil }
            var hls = [DownloadAudio]()
            if let raw = sd["hlsManifestUrl"] as? String, let master = URL(string: raw), master.scheme == "https" {
                if let cached = playlists[master] {
                    hls = cached
                } else if let (data, response) = try? await session.data(from: master),
                          let http = response as? HTTPURLResponse, (200..<300).contains(http.statusCode) {
                    hls = DownloadAudio.renditions(String(decoding: data, as: UTF8.self), base: response.url ?? master)
                    playlists[master] = hls
                }
            }
            guard let audio = await DownloadAudio.select(sd, quality: quality, hls: hls, player: player),
                  fallback == nil || quality.prefers(audio.rate, over: fallback?.rate) else { return nil }
            fallback = audio
            // Stop at the requested tier (allowing encoder variation), not just the first usable URL.
            guard let rate = audio.rate else { return nil }
            if let target = quality.target {
                return abs(rate - target) <= target / 20 ? audio.url : nil
            }
            return rate >= 256_000 ? audio.url : nil
        }

        // 1. Fast path: unauthenticated visionOS (public catalogue)
        var lastReason: String?
        if let json = try? await playerRequest(
            videoId: videoId, origin: "https://www.youtube.com",
            clientNameHeader: "101", clientVersion: "1.02",
            clientObj: visionClient, userAgent: ua, authenticated: false
        ) {
            if let url = try await consider(json) { return url }
            lastReason = (json["playabilityStatus"] as? [String: Any])?["reason"] as? String
        }

        func signedInAudio() async throws -> URL? {
            guard hasCookie,
                  let (json, player) = try? await webMusicPlayer(videoId: videoId, visitor: visitor, webVersion: webVer)
            else { return nil }
            if quality != nil { return try await consider(json, player: player) }
            return try? await webMusicSolvedAudioURL(json: json, player: player)
        }

        // Premium may offer higher quality than the anonymous catalogue.
        let tryPremiumFirst = quality == .high || quality == .best
        if tryPremiumFirst, let url = try await signedInAudio() { return url }

        // 2. YouTube Videos / Music Videos / Made-for-Kids: IOS_PRODUCER + IOS (no JS solver needed!)
        let iosProdUA = "com.google.ios.youtubeproducer/0.146.1 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X)"
        let iosProdClient: [String: Any] = [
            "clientName": "IOS_PRODUCER", "clientVersion": "0.146.1",
            "deviceMake": "Apple", "deviceModel": "iPhone16,2",
            "osName": "iPhone", "osVersion": "18.3.2.22D82",
            "hl": "en", "gl": "GB", "visitorData": visitor,
        ]
        if let json = try? await playerRequest(
            videoId: videoId, origin: "https://www.youtube.com",
            clientNameHeader: "92", clientVersion: "0.146.1",
            clientObj: iosProdClient, userAgent: iosProdUA, authenticated: false
        ), let url = try await consider(json) {
            return url
        }

        let iosUA = "com.google.ios.youtube/20.10.4 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)"
        let iosClient: [String: Any] = [
            "clientName": "IOS", "clientVersion": "20.10.4",
            "deviceMake": "Apple", "deviceModel": "iPhone16,2",
            "osName": "iPhone", "osVersion": "18.3.2.22D82",
            "hl": "en", "gl": "GB", "visitorData": visitor,
        ]
        if let json = try? await playerRequest(
            videoId: videoId, origin: "https://www.youtube.com",
            clientNameHeader: "5", clientVersion: "20.10.4",
            clientObj: iosClient, userAgent: iosUA, authenticated: false
        ), let url = try await consider(json) {
            return url
        }

        // 3. Signed-in WEB_REMIX with signatureTimestamp + native JavaScriptCore EJS solver!
        //    Exact same path Mac uses for private YouTube Music uploads, Premium 256 kbps, and restricted tracks.
        if !tryPremiumFirst, let url = try await signedInAudio() { return url }
        if let fallback { return fallback.url }

        throw YTMError.unplayable(lastReason ?? "YouTube Music won't play this song.")
    }

    /// Signed-in WEB_REMIX player call with `signatureTimestamp` (`sts`) + JavaScriptCore `n`/`sig` solver.
    /// Plays private YouTube Music uploads, Premium tracks, and age/region-restricted videos natively on iOS.
    private func webMusicPlayer(videoId: String, visitor: String, webVersion: String) async throws -> ([String: Any], WebMusicSolver.PlayerInfo)? {
        let player = try await WebMusicSolver.shared.preparePlayer()
        let origin = "https://music.youtube.com"
        let ua = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36"
        var req = URLRequest(url: URL(string: "\(origin)/youtubei/v1/player?prettyPrint=false")!)
        req.httpMethod = "POST"
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.setValue(ua, forHTTPHeaderField: "User-Agent")
        req.setValue("67", forHTTPHeaderField: "X-YouTube-Client-Name")
        req.setValue(webVersion, forHTTPHeaderField: "X-YouTube-Client-Version")
        req.setValue(origin, forHTTPHeaderField: "Origin")
        req.setValue(origin, forHTTPHeaderField: "X-Origin")
        req.setValue(visitor, forHTTPHeaderField: "X-Goog-Visitor-Id")

        let (signedCookie, authUser, page) = lock.withLock { (cookie, sessionIndex, pageId) }
        guard let c = signedCookie else { return nil }
        req.setValue(c, forHTTPHeaderField: "Cookie")
        if let auth = Self.authorization(cookie: c, origin: origin) {
            req.setValue(auth, forHTTPHeaderField: "Authorization")
        }
        req.setValue(String(authUser), forHTTPHeaderField: "X-Goog-AuthUser")
        if let page { req.setValue(page, forHTTPHeaderField: "X-Goog-PageId") }

        let body: [String: Any] = [
            "videoId": videoId,
            "contentCheckOk": true,
            "racyCheckOk": true,
            "playbackContext": [
                "contentPlaybackContext": [
                    "html5Preference": "HTML5_PREF_WANTS",
                    "signatureTimestamp": player.sts,
                ]
            ],
            "context": [
                "client": [
                    "clientName": "WEB_REMIX",
                    "clientVersion": webVersion,
                    "hl": "en",
                    "gl": "GB",
                    "visitorData": visitor,
                ]
            ],
        ]
        req.httpBody = try JSONSerialization.data(withJSONObject: body)
        let (data, resp) = try await session.data(for: req)
        let code = (resp as? HTTPURLResponse)?.statusCode ?? 0
        guard (200..<300).contains(code) else { return nil }
        let json = (try JSONSerialization.jsonObject(with: data) as? [String: Any]) ?? [:]
        return (json, player)
    }

    private func webMusicSolvedAudioURL(json: [String: Any], player: WebMusicSolver.PlayerInfo) async throws -> URL? {
        guard (json["playabilityStatus"] as? [String: Any])?["status"] as? String == "OK" else { return nil }
        guard let sd = json["streamingData"] as? [String: Any] else { return nil }

        // Prefer AAC-LC / M4A itags AVPlayer plays natively (141 = 256kbps Premium, 140 = 128kbps, 139 = 48kbps)
        let formats = (sd["adaptiveFormats"] as? [[String: Any]] ?? []) + (sd["formats"] as? [[String: Any]] ?? [])
        for itag in [141, 140, 139] {
            if let f = formats.first(where: { ($0["itag"] as? Int) == itag }),
               let solved = try await WebMusicSolver.shared.resolveFormatURL(f, player: player) {
                return solved
            }
        }
        if let f = formats.first(where: {
            let m = ($0["mimeType"] as? String) ?? ""
            return m.hasPrefix("audio/mp4") || m.hasPrefix("audio/mpeg") || m.hasPrefix("audio/aac")
        }), let solved = try await WebMusicSolver.shared.resolveFormatURL(f, player: player) {
            return solved
        }
        return nil
    }
}

// MARK: - Artists (`src/ytm.rs`: `artist`, `set_subscribed`)

/// An album, single or EP on an artist's page.
public struct YtmRelease: Hashable, Identifiable {
    /// Its page (`MPREb_…`).
    public let id: String
    public let title: String
    /// "Album", "Single" or "EP"; an artist's Albums shelf leaves it out, so "Album" there.
    public let kind: String
    public let year: Int?
    public let artURL: String?
    /// The playlist its songs play from (`OLAK5uy_…`).
    public let playlistId: String?
    public let explicit: Bool
    /// The shelf it's from names its kind alone ("Albums"), not two ("Singles & EPs").
    public var kindSaid = false

    /// Its line, the year before the artist so a cut-off end loses the artist: "Album ·
    /// 2025 · Charli XCX". On its artist's page (no `artist`), without the kind where its
    /// shelf says it alone: "2025" from Albums, "Single · 2025" from Singles & EPs.
    public func line(artist: String? = nil) -> String {
        [artist == nil && kindSaid ? nil : kind, year.map(String.init), artist].compactMap { $0 }.joined(separator: " · ")
    }
}

/// An artist found by searching.
public struct YtmArtistSummary: Hashable, Identifiable {
    public let id: String
    public let name: String
    public let artURL: String?
}

/// What an artist's page shows.
public struct YtmArtist: Hashable {
    public let id: String
    public let name: String
    /// The wide photo across the top of the page, the largest offered.
    public let photoURL: String?
    /// The channel a Subscribe follows, and whether the account does.
    public let channelId: String?
    public var subscribed: Bool
    public let subscribers: String?
    /// Their station: the mix YouTube Music starts from the page.
    public let radio: (playlistId: String, videoId: String?, params: String?)?
    public let topSongs: [YtmTrack]
    /// Every top song, as a playlist (the page lists five).
    public let topSongsPlaylistId: String?
    public let albums: [YtmRelease]
    public let singles: [YtmRelease]

    public static func == (a: YtmArtist, b: YtmArtist) -> Bool {
        a.id == b.id && a.subscribed == b.subscribed && a.topSongs == b.topSongs && a.albums == b.albums && a.singles == b.singles
    }

    public func hash(into h: inout Hasher) { h.combine(id) }

    /// The release to feature: the newest album, or the newest single without one. Of the
    /// same year, the first listed (YouTube Music lists the latest first). True for a single.
    public var featured: (release: YtmRelease, single: Bool)? {
        func newest(_ list: [YtmRelease]) -> YtmRelease? {
            list.reduce(nil) { best, r in
                guard let best else { return r }
                return (r.year ?? 0) > (best.year ?? 0) ? r : best
            }
        }
        if let a = newest(albums) { return (a, false) }
        return newest(singles).map { ($0, true) }
    }
}

extension YTMAPI {
    /// An artist's page (`UC…`).
    public func artist(_ browseId: String) async throws -> YtmArtist {
        Self.artist(id: browseId, from: try await call("browse", ["browseId": browseId]))
    }

    /// Artists matching `query`, best first.
    /// Resolve a label entry without disturbing the user's Search tab.
    func findLabelRelease(title: String, artist: String) async throws -> YtmRelease? {
        let json = try await call("search", ["query": "\(artist) \(title)", "params": "EgWKAQIYAWoMEAMQBBAJEAoQBRAV"])
        func match(_ value: Any) -> YtmRelease? {
            if let row = value as? [String: Any] {
                if let item = row["musicResponsiveListItemRenderer"] as? [String: Any] {
                    guard let page = Self.browse(item), page.id.hasPrefix("MPREb") else { return nil }
                    func column(_ index: Int) -> String {
                        Self.runsText(Self.dig(item, ["flexColumns", index, "musicResponsiveListItemFlexColumnRenderer", "text"]))
                    }
                    let line = column(1)
                    guard column(0).localizedStandardCompare(title) == .orderedSame,
                          artist.isEmpty || line.localizedStandardContains(artist) else { return nil }
                    let parts = line.components(separatedBy: " • ")
                    return YtmRelease(id: page.id, title: title, kind: parts.first ?? "Album", year: Int(parts.last ?? ""),
                                      artURL: Self.thumbs(item["thumbnail"]).last?["url"] as? String, playlistId: nil, explicit: false)
                }
                for node in row.values { if let found = match(node) { return found } }
            } else if let items = value as? [Any] {
                for node in items { if let found = match(node) { return found } }
            }
            return nil
        }
        return match(json)
    }

    public func searchArtists(_ query: String) async throws -> [YtmArtistSummary] {
        let json = try await call("search", ["query": query, "params": "EgWKAQIgAWoMEAMQBBAJEAoQBRAV"])
        return Self.artists(in: json)
    }

    /// The artist a song credits by `name` alone, its first artist's where the credit's runs
    /// told it ("Diplo" of "Diplo & DJ Fresh"), else its whole credit (a song kept from
    /// before either was): an artist of exactly that name ("Tyler, The Creator"), else of
    /// its first name of several ("Doja Cat, The Weeknd": Doja Cat), else the best match.
    public func findArtist(named name: String) async throws -> YtmArtistSummary? {
        let found = try await searchArtists(name)
        if let exact = Self.named(name, in: found) { return exact }
        let first = name.components(separatedBy: ", ").first ?? name
        if first != name, let exact = Self.named(first, in: try await searchArtists(first)) { return exact }
        return found.first
    }

    static func named(_ name: String, in found: [YtmArtistSummary]) -> YtmArtistSummary? {
        found.first { $0.name.caseInsensitiveCompare(name) == .orderedSame }
    }

    /// A release's songs from its page (`MPREb_…`), for one whose playlist isn't known.
    /// Its rows leave out an artist the release is by, and covers: those are `artist`'s,
    /// and the release's.
    public func releaseTracks(_ browseId: String, title: String, artist: String, artistId: String?, artURL: String?) async throws -> [YtmTrack] {
        Self.releaseTracks(in: try await call("browse", ["browseId": browseId]), title: title, artist: artist, artistId: artistId, artURL: artURL)
    }

    static func releaseTracks(in json: [String: Any], title: String, artist: String, artistId: String?, artURL: String?) -> [YtmTrack] {
        tracks(in: json).map { t in
            let credited = !t.artist.isEmpty
            return YtmTrack(videoId: t.videoId, title: t.title, artist: credited ? t.artist : artist, album: title,
                            durationSecs: t.durationSecs, artURL: t.artURL ?? artURL, setVideoId: nil,
                            artistId: credited ? t.artistId : artistId, firstArtist: credited ? t.firstArtist : nil)
        }
    }

    /// The songs of a station: `next` with its playlist, as the web player starts it.
    public func station(playlistId: String, videoId: String?, params: String?) async throws -> [YtmTrack] {
        var body: [String: Any] = ["playlistId": playlistId, "isAudioOnly": true]
        if let videoId { body["videoId"] = videoId }
        if let params { body["params"] = params }
        return Self.panelTracks(in: try await call("next", body))
    }

    /// Subscribes the account to a channel, or stops; a response that says it didn't
    /// happen throws.
    func setSubscribed(channelId: String, _ on: Bool, generation: UInt64) async throws {
        try await edit(on ? "subscription/subscribe" : "subscription/unsubscribe", ["channelIds": [channelId]], generation: generation)
    }

    static func thumbs(_ node: Any?) -> [[String: Any]] {
        (dig(node, ["musicThumbnailRenderer", "thumbnail", "thumbnails"]) as? [[String: Any]]) ?? []
    }

    /// The page a run or item opens, and its type.
    static func browse(_ node: Any?) -> (id: String, type: String?)? {
        guard let b = dig(node, ["navigationEndpoint", "browseEndpoint"]) as? [String: Any], let id = b["browseId"] as? String else { return nil }
        return (id, dig(b, ["browseEndpointContextSupportedConfigs", "browseEndpointContextMusicConfig", "pageType"]) as? String)
    }

    static func artist(id: String, from json: [String: Any]) -> YtmArtist {
        let header = (dig(json, ["header", "musicImmersiveHeaderRenderer"]) ?? dig(json, ["header", "musicVisualHeaderRenderer"])) as? [String: Any] ?? [:]
        let photo = thumbs(header["thumbnail"]).max { ($0["width"] as? Int ?? 0) < ($1["width"] as? Int ?? 0) }?["url"] as? String
        let sub = dig(header, ["subscriptionButton", "subscribeButtonRenderer"]) as? [String: Any]
        let radio = (dig(header, ["startRadioButton", "buttonRenderer", "navigationEndpoint", "watchEndpoint"])
            ?? dig(header, ["startRadioButton", "buttonRenderer", "navigationEndpoint", "watchPlaylistEndpoint"])) as? [String: Any]
        let sections = (dig(json, ["contents", "singleColumnBrowseResultsRenderer", "tabs", 0, "tabRenderer", "content", "sectionListRenderer", "contents"]) as? [[String: Any]]) ?? []
        var top: [YtmTrack] = []
        var topList: (id: String, type: String?)?
        var albums: [YtmRelease] = []
        var singles: [YtmRelease] = []
        for section in sections {
            if let shelf = section["musicShelfRenderer"] as? [String: Any] {
                // Top songs: each row's album is the run that opens one, not the play count.
                top = ((shelf["contents"] as? [[String: Any]]) ?? []).compactMap { row in
                    guard let item = row["musicResponsiveListItemRenderer"] as? [String: Any], let t = track(item) else { return nil }
                    let runs = ((item["flexColumns"] as? [[String: Any]]) ?? []).flatMap {
                        (dig($0, ["musicResponsiveListItemFlexColumnRenderer", "text", "runs"]) as? [[String: Any]]) ?? []
                    }
                    let album = runs.first { browse($0)?.type == "MUSIC_PAGE_TYPE_ALBUM" }?["text"] as? String
                    return YtmTrack(videoId: t.videoId, title: t.title, artist: t.artist, album: album, durationSecs: t.durationSecs, artURL: t.artURL,
                                    setVideoId: nil, artistId: t.artistId, firstArtist: t.firstArtist)
                }
                topList = browse(dig(shelf, ["title", "runs", 0])) ?? browse(["navigationEndpoint": dig(shelf, ["bottomEndpoint"]) ?? [:]])
            } else if let shelf = section["musicCarouselShelfRenderer"] as? [String: Any] {
                let title = runsText(dig(shelf, ["header", "musicCarouselShelfBasicHeaderRenderer", "title"]))
                guard title == "Albums" || title.hasPrefix("Singles") else { continue }
                let items = ((shelf["contents"] as? [[String: Any]]) ?? []).compactMap { $0["musicTwoRowItemRenderer"] as? [String: Any] }
                let releases = items.compactMap { r -> YtmRelease? in
                    guard let page = browse(r), page.type == "MUSIC_PAGE_TYPE_ALBUM" else { return nil }
                    let parts = runsText(r["subtitle"]).components(separatedBy: " • ")
                    let kind = parts.count > 1 ? parts[0] : (title == "Albums" ? "Album" : "Single")
                    let explicit = ((r["subtitleBadges"] as? [[String: Any]]) ?? []).contains {
                        dig($0, ["musicInlineBadgeRenderer", "icon", "iconType"]) as? String == "MUSIC_EXPLICIT_BADGE"
                    }
                    return YtmRelease(
                        id: page.id, title: runsText(r["title"]), kind: kind, year: parts.last.flatMap { Int($0.trimmingCharacters(in: .whitespaces)) },
                        artURL: thumbs(r["thumbnailRenderer"]).last?["url"] as? String,
                        playlistId: dig(r, ["thumbnailOverlay", "musicItemThumbnailOverlayRenderer", "content", "musicPlayButtonRenderer", "playNavigationEndpoint", "watchPlaylistEndpoint", "playlistId"]) as? String,
                        explicit: explicit,
                        kindSaid: !title.contains(" ")
                    )
                }
                if title == "Albums" { albums = releases } else { singles = releases }
            }
        }
        let listId = topList.map { $0.id.hasPrefix("VL") ? String($0.id.dropFirst(2)) : $0.id }
        return YtmArtist(
            id: id, name: runsText(header["title"]), photoURL: photo,
            channelId: sub?["channelId"] as? String, subscribed: sub?["subscribed"] as? Bool ?? false,
            subscribers: runsText(sub?["subscriberCountText"]).nilIfEmpty,
            radio: (radio?["playlistId"] as? String).map { ($0, radio?["videoId"] as? String, radio?["params"] as? String) },
            topSongs: top, topSongsPlaylistId: listId,
            albums: albums, singles: singles
        )
    }

    /// The artists in a search response.
    static func artists(in json: [String: Any]) -> [YtmArtistSummary] {
        var out: [YtmArtistSummary] = []
        var seen = Set<String>()
        func walk(_ obj: Any) {
            if let dict = obj as? [String: Any] {
                if let item = (dict["musicResponsiveListItemRenderer"] ?? dict["musicCardShelfRenderer"]) as? [String: Any] {
                    if let page = browse(item), page.type == "MUSIC_PAGE_TYPE_ARTIST", seen.insert(page.id).inserted {
                        let name = (dig(item, ["flexColumns", 0, "musicResponsiveListItemFlexColumnRenderer", "text"]).map(runsText) ?? runsText(item["title"]))
                        out.append(YtmArtistSummary(id: page.id, name: name, artURL: thumbs(item["thumbnail"]).last?["url"] as? String))
                    }
                    return
                }
                for v in dict.values { walk(v) }
            } else if let arr = obj as? [Any] {
                for v in arr { walk(v) }
            }
        }
        walk(json)
        return out
    }

    /// The songs of a queue (`next`'s playlist panel).
    static func panelTracks(in json: [String: Any]) -> [YtmTrack] {
        let rows = (dig(json, ["contents", "singleColumnMusicWatchNextResultsRenderer", "tabbedRenderer", "watchNextTabbedResultsRenderer", "tabs", 0, "tabRenderer", "content", "musicQueueRenderer", "content", "playlistPanelRenderer", "contents"]) as? [[String: Any]]) ?? []
        return rows.compactMap { row in
            guard let v = (row["playlistPanelVideoRenderer"] ?? dig(row, ["playlistPanelVideoWrapperRenderer", "primaryRenderer", "playlistPanelVideoRenderer"])) as? [String: Any],
                  let id = v["videoId"] as? String else { return nil }
            let byline = (dig(v, ["longBylineText", "runs"]) as? [[String: Any]]) ?? []
            // The whole credit, linked or not: an unlinked first name stays first.
            let credit = credit(in: byline)
            let artist = credit.names.joined(separator: ", ")
            let album = byline.first { browse($0)?.type == "MUSIC_PAGE_TYPE_ALBUM" }?["text"] as? String
            return YtmTrack(
                videoId: id, title: runsText(v["title"]),
                artist: artist.isEmpty ? (byline.first?["text"] as? String ?? "") : artist,
                album: album, durationSecs: secs(runsText(v["lengthText"])),
                artURL: (dig(v, ["thumbnail", "thumbnails"]) as? [[String: Any]])?.last?["url"] as? String, setVideoId: nil,
                artistId: credit.artistId, firstArtist: credit.names.first
            )
        }
    }
}

extension String {
    var nilIfEmpty: String? { isEmpty ? nil : self }
}

// MARK: - Home (`src/ytm.rs`: `home`, `home_more`, `parse_home`, `shelf`, `two_row`)

/// One of Home's mood chips ("Relax", "Energize"). Tapped, Home loads with its `params`:
/// a selected chip's are the ones that clear it (its deselect command's), as on the Mac.
public struct YtmHomeChip: Identifiable, Hashable, Sendable {
    public var id: String { title }
    public let title: String
    public let params: String?
    public let selected: Bool
}

/// What a Home card opens.
public enum YtmHomeTarget: Hashable, Sendable {
    /// A song shown as a card: it plays.
    case song(YtmTrack)
    /// A release's page (`MPREb_…`), with the playlist it plays from when the card says.
    case album(browseId: String, playlistId: String?)
    /// A playlist, by its own id: never the page's `VL…`.
    case playlist(String)
    /// An artist's page (`UC…`).
    case artist(String)
}

/// A square card in a Home shelf (round for an artist).
public struct YtmHomeCard: Identifiable, Hashable, Sendable {
    public var id: String {
        switch target {
        case let .song(t): "song:\(t.videoId)"
        case let .album(id, _): "album:\(id)"
        case let .playlist(id): "playlist:\(id)"
        case let .artist(id): "artist:\(id)"
        }
    }
    public let title: String
    /// Its line, as YouTube Music writes it ("Album • Tame Impala • 2015").
    public let subtitle: String
    public let artURL: String?
    public let target: YtmHomeTarget
    /// The first artist the line credits, and their page when it's linked.
    public let artist: String?
    public let artistId: String?

    public var round: Bool { if case .artist = target { true } else { false } }
}

/// One of Home's shelves: cards in a row, or songs in columns (Quick picks).
public struct YtmHomeShelf: Identifiable, Hashable, Sendable {
    public enum Kind: Hashable, Sendable {
        case cards([YtmHomeCard])
        /// Songs laid out `rows` to a column.
        case songs([YtmTrack], rows: Int)
    }

    /// Its title and first item, so a shelf a later page repeats is told apart from a new one.
    public let id: String
    public let title: String
    /// The small line over the title (the account's name over Listen again).
    public let strapline: String?
    public let kind: Kind
}

/// A page of Home: chips (the first page only), shelves, and the token for more.
public struct YtmHomePage: Hashable, Sendable {
    public let chips: [YtmHomeChip]
    public let shelves: [YtmHomeShelf]
    public let continuation: String?
}

extension YtmTrack: Sendable {}

extension YTMAPI {
    /// Home (`FEmusic_home`), filtered by a chip's `params`; or, given `continuation`, its
    /// next shelves.
    public func home(params: String? = nil, continuation: String? = nil) async throws -> YtmHomePage {
        if let continuation {
            return Self.homePage(try await call("browse", ["continuation": continuation]))
        }
        var body: [String: Any] = ["browseId": "FEmusic_home"]
        if let params { body["params"] = params }
        return Self.homePage(try await call("browse", body))
    }

    /// The page a playlist's songs are read from: `VL` and its id, once, whichever was given.
    static func playlistPage(_ id: String) -> String {
        id.hasPrefix("VL") ? id : "VL" + id
    }

    /// A Home response, first page or continuation. As the Mac reads it: no Podcasts chip
    /// (podcasts aren't played here), and no videos, nor a shelf left empty without them.
    static func homePage(_ json: [String: Any]) -> YtmHomePage {
        if let more = dig(json, ["continuationContents", "sectionListContinuation"]) as? [String: Any] {
            return YtmHomePage(chips: [], shelves: homeShelves(more["contents"]), continuation: homeContinuation(more))
        }
        let section = (dig(json, ["contents", "singleColumnBrowseResultsRenderer", "tabs", 0, "tabRenderer", "content", "sectionListRenderer"]) as? [String: Any]) ?? [:]
        let chips = ((dig(section, ["header", "chipCloudRenderer", "chips"]) as? [[String: Any]]) ?? []).compactMap { chip -> YtmHomeChip? in
            guard let c = chip["chipCloudChipRenderer"] as? [String: Any], !isPodcastsChip(c) else { return nil }
            let title = runsText(c["text"])
            guard !title.isEmpty else { return nil }
            let selected = c["isSelected"] as? Bool ?? false
            // A selected chip's own endpoint selects it again; deselected, the feed is Home's own.
            let endpoint = selected ? c["onDeselectedCommand"] : c["navigationEndpoint"]
            return YtmHomeChip(title: title, params: dig(endpoint, ["browseEndpoint", "params"]) as? String, selected: selected)
        }
        return YtmHomePage(chips: chips, shelves: homeShelves(section["contents"]), continuation: homeContinuation(section))
    }

    /// Home's Podcasts chip: by its title in English, and in any language by what it selects
    /// (`ggNC`, then 8 characters a chip; `SgQIDBAD` is chip 12, Podcasts, selected).
    private static func isPodcastsChip(_ c: [String: Any]) -> Bool {
        if runsText(c["text"]) == "Podcasts" { return true }
        guard let params = dig(c, ["navigationEndpoint", "browseEndpoint", "params"]) as? String, params.hasPrefix("ggNC") else { return false }
        let entries = Array(params.dropFirst(4))
        return stride(from: 0, to: entries.count, by: 8).contains { String(entries[$0..<min($0 + 8, entries.count)]) == "SgQIDBAD" }
    }

    private static func homeContinuation(_ section: [String: Any]) -> String? {
        dig(section, ["continuations", 0, "nextContinuationData", "continuation"]) as? String
    }

    private static func homeShelves(_ contents: Any?) -> [YtmHomeShelf] {
        ((contents as? [[String: Any]]) ?? []).compactMap { homeShelf($0["musicCarouselShelfRenderer"] as? [String: Any]) }
    }

    private static func homeShelf(_ r: [String: Any]?) -> YtmHomeShelf? {
        guard let r else { return nil }
        let header = dig(r, ["header", "musicCarouselShelfBasicHeaderRenderer"])
        let title = runsText(dig(header, ["title"]))
        guard !title.isEmpty else { return nil }
        let strapline = runsText(dig(header, ["strapline"])).nilIfEmpty
        let items = ((r["contents"] as? [[String: Any]]) ?? []).filter { !isVideo($0) }
        if items.contains(where: { $0["musicResponsiveListItemRenderer"] != nil }) {
            let songs = items.compactMap { ($0["musicResponsiveListItemRenderer"] as? [String: Any]).flatMap(homeSong) }
            guard let first = songs.first else { return nil }
            let rows = (r["numItemsPerColumn"] as? String).flatMap(Int.init) ?? (r["numItemsPerColumn"] as? Int) ?? 4
            return YtmHomeShelf(id: "\(title)|\(first.videoId)", title: title, strapline: strapline, kind: .songs(songs, rows: max(1, rows)))
        }
        let cards = items.compactMap { ($0["musicTwoRowItemRenderer"] as? [String: Any]).flatMap(homeCard) }
        guard let first = cards.first else { return nil }
        return YtmHomeShelf(id: "\(title)|\(first.id)", title: title, strapline: strapline, kind: .cards(cards))
    }

    /// A video of any kind (an official music video, a channel's upload), not a song: only
    /// where the item itself plays, since a playlist card can hold its first video's type.
    private static func isVideo(_ item: [String: Any]) -> Bool {
        let two = item["musicTwoRowItemRenderer"], row = item["musicResponsiveListItemRenderer"]
        let own: [Any?] = [dig(two, ["navigationEndpoint"]), dig(row, ["overlay"]), dig(row, ["flexColumns", 0]), item["navigationEndpoint"]]
        let videoTypes: Set<String> = ["MUSIC_VIDEO_TYPE_OMV", "MUSIC_VIDEO_TYPE_UGC", "MUSIC_VIDEO_TYPE_OFFICIAL_SOURCE_MUSIC"]
        return own.lazy.compactMap { $0.flatMap(firstVideoType) }.first.map(videoTypes.contains) ?? false
    }

    private static func firstVideoType(_ node: Any) -> String? {
        if let d = node as? [String: Any] {
            if let t = d["musicVideoType"] as? String { return t }
            return d.values.lazy.compactMap(firstVideoType).first
        }
        if let a = node as? [Any] { return a.lazy.compactMap(firstVideoType).first }
        return nil
    }

    /// A song row on Home: the artists in the second column (then " • " and plays), the
    /// album in the third, as a link. Artists without links are read as any row's are.
    static func homeSong(_ item: [String: Any]) -> YtmTrack? {
        guard let t = track(item) else { return nil }
        let cols = ((item["flexColumns"] as? [[String: Any]]) ?? []).map {
            (dig($0, ["musicResponsiveListItemFlexColumnRenderer", "text", "runs"]) as? [[String: Any]]) ?? []
        }
        let byline = cols.count > 1 ? cols[1] : []
        let credit = credit(in: byline)
        // Unlinked, the credit is the line as a row reads it: every artist, without "Song".
        let artist = credit.names.isEmpty ? t.artist : credit.names.joined(separator: ", ")
        let album = cols.dropFirst().joined().first { browse($0)?.type == "MUSIC_PAGE_TYPE_ALBUM" }?["text"] as? String
        return YtmTrack(videoId: t.videoId, title: t.title, artist: artist, album: album, durationSecs: t.durationSecs, artURL: t.artURL,
                        setVideoId: nil, artistId: credit.artistId, firstArtist: credit.names.first)
    }

    /// A card on Home: a song, a release, a playlist or an artist; anything else is left out.
    static func homeCard(_ r: [String: Any]) -> YtmHomeCard? {
        let title = runsText(r["title"])
        guard !title.isEmpty else { return nil }
        let subtitle = runsText(r["subtitle"])
        let byline = (dig(r, ["subtitle", "runs"]) as? [[String: Any]]) ?? []
        let credit = credit(in: byline)
        let art = thumbs(r["thumbnailRenderer"]).last?["url"] as? String
        let nav = r["navigationEndpoint"]
        let target: YtmHomeTarget
        if let videoId = dig(nav, ["watchEndpoint", "videoId"]) as? String {
            // "Song • Artist" or the artists alone: the line without the kind.
            let artist = credit.names.isEmpty
                ? subtitle.components(separatedBy: " • ").first { !["Song", "Video", "Episode"].contains($0) } ?? ""
                : credit.names.joined(separator: ", ")
            target = .song(YtmTrack(videoId: videoId, title: title, artist: artist, album: nil, durationSecs: nil, artURL: art,
                                    setVideoId: nil, artistId: credit.artistId, firstArtist: credit.names.first))
        } else if let list = dig(nav, ["watchPlaylistEndpoint", "playlistId"]) as? String {
            target = .playlist(list.hasPrefix("VL") ? String(list.dropFirst(2)) : list)
        } else if let page = browse(r) {
            switch page.type {
            case "MUSIC_PAGE_TYPE_ALBUM", "MUSIC_PAGE_TYPE_AUDIOBOOK":
                let plays = dig(r, ["thumbnailOverlay", "musicItemThumbnailOverlayRenderer", "content", "musicPlayButtonRenderer",
                                    "playNavigationEndpoint", "watchPlaylistEndpoint", "playlistId"]) as? String
                target = .album(browseId: page.id, playlistId: plays)
            case "MUSIC_PAGE_TYPE_ARTIST", "MUSIC_PAGE_TYPE_USER_CHANNEL":
                target = .artist(page.id)
            case "MUSIC_PAGE_TYPE_LIBRARY_ARTIST":
                target = .artist(page.id.hasPrefix("MPLA") ? String(page.id.dropFirst(4)) : page.id)
            case "MUSIC_PAGE_TYPE_PLAYLIST":
                target = .playlist(page.id.hasPrefix("VL") ? String(page.id.dropFirst(2)) : page.id)
            default:
                return nil
            }
        } else {
            return nil
        }
        return YtmHomeCard(title: title, subtitle: subtitle, artURL: art, target: target, artist: credit.names.first, artistId: credit.artistId)
    }
}
