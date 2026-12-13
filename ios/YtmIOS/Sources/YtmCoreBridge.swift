import Foundation
import YtmCoreC

// MARK: - Shared DTOs (1:1 with crates/ytm-core)

public struct TrackRecordDTO: Codable, Identifiable, Hashable {
    public var id: String { video_id }
    public let video_id: String
    public let title: String
    public let artist: String
    public let album: String?
    public let duration_secs: UInt32?
    public let art_url: String?
    public let is_upload: Bool
    public let liked_at: Int64?
    public var loved_at: Int64? = nil
    public let first_seen_at: Int64
    public let play_count: UInt32
    public let skip_count: UInt32
    public let last_played_at: Int64?
    public let release_year: Int32?
    public let bpm: Float?
    public let musical_key: String?
    public let beat_offset_ms: Float?
    public let outro_cue_ms: Float?
    public let intro_cue_ms: Float?
    public let source: String
    public let spotify_uri: String?
    /// The first credited artist's page (`UC…`), where it's known: names can be shared,
    /// and can hold commas.
    public var artist_id: String? = nil
    /// The first credited artist's name, to find them by without `artist_id`: the credit
    /// ("Diplo & DJ Fresh") can name several, and only a later one be linked.
    public var first_artist: String? = nil
    /// How energetic and how bass-heavy the song sounds, 0...1, once it's been analyzed
    /// for DJ mixing.
    public var energy: Float? = nil
    public var bass: Float? = nil

    public func toInput() -> TrackInputDTO {
        TrackInputDTO(
            video_id: video_id,
            title: title,
            artist: artist,
            album: album,
            duration_secs: duration_secs,
            art_url: art_url,
            is_upload: is_upload,
            artist_id: artist_id,
            first_artist: first_artist
        )
    }
}

extension TrackRecordDTO {
    /// A song the queue holds that the library doesn't: what the queue knows of it.
    init(queued input: TrackInputDTO) {
        self.init(video_id: input.video_id, title: input.title, artist: input.artist, album: input.album,
                  duration_secs: input.duration_secs, art_url: input.art_url, is_upload: input.is_upload,
                  liked_at: nil, first_seen_at: 0, play_count: 0, skip_count: 0, last_played_at: nil,
                  release_year: nil, bpm: nil, musical_key: nil, beat_offset_ms: nil, outro_cue_ms: nil,
                  intro_cue_ms: nil, source: "queue", spotify_uri: nil, artist_id: input.artist_id,
                  first_artist: input.first_artist)
    }
}

public struct TrackInputDTO: Codable, Hashable {
    public let video_id: String
    public let title: String
    public let artist: String
    public let album: String?
    public let duration_secs: UInt32?
    public let art_url: String?
    public let is_upload: Bool
    /// The first credited artist's page (`UC…`), where it's known.
    public var artist_id: String? = nil
    /// The first credited artist's name, where the credit's runs told it.
    public var first_artist: String? = nil
}

public struct PlayEventSyncDTO: Codable, Identifiable, Hashable {
    public var id: String { "\(video_id)-\(at)" }
    public let video_id: String
    public let title: String
    public let artist: String
    public let album: String?
    public let duration_secs: UInt32?
    public let art_url: String?
    public let is_upload: Bool
    public let at: Int64

    public func toTrackInput() -> TrackInputDTO {
        TrackInputDTO(
            video_id: video_id,
            title: title,
            artist: artist,
            album: album,
            duration_secs: duration_secs,
            art_url: art_url,
            is_upload: is_upload
        )
    }
}

public struct PreferredArtistDTO: Codable, Hashable {
    public let name: String
    public let artist_id: String?
    public let score: Float
}

public struct LocalHomeDTO: Codable, Equatable {
    public let jump_back_in: [TrackRecordDTO]
    public let listen_later: [ListenLaterItemDTO]
    public let listen_later_total: Int
    public let forgotten_favorites: [TrackRecordDTO]
    public let recent_uploads: [TrackRecordDTO]
    public let preferred_artists: [PreferredArtistDTO]

    public static let empty = LocalHomeDTO(
        jump_back_in: [],
        listen_later: [],
        listen_later_total: 0,
        forgotten_favorites: [],
        recent_uploads: [],
        preferred_artists: []
    )

    public var isEmpty: Bool {
        jump_back_in.isEmpty && listen_later.isEmpty && forgotten_favorites.isEmpty && recent_uploads.isEmpty
    }
}

public struct TrackDisplayOverrideDTO: Codable, Equatable {
    public let video_id: String
    public let title: String?
    public let artist: String?
    public let album: String?
    public let updated_at: Int64
}

public struct PlaylistDividerDTO: Codable, Equatable, Identifiable, Hashable {
    public var id: String
    public var label: String
    public var updated_at: Int64

    public init(id: String, label: String, updated_at: Int64 = 0) {
        self.id = id
        self.label = label
        self.updated_at = updated_at
    }
}

public struct LibraryLayoutDTO: Codable, Equatable, Hashable {
    public var pinned_ids: [String]
    public var order: [String]
    public var dividers: [PlaylistDividerDTO]
    public var dj_playlists: [String]
    public var updated_at: Int64

    public init(pinned_ids: [String] = [], order: [String] = [], dividers: [PlaylistDividerDTO] = [], dj_playlists: [String] = [], updated_at: Int64 = 0) {
        self.pinned_ids = pinned_ids
        self.order = order
        self.dividers = dividers
        self.dj_playlists = dj_playlists
        self.updated_at = updated_at
    }

    enum CodingKeys: String, CodingKey { case pinned_ids, order, dividers, dj_playlists, updated_at }
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        pinned_ids = (try? c.decode([String].self, forKey: .pinned_ids)) ?? []
        order = (try? c.decode([String].self, forKey: .order)) ?? []
        dividers = (try? c.decode([PlaylistDividerDTO].self, forKey: .dividers)) ?? []
        dj_playlists = (try? c.decode([String].self, forKey: .dj_playlists)) ?? []
        updated_at = (try? c.decode(Int64.self, forKey: .updated_at)) ?? 0
    }
}

public struct SavedLabelDTO: Codable, Equatable, Identifiable, Hashable {
    public let id: String
    public let name: String
    public let label_type: String?
    public let country: String?
    public let founded: String?
    public let disambiguation: String?
    public let saved_at: Int64

    public func toHit() -> LabelHitDTO {
        LabelHitDTO(
            id: id,
            name: name,
            labelType: label_type,
            country: country,
            founded: founded,
            disambiguation: disambiguation
        )
    }
}

public struct NormalizedTrackDTO: Codable, Equatable {
    public let title: String
    public let artist: String
    public let catalog_number: String?
    public let uploader_channel: String?
    public let changed: Bool
}

public struct PlaylistFolderDTO: Codable, Identifiable, Hashable {
    public let id: String
    public let name: String
    public let parent_id: String?
    public let position: Int32
    public let source_uri: String?
    public let collapsed: Bool
    public let playlist_ids: [String]
}

public struct DjAnalysisDTO: Codable, Hashable {
    public let bpm: Float
    public let musical_key: String
    public let beat_offset_ms: Float
    public let intro_cue_ms: Float
    public let outro_cue_ms: Float
}

public enum DjPreset: UInt8, CaseIterable, Identifiable, Codable {
    case auto = 4
    case blend = 0
    case rise = 1
    case fade = 2
    case quickCut = 3

    public var id: UInt8 { rawValue }

    public var label: String {
        switch self {
        case .auto: return "Auto (Smart Mix)"
        case .blend: return "Blend (Bass Swap)"
        case .rise: return "Rise (Filter Sweep)"
        case .fade: return "Club Fade"
        case .quickCut: return "Quick Cut"
        }
    }

