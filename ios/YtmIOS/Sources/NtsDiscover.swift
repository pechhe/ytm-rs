import CryptoKit
import Foundation
import YtmCoreC

// NTS Discover on iPhone: what NTS lists read by the shared core (`crate::nts`), the
// answers kept for offline, and a tracklist matched on YouTube Music to save as a playlist.

struct NtsTag: Codable, Hashable, Identifiable {
    let id: String
    let name: String
}

struct NtsCard: Codable, Hashable, Identifiable {
    var id: String { path }
    let path: String
    let title: String
    /// When it aired, `YYYY-MM-DD`.
    let date: String?
    let location: String
    let image: String?
}

struct NtsListing: Codable, Hashable {
    let cards: [NtsCard]
    let total: Int
    /// Where the next page starts, as NTS says (never by the cards here): nil at the end.
    let next: Int?
}

/// A list's pages so far: each episode once, and where the next page starts.
struct NtsPages: Equatable {
    private(set) var cards: [NtsCard] = []
    /// Where the next page starts, if there's more: the first page is from 0.
    private(set) var next: Int? = 0

    mutating func add(_ page: NtsListing) {
        var have = Set(cards.map(\.path))
        cards += page.cards.filter { have.insert($0.path).inserted }
        next = page.next
    }
}

struct NtsListen: Codable, Hashable {
    /// `soundcloud`, `mixcloud`, or `nts` for the episode's own page.
    let source: String
    let url: String
}

struct NtsRow: Codable, Hashable {
    let artist: String
    let title: String
    /// Seconds into the mix, where NTS has it.
    let offset_s: Int?
}

/// What a tracklist row is searched for: nil for one that names no song (an "ID").
struct NtsSong: Codable, Hashable {
    let title: String
    let artists: [String]
}

struct NtsEpisode: Codable, Hashable {
    let path: String
    let title: String
    let date: String?
    let location: String
    let description: String
    let image: String?
    let genres: [String]
    let moods: [String]
    let listen: [NtsListen]
    let tracklist: [NtsRow]
    /// Its title and when it aired, for a playlist made of it.
    let playlist_name: String
    /// Row by row of the tracklist.
    let songs: [NtsSong?]

    var songCount: Int { songs.compactMap { $0 }.count }
}

/// The episodes a list shows: the latest, a genre's or mood's, or a search's.
enum NtsBrowse: Hashable {
    case recent
    case genre(NtsTag)
    case mood(NtsTag)
    case search(String)

    var kind: (String, String) {
        switch self {
        case .recent: ("recent", "")
        case .genre(let t): ("genre", t.id)
        case .mood(let t): ("mood", t.id)
        case .search(let words): ("search", words)
        }
    }
}

/// The core's reading of NTS: its addresses, and its answers.
enum NtsCore {
    static func url(_ kind: String, _ value: String = "", offset: Int = 0) -> URL? {
        let raw = kind.withCString { k in value.withCString { v in ytm_nts_url(k, v, offset) } }
        guard let raw else { return nil }
        defer { ytm_core_free_string(raw) }
        return URL(string: String(cString: raw))
    }

    /// How long an answer from `url` stays good, in seconds.
    static func freshFor(_ url: URL) -> TimeInterval {
        Double(url.absoluteString.withCString { ytm_nts_fresh_ms($0) }) / 1_000
    }

    /// The Infinite Mixtapes as stations; those built in for nil.
    static func mixtapes(_ body: String?) -> [RadioStation]? {
        guard let body else { return radioJSON([RadioStation].self, ytm_nts_mixtapes_json(nil)) }
        return body.withCString { radioJSON([RadioStation].self, ytm_nts_mixtapes_json($0)) }
    }

    static func tags(_ body: String, moods: Bool) -> [NtsTag]? {
        body.withCString { radioJSON([NtsTag].self, ytm_nts_tags_json($0, moods)) }
    }

    /// A list's page read from `offset`.
    static func listing(_ body: String, offset: Int) -> NtsListing? {
        body.withCString { radioJSON(NtsListing.self, ytm_nts_list_json($0, offset)) }
    }

    static func episode(_ body: String) -> NtsEpisode? {
        body.withCString { radioJSON(NtsEpisode.self, ytm_nts_episode_json($0)) }
    }
}

