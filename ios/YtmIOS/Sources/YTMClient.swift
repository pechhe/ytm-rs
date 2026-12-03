import CryptoKit
import Foundation
import Security
import SwiftUI
import WebKit

public struct YtmPlaylistSummary: Identifiable, Hashable, Codable {
    public let id: String
    public let title: String
    public let subtitle: String
    public let artURL: String?
}

public enum KeychainCookieStore {
    private static let service = "com.henrypetch.ytmrs.auth"
    private static let account = "ytm_cookies"

    public static func save(_ cookieHeader: String) {
        let data = Data(cookieHeader.utf8)
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
        SecItemDelete(query as CFDictionary)
        var attrs = query
        attrs[kSecValueData as String] = data
        SecItemAdd(attrs as CFDictionary, nil)
    }

    public static func load() -> String? {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne,
        ]
        var out: AnyObject?
        guard SecItemCopyMatching(query as CFDictionary, &out) == errSecSuccess,
              let data = out as? Data
        else { return nil }
        return String(data: data, encoding: .utf8)
    }

    public static func clear() {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
        SecItemDelete(query as CFDictionary)
    }
}

@MainActor
public final class YTMClient: ObservableObject {
    @Published public private(set) var isSignedIn: Bool = false
    @Published public private(set) var isSyncing: Bool = false
    @Published public private(set) var playlists: [YtmPlaylistSummary] = []
    @Published public private(set) var searchResults: [TrackInputDTO] = []
    @Published public var lastStatus: String?

    private var cookieHeader: String?

    public init() {
        if let saved = KeychainCookieStore.load(), !saved.isEmpty {
            self.cookieHeader = saved
            self.isSignedIn = true
        }
    }

    public func setCookies(_ header: String) {
        KeychainCookieStore.save(header)
        cookieHeader = header
        isSignedIn = !header.isEmpty
    }

    public func signOut() {
        KeychainCookieStore.clear()
        cookieHeader = nil
        isSignedIn = false
        playlists = []
    }

    private func sapisidHash(cookies: String) -> String? {
        let pairs = cookies.split(separator: ";").map { $0.trimmingCharacters(in: .whitespaces) }
        var sapisid: String?
        for pair in pairs {
            if pair.hasPrefix("__Secure-3PAPISID=") {
                sapisid = String(pair.dropFirst("__Secure-3PAPISID=".count))
                break
            } else if pair.hasPrefix("SAPISID=") {
                sapisid = String(pair.dropFirst("SAPISID=".count))
            }
        }
        guard let sapisid, !sapisid.isEmpty else { return nil }
        let ts = Int(Date().timeIntervalSince1970)
        let input = "\(ts) \(sapisid) https://music.youtube.com"
        let digest = Insecure.SHA1.hash(data: Data(input.utf8))
        let hex = digest.map { String(format: "%02x", $0) }.joined()
        return "SAPISIDHASH \(ts)_\(hex)"
    }

    private func innerTubePost(endpoint: String, body: [String: Any]) async throws -> [String: Any] {
        let url = URL(string: "https://music.youtube.com/youtubei/v1/\(endpoint)?prettyPrint=false")!
        var req = URLRequest(url: url)
        req.httpMethod = "POST"
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.setValue("https://music.youtube.com", forHTTPHeaderField: "Origin")
        req.setValue("https://music.youtube.com/", forHTTPHeaderField: "Referer")
        req.setValue("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15", forHTTPHeaderField: "User-Agent")
        if let cookies = cookieHeader {
            req.setValue(cookies, forHTTPHeaderField: "Cookie")
            if let auth = sapisidHash(cookies: cookies) {
                req.setValue(auth, forHTTPHeaderField: "Authorization")
            }
        }
        var payload = body
        payload["context"] = [
            "client": [
                "clientName": "WEB_REMIX",
                "clientVersion": "1.20251201.01.00",
                "hl": "en",
                "gl": "US",
            ]
        ]
        req.httpBody = try JSONSerialization.data(withJSONObject: payload)
        let (data, resp) = try await URLSession.shared.data(for: req)
        guard let http = resp as? HTTPURLResponse, (200..<300).contains(http.statusCode) else {
            throw URLError(.badServerResponse)
        }
        return (try JSONSerialization.jsonObject(with: data) as? [String: Any]) ?? [:]
    }