    public var shortLabel: String {
        switch self {
        case .auto: return "Auto"
        case .blend: return "Blend"
        case .rise: return "Rise"
        case .fade: return "Fade"
        case .quickCut: return "Quick Cut"
        }
    }
}

/// How a transition is set (ytm-core's `TransitionSpec`): its preset and lanes.
public struct DjTransitionSpecDTO: Codable, Hashable {
    public let preset: String
    public let bars: UInt8
    public let volume: String
    public let eq: String
    public let filter: String
    public let beatmatch: Bool
    /// What takes the outgoing song out at the drop ("EchoThrow", "Roll"), if anything.
    public let fx: String?
}

/// Where and how a transition happens (ytm-core's `Plan`), times in ms.
public struct DjTransitionPlanDTO: Codable, Hashable {
    public let spec: DjTransitionSpecDTO
    /// Where on the outgoing song it starts, and how long it runs on it.
    public let mix_out_ms: Double
    public let len_ms: Double
    /// Where the incoming song comes in from.
    public let mix_in_ms: Double
    public let out_beat_ms: Double
    public let out_anchor_ms: Double
    public let in_beat_ms: Double
    public let in_anchor_ms: Double
    /// How fast the incoming song plays while they're mixed (1 without beatmatching).
    public let ratio: Double
    public let tempo_ramp: Bool?
    public let varispeed: Bool?
    public let echo_delay_ms: Float?

    /// How long it lasts.
    public var transition_ms: UInt32 { UInt32(max(0, len_ms.rounded())) }
    /// The incoming song's tempo is matched to the outgoing one's.
    public var beat_matched: Bool { ratio != 1 }
    /// Whether both decks overlap beats (false for Cut / EchoOut).
    public var overlaps: Bool { spec.volume != "Cut" && spec.volume != "EchoOut" }
    /// Cuts hold the incoming audio until the midpoint of the planned move.
    var launchSeconds: Double { (mix_out_ms + (overlaps ? 0 : len_ms * 0.5)) / 1000 }
    /// Where the outgoing song drops out for good (0...1 through it), if an effect takes
    /// it out: where the bass swaps (ytm-core's `TransitionSpec::drop_point`).
    public var dropPoint: Double? {
        guard overlaps, let fx = spec.fx, fx != "None" else { return nil }
        return spec.eq == "None" || spec.eq == "CenterBassSwap" ? 0.5 : 0.75
    }
}

public struct TakeoutImportStatsDTO: Codable {
    public let likes_imported: Int
    public let plays_imported: Int
}

// MARK: - Real-time Rust DJ Filter Handle

public final class DjDeckFilterHandle {
    private var raw: OpaquePointer?

    public init(sampleRate: UInt32) {
        self.raw = ytm_core_dj_filter_new(sampleRate)
    }

    deinit {
        if let raw {
            ytm_core_dj_filter_free(raw)
        }
    }

    public func process(
        samples: UnsafeMutablePointer<Float>,
        count: Int,
        channels: Int,
        preset: DjPreset,
        progressStart: Float,
        progressEnd: Float,
        incoming: Bool
    ) {
        guard let raw else { return }
        ytm_core_dj_filter_process(raw, samples, count, channels, preset.rawValue, progressStart, progressEnd, incoming)
    }
}

// MARK: - Shared SQLite + Smart Playlists + DJ Store

/// A smart playlist's row in Library: how many songs it matches, and the distinct covers
/// among them, in order, four at most (its mosaic).
public struct SmartPlaylistPreview: Hashable, Sendable {
    public let count: Int
    public let covers: [String]

    nonisolated init(_ matches: [TrackRecordDTO]) {
        count = matches.count
        var covers: [String] = []
        for url in matches.lazy.compactMap(\.art_url) where !covers.contains(url) {
            covers.append(url)
            if covers.count == 4 { break }
        }
        self.covers = covers
    }
}

@MainActor
public final class YtmCoreStore: ObservableObject {
    private var handle: OpaquePointer?
    private let encoder = JSONEncoder()
    private let decoder = JSONDecoder()

    @Published public private(set) var tracks: [TrackRecordDTO] = [] {
        didSet {
            var map: [String: TrackRecordDTO] = [:]
            map.reserveCapacity(tracks.count)
            for t in tracks { map[t.video_id] = t }
            tracksById = map
        }
    }
    /// O(1) lookup by video_id so rows and action menus never linearly scan `tracks`.
    public private(set) var tracksById: [String: TrackRecordDTO] = [:]
    @Published public private(set) var smartPlaylists: [SmartPlaylistDTO] = []
    @Published public private(set) var folders: [PlaylistFolderDTO] = []
    /// The albums known, the library's saved ones first.
    @Published public private(set) var savedAlbums: [SavedAlbumDTO] = []
    @Published public private(set) var albumLists: [AlbumListDTO] = []
    @Published public private(set) var listenLater: [ListenLaterItemDTO] = [] {
        didSet { rebuildListenLaterIndex() }
    }
    @Published public private(set) var recentHistory: [PlayEventSyncDTO] = []
    @Published public private(set) var localHome: LocalHomeDTO = .empty
    @Published public private(set) var displayOverrides: [String: TrackDisplayOverrideDTO] = [:]
    @Published public private(set) var savedLabels: [SavedLabelDTO] = []
    @Published public private(set) var libraryLayout: LibraryLayoutDTO = LibraryLayoutDTO()
    public private(set) var listenLaterUnlistenedCount: Int = 0
    public private(set) var listenLaterListenedAlbumTracks: Set<String> = []
    /// Invoked whenever Listen Later, followed labels, or display overrides change locally so Handoff pushes them live.
    public var onLightSyncChanged: (() -> Void)?
    /// Invoked whenever Listen Later updates so auto-download can fetch newly saved tracks automatically.
    public var onListenLaterChanged: (([ListenLaterItemDTO]) -> Void)?
    private var listenLaterSongIndex: [String: ListenLaterPresence] = [:]
    private var listenLaterAlbumIndex: [String: ListenLaterPresence] = [:]
    private var normalizedCache: [String: NormalizedTrackDTO] = [:]
    private var refreshTask: Task<Void, Never>?
    private var refreshRound = 0
    /// Each saved album list's albums now, by its id: worked out off the main thread when
    /// albums, lists or songs change, so a row or a page only reads them.
    @Published public private(set) var albumSections: [String: [AlbumSectionDTO]] = [:]
    /// The latest working-out of `albumSections`: an earlier one that ends later is dropped.
    private var albumSectionsRound = 0
    @Published private(set) var radioImportRevision = 0
    /// Each smart playlist's row, by its id: worked out off the main thread when songs,
    /// smart playlists or the account change, so Library only reads them.
    @Published public private(set) var smartPlaylistPreviews: [String: SmartPlaylistPreview] = [:]
    /// The latest working-out of `smartPlaylistPreviews`: an earlier one that ends later is dropped.
    private var smartPreviewsRound = 0
    /// The account the previews are worked out for (`YTMClient.smartPlaylistAccountScope`).
    private var smartPlaylistScope: String?

    public init(directory: URL? = nil) {
        let dir = directory ?? FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first!
            .appendingPathComponent("ytm-rs", isDirectory: true)
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        self.handle = dir.path.withCString { ytm_core_open($0) }
        refresh()
    }

    deinit {
        if let handle {
            ytm_core_close(handle)
        }
    }

    private func takeString(_ ptr: UnsafeMutablePointer<CChar>?) -> String? {
        guard let ptr else { return nil }
        defer { ytm_core_free_string(ptr) }
        return String(cString: ptr)
    }

    func radioStations() -> [RadioStation] {
        radioJSON([RadioStation].self, ytm_core_radio_stations_json(handle)) ?? []
    }