enum NtsError: LocalizedError {
    case unreadable

    var errorDescription: String? { String(localized: "NTS sent something this app can't read.") }
}

/// NTS's answers: from memory or the caches folder while fresh, else asked again; NTS
/// unreachable, or its answer not one, what was kept is used however old. An answer is
/// read before it's kept, so a page where one should be (a Wi-Fi sign-in, say) never
/// replaces it. Bounded: an answer over 4 MB isn't read past that, memory keeps the 32
/// most recently used, and the folder its newest 200.
actor NtsReader {
    static let shared = NtsReader()

    private let dir: URL
    private let session: URLSession
    /// Answers by address, the most recently used last.
    private var memory: [(url: URL, body: String, at: Date)] = []
    private static let maxBytes = 4 << 20
    private static let keptInMemory = 32
    private static let keptFiles = 200

    init(dir: URL? = nil, session: URLSession = URLSession(configuration: RadioStream.config)) {
        self.dir = dir ?? FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0].appendingPathComponent("nts", isDirectory: true)
        self.session = session
    }

    /// The answer at `url`, as `parse` reads it: nil from `parse` means it isn't one.
    func read<T: Sendable>(_ url: URL, _ parse: @Sendable (String) -> T?) async throws -> T {
        let fresh = NtsCore.freshFor(url)
        let remembered = memory.last { $0.url == url }
        if let remembered, Date().timeIntervalSince(remembered.at) < fresh, let read = parse(remembered.body) {
            remember(url, remembered.body, at: remembered.at)
            return read
        }
        let file = dir.appendingPathComponent(Self.name(url))
        let keptAt = (try? file.resourceValues(forKeys: [.contentModificationDateKey]))?.contentModificationDate
        // One kept by an older build, or broken, is as good as none.
        let kept = (try? Data(contentsOf: file)).map { String(decoding: $0, as: UTF8.self) }.flatMap { body in parse(body).map { (body, $0) } }
        if let kept, let keptAt, Date().timeIntervalSince(keptAt) < fresh {
            remember(url, kept.0, at: keptAt)
            return kept.1
        }
        do {
            let (data, _) = try await RadioStream.download(url, client: session, limit: Self.maxBytes)
            let body = String(decoding: data, as: UTF8.self)
            guard let read = parse(body) else { throw NtsError.unreadable }
            remember(url, body, at: Date())
            keep(data, in: file)
            return read
        } catch {
            // What was shown stays shown; it's asked for again next time.
            if let remembered, let read = parse(remembered.body) { return read }
            if let kept { return kept.1 }
            throw error
        }
    }

    private func remember(_ url: URL, _ body: String, at: Date) {
        memory.removeAll { $0.url == url }
        memory.append((url, body, at))
        if memory.count > Self.keptInMemory { memory.removeFirst(memory.count - Self.keptInMemory) }
    }

    /// How many answers are in memory, for the probe.
    var remembered: Int { memory.count }

    private func keep(_ data: Data, in file: URL) {
        let fm = FileManager.default
        try? fm.createDirectory(at: dir, withIntermediateDirectories: true)
        try? data.write(to: file, options: .atomic)
        let files = (try? fm.contentsOfDirectory(at: dir, includingPropertiesForKeys: [.contentModificationDateKey])) ?? []
        guard files.count > Self.keptFiles else { return }
        let date = { (u: URL) in (try? u.resourceValues(forKeys: [.contentModificationDateKey]))?.contentModificationDate ?? .distantPast }
        for old in files.sorted(by: { date($0) > date($1) }).dropFirst(Self.keptFiles) { try? fm.removeItem(at: old) }
    }

    /// The file an answer is kept in: named by a hash of its address.
    private static func name(_ url: URL) -> String {
        SHA256.hash(data: Data(url.absoluteString.utf8)).prefix(12).map { String(format: "%02x", $0) }.joined() + ".json"
    }

    /// Forget every answer kept, here and on disk.
    func clear() {
        memory.removeAll()
        try? FileManager.default.removeItem(at: dir)
    }
}

/// A tracklist matched on YouTube Music, to save as a private playlist: each row's song
/// once found, sure ones picked, unsure ones there to pick, and those not found shown.
@MainActor
final class NtsPlaylistMatch: ObservableObject {
    enum Found: Equatable {
        case looking
        /// What YouTube Music has, and whether it's surely the row's song.
        case song(TrackInputDTO, sure: Bool)
        case missing
        case failed(String)
    }

