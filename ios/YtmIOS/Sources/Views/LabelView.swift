import SwiftUI

// MARK: - MusicBrainz Record Labels API (keyless, polite User-Agent)

public struct LabelHitDTO: Identifiable, Hashable, Codable {
    public let id: String
    public let name: String
    public let labelType: String?
    public let country: String?
    public let founded: String?
    public let disambiguation: String?

    public var subtitle: String {
        let parts = [country, founded.map { "Est. \($0)" }, disambiguation ?? labelType]
            .compactMap { $0 }
            .filter { !$0.isEmpty }
        return parts.isEmpty ? "Record label" : parts.joined(separator: " • ")
    }
}

public struct LabelReleaseDTO: Identifiable, Hashable, Codable {
    public let id: String
    let date: String
    public let title: String
    public let artist: String
    public let year: String?
    public let catalogNumber: String?
    public let coverURL: String?
}

public struct LabelPageDTO: Codable {
    public let id: String
    public let name: String
    public let labelType: String?
    public let country: String?
    public let founded: String?
    public let disambiguation: String?
    public let genres: [String]
    public var releases: [LabelReleaseDTO]
    let logo: String?
    var remaining: Int
    let fetched: Date
    var artwork: String? { logo ?? releases.first(where: { $0.coverURL != nil })?.coverURL }
}

enum MusicBrainzLabels {
    private static let base = "https://musicbrainz.org/ws/2"
    private static let ua = "PeachMusic/0.4.1 (https://github.com/pechhe/ytm-rs)"

    private struct SearchResp: Decodable { let labels: [RawLabel]? }
    private struct RawLabel: Decodable {
        let id: String
        let name: String
        let type: String?
        let country: String?
        let disambiguation: String?
        let score: Int?
        let lifeSpan: LifeSpan?
        let genres: [Named]?
        let tags: [Named]?
        let relations: [Relation]?
        enum CodingKeys: String, CodingKey {
            case id, name, type, country, disambiguation, score, genres, tags, relations
            case lifeSpan = "life-span"
        }
    }
    private struct LifeSpan: Decodable { let begin: String? }
    private struct Named: Decodable { let name: String }
    private struct Relation: Decodable {
        struct Resource: Decodable { let resource: String }
        let type: String
        let ended: Bool?
        let url: Resource?
        let label: RawLabelRef?
    }
    private struct ReleaseListResp: Decodable {
        let count: Int
        let releases: [RawRelease]
        enum CodingKeys: String, CodingKey {
            case count = "release-count"
            case releases
        }
    }
    private struct RawRelease: Decodable {
        let id: String
        let title: String
        let date: String?
        let artistCredit: [ArtistCredit]?
        let releaseGroup: ReleaseGroup?
        let labelInfo: [LabelInfo]?
        struct Cover: Decodable { let front: Bool }
        let art: Cover?
        enum CodingKeys: String, CodingKey {
            case id, title, date
            case art = "cover-art-archive"
            case artistCredit = "artist-credit"
            case releaseGroup = "release-group"
            case labelInfo = "label-info"
        }
    }
    private struct ArtistCredit: Decodable {
        let name: String?
        let joinphrase: String?
        let artist: Named?
    }
    private struct ReleaseGroup: Decodable {
        let id: String
        let firstReleaseDate: String?
        enum CodingKeys: String, CodingKey {
            case id
            case firstReleaseDate = "first-release-date"
        }
    }
    private struct LabelInfo: Decodable {
        let catalogNumber: String?
        let label: RawLabelRef?
        enum CodingKeys: String, CodingKey {
            case catalogNumber = "catalog-number"
            case label
        }
    }
    private struct RawLabelRef: Decodable { let id: String; let name: String }

    private static func year(_ raw: String?) -> String? {
        guard let raw, raw.count >= 4 else { return nil }
        let prefix = String(raw.prefix(4))
        return prefix.allSatisfy(\.isNumber) ? prefix : nil
    }

