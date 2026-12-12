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

/// Where a song was picked from: one entry of a playlist.
public struct PlaylistOrigin: Hashable {
    public let playlistId: String
    public let entry: PlaylistEntry
}

/// The signed-in YouTube Music account: sign-in, syncing its library into the shared
/// store, search, and where songs play from.
@MainActor
public final class YTMClient: ObservableObject {
    @Published public private(set) var isSignedIn: Bool = false
    @Published public private(set) var smartPlaylistAccountScope: String?
    @Published public private(set) var isSyncing: Bool = false
    /// The library's playlists, and each one's entries, in order.
    @Published public private(set) var playlists: [YtmPlaylistSummary] = []
    @Published public private(set) var playlistEntries: [String: [PlaylistEntry]] = [:]
    /// The playlists that are the account's own, which songs can go into and out of.
    /// Nil until a sync has read them (a cache from before kept none).
    @Published public private(set) var ownPlaylistIds: Set<String>?
    @Published public private(set) var searchResults: [TrackInputDTO] = []
    /// The artists a search found, best first.
    @Published public private(set) var artistResults: [YtmArtistSummary] = []
    /// What the latest search asked: an answer to any other, come late, is dropped.
    @Published public private(set) var searchedQuery = ""
    @Published public var lastStatus: String?
    /// What a song menu's action did, shown for a moment.
    @Published public var notice: String?

    /// Home (`FEmusic_home`), as YouTube Music picks it for the account: its mood chips and
    /// the one selected (by title), its shelves, and the token for more of them.
    @Published public private(set) var homeChips: [YtmHomeChip] = []
    @Published public private(set) var homeShelves: [YtmHomeShelf] = []
    @Published public private(set) var homeSelectedChip: String?
    @Published public private(set) var homeContinuation: String?
    /// Home itself is loading (first, for a chip, or again): not its next shelves.
    @Published public private(set) var homeLoading = false
    /// A chip's Home is loading over the shelves showing, which are dimmed meanwhile.
    @Published public private(set) var homeFiltering = false
    /// Home's next shelves are loading.
    @Published public private(set) var homeLoadingMore = false
    /// Home has loaded at least once since sign-in: no shelves then is Home empty, not loading.
    @Published public private(set) var homeLoaded = false
    /// Why Home itself (first, for a chip, or again) didn't load.
    @Published public private(set) var homeError: String?
    /// Why Home's next shelves didn't load.
    @Published public private(set) var homeMoreError: String?
    /// The latest Home load asked for: an answer to an earlier one, come late, is dropped,
    /// and so is a page of more shelves asked for before it.
    private var homeRequest: UInt64 = 0
    /// The chip params the shelves showing were loaded with, and those last asked for.
    private var homeShownParams: String?
    private var homeAskedParams: String?
    /// Where Home's pages come from: YouTube Music, or in screenshot runs, fixtures.
    private var homeSource: ((_ params: String?, _ continuation: String?) async throws -> YtmHomePage)?

    let api: YTMAPI
    private let cacheURL: URL?
    private let persistSignIn: (String?, String?) -> Void

    /// The song menus' changes to playlists (Liked Music among them), each with when
    /// YouTube Music took it. A sync lays them over what it reads: one that began before
    /// the change may have read the playlist without it, and would otherwise put a removed
    /// song back. An edit goes once a sync that began at least `editLag` after it has finished.
    private var recentEdits: [(playlistId: String, change: PlaylistChange, made: ContinuousClock.Instant)] = []
    /// How long YouTube Music may go on listing a playlist as it was before an edit.
    private static let editLag: Duration = .seconds(60)

    private struct Cache: Codable {
        var playlists: [YtmPlaylistSummary]
        var entries: [String: [PlaylistEntry]]?
        /// Video ids only, as caches from before entries were kept have them.
        var trackIds: [String: [String]]?
        var own: [String]?
    }

    private static var cacheURL: URL {
        FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first!
            .appendingPathComponent("ytm-rs", isDirectory: true)
            .appendingPathComponent("playlists.json")
    }

    private static let smartPlaylistScopeKey = "smartPlaylistSignInScope"

