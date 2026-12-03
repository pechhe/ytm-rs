import Foundation
import Security
import SwiftUI
import WebKit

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

/// The signed-in YouTube Music account: sign-in, syncing its library into the shared
/// store, search, and where songs play from.
@MainActor
public final class YTMClient: ObservableObject {
    @Published public private(set) var isSignedIn: Bool = false
    @Published public private(set) var isSyncing: Bool = false
    /// The library's playlists, and each one's songs (video ids, in order).
    @Published public private(set) var playlists: [YtmPlaylistSummary] = []
    @Published public private(set) var playlistTrackIds: [String: [String]] = [:]
    @Published public private(set) var searchResults: [TrackInputDTO] = []
    @Published public var lastStatus: String?

    private let api: YTMAPI

    private struct Cache: Codable {
        var playlists: [YtmPlaylistSummary]
        var trackIds: [String: [String]]
    }

    private static var cacheURL: URL {
        FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first!
            .appendingPathComponent("ytm-rs", isDirectory: true)
            .appendingPathComponent("playlists.json")
    }

    public init() {
        let saved = KeychainCookieStore.load().flatMap { $0.isEmpty ? nil : $0 }
        api = YTMAPI(cookie: saved)
        isSignedIn = saved != nil
        // Google replaces some cookies as they're used; the saved copy must keep up.
        api.onCookiesChanged = { KeychainCookieStore.save($0) }
        if let data = try? Data(contentsOf: Self.cacheURL), let cache = try? JSONDecoder().decode(Cache.self, from: data) {
            playlists = cache.playlists
            playlistTrackIds = cache.trackIds
        }
    }

    public func setCookies(_ header: String) {
        let clean = YTMAPI.youtubeOnly(header)
        KeychainCookieStore.save(clean)
        api.setCookie(clean)
        isSignedIn = !clean.isEmpty
    }

    public func signOut() {
        KeychainCookieStore.clear()
        api.setCookie(nil)
        isSignedIn = false
        playlists = []
        playlistTrackIds = [:]
        lastStatus = nil
        try? FileManager.default.removeItem(at: Self.cacheURL)
    }

    /// youtube.com's cookies from the sign-in web view's store, when it has a sign-in.
    static func webKitCookies() async -> String? {
        let all = await WKWebsiteDataStore.default().httpCookieStore.allCookies()
        let yt = all.filter { $0.domain.hasSuffix("youtube.com") }
        guard yt.contains(where: { $0.name == "SAPISID" || $0.name == "__Secure-3PAPISID" }) else { return nil }
        return YTMAPI.youtubeOnly(yt.map { "\($0.name)=\($0.value)" }.joined(separator: "; "))
    }

    private static func input(_ t: YtmTrack, upload: Bool = false) -> TrackInputDTO {
        TrackInputDTO(video_id: t.videoId, title: t.title, artist: t.artist, album: t.album, duration_secs: t.durationSecs, art_url: t.artURL, is_upload: upload)
    }

    /// Reads the library's playlists and every song in them, Liked Music, Library ›
    /// Songs and uploads, into the shared store.
    public func syncLibrary(into store: YtmCoreStore) async {
        guard isSignedIn, !isSyncing else { return }
        isSyncing = true
        defer { isSyncing = false }
        do {
            var signedIn = try await api.readPage(force: true)
            // Cookies saved by an earlier version mixed google.com's in under the same
            // names; the web view's store still has the sign-in as it should be.
            if !signedIn, let fresh = await Self.webKitCookies(), fresh != api.currentCookie {
                setCookies(fresh)
                signedIn = try await api.readPage(force: true)
            }
            guard signedIn else {
                lastStatus = "YouTube Music says you're signed out. Sign out, then sign in again."
                return
            }
            lastStatus = "Reading your playlists…"
            let lists = try await api.libraryPlaylists()
            var ids: [String: [String]] = [:]
            var songs = Set<String>()
            for (i, p) in lists.enumerated() {
                lastStatus = "Reading \(p.title) (\(i + 1) of \(lists.count))…"
                let tracks = try await api.playlistTracks(p.id)
                store.upsertTracks(tracks.map { Self.input($0) }, liked: p.id == "LM" ? true : nil)
                ids[p.id] = tracks.map(\.videoId)
                songs.formUnion(ids[p.id] ?? [])
            }
            lastStatus = "Reading your library's songs and uploads…"
            let saved = YTMAPI.tracks(in: try await api.browseList("FEmusic_liked_videos"))
            store.upsertTracks(saved.map { Self.input($0) })
            let uploads = YTMAPI.tracks(in: try await api.browseList("FEmusic_library_privately_owned_tracks"))
            store.upsertTracks(uploads.map { Self.input($0, upload: true) })
            songs.formUnion(saved.map(\.videoId))
            songs.formUnion(uploads.map(\.videoId))

            playlists = lists
            playlistTrackIds = ids
            if let data = try? JSONEncoder().encode(Cache(playlists: lists, trackIds: ids)) {
                try? data.write(to: Self.cacheURL, options: .atomic)
            }
            lastStatus = "Synced \(lists.count) playlists, \(songs.count) songs"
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
            // Songs only.
            let json = try await api.call("search", ["query": q, "params": "EgWKAQIIAWoMEAMQBBAJEAoQBRAV"])
            searchResults = YTMAPI.tracks(in: json).map { Self.input($0) }
        } catch {
            lastStatus = "Search failed: \(error.localizedDescription)"
        }
    }

    /// Where a song's audio plays from.
    public func streamURL(videoId: String) async throws -> URL {
        try await api.audioURL(videoId: videoId)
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

        /// Once music.youtube.com's page says it's signed in, its youtube.com cookies.
        public func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
            guard !captured, webView.url?.host == "music.youtube.com" else { return }
            webView.evaluateJavaScript("!!(window.ytcfg && ytcfg.get('LOGGED_IN'))") { [weak self] result, _ in
                guard let self, !self.captured, (result as? Bool) == true else { return }
                Task { @MainActor in
                    guard !self.captured, let header = await YTMClient.webKitCookies() else { return }
                    self.captured = true
                    self.onCookiesCaptured(header)
                }
            }
        }
    }
}