    struct Row: Identifiable, Equatable {
        let id: Int
        let row: NtsRow
        let song: NtsSong
        var found: Found = .looking
        var picked = false

        var track: TrackInputDTO? {
            if case .song(let t, _) = found { return t }
            return nil
        }
    }

    let episode: NtsEpisode
    @Published private(set) var rows: [Row]
    @Published private(set) var savedId: String?

    /// How many searches go at once, and the pause each takes after: gentle on YouTube
    /// Music, which refuses a burst.
    nonisolated static let concurrent = 3
    nonisolated static let pause: Duration = .milliseconds(250)

    private let search: (NtsSong) async throws -> (TrackInputDTO, sure: Bool)?

    /// `api`: where songs are searched for, signed out (never in an account's history).
    init(episode: NtsEpisode, api: YTMAPI = YTMAPI(cookie: nil)) {
        self.episode = episode
        rows = zip(episode.tracklist, episode.songs).enumerated().compactMap { i, pair in
            pair.1.map { Row(id: i, row: pair.0, song: $0) }
        }
        search = { song in
            try await RadioRecognition.find(title: song.title, artist: song.artists.first ?? "", in: api).map { (YTMClient.input($0.0), $0.sure) }
        }
    }

    var isMatching: Bool { rows.contains { $0.found == .looking } }
    var looked: Int { rows.filter { $0.found != .looking }.count }
    var notFound: Int { rows.filter { $0.track == nil && $0.found != .looking }.count }
    /// The songs to save, in tracklist order, each once.
    var picked: [TrackInputDTO] {
        var seen = Set<String>()
        return rows.filter(\.picked).compactMap(\.track).filter { seen.insert($0.video_id).inserted }
    }

    /// Looks every row up, a few at a time, in the background: rows fill in as they're found.
    func run() async {
        let (songs, search) = (rows.map(\.song), search)
        await withTaskGroup(of: (Int, Found).self) { group in
            var next = min(Self.concurrent, songs.count)
            for index in 0..<next { group.addTask { (index, await Self.look(songs[index], search)) } }
            for await (index, found) in group {
                guard !Task.isCancelled else { return group.cancelAll() }
                rows[index].found = found
                if case .song(_, let sure) = found { rows[index].picked = sure }
                if next < songs.count {
                    let index = next
                    group.addTask { (index, await Self.look(songs[index], search)) }
                    next += 1
                }
            }
        }
    }

    /// One row's song looked for, then a pause before the next.
    private nonisolated static func look(_ song: NtsSong, _ search: (NtsSong) async throws -> (TrackInputDTO, sure: Bool)?) async -> Found {
        let found: Found
        do {
            found = try await search(song).map { .song($0.0, sure: $0.sure) } ?? .missing
        } catch {
            found = .failed(error.localizedDescription)
        }
        try? await Task.sleep(for: pause)
        return found
    }

    func toggle(_ id: Int) {
        guard let i = rows.firstIndex(where: { $0.id == id }), rows[i].track != nil else { return }
        rows[i].picked.toggle()
    }

    /// Saves what's picked as a private playlist named for the episode: not while it's
    /// being saved already, from this sheet or one opened before.
    func save(client: YTMClient, store: YtmCoreStore) async {
        let songs = picked
        guard !songs.isEmpty else { return }
        savedId = await NtsSaves.shared.save(episode, songs, client: client, store: store)
    }
}

/// The episodes whose playlists are being saved. Kept apart from any sheet, so one closed
/// and opened again while its save is under way can't save it twice.
@MainActor
final class NtsSaves: ObservableObject {
    static let shared = NtsSaves()

    @Published private(set) var saving: Set<String> = []

    /// Makes the playlist, unless it's being made already: its id, or nil.
    func save(_ episode: NtsEpisode, _ songs: [TrackInputDTO], client: YTMClient, store: YtmCoreStore) async -> String? {
        guard saving.insert(episode.path).inserted else { return nil }
        defer { saving.remove(episode.path) }
        return await client.createPlaylist(episode.playlist_name, tracks: songs, store: store)
    }
}
