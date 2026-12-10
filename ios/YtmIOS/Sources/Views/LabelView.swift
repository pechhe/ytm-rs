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
        let parts = [labelType, country, founded.map { "Est. \($0)" }]
            .compactMap { $0 }
            .filter { !$0.isEmpty }
        return parts.isEmpty ? "Record label" : parts.joined(separator: " • ")
    }
}

public struct LabelReleaseDTO: Identifiable, Hashable {
    public var id: String { mbid }
    public let mbid: String
    public let title: String
    public let artist: String
    public let year: String?
    public let catalogNumber: String?
    public let coverURL: String?
}

public struct LabelPageDTO {
    public let id: String
    public let name: String
    public let labelType: String?
    public let country: String?
    public let founded: String?
    public let disambiguation: String?
    public let genres: [String]
    public let releases: [LabelReleaseDTO]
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
        enum CodingKeys: String, CodingKey {
            case id, name, type, country, disambiguation, score, genres, tags
            case lifeSpan = "life-span"
        }
    }
    private struct LifeSpan: Decodable { let begin: String? }
    private struct Named: Decodable { let name: String }
    private struct ReleaseListResp: Decodable { let releases: [RawRelease]? }
    private struct RawRelease: Decodable {
        let id: String
        let title: String
        let date: String?
        let artistCredit: [ArtistCredit]?
        let releaseGroup: ReleaseGroup?
        let labelInfo: [LabelInfo]?
        enum CodingKeys: String, CodingKey {
            case id, title, date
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

    static func fetchPage(mbid: String) async -> LabelPageDTO? {
        guard let detailURL = URL(string: "\(base)/label/\(mbid)?inc=genres+tags&fmt=json"),
              let relURL = URL(string: "\(base)/release?label=\(mbid)&inc=artist-credits+release-groups+labels&limit=60&fmt=json")
        else { return nil }
        var dReq = URLRequest(url: detailURL, timeoutInterval: 10)
        dReq.setValue(ua, forHTTPHeaderField: "User-Agent")
        dReq.setValue("application/json", forHTTPHeaderField: "Accept")
        guard let (dData, dResp) = try? await URLSession.shared.data(for: dReq),
              (dResp as? HTTPURLResponse)?.statusCode == 200,
              let detail = try? JSONDecoder().decode(RawLabel.self, from: dData)
        else { return nil }

        // Polite 1s gap between MusicBrainz requests
        try? await Task.sleep(nanoseconds: 1_050_000_000)
        var rReq = URLRequest(url: relURL, timeoutInterval: 12)
        rReq.setValue(ua, forHTTPHeaderField: "User-Agent")
        rReq.setValue("application/json", forHTTPHeaderField: "Accept")
        let rawReleases: [RawRelease]
        if let (rData, rResp) = try? await URLSession.shared.data(for: rReq),
           (rResp as? HTTPURLResponse)?.statusCode == 200,
           let parsed = try? JSONDecoder().decode(ReleaseListResp.self, from: rData) {
            rawReleases = parsed.releases ?? []
        } else {
            rawReleases = []
        }

        var seenGroups = Set<String>()
        var releases: [LabelReleaseDTO] = []
        for rel in rawReleases {
            let artist = (rel.artistCredit ?? []).map { ($0.name ?? $0.artist?.name ?? "") + ($0.joinphrase ?? "") }.joined().trimmingCharacters(in: .whitespaces)
            let gKey = rel.releaseGroup?.id ?? "\(rel.title.lowercased())|\(artist.lowercased())"
            guard seenGroups.insert(gKey).inserted else { continue }
            let cat = (rel.labelInfo ?? [])
                .first(where: { $0.label?.id == mbid })?.catalogNumber
                ?? (rel.labelInfo ?? []).first?.catalogNumber
            let cleanCat = cat?.trimmingCharacters(in: .whitespacesAndNewlines)
            releases.append(LabelReleaseDTO(
                mbid: rel.id,
                title: rel.title,
                artist: artist,
                year: year(rel.releaseGroup?.firstReleaseDate ?? rel.date),
                catalogNumber: (cleanCat?.isEmpty == false && cleanCat != "[none]") ? cleanCat : nil,
                coverURL: "https://coverartarchive.org/release/\(rel.id)/front-250"
            ))
        }
        releases.sort { ($0.year ?? "") > ($1.year ?? "") }

        var gSeen = Set<String>()
        let genres = ((detail.genres ?? []) + (detail.tags ?? []))
            .map(\.name)
            .filter { gSeen.insert($0.lowercased()).inserted }
            .prefix(8)

        return LabelPageDTO(
            id: detail.id,
            name: detail.name,
            labelType: detail.type,
            country: detail.country,
            founded: year(detail.lifeSpan?.begin),
            disambiguation: detail.disambiguation?.isEmpty == false ? detail.disambiguation : nil,
            genres: Array(genres),
            releases: releases
        )
    }
}

// MARK: - Label Detail View

struct LabelDetailView: View {
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var player: DjAudioEngine
    let hit: LabelHitDTO
    @State private var page: LabelPageDTO?
    @State private var loading = true
    @State private var openingRelease: String?

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 20) {
                header
                if loading {
                    ProgressView("Loading catalogue…")
                        .frame(maxWidth: .infinity)
                        .padding(.top, 30)
                } else if let page, !page.releases.isEmpty {
                    VStack(alignment: .leading, spacing: 12) {
                        Text("Catalogue (\(page.releases.count))")
                            .font(.title3.bold())
                            .padding(.horizontal, 16)
                        LazyVStack(spacing: 0) {
                            ForEach(page.releases) { rel in
                                Button {
                                    Task { await playRelease(rel) }
                                } label: {
                                    HStack(spacing: 12) {
                                        ArtworkView(url: rel.coverURL, placeholder: "opticaldisc", size: 52, corner: 8)
                                        VStack(alignment: .leading, spacing: 2) {
                                            Text(rel.title).font(.body.weight(.medium)).lineLimit(1)
                                            Text([rel.artist, rel.year].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " • "))
                                                .font(.subheadline)
                                                .foregroundStyle(.secondary)
                                                .lineLimit(1)
                                            if let cat = rel.catalogNumber {
                                                Text(cat)
                                                    .font(.caption2.monospaced())
                                                    .foregroundStyle(.tertiary)
                                                    .lineLimit(1)
                                            }
                                        }
                                        Spacer(minLength: 8)
                                        if openingRelease == rel.id {
                                            ProgressView().controlSize(.small)
                                        } else {
                                            Image(systemName: "play.circle")
                                                .font(.title3)
                                                .foregroundStyle(.secondary)
                                        }
                                    }
                                    .padding(.horizontal, 16)
                                    .padding(.vertical, 8)
                                    .contentShape(Rectangle())
                                }
                                .buttonStyle(.plain)
                                Divider().padding(.leading, 80)
                            }
                        }
                    }
                } else {
                    ContentUnavailableView("No Releases Found", systemImage: "opticaldisc", description: Text("No catalogue releases were returned for this label."))
                        .padding(.top, 24)
                }
            }
            .padding(.bottom, 24)
        }
        .navigationTitle(hit.name)
        .navigationBarTitleDisplayMode(.large)
        .areaList()
        .task(id: hit.id) {
            loading = true
            page = await MusicBrainzLabels.fetchPage(mbid: hit.id)
            loading = false
        }
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("RECORD LABEL")
                .font(.caption.weight(.bold))
                .foregroundStyle(.secondary)
            Text(page?.name ?? hit.name)
                .font(.largeTitle.bold())
            let meta = [page?.labelType ?? hit.labelType, page?.country ?? hit.country, (page?.founded ?? hit.founded).map { "Est. \($0)" }]
                .compactMap { $0 }
                .filter { !$0.isEmpty }
                .joined(separator: " • ")
            if !meta.isEmpty {
                Text(meta)
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
            }
            if let genres = page?.genres, !genres.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 8) {
                        ForEach(genres, id: \.self) { g in
                            Text(g)
                                .font(.caption.weight(.medium))
                                .padding(.horizontal, 10)
                                .padding(.vertical, 5)
                                .background(Color.secondary.opacity(0.14), in: Capsule())
                        }
                    }
                }
                .padding(.top, 4)
            }
            HStack(spacing: 10) {
                let followed = store.isLabelSaved(hit.id)
                Button {
                    if followed {
                        store.removeSavedLabel(hit.id)
                        client.notice = "Unfollowed \(hit.name)"
                    } else {
                        let resolved = LabelHitDTO(
                            id: hit.id,
                            name: page?.name ?? hit.name,
                            labelType: page?.labelType ?? hit.labelType,
                            country: page?.country ?? hit.country,
                            founded: page?.founded ?? hit.founded,
                            disambiguation: page?.disambiguation ?? hit.disambiguation
                        )
                        store.saveLabel(resolved)
                        client.notice = "Following \(resolved.name)"
                    }
                } label: {
                    Label(followed ? "Following" : "Follow Label", systemImage: followed ? "checkmark" : "plus")
                        .font(.subheadline.weight(.semibold))
                }
                .buttonStyle(.borderedProminent)
                .tint(followed ? .secondary : .accentColor)
                .controlSize(.small)
            }
            .padding(.top, 6)
        }
        .padding(.horizontal, 16)
        .padding(.top, 8)
    }

    private func playRelease(_ rel: LabelReleaseDTO) async {
        openingRelease = rel.id
        defer { openingRelease = nil }
        let q = rel.artist.isEmpty ? rel.title : "\(rel.artist) \(rel.title)"
        await client.search(query: q)
        if let first = client.searchResults.first, let rec = store.ensureRecord(for: first) {
            player.playList([rec], startAt: 0, context: .search(q))
        } else {
            client.notice = "Couldn't find \(rel.title) on YouTube Music"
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