    public convenience init() {
        let saved = KeychainCookieStore.load().flatMap { $0.isEmpty ? nil : $0 }
        let scope = saved.map { _ in UserDefaults.standard.string(forKey: Self.smartPlaylistScopeKey) ?? Self.newSmartPlaylistScope() }
        UserDefaults.standard.set(scope, forKey: Self.smartPlaylistScopeKey)
        let api = YTMAPI(cookie: saved)
        // Google replaces some cookies as they're used; the saved copy must keep up.
        api.onCookiesChanged = { KeychainCookieStore.save($0) }
        self.init(api: api, scope: scope, cacheURL: Self.cacheURL) { cookie, scope in
            if let cookie { KeychainCookieStore.save(cookie) } else { KeychainCookieStore.clear() }
            UserDefaults.standard.set(scope, forKey: Self.smartPlaylistScopeKey)
        }
    }

    init(api: YTMAPI, scope: String?, cacheURL: URL? = nil, persistSignIn: @escaping (String?, String?) -> Void = { _, _ in }) {
        self.api = api
        self.cacheURL = cacheURL
        self.persistSignIn = persistSignIn
        isSignedIn = api.currentCookie != nil
        smartPlaylistAccountScope = scope
        if let cacheURL, let data = try? Data(contentsOf: cacheURL), let cache = try? JSONDecoder().decode(Cache.self, from: data) {
            playlists = cache.playlists
            playlistEntries = cache.entries
                ?? (cache.trackIds ?? [:]).mapValues { $0.map { PlaylistEntry(videoId: $0, setVideoId: nil) } }
            ownPlaylistIds = cache.own.map(Set.init)
        }
    }

    private func saveCache() {
        let cache = Cache(playlists: playlists, entries: playlistEntries, own: ownPlaylistIds.map { Array($0).sorted() })
        if let cacheURL, let data = try? JSONEncoder().encode(cache) {
            try? data.write(to: cacheURL, options: .atomic)
        }
    }

    // Keep the namespace across app launches and cookie refreshes, but never reuse it
    // for a new explicit sign-in (the web view may have switched Google accounts).
    private static func newSmartPlaylistScope() -> String {
        "ios-sign-in:\(UUID().uuidString)"
    }

    public func setCookies(_ header: String) {
        let clean = YTMAPI.youtubeOnly(header)
        guard !clean.isEmpty else { signOut(); return }
        smartPlaylistAccountScope = Self.newSmartPlaylistScope()
        api.setCookie(clean)
        persistSignIn(clean, smartPlaylistAccountScope)
        isSignedIn = true
        resetLibraryCache()
    }

    public func signOut() {
        api.setCookie(nil)
        isSignedIn = false
        smartPlaylistAccountScope = nil
        persistSignIn(nil, nil)
        resetLibraryCache()
    }

    private func resetLibraryCache() {
        isSyncing = false
        playlists = []
        playlistEntries = [:]
        recentEdits = []
        ownPlaylistIds = nil
        searchResults = []
        artistResults = []
        searchedQuery = ""
        lastStatus = nil
        notice = nil
        homeRequest &+= 1
        homeChips = []
        homeShelves = []
        homeSelectedChip = nil
        homeContinuation = nil
        homeLoading = false
        homeFiltering = false
        homeLoadingMore = false
        homeLoaded = false
        homeError = nil
        homeMoreError = nil
        homeShownParams = nil
        homeAskedParams = nil
        if let cacheURL { try? FileManager.default.removeItem(at: cacheURL) }
    }

    /// youtube.com's cookies from the sign-in web view's store, when it has a sign-in.
    static func webKitCookies() async -> String? {
        let all = await WKWebsiteDataStore.default().httpCookieStore.allCookies()
        let yt = all.filter { $0.domain.hasSuffix("youtube.com") }
        guard yt.contains(where: { $0.name == "SAPISID" || $0.name == "__Secure-3PAPISID" }) else { return nil }
        return YTMAPI.youtubeOnly(yt.map { "\($0.name)=\($0.value)" }.joined(separator: "; "))
    }