    func radioCaptures() -> [RadioCapture] {
        guard let handle else { return [] }
        return radioJSON([RadioCapture].self, ytm_core_radio_captures_json(handle, 500)) ?? []
    }

    /// The capture of `title` by `artist` on `station` heard within `withinMs` of `at`, the
    /// nearest if there are more: asked of the whole library, not the newest page of it.
    func radioCapture(near at: Int64, station: String, title: String, artist: String, withinMs: Int64) -> RadioCapture? {
        guard let handle else { return nil }
        let json = station.withCString { s in
            title.withCString { t in artist.withCString { ytm_core_radio_capture_near_json(handle, s, t, $0, at, withinMs) } }
        }
        return radioJSON(RadioCapture.self, json)
    }

    func saveRadioStation(url: String, name: String) -> Bool {
        guard let handle else { return false }
        return url.withCString { u in name.withCString { ytm_core_radio_save_station(handle, u, $0) } }
    }

    /// A station whose logo is yet to be looked for, and which time it was added: what's
    /// found is kept only while that's still the station.
    struct RadioLogoWanted: Decodable {
        let url: String
        let name: String
        let generation: Int64

        /// Which station this is: its address and which time it was added. Its name can change.
        struct Station: Hashable {
            let url: String
            let generation: Int64
        }

        var station: Station { Station(url: url, generation: generation) }
    }

    /// The user's stations whose logo is yet to be looked for.
    func radioLogosWanted() -> [RadioLogoWanted] {
        guard let handle else { return [] }
        return radioJSON([RadioLogoWanted].self, ytm_core_radio_logos_wanted_json(handle)) ?? []
    }

    /// What looking for a station's logo found: its address, or empty for none. False if
    /// the station was removed (or removed and added again) meanwhile, so it wasn't kept.
    func setRadioLogo(_ wanted: RadioLogoWanted, logo: String) -> Bool {
        guard let handle else { return false }
        return wanted.url.withCString { u in logo.withCString { ytm_core_radio_set_logo(handle, u, wanted.generation, $0) } }
    }

    func removeRadioStation(_ url: String) -> Bool {
        guard let handle else { return false }
        return url.withCString { ytm_core_radio_remove_station(handle, $0) }
    }

    /// Every show followed and unfollowed, or nil if they couldn't be read.
    func radioFollows() -> [RadioFollow]? {
        handle.flatMap { RadioFollow.kept(in: $0) }
    }

    func followRadioShow(_ show: RadioShow, url: String, name: String) -> Bool {
        guard let handle, let data = try? encoder.encode(show) else { return false }
        let now = Int64(Date().timeIntervalSince1970 * 1_000)
        return url.withCString { u in
            name.withCString { n in
                String(decoding: data, as: UTF8.self).withCString { radioJSON(RadioFollow.self, ytm_core_radio_follow_json(handle, u, n, $0, now)) }
            }
        } != nil
    }

    func unfollowRadioShow(_ id: String) -> Bool {
        guard let handle else { return false }
        return id.withCString { ytm_core_radio_unfollow(handle, $0, Int64(Date().timeIntervalSince1970 * 1_000)) }
    }

    func saveRadioCapture(_ capture: RadioCapture) -> Bool {
        guard let handle, let data = try? encoder.encode(capture) else { return false }
        return String(decoding: data, as: UTF8.self).withCString { ytm_core_radio_save_capture_json(handle, $0) }
    }

    func removeRadioCapture(_ id: String) -> Bool {
        guard let handle else { return false }
        return id.withCString { ytm_core_radio_remove_capture(handle, $0) }
    }

    /// Debug builds once seeded exactly these songs heard and this Broken Station into the
    /// app's own library; they keep a library of their own now. Removed by key, however old
    /// or many the captures: a real capture's id is a UUID, saved here or imported, so none
    /// is ever one of these.
    private static let legacyRadioFixtures = (
        captures: [
            "sample-lXc8EHmFXOM", "sample-JFaNw765L2E", "sample-VNg3MxYKSi0", "sample-Q6MhT4n9nKI",
            "sample-wU26xVT_vBU", "sample-NMRhx71bGo4", "sample-unmatched", "sample-broken",
        ],
        station: "sample:not-a-stream"
    )

    /// Clears any fixtures an older Debug build left in the app's own library, so no build,
    /// Release over Debug included, shows them.
    func removeRadioFixtures() {
        for id in Self.legacyRadioFixtures.captures { _ = removeRadioCapture(id) }
        _ = removeRadioStation(Self.legacyRadioFixtures.station)
    }

    public func refresh() {
        tracks = fetchAllTracks()
        smartPlaylists = fetchSmartPlaylists()
        folders = fetchFolders()
        refreshAlbums()
        refreshListenLater()
        refreshDisplayOverrides()
        refreshSavedLabels()
        refreshLibraryLayout()
        refreshLocalHome()
        refreshSmartPlaylistPreviews()
    }

    public func refreshSavedLabels() {
        guard let handle else { return }
        savedLabels = decodeJSON([SavedLabelDTO].self, ytm_core_saved_labels_json(handle)) ?? []
    }

    public func isLabelSaved(_ id: String) -> Bool {
        savedLabels.contains { $0.id == id }
    }

    public func saveLabel(_ hit: LabelHitDTO) {
        guard let handle else { return }
        let dto = SavedLabelDTO(
            id: hit.id,
            name: hit.name,
            label_type: hit.labelType,
            country: hit.country,
            founded: hit.founded,
            disambiguation: hit.disambiguation,
            saved_at: Int64(Date().timeIntervalSince1970)
        )
        guard let json = encodeJSON(dto) else { return }
        _ = json.withCString { ytm_core_save_label_json(handle, $0) }
        refreshSavedLabels()
        onLightSyncChanged?()
    }

    public func removeSavedLabel(_ id: String) {
        guard let handle else { return }
        _ = id.withCString { ytm_core_remove_saved_label(handle, $0) }
        refreshSavedLabels()
        onLightSyncChanged?()
    }

    public func refreshDisplayOverrides() {
        guard let handle else { return }
        let list = decodeJSON([TrackDisplayOverrideDTO].self, ytm_core_list_display_overrides_json(handle)) ?? []
        var map: [String: TrackDisplayOverrideDTO] = [:]
        map.reserveCapacity(list.count)
        for item in list { map[item.video_id] = item }
        displayOverrides = map
    }

    public func refreshLocalHome() {
        let now = Int64(Date().timeIntervalSince1970)
        Task {
            let lh = await offMain { handle in
                Self.decodeCore(LocalHomeDTO.self, ytm_core_local_home_json(handle, now))
            }
            if let lh, lh != localHome { localHome = lh }
        }
    }

    public func displayTitle(for song: TrackInputDTO) -> String {
        if let ov = displayOverrides[song.video_id]?.title, !ov.isEmpty { return ov }
        return normalized(for: song)?.title ?? song.title
    }

    public func displayArtist(for song: TrackInputDTO) -> String {
        if let ov = displayOverrides[song.video_id]?.artist, !ov.isEmpty { return ov }
        return normalized(for: song)?.artist ?? song.artist
    }

    public func displayAlbum(for song: TrackInputDTO) -> String? {
        if let ov = displayOverrides[song.video_id]?.album, !ov.isEmpty { return ov }
        return song.album
    }