    static func search(_ query: String) async -> [LabelHitDTO] {
        let q = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard q.count >= 2,
              let encoded = q.addingPercentEncoding(withAllowedCharacters: .urlQueryAllowed),
              let url = URL(string: "\(base)/label?query=\(encoded)&limit=8&fmt=json")
        else { return [] }
        try? await gate.pace()
        guard !Task.isCancelled else { return [] }
        var req = URLRequest(url: url, timeoutInterval: 6)
        req.setValue(ua, forHTTPHeaderField: "User-Agent")
        req.setValue("application/json", forHTTPHeaderField: "Accept")
        guard let (data, resp) = try? await URLSession.shared.data(for: req),
              (resp as? HTTPURLResponse)?.statusCode == 200,
              let parsed = try? JSONDecoder().decode(SearchResp.self, from: data)
        else { return [] }
        var seen = Set<String>()
        var out: [LabelHitDTO] = []
        for l in parsed.labels ?? [] {
            let key = "\(l.name.lowercased())|\(l.country ?? "")"
            guard seen.insert(key).inserted else { continue }
            out.append(LabelHitDTO(
                id: l.id,
                name: l.name,
                labelType: l.type,
                country: l.country,
                founded: year(l.lifeSpan?.begin),
                disambiguation: l.disambiguation?.isEmpty == false ? l.disambiguation : nil
            ))
            if out.count >= 6 { break }
        }
        return out
    }

    private actor Gate {
        var next = ContinuousClock.now
        func pace() async throws {
            let when = max(next, .now)
            next = when.advanced(by: .milliseconds(1100))
            try await Task.sleep(until: when, clock: .continuous)
        }
    }
    private static let gate = Gate()

    private static func get<T: Decodable>(_ path: String) async throws -> T {
        guard let url = URL(string: "\(base)/\(path)") else { throw URLError(.badURL) }
        var request = URLRequest(url: url, timeoutInterval: 12)
        request.setValue(ua, forHTTPHeaderField: "User-Agent")
        for attempt in 0..<3 {
            try await gate.pace()
            let (data, response) = try await URLSession.shared.data(for: request)
            let code = (response as? HTTPURLResponse)?.statusCode
            if code == 200 { return try JSONDecoder().decode(T.self, from: data) }
            guard attempt < 2, code == 503 || code == 429 else { break }
            try await Task.sleep(for: .seconds(2 << attempt))
        }
        throw URLError(.badServerResponse)
    }