    static func input(_ t: YtmTrack, upload: Bool = false) -> TrackInputDTO {
        TrackInputDTO(video_id: t.videoId, title: t.title, artist: t.artist, album: t.album, duration_secs: t.durationSecs, art_url: t.artURL, is_upload: upload, artist_id: upload ? nil : t.artistId,
                      first_artist: upload ? nil : t.firstArtist)
    }

    /// Reads the library's playlists and every song in them, Liked Music, Library ›
    /// Songs and uploads, into the shared store.
    public func syncLibrary(into store: YtmCoreStore) async {
        guard var scope = smartPlaylistAccountScope, !isSyncing else { return }
        let started = ContinuousClock.now
        isSyncing = true
        defer { if scope == smartPlaylistAccountScope { isSyncing = false } }
        do {
            var signedIn = try await api.readPage(force: true)
            guard scope == smartPlaylistAccountScope else { return }
            // Cookies saved by an earlier version mixed google.com's in under the same
            // names; the web view's store still has the sign-in as it should be.
            if !signedIn {
                let fresh = await Self.webKitCookies()
                guard scope == smartPlaylistAccountScope else { return }
                if let fresh, fresh != api.currentCookie {
                    setCookies(fresh)
                    guard let replacement = smartPlaylistAccountScope else { return }
                    scope = replacement
                    isSyncing = true
                    signedIn = try await api.readPage(force: true)
                    guard scope == smartPlaylistAccountScope else { return }
                }
            }
            guard signedIn else {
                lastStatus = "YouTube Music says you're signed out. Sign out, then sign in again."
                return
            }
            lastStatus = "Reading your playlists…"
            let lists = try await api.libraryPlaylists()
            guard scope == smartPlaylistAccountScope else { return }
            var entries: [String: [PlaylistEntry]] = [:]
            var own = Set<String>()
            var songs = Set<String>()
            for (i, p) in lists.enumerated() {
                lastStatus = "Reading \(p.title) (\(i + 1) of \(lists.count))…"
                let (tracks, isOwn) = try await api.playlistTracks(p.id)
                guard scope == smartPlaylistAccountScope else { return }
                let read = tracks.map { PlaylistEntry(videoId: $0.videoId, setVideoId: $0.setVideoId) }
                if p.id == "LM" {
                    // A song un-liked here since stays un-liked.
                    let liked = Set(withRecentEdits(read, of: p.id).map(\.videoId))
                    store.upsertTracks(tracks.filter { liked.contains($0.videoId) }.map { Self.input($0) }, liked: true)
                    store.upsertTracks(tracks.filter { !liked.contains($0.videoId) }.map { Self.input($0) })
                } else {
                    store.upsertTracks(tracks.map { Self.input($0) })
                }
                entries[p.id] = read
                if isOwn, p.id != "LM" { own.insert(p.id) }
                songs.formUnion(read.map(\.videoId))
            }
            lastStatus = "Reading your library's songs and uploads…"
            let saved = YTMAPI.tracks(in: try await api.browseList("FEmusic_liked_videos"))
            guard scope == smartPlaylistAccountScope else { return }
            store.upsertTracks(saved.map { Self.input($0) })
            let uploads = YTMAPI.tracks(in: try await api.browseList("FEmusic_library_privately_owned_tracks"))
            guard scope == smartPlaylistAccountScope else { return }
            store.upsertTracks(uploads.map { Self.input($0, upload: true) })
            songs.formUnion(saved.map(\.videoId))
            songs.formUnion(uploads.map(\.videoId))
            // The saved albums, kept with when each was first seen saved, for album lists.
            lastStatus = String(localized: "Reading your library's albums…")
            let albums = try await api.libraryAlbums()
            guard scope == smartPlaylistAccountScope else { return }
            store.syncSavedAlbums(albums)

            // Edits from long enough before this sync began are in what it read.
            recentEdits.removeAll { $0.made + Self.editLag <= started }
            playlists = lists
            playlistEntries = Dictionary(uniqueKeysWithValues: entries.map { id, read in (id, withRecentEdits(read, of: id)) })
            ownPlaylistIds = own
            saveCache()
            lastStatus = String(localized: "Synced \(lists.count) playlists, \(songs.count) songs")
        } catch {
            guard scope == smartPlaylistAccountScope else { return }
            lastStatus = "Sync failed: \(error.localizedDescription)"
        }
    }