    private func normalized(for song: TrackInputDTO) -> NormalizedTrackDTO? {
        let hasAlbum = song.album?.isEmpty == false
        // Fast path: official album tracks without brackets or " - " rarely need normalization.
        if hasAlbum && !song.title.contains("[") && !song.title.contains("(") && !song.title.contains(" - ") {
            return nil
        }
        let key = "\(song.title)|\(song.artist)|\(hasAlbum)"
        if let cached = normalizedCache[key] {
            return cached.changed ? cached : nil
        }
        let ptr = song.title.withCString { t in
            song.artist.withCString { a in
                ytm_core_normalize_track_json(t, a, hasAlbum)
            }
        }
        guard let parsed = decodeJSON(NormalizedTrackDTO.self, ptr) else { return nil }
        if normalizedCache.count > 1000 { normalizedCache.removeAll(keepingCapacity: true) }
        normalizedCache[key] = parsed
        return parsed.changed ? parsed : nil
    }

    public func setDisplayOverride(videoId: String, title: String?, artist: String?, album: String?) {
        guard let handle else { return }
        _ = videoId.withCString { vid in
            let call: (UnsafePointer<CChar>?, UnsafePointer<CChar>?, UnsafePointer<CChar>?) -> Bool = { t, a, al in
                ytm_core_set_display_override(handle, vid, t, a, al)
            }
            let t = title?.trimmingCharacters(in: .whitespacesAndNewlines)
            let a = artist?.trimmingCharacters(in: .whitespacesAndNewlines)
            let al = album?.trimmingCharacters(in: .whitespacesAndNewlines)
            return withOptionalCString(t) { tp in
                withOptionalCString(a) { ap in
                    withOptionalCString(al) { alp in call(tp, ap, alp) }
                }
            }
        }
        refreshDisplayOverrides()
    }

    public func clearDisplayOverride(videoId: String) {
        guard let handle else { return }
        _ = videoId.withCString { ytm_core_clear_display_override(handle, $0) }
        refreshDisplayOverrides()
    }

    private func withOptionalCString<R>(_ string: String?, _ body: (UnsafePointer<CChar>?) -> R) -> R {
        guard let string, !string.isEmpty else { return body(nil) }
        return string.withCString { body($0) }
    }

    /// Coalesced off-main reload used after routine writes (play/skip/upsert) so rapid
    /// updates and track transitions never stall scrolling on the main thread.
    public func scheduleRefresh() {
        refreshTask?.cancel()
        refreshRound += 1
        let round = refreshRound
        refreshTask = Task {
            try? await Task.sleep(nanoseconds: 60_000_000)
            guard !Task.isCancelled else { return }
            let now = Int64(Date().timeIntervalSince1970)
            let fetched = await offMain { handle -> ([TrackRecordDTO], [SmartPlaylistDTO], [PlaylistFolderDTO], [ListenLaterItemDTO], LocalHomeDTO, [TrackDisplayOverrideDTO])? in
                let t = Self.decodeCore([TrackRecordDTO].self, ytm_core_all_tracks_json(handle)) ?? []
                let sp = Self.decodeCore([SmartPlaylistDTO].self, ytm_core_list_smart_playlists_json(handle)) ?? []
                let fl = Self.decodeCore([PlaylistFolderDTO].self, ytm_core_list_folders_json(handle)) ?? []
                let ll = Self.decodeCore([ListenLaterItemDTO].self, ytm_core_list_listen_later_json(handle)) ?? []
                let lh = Self.decodeCore(LocalHomeDTO.self, ytm_core_local_home_json(handle, now)) ?? .empty
                let ov = Self.decodeCore([TrackDisplayOverrideDTO].self, ytm_core_list_display_overrides_json(handle)) ?? []
                return (t, sp, fl, ll, lh, ov)
            }
            guard !Task.isCancelled, round == refreshRound, let (t, sp, fl, ll, lh, ov) = fetched else { return }
            if tracks != t { tracks = t }
            if smartPlaylists != sp { smartPlaylists = sp }
            if folders != fl { folders = fl }
            if listenLater != ll { listenLater = ll }
            if localHome != lh { localHome = lh }
            var ovMap: [String: TrackDisplayOverrideDTO] = [:]
            ovMap.reserveCapacity(ov.count)
            for item in ov { ovMap[item.video_id] = item }
            if displayOverrides != ovMap { displayOverrides = ovMap }
            // Song changes can affect smart album sections, not the saved
            // albums or list definitions. Don't reload those on every play.
            refreshAlbumSections()
            refreshSmartPlaylistPreviews()
        }
    }

    /// Returns the existing library record in O(1), or persists `input` asynchronously and
    /// returns an immediate in-memory record so queue actions never stall the main thread.
    public func ensureRecord(for input: TrackInputDTO) -> TrackRecordDTO? {
        if let existing = tracksById[input.video_id] { return existing }
        if let handle, let data = try? encoder.encode(input), let json = String(data: data, encoding: .utf8) {
            _ = json.withCString { ytm_core_upsert_track_json(handle, $0, -1) }
        }
        let synthetic = TrackRecordDTO(queued: input)
        tracksById[input.video_id] = synthetic
        scheduleRefresh()
        return synthetic
    }

    /// Evaluate a smart playlist off the main thread so detail views never block scrolling.
    public func evaluateSmartPlaylistAsync(_ sp: SmartPlaylistDTO, djOrder: Bool = false, accountScope: String? = nil) async -> [TrackRecordDTO] {
        guard let json = encodeJSON(sp) else { return [] }
        return await offMain { handle in
            let ptr = json.withCString { s in
                if let accountScope {
                    return accountScope.withCString { ytm_core_evaluate_smart_playlist_json(handle, s, djOrder, $0) }
                }
                return ytm_core_evaluate_smart_playlist_json(handle, s, djOrder, nil)
            }
            return Self.decodeCore([TrackRecordDTO].self, ptr) ?? []
        } ?? []
    }

    // MARK: - Smart playlist previews

    /// The account signed in, by its smart playlist scope: its songs are the ones the
    /// previews count, as a smart playlist's page does.
    public func setSmartPlaylistAccountScope(_ scope: String?) {
        guard scope != smartPlaylistScope else { return }
        smartPlaylistScope = scope
        refreshSmartPlaylistPreviews()
    }

    private func refreshSmartPlaylistPreviews() {
        let playlists = smartPlaylists.compactMap { sp in encodeJSON(sp).map { (id: sp.id, json: $0) } }
        let scope = smartPlaylistScope
        smartPreviewsRound += 1
        let round = smartPreviewsRound
        Task {
            let previews = await offMain { handle in
                var out: [String: SmartPlaylistPreview] = [:]
                for playlist in playlists {
                    let ptr = playlist.json.withCString { json in
                        if let scope { return scope.withCString { ytm_core_evaluate_smart_playlist_json(handle, json, false, $0) } }
                        return ytm_core_evaluate_smart_playlist_json(handle, json, false, nil)
                    }
                    out[playlist.id] = SmartPlaylistPreview(Self.decodeCore([TrackRecordDTO].self, ptr) ?? [])
                }
                return out
            }
            if round == smartPreviewsRound, let previews, previews != smartPlaylistPreviews { smartPlaylistPreviews = previews }
        }
    }

    // MARK: - Album lists

    private func decodeJSON<T: Decodable>(_ type: T.Type, _ ptr: UnsafeMutablePointer<CChar>?) -> T? {
        guard let json = takeString(ptr), let data = json.data(using: .utf8) else { return nil }
        return try? decoder.decode(type, from: data)
    }

    private func encodeJSON<T: Encodable>(_ value: T) -> String? {
        (try? encoder.encode(value)).map { String(decoding: $0, as: UTF8.self) }
    }

    private func refreshAlbums() {
        guard let handle else { return }
        savedAlbums = decodeJSON([SavedAlbumDTO].self, ytm_core_saved_albums_json(handle)) ?? []
        albumLists = decodeJSON([AlbumListDTO].self, ytm_core_album_lists_json(handle)) ?? []
        refreshAlbumSections()
    }