    /// Sync Liked Music, Uploads, and Library Playlists from YouTube Music into shared YtmCoreStore.
    public func syncLibrary(into store: YtmCoreStore) async {
        guard isSignedIn else { return }
        isSyncing = true
        defer { isSyncing = false }
        do {
            async let likedJson = innerTubePost(endpoint: "browse", body: ["browseId": "FEmusic_liked_videos"])
            async let uploadsJson = innerTubePost(endpoint: "browse", body: ["browseId": "FEmusic_library_privately_owned_tracks"])
            async let playlistsJson = innerTubePost(endpoint: "browse", body: ["browseId": "FEmusic_liked_playlists"])

            let (l, u, p) = try await (likedJson, uploadsJson, playlistsJson)
            let likedTracks = Self.extractTracks(from: l, isUpload: false)
            for t in likedTracks {
                store.upsertTrack(t, liked: true)
            }
            let uploadedTracks = Self.extractTracks(from: u, isUpload: true)
            for t in uploadedTracks {
                store.upsertTrack(t, liked: nil)
            }
            playlists = Self.extractPlaylists(from: p)
            lastStatus = "Synced \(likedTracks.count) liked, \(uploadedTracks.count) uploads, \(playlists.count) playlists"
        } catch {
            lastStatus = "Sync failed: \(error.localizedDescription)"
        }
    }

    public func search(query: String) async {
        let q = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !q.isEmpty else {
            searchResults = []
            return
        }
        do {
            let json = try await innerTubePost(endpoint: "search", body: ["query": q, "params": "EgWKAQIIAWoMEAMQBBAJEAoQBRAV"])
            searchResults = Self.extractTracks(from: json, isUpload: false)
        } catch {
            lastStatus = "Search failed: \(error.localizedDescription)"
        }
    }

    /// Resolve a playable audio stream URL for a YouTube Music videoId (IOS client direct adaptive stream).
    public func resolveStreamURL(videoId: String) async -> URL? {
        let url = URL(string: "https://music.youtube.com/youtubei/v1/player?prettyPrint=false")!
        var req = URLRequest(url: url)
        req.httpMethod = "POST"
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        if let cookies = cookieHeader {
            req.setValue(cookies, forHTTPHeaderField: "Cookie")
            if let auth = sapisidHash(cookies: cookies) {
                req.setValue(auth, forHTTPHeaderField: "Authorization")
            }
        }
        let body: [String: Any] = [
            "videoId": videoId,
            "context": [
                "client": [
                    "clientName": "IOS_MUSIC",
                    "clientVersion": "7.25.50",
                    "deviceMake": "Apple",
                    "deviceModel": "iPhone16,2",
                    "osName": "iPhone",
                    "osVersion": "18.0",
                    "hl": "en",
                    "gl": "US",
                ]
            ],
        ]
        req.httpBody = try? JSONSerialization.data(withJSONObject: body)
        guard let (data, _) = try? await URLSession.shared.data(for: req),
              let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let streaming = json["streamingData"] as? [String: Any]
        else { return nil }

        if let hls = streaming["hlsManifestUrl"] as? String, let u = URL(string: hls) {
            return u
        }
        let adaptive = (streaming["adaptiveFormats"] as? [[String: Any]]) ?? []
        let audioFormats = adaptive.filter { ($0["mimeType"] as? String)?.hasPrefix("audio/mp4") == true }
            .sorted { (($0["bitrate"] as? Int) ?? 0) > (($1["bitrate"] as? Int) ?? 0) }
        if let best = audioFormats.first?["url"] as? String, let u = URL(string: best) {
            return u
        }
        return nil
    }

    // MARK: - Recursive InnerTube JSON Extractors

    private static func extractTracks(from node: Any, isUpload: Bool) -> [TrackInputDTO] {
        var out: [TrackInputDTO] = []
        var seen = Set<String>()
        func walk(_ obj: Any) {
            if let dict = obj as? [String: Any] {
                if let item = dict["musicResponsiveListItemRenderer"] as? [String: Any],
                   let track = parseTrackRenderer(item, isUpload: isUpload),
                   seen.insert(track.video_id).inserted {
                    out.append(track)
                }
                for v in dict.values { walk(v) }
            } else if let arr = obj as? [Any] {
                for v in arr { walk(v) }
            }
        }
        walk(node)
        return out
    }