    public func search(query: String) async {
        let q = query.trimmingCharacters(in: .whitespacesAndNewlines)
        searchedQuery = q
        // The last search's rows go at once: none of them is an answer to this one.
        searchResults = []
        artistResults = []
        guard !q.isEmpty else { return }
        let scope = smartPlaylistAccountScope
        // Songs and, alongside, as Apple Music's search leads with them, artists: each
        // shown as it comes, and whether or not the other does.
        async let songs: Void = searchSongs(q, scope: scope)
        async let artists: Void = searchArtists(q, scope: scope)
        _ = await (songs, artists)
    }

    /// Whether an answer to `q` is still wanted: it's the latest search, on the same account.
    private func isCurrent(_ q: String, _ scope: String?) -> Bool {
        q == searchedQuery && scope == smartPlaylistAccountScope
    }

    private func searchSongs(_ q: String, scope: String?) async {
        do {
            let songs = try await api.searchSongs(q)
            guard isCurrent(q, scope) else { return }
            searchResults = songs.map { Self.input($0) }
        } catch {
            guard isCurrent(q, scope) else { return }
            searchResults = []
            lastStatus = "Search failed: \(error.localizedDescription)"
        }
    }

    private func searchArtists(_ q: String, scope: String?) async {
        let found = (try? await api.searchArtists(q)) ?? []
        guard isCurrent(q, scope) else { return }
        artistResults = Array(found.prefix(3))
    }

    // MARK: - Home (the Mac's `home`, `home_more`)

    /// Loads Home, filtered by a chip's `params` (nil: unfiltered). Shelves already showing
    /// for the same chip stay, unless `force` (a pull to refresh, Try Again). The latest load
    /// asked for wins: one tapped after another drops the earlier one's answer, and only the
    /// latest ends `homeLoading` and `homeFiltering`.
    public func loadHome(chipParams: String? = nil, force: Bool = false) async {
        guard isSignedIn else { return }
        if !force, homeLoaded, !homeShelves.isEmpty, chipParams == homeShownParams { return }
        homeRequest &+= 1
        let request = homeRequest, scope = smartPlaylistAccountScope
        homeAskedParams = chipParams
        homeLoading = true
        homeFiltering = !homeShelves.isEmpty && chipParams != homeShownParams
        homeLoadingMore = false
        homeError = nil
        homeMoreError = nil
        defer {
            if request == homeRequest {
                homeLoading = false
                homeFiltering = false
            }
        }
        do {
            let page = try await homePage(params: chipParams, continuation: nil)
            guard request == homeRequest, scope == smartPlaylistAccountScope else { return }
            homeChips = page.chips
            homeSelectedChip = page.chips.first(where: \.selected)?.title
            homeShelves = page.shelves
            homeContinuation = page.continuation
            homeShownParams = chipParams
            homeLoaded = true
        } catch {
            guard request == homeRequest, scope == smartPlaylistAccountScope, !Self.isCancellation(error) else { return }
            homeError = error.localizedDescription
        }
    }

    /// Home again from YouTube Music, for the chip last asked for: a pull to refresh, or
    /// Try Again after Home, or a chip's Home, didn't load.
    public func refreshHome() async {
        await loadHome(chipParams: homeAskedParams, force: true)
    }

    /// A load given up on (its view went away), not one that failed.
    private static func isCancellation(_ error: Error) -> Bool {
        error is CancellationError || (error as? URLError)?.code == .cancelled
    }

    /// Home's next shelves, after those showing. A shelf already showing isn't repeated.
    /// Not while Home itself loads: its answer brings its own token.
    public func loadMoreHome() async {
        guard let token = homeContinuation, !homeLoading, !homeLoadingMore else { return }
        let request = homeRequest, scope = smartPlaylistAccountScope
        homeLoadingMore = true
        homeMoreError = nil
        defer { if request == homeRequest { homeLoadingMore = false } }
        do {
            let page = try await homePage(params: nil, continuation: token)
            guard request == homeRequest, scope == smartPlaylistAccountScope else { return }
            let showing = Set(homeShelves.map(\.id))
            homeShelves += page.shelves.filter { !showing.contains($0.id) }
            homeContinuation = page.continuation
        } catch {
            guard request == homeRequest, scope == smartPlaylistAccountScope, !Self.isCancellation(error) else { return }
            homeMoreError = error.localizedDescription
        }
    }