    private func refreshAlbumSections() {
        albumSectionsRound += 1
        let round = albumSectionsRound
        Task {
            let sections = await offMain { Self.decodeCore([String: [AlbumSectionDTO]].self, ytm_core_album_lists_sections_json($0)) }
            if round == albumSectionsRound, let sections, sections != albumSections { albumSections = sections }
        }
    }

    /// `work` with the core, off the main thread. The store, and so the core, stays open
    /// while this waits for it.
    private func offMain<T>(_ work: @escaping @Sendable (OpaquePointer) -> T?) async -> T? {
        guard let handle else { return nil }
        let address = Int(bitPattern: handle)
        return await Task.detached(priority: .userInitiated) {
            OpaquePointer(bitPattern: address).flatMap(work)
        }.value
    }

    /// A string from the core as JSON, read on any thread, and freed.
    private nonisolated static func decodeCore<T: Decodable>(_ type: T.Type, _ ptr: UnsafeMutablePointer<CChar>?) -> T? {
        guard let ptr else { return nil }
        defer { ytm_core_free_string(ptr) }
        return try? JSONDecoder().decode(type, from: Data(String(cString: ptr).utf8))
    }

    /// The library's saved albums as just read, newest saved first: those no longer among
    /// them stop being saved.
    public func syncSavedAlbums(_ albums: [AlbumInputDTO]) {
        guard let handle, let json = encodeJSON(albums) else { return }
        if json.withCString({ ytm_core_remember_albums_json(handle, $0, true) }) { refreshAlbums() }
    }

    /// Saves a list as it is; false if it can't be (no name).
    @discardableResult
    public func saveAlbumList(_ list: AlbumListDTO) -> Bool {
        guard let handle, let json = encodeJSON(list) else { return false }
        let saved = json.withCString { ytm_core_save_album_list_json(handle, $0) }
        if saved { refreshAlbums() }
        return saved
    }

    public func deleteAlbumList(id: String) {
        guard let handle else { return }
        if id.withCString({ ytm_core_delete_album_list(handle, $0) }) { refreshAlbums() }
    }

    /// Puts albums at the end of a manual list; true if any went in (not already there).
    @discardableResult
    public func addToAlbumList(id: String, albums: [AlbumInputDTO]) -> Bool {
        guard let handle, let json = encodeJSON(albums) else { return false }
        let added = id.withCString { i in json.withCString { ytm_core_add_to_album_list_json(handle, i, $0) } }
        if added { refreshAlbums() }
        return added
    }

    /// A list's albums now, saved or a draft, worked out off the main thread: a section a
    /// window for a repeating one; nil if its window can't be worked out.
    public func albumListSections(_ list: AlbumListDTO) async -> [AlbumSectionDTO]? {
        guard let json = encodeJSON(list) else { return nil }
        return await offMain { core in json.withCString { Self.decodeCore([AlbumSectionDTO].self, ytm_core_album_list_sections_json(core, $0)) } }
    }

    // MARK: - Listen Later

    public func refreshRecentHistory() {
        guard let handle else { return }
        recentHistory = decodeJSON([PlayEventSyncDTO].self, ytm_core_recent_history_json(handle, 40)) ?? []
    }

    public func setLoved(_ input: TrackInputDTO, loved: Bool) {
        guard let handle,
              let data = try? encoder.encode(input),
              let json = String(data: data, encoding: .utf8)
        else { return }
        _ = json.withCString { ytm_core_set_loved_json(handle, $0, loved) }
        // Update in-memory cache immediately for 0ms UI feedback!
        let now = Int64(Date().timeIntervalSince1970)
        if let idx = tracks.firstIndex(where: { $0.video_id == input.video_id }) {
            let old = tracks[idx]
            let updated = TrackRecordDTO(
                video_id: old.video_id, title: old.title, artist: old.artist, album: old.album,
                duration_secs: old.duration_secs, art_url: old.art_url, is_upload: old.is_upload,
                liked_at: loved ? (old.liked_at ?? now) : old.liked_at, loved_at: loved ? now : nil,
                first_seen_at: old.first_seen_at, play_count: old.play_count, skip_count: old.skip_count,
                last_played_at: old.last_played_at, release_year: old.release_year, bpm: old.bpm,
                musical_key: old.musical_key, beat_offset_ms: old.beat_offset_ms, outro_cue_ms: old.outro_cue_ms,
                intro_cue_ms: old.intro_cue_ms, source: old.source, spotify_uri: old.spotify_uri,
                artist_id: old.artist_id, first_artist: old.first_artist, energy: old.energy, bass: old.bass
            )
            tracks[idx] = updated
            tracksById[old.video_id] = updated
        } else if loved {
            var rec = TrackRecordDTO(queued: input)
            rec.loved_at = now
            tracks.append(rec)
            tracksById[rec.video_id] = rec
        }
        scheduleRefresh()
        onLightSyncChanged?()
    }

    /// Optimistically flip liked_at in memory so the heart updates in 0ms without waiting for SQLite reload.
    public func optimisticSetLiked(_ input: TrackInputDTO, liked: Bool) {
        let now = Int64(Date().timeIntervalSince1970)
        if let idx = tracks.firstIndex(where: { $0.video_id == input.video_id }) {
            let old = tracks[idx]
            let updated = TrackRecordDTO(
                video_id: old.video_id, title: old.title, artist: old.artist, album: old.album,
                duration_secs: old.duration_secs, art_url: old.art_url, is_upload: old.is_upload,
                liked_at: liked ? (old.liked_at ?? now) : nil, loved_at: liked ? old.loved_at : nil,
                first_seen_at: old.first_seen_at, play_count: old.play_count, skip_count: old.skip_count,
                last_played_at: old.last_played_at, release_year: old.release_year, bpm: old.bpm,
                musical_key: old.musical_key, beat_offset_ms: old.beat_offset_ms, outro_cue_ms: old.outro_cue_ms,
                intro_cue_ms: old.intro_cue_ms, source: old.source, spotify_uri: old.spotify_uri,
                artist_id: old.artist_id, first_artist: old.first_artist, energy: old.energy, bass: old.bass
            )
            tracks[idx] = updated
            tracksById[old.video_id] = updated
        } else if liked {
            let rec = TrackRecordDTO(
                video_id: input.video_id, title: input.title, artist: input.artist, album: input.album,
                duration_secs: input.duration_secs, art_url: input.art_url, is_upload: input.is_upload,
                liked_at: now, loved_at: nil, first_seen_at: now, play_count: 0, skip_count: 0,
                last_played_at: nil, release_year: nil, bpm: nil, musical_key: nil, beat_offset_ms: nil,
                outro_cue_ms: nil, intro_cue_ms: nil, source: "ytm", spotify_uri: nil,
                artist_id: input.artist_id, first_artist: input.first_artist, energy: nil, bass: nil
            )
            tracks.append(rec)
            tracksById[rec.video_id] = rec
        }
    }

    public func refreshListenLater() {
        guard let handle else { return }
        listenLater = decodeJSON([ListenLaterItemDTO].self, ytm_core_list_listen_later_json(handle)) ?? []
        refreshLocalHome()
        refreshRecentHistory()
        onListenLaterChanged?(listenLater)
    }

    private func rebuildListenLaterIndex() {
        var songs: [String: ListenLaterPresence] = [:]
        var albums: [String: ListenLaterPresence] = [:]
        var heardTracks = Set<String>()
        var unlistened = 0
        for item in listenLater {
            let state: ListenLaterPresence = item.isListened ? .listened : .unlistened
            if !item.isListened { unlistened += 1 }
            switch item.kind {
            case .song:
                songs[item.item_id] = state
            case .album:
                albums[item.item_id] = state
                for tr in item.tracks where tr.isListened {
                    heardTracks.insert(tr.video_id)
                }
            }
        }
        listenLaterSongIndex = songs
        listenLaterAlbumIndex = albums
        listenLaterListenedAlbumTracks = heardTracks
        listenLaterUnlistenedCount = unlistened
    }