    private static func parseTrackRenderer(_ item: [String: Any], isUpload: Bool) -> TrackInputDTO? {
        let videoId = (((item["playlistItemData"] as? [String: Any])?["videoId"] as? String)
            ?? ((((item["overlay"] as? [String: Any])?["musicItemThumbnailOverlayRenderer"] as? [String: Any])?["content"] as? [String: Any])?["musicPlayButtonRenderer"] as? [String: Any])?["playNavigationEndpoint"].flatMap { ($0 as? [String: Any])?["watchEndpoint"] as? [String: Any] }?["videoId"] as? String)
        guard let videoId, !videoId.isEmpty else { return nil }

        let cols = (item["flexColumns"] as? [[String: Any]]) ?? []
        let colText: (Int) -> String = { idx in
            guard idx < cols.count,
                  let runs = ((cols[idx]["musicResponsiveListItemFlexColumnRenderer"] as? [String: Any])?["text"] as? [String: Any])?["runs"] as? [[String: Any]]
            else { return "" }
            return runs.compactMap { $0["text"] as? String }.joined()
        }
        let title = colText(0)
        guard !title.isEmpty else { return nil }
        let sub = colText(1)
        let parts = sub.components(separatedBy: " • ")
        let artist = parts.first ?? ""
        let album = parts.count > 1 ? parts[1] : nil
        let thumbs = ((((item["thumbnail"] as? [String: Any])?["musicThumbnailRenderer"] as? [String: Any])?["thumbnail"] as? [String: Any])?["thumbnails"] as? [[String: Any]]) ?? []
        let artUrl = thumbs.last?["url"] as? String

        return TrackInputDTO(
            video_id: videoId,
            title: title,
            artist: artist,
            album: album,
            duration_secs: nil,
            art_url: artUrl,
            is_upload: isUpload
        )
    }

    private static func extractPlaylists(from node: Any) -> [YtmPlaylistSummary] {
        var out: [YtmPlaylistSummary] = []
        var seen = Set<String>()
        func walk(_ obj: Any) {
            if let dict = obj as? [String: Any] {
                if let r = dict["musicTwoRowItemRenderer"] as? [String: Any],
                   let nav = r["navigationEndpoint"] as? [String: Any],
                   let browse = nav["browseEndpoint"] as? [String: Any],
                   let bid = browse["browseId"] as? String,
                   bid.hasPrefix("VL"),
                   seen.insert(bid).inserted {
                    let titleRuns = (r["title"] as? [String: Any])?["runs"] as? [[String: Any]] ?? []
                    let title = titleRuns.compactMap { $0["text"] as? String }.joined()
                    let subRuns = (r["subtitle"] as? [String: Any])?["runs"] as? [[String: Any]] ?? []
                    let subtitle = subRuns.compactMap { $0["text"] as? String }.joined()
                    let thumbs = ((((r["thumbnailRenderer"] as? [String: Any])?["musicThumbnailRenderer"] as? [String: Any])?["thumbnail"] as? [String: Any])?["thumbnails"] as? [[String: Any]]) ?? []
                    let art = thumbs.last?["url"] as? String
                    if !title.isEmpty {
                        out.append(YtmPlaylistSummary(id: String(bid.dropFirst(2)), title: title, subtitle: subtitle, artURL: art))
                    }
                }
                for v in dict.values { walk(v) }
            } else if let arr = obj as? [Any] {
                for v in arr { walk(v) }
            }
        }
        walk(node)
        return out
    }
}

// MARK: - Native WKWebView Google Sign-In Sheet

public struct YTMWebAuthView: UIViewRepresentable {
    public let onCookiesCaptured: (String) -> Void

    public init(onCookiesCaptured: @escaping (String) -> Void) {
        self.onCookiesCaptured = onCookiesCaptured
    }

    public func makeCoordinator() -> Coordinator { Coordinator(onCookiesCaptured: onCookiesCaptured) }

    public func makeUIView(context: Context) -> WKWebView {
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .default()
        let web = WKWebView(frame: .zero, configuration: config)
        web.navigationDelegate = context.coordinator
        web.load(URLRequest(url: URL(string: "https://music.youtube.com")!))
        return web
    }

    public func updateUIView(_ uiView: WKWebView, context: Context) {}

    public final class Coordinator: NSObject, WKNavigationDelegate {
        let onCookiesCaptured: (String) -> Void
        private var captured = false

        init(onCookiesCaptured: @escaping (String) -> Void) {
            self.onCookiesCaptured = onCookiesCaptured
        }

        public func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
            guard !captured, webView.url?.host?.contains("music.youtube.com") == true else { return }
            webView.configuration.websiteDataStore.httpCookieStore.getAllCookies { [weak self] cookies in
                guard let self, !self.captured else { return }
                let yt = cookies.filter { $0.domain.contains("youtube.com") || $0.domain.contains("google.com") }
                let hasAuth = yt.contains { $0.name == "SAPISID" || $0.name == "__Secure-3PAPISID" }
                if hasAuth {
                    self.captured = true
                    let header = yt.map { "\($0.name)=\($0.value)" }.joined(separator: "; ")
                    DispatchQueue.main.async {
                        self.onCookiesCaptured(header)
                    }
                }
            }
        }
    }
}