    private func homePage(params: String?, continuation: String?) async throws -> YtmHomePage {
        if let homeSource { return try await homeSource(params, continuation) }
        return try await api.home(params: params, continuation: continuation)
    }

    // MARK: - Artists

    /// An artist's page.
    public func artist(_ id: String) async throws -> YtmArtist {
        try await api.artist(id)
    }

    /// The artist a song credits by name alone (one kept from before artists' ids were).
    public func findArtist(named name: String) async throws -> YtmArtistSummary? {
        try await api.findArtist(named: name)
    }

    /// Every song of a playlist or release, for playing.
    public func songs(ofPlaylist id: String) async throws -> [TrackInputDTO] {
        try await api.playlistTracks(id).tracks.map { Self.input($0) }
    }

    /// A release's songs from its page, for one whose playlist isn't known.
    public func songs(ofRelease id: String, title: String, artist: String, artistId: String?, artURL: String?) async throws -> [TrackInputDTO] {
        try await api.releaseTracks(id, title: title, artist: artist, artistId: artistId, artURL: artURL).map { Self.input($0) }
    }

    /// The songs of an artist's station.
    public func station(of artist: YtmArtist) async throws -> [TrackInputDTO] {
        guard let radio = artist.radio else { return [] }
        return try await api.station(playlistId: radio.playlistId, videoId: radio.videoId, params: radio.params).map { Self.input($0) }
    }

    /// Fetch fresh YouTube Music algorithm recommendations for Spotify-style Smart Shuffle,
    /// seeded from the playlist's YTM mix (`RDAMPL`) and/or up to two seed songs (`RDAMVM`),
    /// excluding every track already in the playlist or queue.
    public func smartShufflePicks(
        seeds: [TrackRecordDTO],
        playlistId: String?,
        excluding: Set<String>,
        excludingKeys: Set<String>
    ) async -> [TrackInputDTO] {
        var seenIds = excluding
        var seenKeys = excludingKeys
        var picks: [TrackInputDTO] = []

        func collect(_ raw: [YtmTrack]) {
            for t in raw {
                guard !t.videoId.isEmpty, !seenIds.contains(t.videoId) else { continue }
                let key = "\(t.title.lowercased().trimmingCharacters(in: .whitespaces))|\(t.artist.lowercased().trimmingCharacters(in: .whitespaces))"
                guard !seenKeys.contains(key) else { continue }
                seenIds.insert(t.videoId)
                seenKeys.insert(key)
                picks.append(Self.input(t))
            }
        }

        // 1. Try YouTube Music's Playlist Radio algorithm first when playing a YTM playlist.
        if let pid = playlistId,
           !pid.isEmpty,
           pid != "LM",
           !pid.hasPrefix("smart-"),
           !pid.hasPrefix("listen-later") {
            let radioId = pid.hasPrefix("RDAMPL") ? pid : "RDAMPL\(pid)"
            if let plRadio = try? await api.station(playlistId: radioId, videoId: seeds.first?.video_id, params: nil) {
                collect(plRadio)
            }
        }

        // 2. Seed track radio (RDAMVM) from up to 2 songs in the playlist/queue for rich discovery.
        let chosenSeeds = Array(seeds.filter { !$0.video_id.hasPrefix("file://") }.shuffled().prefix(2))
        for seed in chosenSeeds where picks.count < 16 {
            if let trackRadio = try? await api.station(playlistId: "RDAMVM\(seed.video_id)", videoId: seed.video_id, params: nil) {
                collect(trackRadio)
            }
        }

        return Array(picks.shuffled().prefix(16))
    }