    public func refreshLibraryLayout() {
        guard let handle,
              let json = takeString(ytm_core_get_library_layout_json(handle)),
              let data = json.data(using: .utf8),
              let decoded = try? JSONDecoder().decode(LibraryLayoutDTO.self, from: data)
        else { return }
        libraryLayout = decoded
    }

    public func saveLibraryLayout(_ layout: LibraryLayoutDTO) {
        guard let handle,
              let data = try? JSONEncoder().encode(layout),
              let json = String(data: data, encoding: .utf8)
        else { return }
        _ = json.withCString { ytm_core_save_library_layout_json(handle, $0) }
        refreshLibraryLayout()
        onLightSyncChanged?()
    }

    public func isPlaylistPinned(_ id: String) -> Bool {
        libraryLayout.pinned_ids.contains(id)
    }

    public func togglePinnedPlaylist(_ id: String) {
        var next = libraryLayout
        if let idx = next.pinned_ids.firstIndex(of: id) {
            next.pinned_ids.remove(at: idx)
        } else {
            next.pinned_ids.insert(id, at: 0)
        }
        saveLibraryLayout(next)
    }

    public func upsertDivider(id: String? = nil, label: String) {
        var next = libraryLayout
        let trimmed = label.trimmingCharacters(in: .whitespacesAndNewlines)
        let now = Int64(Date().timeIntervalSince1970)
        if let id, let idx = next.dividers.firstIndex(where: { $0.id == id }) {
            next.dividers[idx].label = trimmed
            next.dividers[idx].updated_at = now
        } else {
            let newId = id ?? "div-\(UUID().uuidString)"
            next.dividers.append(PlaylistDividerDTO(id: newId, label: trimmed, updated_at: now))
            let key = "divider:\(newId)"
            if !next.order.contains(key) {
                next.order.append(key)
            }
        }
        saveLibraryLayout(next)
    }

    public func deleteDivider(id: String) {
        var next = libraryLayout
        next.dividers.removeAll { $0.id == id }
        next.order.removeAll { $0 == "divider:\(id)" }
        saveLibraryLayout(next)
    }

    public func isDjPlaylist(_ id: String) -> Bool {
        libraryLayout.dj_playlists.contains(id)
    }

    public func toggleDjPlaylist(_ id: String) {
        var next = libraryLayout
        if let idx = next.dj_playlists.firstIndex(of: id) {
            next.dj_playlists.remove(at: idx)
        } else {
            next.dj_playlists.append(id)
        }
        saveLibraryLayout(next)
    }

    public func exportLightSyncSnapshotJSON() -> String? {
        guard let handle else { return nil }
        return takeString(ytm_core_export_light_sync_json(handle))
    }

    public func listenLaterSongState(_ videoId: String) -> ListenLaterPresence {
        listenLaterSongIndex[videoId] ?? .notSaved
    }

    public func listenLaterAlbumState(_ albumId: String) -> ListenLaterPresence {
        listenLaterAlbumIndex[albumId] ?? .notSaved
    }

    @discardableResult
    public func saveListenLaterSong(_ track: TrackInputDTO) -> ListenLaterSaveOutcome {
        guard let handle, let json = encodeJSON(SaveListenLaterSongDTO(track: track)) else { return .failed }
        let code = json.withCString { ytm_core_save_listen_later_song_json(handle, $0) }
        let outcome = ListenLaterSaveOutcome(ffiCode: code)
        if outcome == .added || outcome == .movedBack {
            refreshListenLater()
            onLightSyncChanged?()
        }
        return outcome
    }

    @discardableResult
    public func saveListenLaterAlbum(
        albumId: String,
        title: String,
        artist: String,
        artistId: String? = nil,
        artURL: String? = nil,
        tracks: [TrackInputDTO] = []
    ) -> ListenLaterSaveOutcome {
        guard let handle,
              let json = encodeJSON(SaveListenLaterAlbumDTO(
                albumId: albumId,
                title: title,
                artist: artist,
                artistId: artistId,
                artURL: artURL,
                tracks: tracks
              ))
        else { return .failed }
        let code = json.withCString { ytm_core_save_listen_later_album_json(handle, $0) }
        let outcome = ListenLaterSaveOutcome(ffiCode: code)
        if outcome != .failed {
            refreshListenLater()
        }
        return outcome
    }

    public func setListenLaterAlbumTracks(albumId: String, tracks: [TrackInputDTO]) {
        guard let handle, !tracks.isEmpty else { return }
        let rows = tracks.enumerated().map { idx, t in
            ListenLaterAlbumTrackDTO(
                position: Int32(idx),
                video_id: t.video_id,
                title: t.title,
                artist: t.artist,
                artist_id: t.artist_id,
                duration_secs: t.duration_secs,
                art_url: t.art_url,
                explicit: false,
                listened_at: nil
            )
        }
        guard let json = encodeJSON(rows) else { return }
        if albumId.withCString({ aid in json.withCString { ytm_core_set_listen_later_album_tracks_json(handle, aid, $0) } }) {
            refreshListenLater()
        }
    }

    public func markListenLaterHeard(videoId: String) {
        guard let handle, !videoId.isEmpty else { return }
        if videoId.withCString({ ytm_core_mark_listen_later_heard(handle, $0) }) {
            refreshListenLater()
        }
    }

    public func setListenLaterListened(id: String, listened: Bool) {
        guard let handle else { return }
        if id.withCString({ ytm_core_set_listen_later_listened(handle, $0, listened) }) {
            refreshListenLater()
        }
    }

    public func removeListenLater(id: String) {
        guard let handle else { return }
        if id.withCString({ ytm_core_remove_listen_later(handle, $0) }) {
            refreshListenLater()
        }
    }

    @discardableResult
    public func clearListenedListenLater() -> Int {
        guard let handle else { return 0 }
        let removed = Int(ytm_core_clear_listened_listen_later(handle))
        if removed > 0 {
            refreshListenLater()
        }
        return max(0, removed)
    }

    public static func meetsListenThreshold(position: Double, duration: Double, finished: Bool) -> Bool {
        ytm_core_meets_listen_threshold(position, duration, finished)
    }

    /// The genres among the saved albums, most common first.
    public func albumGenres() -> [String] {
        guard let handle else { return [] }
        return decodeJSON([String].self, ytm_core_album_genres_json(handle)) ?? []
    }

    private func fetchAllTracks() -> [TrackRecordDTO] {
        guard let handle,
              let json = takeString(ytm_core_all_tracks_json(handle)),
              let data = json.data(using: .utf8),
              let decoded = try? decoder.decode([TrackRecordDTO].self, from: data)
        else { return [] }
        return decoded
    }

    private func fetchSmartPlaylists() -> [SmartPlaylistDTO] {
        guard let handle,
              let json = takeString(ytm_core_list_smart_playlists_json(handle)),
              let data = json.data(using: .utf8),
              let decoded = try? decoder.decode([SmartPlaylistDTO].self, from: data)
        else { return [] }
        return decoded
    }

    private func fetchFolders() -> [PlaylistFolderDTO] {
        guard let handle,
              let json = takeString(ytm_core_list_folders_json(handle)),
              let data = json.data(using: .utf8),
              let decoded = try? decoder.decode([PlaylistFolderDTO].self, from: data)
        else { return [] }
        return decoded
    }

    public func upsertTrack(_ input: TrackInputDTO, liked: Bool? = nil) {
        upsertTracks([input], liked: liked)
    }