    private static func profileImage(_ detail: RawLabel) async -> String? {
        func bandcamp(_ label: RawLabel) -> String? {
            label.relations?.first { $0.type == "bandcamp" && $0.ended != true }?.url?.resource
        }
        var site = bandcamp(detail)
        // A same-name imprint can carry the profile for its record company.
        if site == nil,
           let child = detail.relations?.first(where: {
               $0.type == "label ownership" && $0.ended != true &&
               $0.label.map { ($0.name + " Records").localizedCaseInsensitiveCompare(detail.name) == .orderedSame } == true
           })?.label, UUID(uuidString: child.id) != nil,
           let imprint: RawLabel = try? await get("label/\(child.id)?fmt=json&inc=url-rels") {
            site = bandcamp(imprint)
        }
        guard let site, let host = URL(string: site)?.host, host.hasSuffix(".bandcamp.com"),
              host.split(separator: ".").count == 3, let url = URL(string: "https://\(host)/music"),
              let (data, _) = try? await URLSession.shared.data(for: URLRequest(url: url, timeoutInterval: 5)),
              let html = String(data: data, encoding: .utf8),
              let match = html.firstMatch(of: #/property="og:image"\s+content="(https://[^"]+)"/#),
              let image = URL(string: String(match.1)), image.host?.hasSuffix(".bcbits.com") == true
        else { return nil }
        return image.absoluteString
    }

    private static func batch(_ id: String, end: Int? = nil) async throws -> ReleaseListResp {
        let offset = max(0, (end ?? 100) - 100)
        let limit = min(end ?? 100, 100)
        let suffix = offset > 0 ? "&offset=\(offset)" : ""
        let result: ReleaseListResp = try await get("release?label=\(id)&inc=artist-credits+release-groups+labels&limit=\(limit)\(suffix)&fmt=json")
        guard result.releases.count == min(limit, result.count) else { throw URLError(.badServerResponse) }
        return result
    }

    static func fetchPage(mbid: String, previous: LabelPageDTO?, more: Bool) async throws -> LabelPageDTO {
        var page: LabelPageDTO
        let chunk: ReleaseListResp
        if more, let previous, previous.remaining > 0 {
            page = previous
            chunk = try await batch(mbid, end: previous.remaining)
        } else {
            let detail: RawLabel = try await get("label/\(mbid)?fmt=json&inc=url-rels+genres+tags+label-rels")
            guard detail.id == mbid else { throw URLError(.badServerResponse) }
            async let image = profileImage(detail)
            let start = try await batch(mbid)
            chunk = start.count > 100 ? try await batch(mbid, end: start.count) : start
            var seen = Set<String>()
            let genres = ((detail.genres ?? []) + (detail.tags ?? [])).map(\.name)
                .filter { seen.insert($0.lowercased()).inserted }.prefix(4)
            page = LabelPageDTO(id: detail.id, name: detail.name, labelType: detail.type, country: detail.country,
                                founded: year(detail.lifeSpan?.begin), disambiguation: detail.disambiguation,
                                genres: Array(genres), releases: [], logo: await image ?? previous?.logo,
                                remaining: chunk.count, fetched: Date())
        }
        var seenGroups = Set(page.releases.map(\.id))
        page.remaining = max(0, page.remaining - chunk.releases.count)
        for rel in chunk.releases {
            let artist = (rel.artistCredit ?? []).map { ($0.name ?? $0.artist?.name ?? "") + ($0.joinphrase ?? "") }
                .joined().trimmingCharacters(in: .whitespaces)
            let key = rel.releaseGroup?.id ?? "\(rel.title.lowercased())|\(artist.lowercased())"
            guard seenGroups.insert(key).inserted else { continue }
            let cat = rel.labelInfo?.first(where: { $0.label?.id == mbid })?.catalogNumber?.trimmingCharacters(in: .whitespacesAndNewlines)
            let date = [rel.releaseGroup?.firstReleaseDate, rel.date].compactMap { $0 }.first { !$0.isEmpty } ?? ""
            let cover = rel.art?.front == true ? "release/\(rel.id)" : rel.releaseGroup.map { "release-group/\($0.id)" }
            page.releases.append(LabelReleaseDTO(
                id: key, date: date, title: rel.title, artist: artist, year: year(date),
                catalogNumber: (cat?.isEmpty == false && cat != "[none]") ? cat : nil,
                coverURL: cover.map { "https://coverartarchive.org/\($0)/front-250" }
            ))
        }
        page.releases.sort { $0.date == $1.date ? $0.title < $1.title : $0.date > $1.date }
        return page
    }
}

// Shared across Library, Search and detail. A navigation pop doesn't cancel
// a request another screen needs or replace good releases with an empty list.
@MainActor @Observable
final class LabelCatalog {
    static let shared = LabelCatalog()
    private(set) var pages: [String: LabelPageDTO] = [:]
    private(set) var failures = Set<String>()
    private(set) var pending = Set<String>()

    func load(_ id: String, refresh: Bool = false, more: Bool = false, cacheOnly: Bool = false) async {
        guard UUID(uuidString: id) != nil else { return }
        let file = URL.cachesDirectory.appending(path: "labels/\(id).json")
        if pages[id] == nil {
            let cached = await Task.detached { () -> LabelPageDTO? in
                guard let data = try? Data(contentsOf: file) else { return nil }
                return try? JSONDecoder().decode(LabelPageDTO.self, from: data)
            }.value
            if let cached, cached.id == id, pages[id] == nil { pages[id] = cached }
        }
        guard !cacheOnly, !Task.isCancelled else { return }
        if !more, !refresh, let page = pages[id], (0..<86400).contains(Date().timeIntervalSince(page.fetched)) { return }
        guard pending.insert(id).inserted else { return }
        defer { pending.remove(id) }
        failures.remove(id)
        let old = pages[id]
        let result = await Task.detached { () -> LabelPageDTO? in
            guard let page = try? await MusicBrainzLabels.fetchPage(mbid: id, previous: old, more: more) else { return nil }
            try? FileManager.default.createDirectory(at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
            try? JSONEncoder().encode(page).write(to: file, options: .atomic)
            return page
        }.value
        if let result { pages[id] = result } else { failures.insert(id) }
    }
}

/// Downloads have no label IDs. Match a known release by artist and
/// album (or a single's title), never by the artist alone.
struct OfflineLabelIndex {
    private var songs: [String: [DownloadedTrackMeta]] = [:]
    init(_ tracks: some Sequence<DownloadedTrackMeta>) {
        for track in tracks {
            for title in Set([track.album, track.title].compactMap { $0 }) where !title.isEmpty {
                songs[Self.key(track.artist, title), default: []].append(track)
            }
        }
    }
    private static func key(_ artist: String, _ title: String) -> String {
        "\(artist)|\(title)".folding(options: [.caseInsensitive, .diacriticInsensitive], locale: .current)
    }
    func matches(_ release: LabelReleaseDTO) -> [DownloadedTrackMeta] {
        songs[Self.key(release.artist, release.title)] ?? []
    }
    func contains(_ release: LabelReleaseDTO) -> Bool { !matches(release).isEmpty }
}

struct LabelDetailView: View {
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var store: YtmCoreStore
    @Environment(\.dynamicTypeSize) private var size
    @AppStorage("labelList") private var list = false
    @EnvironmentObject private var downloads: OfflineDownloadManager
    @EnvironmentObject private var player: DjAudioEngine
    let hit: LabelHitDTO
    var offlineOnly = false
    private let catalog = LabelCatalog.shared
    @State private var query = ""
    @State private var order = Order.newest
    @State private var opening: LabelReleaseDTO?
    @State private var route: SongListRoute?
    @State private var notFound: LabelReleaseDTO?
    private enum Order: String, CaseIterable { case newest = "Newest", oldest = "Oldest", artist = "Artist", title = "Title" }
    private var page: LabelPageDTO? { catalog.pages[hit.id] }
    private var loading: Bool { catalog.pending.contains(hit.id) }
    private var showList: Bool { list || size.isAccessibilitySize }