    /// Subscribes to an artist (their page's star), or stops. Whether YouTube Music made
    /// the change; when it didn't, a notice says so.
    public func setSubscribed(_ artist: YtmArtist, _ on: Bool) async -> Bool {
        guard let channel = artist.channelId, let scope = smartPlaylistAccountScope else { return false }
        let generation = api.currentSignInGeneration
        do {
            try await api.setSubscribed(channelId: channel, on, generation: generation)
            return scope == smartPlaylistAccountScope
        } catch {
            guard scope == smartPlaylistAccountScope else { return false }
            notice = on
                ? String(localized: "Couldn't subscribe to \(artist.name): \(error.localizedDescription)")
                : String(localized: "Couldn't unsubscribe from \(artist.name): \(error.localizedDescription)")
            return false
        }
    }

    // MARK: - Song menu actions

    /// The playlists a song can be added to: the account's own (all but Liked Music
    /// until a sync has said which are).
    public var editablePlaylists: [YtmPlaylistSummary] {
        playlists.filter { $0.id != "LM" && (ownPlaylistIds?.contains($0.id) ?? true) }
    }

    /// Whether `playlistId` is one of the account's own, so songs can come out of it.
    public func isOwnPlaylist(_ playlistId: String) -> Bool {
        playlistId != "LM" && (ownPlaylistIds?.contains(playlistId) ?? false)
    }

    /// Whether the entry `origin` names can come out of its playlist: one of the account's
    /// own, with the entry's id known (a cache from before it was kept has none until a sync).
    public func canRemove(_ origin: PlaylistOrigin) -> Bool {
        origin.entry.setVideoId != nil && isOwnPlaylist(origin.playlistId)
    }

    /// `entries` as a sync read them, with the changes made here since laid over them.
    private func withRecentEdits(_ entries: [PlaylistEntry], of playlistId: String) -> [PlaylistEntry] {
        recentEdits.filter { $0.playlistId == playlistId }.reduce(entries) { $0.applying($1.change) }
    }

    /// Makes a change YouTube Music took here too, and keeps it for the syncs that follow.
    private func record(_ change: PlaylistChange, in playlistId: String) {
        if case let .removed(gone) = change {
            // A song added here lately and taken out again isn't put back.
            recentEdits.removeAll { edit in
                guard edit.playlistId == playlistId, case let .added(entry, _) = edit.change, entry.videoId == gone.videoId else { return false }
                return entry.setVideoId == nil || gone.setVideoId == nil || entry.setVideoId == gone.setVideoId
            }
        }
        recentEdits.append((playlistId, change, ContinuousClock.now))
        if let entries = playlistEntries[playlistId] {
            playlistEntries[playlistId] = entries.applying(change)
        }
        saveCache()
    }

    /// Likes or un-likes a song optimistically (0ms UI feedback), syncing to YouTube Music in the background.
    public func setLiked(_ track: TrackInputDTO, _ like: Bool, store: YtmCoreStore) async {
        guard let scope = smartPlaylistAccountScope else { return }
        let generation = api.currentSignInGeneration
        let entry = PlaylistEntry(videoId: track.video_id, setVideoId: nil)

        // Optimistic instant update in local store + Liked Music entries
        store.optimisticSetLiked(track, liked: like)
        store.upsertTrack(track, liked: like)
        if !like { store.setLoved(track, loved: false) }
        record(like ? .added(entry, atStart: true) : .removed(entry), in: "LM")

        do {
            try await api.setLike(videoId: track.video_id, like: like, generation: generation)
        } catch {
            guard scope == smartPlaylistAccountScope else { return }
            // Roll back on failure
            store.optimisticSetLiked(track, liked: !like)
            store.upsertTrack(track, liked: !like)
            record(!like ? .added(entry, atStart: true) : .removed(entry), in: "LM")
            notice = like
                ? String(localized: "Couldn't like \(track.title): \(error.localizedDescription)")
                : String(localized: "Couldn't unlike \(track.title): \(error.localizedDescription)")
        }
    }

    public func add(_ track: TrackInputDTO, to playlist: YtmPlaylistSummary, store: YtmCoreStore) async {
        guard let scope = smartPlaylistAccountScope else { return }
        let generation = api.currentSignInGeneration
        do {
            let setVideoId = try await api.addToPlaylist(playlist.id, videoId: track.video_id, generation: generation)
            guard scope == smartPlaylistAccountScope else { return }
            store.upsertTrack(track)
            // Without an entry named, the song was there already (or isn't told apart).
            record(.added(PlaylistEntry(videoId: track.video_id, setVideoId: setVideoId), atStart: false), in: playlist.id)
            notice = String(localized: "Added to \(playlist.title)")
        } catch {
            guard scope == smartPlaylistAccountScope else { return }
            notice = String(localized: "Couldn't add to \(playlist.title): \(error.localizedDescription)")
        }
    }