    /// Saves many songs, then reads the library back once.
    public func upsertTracks(_ inputs: [TrackInputDTO], liked: Bool? = nil) {
        guard let handle else { return }
        let flag: Int32 = liked == true ? 1 : (liked == false ? 0 : -1)
        for input in inputs {
            guard let data = try? encoder.encode(input), let json = String(data: data, encoding: .utf8) else { continue }
            _ = json.withCString { ytm_core_upsert_track_json(handle, $0, flag) }
        }
        scheduleRefresh()
    }

    public func recordPlay(_ input: TrackInputDTO) {
        guard let handle,
              let data = try? encoder.encode(input),
              let json = String(data: data, encoding: .utf8)
        else { return }
        _ = json.withCString { ytm_core_record_play_json(handle, $0) }
        refreshRecentHistory()
        scheduleRefresh()
        onLightSyncChanged?()
    }

    public func recordSkip(_ input: TrackInputDTO) {
        guard let handle,
              let data = try? encoder.encode(input),
              let json = String(data: data, encoding: .utf8)
        else { return }
        _ = json.withCString { ytm_core_record_skip_json(handle, $0) }
        scheduleRefresh()
    }

    public func upsertSmartPlaylist(_ sp: SmartPlaylistDTO) {
        guard let handle,
              let data = try? encoder.encode(sp),
              let json = String(data: data, encoding: .utf8)
        else { return }
        _ = json.withCString { ytm_core_upsert_smart_playlist_json(handle, $0) }
        refresh()
    }

    public func deleteSmartPlaylist(id: String) {
        guard let handle else { return }
        _ = id.withCString { ytm_core_delete_smart_playlist(handle, $0) }
        refresh()
    }

    public func evaluateSmartPlaylist(_ sp: SmartPlaylistDTO, djOrder: Bool, accountScope: String?) -> [TrackRecordDTO] {
        guard let handle,
              let data = try? encoder.encode(sp),
              let json = String(data: data, encoding: .utf8),
              let out = json.withCString({ playlist in
                  if let accountScope {
                      return accountScope.withCString { takeString(ytm_core_evaluate_smart_playlist_json(handle, playlist, djOrder, $0)) }
                  }
                  return takeString(ytm_core_evaluate_smart_playlist_json(handle, playlist, djOrder, nil))
              }),
              let outData = out.data(using: .utf8),
              let decoded = try? decoder.decode([TrackRecordDTO].self, from: outData)
        else { return [] }
        return decoded
    }

    public func upsertFolder(id: String, name: String, parentId: String? = nil) {
        guard let handle else { return }
        _ = id.withCString { idPtr in
            name.withCString { namePtr in
                if let parentId {
                    return parentId.withCString { ytm_core_upsert_folder(handle, idPtr, namePtr, $0) }
                } else {
                    return ytm_core_upsert_folder(handle, idPtr, namePtr, nil)
                }
            }
        }
        refresh()
    }

    public func toggleFolder(id: String) {
        guard let handle else { return }
        _ = id.withCString { ytm_core_toggle_folder(handle, $0) }
        refresh()
    }

    public func deleteFolder(id: String) {
        guard let handle else { return }
        _ = id.withCString { ytm_core_delete_folder(handle, $0) }
        refresh()
    }

    public func assignPlaylist(_ playlistId: String, toFolder folderId: String?) {
        guard let handle else { return }
        _ = playlistId.withCString { pidPtr in
            if let folderId {
                return folderId.withCString { ytm_core_assign_playlist_folder(handle, $0, pidPtr) }
            } else {
                return ytm_core_assign_playlist_folder(handle, nil, pidPtr)
            }
        }
        refresh()
    }

    public func planDjTransition(outgoingId: String, incomingId: String, preset: DjPreset, baseCrossfadeMs: UInt32 = 8000) -> DjTransitionPlanDTO? {
        guard let handle else { return nil }
        let out = outgoingId.withCString { outPtr in
            incomingId.withCString { inPtr in
                takeString(ytm_core_dj_plan_json(handle, outPtr, inPtr, preset.rawValue, baseCrossfadeMs))
            }
        }
        guard let out, let data = out.data(using: .utf8) else { return nil }
        return try? decoder.decode(DjTransitionPlanDTO.self, from: data)
    }

    /// The transition out of the song playing as soon as it suits both songs from
    /// `fromMs` on it (Mix now). Nil while either song isn't analyzed.
    public func planDjTransitionNow(outgoingId: String, incomingId: String, preset: DjPreset, fromMs: Double) -> DjTransitionPlanDTO? {
        guard let handle else { return nil }
        let out = outgoingId.withCString { outPtr in
            incomingId.withCString { inPtr in
                takeString(ytm_core_dj_plan_now_json(handle, outPtr, inPtr, preset.rawValue, fromMs))
            }
        }
        guard let out, let data = out.data(using: .utf8) else { return nil }
        return try? decoder.decode(DjTransitionPlanDTO.self, from: data)
    }

    public func orderForDjMix(_ list: [TrackRecordDTO]) -> [TrackRecordDTO] {
        guard let data = try? encoder.encode(list),
              let json = String(data: data, encoding: .utf8),
              let out = json.withCString({ takeString(ytm_core_dj_order_tracks_json($0)) }),
              let outData = out.data(using: .utf8),
              let decoded = try? decoder.decode([TrackRecordDTO].self, from: outData)
        else { return list }
        return decoded
    }

    public func analyzePcm(videoId: String, monoSamples: [Float], sampleRate: UInt32, durationMs: Float) -> DjAnalysisDTO? {
        guard let handle, !monoSamples.isEmpty else { return nil }
        let out: String? = videoId.withCString { vidPtr in
            monoSamples.withUnsafeBufferPointer { buf in
                takeString(ytm_core_dj_analyze_pcm_json(handle, vidPtr, buf.baseAddress, buf.count, sampleRate, durationMs))
            }
        }
        guard let out, let data = out.data(using: .utf8),
              let decoded = try? decoder.decode(DjAnalysisDTO.self, from: data)
        else { return nil }
        refresh()
        return decoded
    }

    /// Create a streaming full-file DJ analyzer handle (opaque wrapper around ytm-core's Analyzer).
    public nonisolated func beginStreamingAnalysis(sampleRate: UInt32, expectedSamples: Int) -> OpaquePointer? {
        ytm_core_dj_analyzer_new(sampleRate, expectedSamples)
    }

    /// Push a chunk of mono f32 samples into a streaming DJ analyzer.
    public nonisolated func pushStreamingAnalysis(_ analyzer: OpaquePointer, monoSamples: [Float], count: Int) {
        monoSamples.withUnsafeBufferPointer { ptr in
            ytm_core_dj_analyzer_push(analyzer, ptr.baseAddress, count)
        }
    }

    /// Finish consumes the analyzer exactly once. Keep the beat/key inference
    /// and SQLite write off the UI thread, just like the PCM passes.
    public func finalizeStreamingAnalysis(analyzer: OpaquePointer, videoId: String) async -> DjAnalysisDTO? {
        guard handle != nil else {
            _ = takeString(ytm_core_dj_analyzer_finish_json(analyzer, nil, nil))
            return nil
        }
        let address = Int(bitPattern: analyzer)
        let result = await offMain { handle in
            videoId.withCString { id in
                Self.decodeCore(DjAnalysisDTO.self, ytm_core_dj_analyzer_finish_json(OpaquePointer(bitPattern: address), handle, id))
            }
        }
        if result != nil { scheduleRefresh() }
        return result
    }

    public func importTakeoutLikedCSV(url: URL) -> TakeoutImportStatsDTO? {
        guard let handle,
              let out = url.path.withCString({ takeString(ytm_core_import_takeout_liked_csv(handle, $0)) }),
              let data = out.data(using: .utf8)
        else { return nil }
        refresh()
        return try? decoder.decode(TakeoutImportStatsDTO.self, from: data)
    }