    private var results: [LabelReleaseDTO] {
        var rows = page?.releases ?? []
        if offlineOnly {
            let offline = OfflineLabelIndex(downloads.tracks.values)
            rows = rows.filter(offline.contains)
        }
        let words = query.split(whereSeparator: \.isWhitespace)
        if !words.isEmpty {
            rows = rows.filter { item in
                let line = [item.title, item.artist, item.year, item.catalogNumber].compactMap { $0 }.joined(separator: " ")
                return words.allSatisfy { line.localizedStandardContains(String($0)) }
            }
        }
        switch order {
        case .newest: break
        case .oldest: rows.reverse()
        case .artist: rows.sort { $0.artist.localizedStandardCompare($1.artist) == .orderedAscending }
        case .title: rows.sort { $0.title.localizedStandardCompare($1.title) == .orderedAscending }
        }
        return rows
    }

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 14) {
                header
                if catalog.failures.contains(hit.id) {
                    HStack {
                        Text("Couldn’t load releases.").foregroundStyle(.secondary)
                        Button("Try Again") { Task { await catalog.load(hit.id, refresh: true) } }
                    }
                }
                if let page {
                    controls
                    let rows = results
                    if rows.isEmpty {
                        ContentUnavailableView(query.isEmpty ? "No Releases" : "No Matching Releases", systemImage: "opticaldisc")
                    } else {
                        let column = GridItem(.adaptive(minimum: 148), spacing: 14, alignment: .top)
                        LazyVGrid(columns: showList ? [GridItem(.flexible())] : [column], spacing: showList ? 12 : 20) {
                            ForEach(rows) { release in tile(release) }
                        }
                    }
                    if page.remaining > 0 && !loading && !offlineOnly {
                        Button("Load More Releases") {
                            Task { await catalog.load(hit.id, more: true) }
                        }
                        .buttonStyle(.bordered).frame(maxWidth: .infinity)
                    }
                }
                if loading { ProgressView().frame(maxWidth: .infinity).padding() }
            }
            .padding(.horizontal, 16).padding(.bottom, 100)
        }
        .artworkAmbientBackground(artURL: page?.artwork, intensity: 0.38)
        .navigationTitle("Record Label")
        .navigationBarTitleDisplayMode(.inline)
        .areaList()
        .refreshable { await catalog.load(hit.id, refresh: true) }
        .task(id: hit.id) { await catalog.load(hit.id, cacheOnly: offlineOnly) }
        .task(id: opening?.id) {
            guard let release = opening else { return }
            let found = try? await client.api.findLabelRelease(title: release.title, artist: release.artist)
            guard !Task.isCancelled else { return }
            opening = nil
            if let found {
                route = SongListRoute(title: found.title, source: .release(found, artist: release.artist, artistId: ""),
                                      artURL: found.artURL ?? release.coverURL, subtitle: found.line(artist: release.artist))
            } else { notFound = release }
        }
        .navigationDestination(item: $route) { SongListView(route: $0) }
        .sheet(item: $notFound) { LabelSongMatches(release: $0) }
    }

    private var controls: some View {
        VStack(spacing: 4) {
            HStack {
                Text("Releases").font(.title3.bold())
                Spacer()
                Menu {
                    Picker("Sort by", selection: $order) {
                        ForEach(Order.allCases, id: \.self) { Text($0.rawValue).tag($0) }
                    }
                } label: {
                    Label(order.rawValue, systemImage: "arrow.up.arrow.down").font(.subheadline.weight(.medium))
                        .frame(minHeight: 44)
                }
                if !size.isAccessibilitySize {
                    Button { list.toggle() } label: {
                        Image(systemName: list ? "square.grid.2x2" : "list.bullet").frame(width: 44, height: 44)
                    }.accessibilityLabel(list ? "Grid view" : "List view")
                }
            }.foregroundStyle(.primary)
            HStack {
                Image(systemName: "magnifyingglass").foregroundStyle(.secondary)
                TextField("", text: $query)
                    .font(.subheadline).autocorrectionDisabled()
                    .accessibilityLabel("Filter releases")
                    .overlay(alignment: .leading) {
                        if query.isEmpty {
                            Text("Title, artist, year or catalog number")
                                .font(.subheadline).foregroundStyle(.primary.opacity(0.72))
                                .lineLimit(1).allowsHitTesting(false).accessibilityHidden(true)
                        }
                    }
                if !query.isEmpty {
                    Button { query = "" } label: { Image(systemName: "xmark.circle.fill").foregroundStyle(.secondary) }
                        .accessibilityLabel("Clear filter")
                }
            }
            .padding(.horizontal, 12).frame(minHeight: 42)
            .background(.primary.opacity(0.07), in: RoundedRectangle(cornerRadius: 12))
        }
    }

    private func tile(_ release: LabelReleaseDTO) -> some View {
        Button {
            if offlineOnly {
                let local = OfflineLabelIndex(downloads.tracks.values).matches(release).map { track in
                    store.tracksById[track.videoId] ?? TrackRecordDTO(queued: TrackInputDTO(
                        video_id: track.videoId, title: track.title, artist: track.artist, album: track.album,
                        duration_secs: track.durationSecs, art_url: track.artURL, is_upload: false))
                }
                if !local.isEmpty { player.playList(local, startAt: 0, context: .search(release.title)) }
            } else { opening = release }
        } label: {
            let layout = showList ? AnyLayout(HStackLayout(spacing: 12)) : AnyLayout(VStackLayout(alignment: .leading, spacing: 8))
            layout {
                Color.clear.aspectRatio(1, contentMode: .fit)
                    .overlay { ArtworkImage(url: Artwork.url(release.coverURL, px: 400), placeholder: "opticaldisc") }
                    .clipShape(RoundedRectangle(cornerRadius: 8))
                    .frame(width: showList ? 60 : nil)
                    .overlay { if opening?.id == release.id { ProgressView().padding(10).background(.regularMaterial, in: Circle()) } }
                VStack(alignment: .leading, spacing: 2) {
                    Text(release.title).font(.subheadline.weight(.semibold)).lineLimit(2)
                    Text(release.artist).font(.subheadline).lineLimit(1)
                    Text([release.year, release.catalogNumber].compactMap { $0 }.joined(separator: " · "))
                        .font(.caption.monospacedDigit()).foregroundStyle(.primary.opacity(0.76)).lineLimit(1)
                }.frame(maxWidth: .infinity, alignment: .leading)
            }.contentShape(Rectangle())
        }.buttonStyle(.plain)
    }

    private var header: some View {
        let layout = size.isAccessibilitySize ? AnyLayout(VStackLayout(alignment: .leading)) : AnyLayout(HStackLayout(spacing: 16))
        return layout {
            ArtworkView(url: page?.artwork, placeholder: "opticaldisc", size: 104, corner: 12)
            VStack(alignment: .leading, spacing: 5) {
                Text(page?.name ?? hit.name).font(.title.bold())
                let info = [page?.country ?? hit.country, page?.founded ?? hit.founded, page?.disambiguation ?? hit.disambiguation]
                    .compactMap { $0 }.filter { !$0.isEmpty }
                if !info.isEmpty { Text(info.joined(separator: " · ")).font(.footnote).foregroundStyle(.primary.opacity(0.76)) }
                if let genres = page?.genres, !genres.isEmpty {
                    Text(genres.joined(separator: " · ")).font(.footnote).lineLimit(2)
                }
                let followed = store.isLabelSaved(hit.id)
                Button {
                    if followed { store.removeSavedLabel(hit.id) }
                    else {
                        store.saveLabel(LabelHitDTO(id: hit.id, name: page?.name ?? hit.name, labelType: page?.labelType ?? hit.labelType,
                                                    country: page?.country ?? hit.country, founded: page?.founded ?? hit.founded,
                                                    disambiguation: page?.disambiguation ?? hit.disambiguation))
                    }
                } label: {
                    Label(followed ? "Following" : "Follow Label", systemImage: followed ? "checkmark" : "plus")
                        .font(.subheadline.weight(.semibold))
                }
                .buttonStyle(.bordered).buttonBorderShape(.capsule).tint(.primary).frame(minHeight: 44)
            }
        }.padding(.top, 6)
    }
}