    /// Makes a private playlist of `tracks`, in their order, on the account: listed in the
    /// library at once, before a sync reads it. Its id, or nil (said why) if it wasn't made.
    public func createPlaylist(_ title: String, tracks: [TrackInputDTO], store: YtmCoreStore) async -> String? {
        guard let scope = smartPlaylistAccountScope else {
            notice = String(localized: "Sign in to create playlists")
            return nil
        }
        let generation = api.currentSignInGeneration
        do {
            let id = try await api.createPlaylist(title, videoIds: tracks.map(\.video_id), generation: generation)
            guard scope == smartPlaylistAccountScope else { return nil }
            store.upsertTracks(tracks)
            playlists.removeAll { $0.id == id }
            playlists.insert(YtmPlaylistSummary(id: id, title: title, subtitle: String(localized: "\(tracks.count) songs"), artURL: tracks.first?.art_url), at: playlists.first?.id == "LM" ? 1 : 0)
            ownPlaylistIds?.insert(id)
            playlistEntries[id] = tracks.map { PlaylistEntry(videoId: $0.video_id, setVideoId: nil) }
            saveCache()
            notice = String(localized: "Saved \(title) to your library")
            return id
        } catch {
            guard scope == smartPlaylistAccountScope else { return nil }
            notice = String(localized: "Couldn't create \(title): \(error.localizedDescription)")
            return nil
        }
    }

    /// Takes the entry `origin` names out of its playlist. True when YouTube Music did.
    /// Never without the entry's id: YouTube Music would take every copy of the song.
    @discardableResult
    public func remove(_ origin: PlaylistOrigin) async -> Bool {
        guard let scope = smartPlaylistAccountScope, let setVideoId = origin.entry.setVideoId else { return false }
        let generation = api.currentSignInGeneration
        let title = playlists.first { $0.id == origin.playlistId }?.title
        do {
            try await api.removeFromPlaylist(origin.playlistId, videoId: origin.entry.videoId, setVideoId: setVideoId, generation: generation)
            guard scope == smartPlaylistAccountScope else { return false }
            record(.removed(origin.entry), in: origin.playlistId)
            notice = title.map { String(localized: "Removed from \($0)") } ?? String(localized: "Removed from the playlist")
            return true
        } catch {
            guard scope == smartPlaylistAccountScope else { return false }
            notice = title.map { String(localized: "Couldn't remove from \($0): \(error.localizedDescription)") }
                ?? String(localized: "Couldn't remove from the playlist: \(error.localizedDescription)")
            return false
        }
    }

    #if DEBUG
    /// Screenshot runs (`-YtmDemo`): playlists to show without signing in. Never saved.
    public func showDemoPlaylists(_ lists: [YtmPlaylistSummary], entries: [String: [PlaylistEntry]]) {
        isSignedIn = true
        playlists = lists
        playlistEntries = entries
        ownPlaylistIds = Set(lists.map(\.id).filter { $0 != "LM" })
    }

    /// Screenshot runs: search results to show without searching.
    public func showDemoSearch(_ results: [TrackInputDTO]) {
        searchResults = results
    }

    /// Screenshot runs: Home's pages from fixtures, not YouTube Music, read as YouTube
    /// Music's are, chips, more shelves, failures and all.
    public func showDemoHome(_ source: @escaping (_ params: String?, _ continuation: String?) async throws -> YtmHomePage) {
        homeSource = source
    }
    #endif

    func downloadURL(videoId: String, quality: DownloadQuality) async throws -> URL {
        try await api.audioURL(videoId: videoId, download: quality)
    }

    /// Where a song's audio plays from.
    public func streamURL(videoId: String) async throws -> URL {
        try await api.audioURL(videoId: videoId)
    }
}

// MARK: - Native WKWebView Google Sign-In Sheet

#if os(iOS)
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
#endif