    public func importTakeoutWatchHistoryJSON(url: URL) -> TakeoutImportStatsDTO? {
        guard let handle,
              let out = url.path.withCString({ takeString(ytm_core_import_takeout_history_json(handle, $0)) }),
              let data = out.data(using: .utf8)
        else { return nil }
        refresh()
        return try? decoder.decode(TakeoutImportStatsDTO.self, from: data)
    }

    public func exportSyncSnapshotJSON() -> String? {
        guard let handle else { return nil }
        return takeString(ytm_core_export_sync_json(handle))
    }

    public func mergeSyncSnapshotJSON(_ json: String) -> Int64 {
        guard let handle else { return -1 }
        let count = json.withCString { ytm_core_merge_sync_json(handle, $0) }
        if count >= 0 {
            refresh()
            radioImportRevision &+= 1
        }
        return count
    }
}

// MARK: - Shared playback queue (`ytm_core::queue::Queue`, as the Mac's queue keeps it)

/// The list a song was played from: its name heads "Next from" in the queue.
public struct QueueContextDTO: Codable, Hashable {
    public enum Kind: String, Codable {
        case playlist, album, smart_playlist, radio, liked, search, other
    }

    public let id: String
    public let name: String
    public let kind: Kind

    public init(id: String, name: String, kind: Kind) {
        self.id = id
        self.name = name
        self.kind = kind
    }

    public static func playlist(_ id: String, name: String) -> Self { .init(id: id, name: name, kind: id == "LM" ? .liked : .playlist) }
    public static func smartPlaylist(_ id: String, name: String) -> Self { .init(id: "smart:\(id)", name: name, kind: .smart_playlist) }
    public static var library: Self { .init(id: "library", name: String(localized: "Library"), kind: .other) }
    public static var radio: Self { .init(id: "radio", name: String(localized: "Radio"), kind: .radio) }
    /// Search results: no list to name, so the queue says "Next up".
    public static func search(_ query: String) -> Self { .init(id: "search:\(query)", name: "", kind: .search) }
    /// A list known only by its name: an artist's songs, a station, what another device played.
    public static func named(_ name: String) -> Self { .init(id: "named:\(name)", name: name, kind: .other) }
}

/// What the queue holds, as the shared model reports it.
struct QueueSnapshotDTO: Decodable {
    let current: TrackInputDTO?
    /// "Next in queue": songs queued by hand, in their order.
    let manual: [TrackInputDTO]
    /// "Next from": the rest of the list playing.
    let auto: [TrackInputDTO]
    let context_name: String?
    /// The list playing, read loosely: a kind this doesn't know mustn't lose the queue.
    let context: Context?
    let shuffle: Bool
    let needs_choice: Bool

    struct Context: Decodable {
        let id: String
        let kind: String
    }
    /// Where in `manual` the next Play next goes: after the ones since the song changed.
    let play_next_cursor: Int?
}

/// What a song picked from a list did.
enum QueuePlayOutcome {
    case played
    /// Songs wait in "Next in queue": Add to queue, Play next or Play now is to be asked.
    case needsChoice
    case refused
}

/// The shared queue model: the iPhone's queue is the Mac's, step for step.
@MainActor
final class YtmQueue {
    private let raw: OpaquePointer?
    private let encoder = JSONEncoder()
    private let decoder = JSONDecoder()

    init() {
        raw = ytm_core_queue_new()
    }

    deinit {
        if let raw { ytm_core_queue_free(raw) }
    }

    private func json<T: Encodable>(_ value: T, _ body: (UnsafePointer<CChar>) -> Bool) -> Bool {
        guard let data = try? encoder.encode(value), let text = String(data: data, encoding: .utf8) else { return false }
        return text.withCString(body)
    }

    private func decode<T: Decodable>(_ type: T.Type, _ ptr: UnsafeMutablePointer<CChar>?) -> T? {
        guard let ptr else { return nil }
        defer { ytm_core_free_string(ptr) }
        return try? decoder.decode(type, from: Data(String(cString: ptr).utf8))
    }

    var snapshot: QueueSnapshotDTO? { decode(QueueSnapshotDTO.self, ytm_core_queue_snapshot_json(raw)) }
    var autoIDs: [String]? { decode([String].self, ytm_core_queue_auto_ids_json(raw)) }
    /// The song moving on plays next (under repeat one, the current song).
    var peekNext: TrackInputDTO? { decode(TrackInputDTO.self, ytm_core_queue_peek_next_json(raw)) }

    func addToQueue(_ tracks: [TrackInputDTO]) {
        _ = json(tracks) { ytm_core_queue_add_to_queue_json(raw, $0) }
    }

    func playNext(_ tracks: [TrackInputDTO]) {
        _ = json(tracks) { ytm_core_queue_play_next_json(raw, $0) }
    }

    /// Plays `tracks[index]` from `context`, unless songs are queued by hand: then nothing
    /// changes, and the outcome says to ask.
    func playFromContext(_ context: QueueContextDTO, _ tracks: [TrackInputDTO], at index: Int) -> QueuePlayOutcome {
        var result: Int32 = -1
        _ = json(context) { ctx in
            json(tracks) { list in
                result = ytm_core_queue_play_from_context_json(raw, ctx, list, index)
                return true
            }
        }
        switch result {
        case 0: return .played
        case 1: return .needsChoice
        default: return .refused
        }
    }

    /// Plays `tracks[index]` from `context` now, "Next in queue" kept after it.
    @discardableResult
    func playNow(_ context: QueueContextDTO, _ tracks: [TrackInputDTO], at index: Int) -> Bool {
        json(context) { ctx in json(tracks) { list in ytm_core_queue_play_now_json(raw, ctx, list, index) } }
    }

    /// Skips to the next song (past repeat one); false when there's none.
    func next() -> Bool { decode(TrackInputDTO.self, ytm_core_queue_next_json(raw)) != nil }
    /// Back to the song before; false when there's none.
    func previous() -> Bool { decode(TrackInputDTO.self, ytm_core_queue_previous_json(raw)) != nil }
    func jumpToManual(_ index: Int) -> Bool { decode(TrackInputDTO.self, ytm_core_queue_jump_to_manual_json(raw, index)) != nil }
    func jumpToAuto(_ index: Int) -> Bool { decode(TrackInputDTO.self, ytm_core_queue_jump_to_auto_json(raw, index)) != nil }
    func removeManual(_ index: Int) { _ = ytm_core_queue_remove_manual(raw, index) }
    func removeAuto(_ index: Int) { _ = ytm_core_queue_remove_auto(raw, index) }
    /// Moves the song at `from` in "Next in queue" to `to`, its place once moved.
    func moveManual(_ from: Int, _ to: Int) -> Bool { ytm_core_queue_move_manual(raw, from, to) }
    func clearManual() { _ = ytm_core_queue_clear_manual(raw) }
    func setShuffle(_ on: Bool) { _ = ytm_core_queue_set_shuffle(raw, on) }
    /// 0 off, 1 all, 2 one.
    func setRepeat(_ mode: UInt8) { _ = ytm_core_queue_set_repeat(raw, mode) }
    /// "Next from" in `order` (indices into it, each once); "Next in queue" stays.
    func appendToContext(_ contextId: String, _ tracks: [TrackInputDTO]) -> Bool {
        contextId.withCString { cid in json(tracks) { ytm_core_queue_append_to_context_json(raw, cid, $0) } }
    }
    func reorderAuto(_ order: [Int]) -> Bool { json(order) { ytm_core_queue_reorder_auto_json(raw, $0) } }
}