/// No exact album: offer songs, never play an unrelated first search hit.
private struct LabelSongMatches: View {
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var player: DjAudioEngine
    @Environment(\.dismiss) private var dismiss
    let release: LabelReleaseDTO
    @State private var songs: [YtmTrack]?

    var body: some View {
        NavigationStack {
            List {
                if let songs {
                    if songs.isEmpty { Text("No songs found on YouTube Music.") }
                    ForEach(songs, id: \.videoId) { song in
                        Button {
                            let input = YTMClient.input(song)
                            if let record = store.ensureRecord(for: input) {
                                player.playList([record], startAt: 0, context: .search(release.title))
                                dismiss()
                            }
                        } label: {
                            VStack(alignment: .leading) {
                                Text(song.title)
                                Text(song.artist).font(.subheadline).foregroundStyle(.secondary)
                            }
                        }.buttonStyle(.plain)
                    }
                } else { ProgressView() }
            }
            .navigationTitle("Song Matches")
            .toolbar { Button("Close") { dismiss() } }
            .task { songs = (try? await client.api.searchSongs("\(release.artist) \(release.title)")) ?? [] }
        }
    }
}

// MARK: - Edit Song Info Sheet (local display metadata override)

struct EditSongInfoSheet: View {
    @Environment(\.dismiss) private var dismiss
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var client: YTMClient
    let track: TrackInputDTO

    @State private var title: String
    @State private var artist: String
    @State private var album: String
    private let hasOverride: Bool

    init(track: TrackInputDTO, resolvedTitle: String, resolvedArtist: String, resolvedAlbum: String, hasOverride: Bool) {
        self.track = track
        self._title = State(initialValue: resolvedTitle)
        self._artist = State(initialValue: resolvedArtist)
        self._album = State(initialValue: resolvedAlbum)
        self.hasOverride = hasOverride
    }

    var body: some View {
        NavigationStack {
            Form {
                Section("Display Metadata") {
                    TextField("Title", text: $title)
                    TextField("Artist", text: $artist)
                    TextField("Album", text: $album)
                }
                Section {
                    VStack(alignment: .leading, spacing: 4) {
                        Text("Original on YouTube Music")
                            .font(.caption.weight(.semibold))
                            .foregroundStyle(.secondary)
                        Text(track.artist.isEmpty ? track.title : "\(track.artist) — \(track.title)")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }
                if hasOverride {
                    Section {
                        Button("Reset to Original", role: .destructive) {
                            store.clearDisplayOverride(videoId: track.video_id)
                            client.notice = "Restored original song info"
                            dismiss()
                        }
                    }
                }
            }
            .navigationTitle("Edit Song Info")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") {
                        store.setDisplayOverride(
                            videoId: track.video_id,
                            title: title,
                            artist: artist,
                            album: album
                        )
                        client.notice = "Updated song info"
                        dismiss()
                    }
                    .disabled(title.trimmingCharacters(in: .whitespaces).isEmpty && artist.trimmingCharacters(in: .whitespaces).isEmpty)
                }
            }
        }
    }
}
