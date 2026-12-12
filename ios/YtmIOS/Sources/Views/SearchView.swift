import SwiftUI

struct SearchView: View {
    @AppStorage(Comet.retro) private var retro = true
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var player: DjAudioEngine
    @Environment(\.openArtist) private var openArtist
    @Binding var query: String
    @State private var labelResults: [LabelHitDTO] = []

    private var localMatches: [TrackRecordDTO] {
        let q = query.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !q.isEmpty else { return [] }
        return store.tracks.filter {
            $0.title.lowercased().contains(q)
                || $0.artist.lowercased().contains(q)
                || ($0.album?.lowercased().contains(q) ?? false)
        }
    }

    var body: some View {
        NavigationStack {
            List {
                let local = localMatches
                if !local.isEmpty {
                    Section("In Your Library") {
                        ForEach(Array(local.enumerated()), id: \.element.id) { idx, track in
                            SongRow(track: track)
                                .songRowActions(track.toInput()) { player.pick(local, startAt: idx, context: .search(query)) }
                        }
                    }
                }

                if !query.isEmpty, !client.artistResults.isEmpty, let openArtist {
                    Section("Artists") {
                        ForEach(client.artistResults) { artist in
                            Button { openArtist(ArtistRoute(browseId: artist.id, name: artist.name)) } label: {
                                HStack(spacing: 12) {
                                    ArtworkView(url: artist.artURL, placeholder: "music.mic", size: 48, corner: 24)
                                    Text(artist.name).font(.body).lineLimit(1)
                                    Spacer(minLength: 8)
                                    Image(systemName: "chevron.right").font(.footnote.weight(.semibold)).foregroundStyle(.tertiary)
                                }
                                .contentShape(Rectangle())
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }

                if !query.isEmpty, !labelResults.isEmpty {
                    Section("Record Labels") {
                        ForEach(labelResults) { label in
                            NavigationLink {
                                LabelDetailView(hit: label)
                            } label: {
                                HStack(spacing: 12) {
                                    ArtworkView(url: LabelCatalog.shared.pages[label.id]?.artwork, placeholder: "opticaldisc", size: 44, corner: 8)
                                        .task(id: label.id) { await LabelCatalog.shared.load(label.id, cacheOnly: true) }
                                    VStack(alignment: .leading, spacing: 2) {
                                        Text(label.name).font(.body.weight(.medium)).lineLimit(1)
                                        Text(label.subtitle).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                                    }
                                }
                            }
                        }
                    }
                }

                if !query.isEmpty, !client.searchResults.isEmpty {
                    Section("YouTube Music") {
                        ForEach(client.searchResults, id: \.video_id) { item in
                            SongRow(song: item)
                                .songRowActions(item) {
                                    guard let rec = store.ensureRecord(for: item) else { return nil }
                                    return player.pick([rec], startAt: 0, context: .search(query))
                                }
                        }
                    }
                }
            }
            .listStyle(.plain)
            .headerProminence(.increased)
            .overlay {
                if query.isEmpty {
                    ContentUnavailableView("Search", systemImage: "magnifyingglass", description: Text("Find songs in your library and on YouTube Music."))
                }
            }
            .playingAmbientBackground(intensity: 0.32)
            .navigationTitle("Search")
            .navigationBarTitleDisplayMode(retro ? .inline : .automatic)
            .toolbar {
                if retro {
                    ToolbarItem(placement: .principal) { CometTitle(asset: "Search", label: "Search", height: 36, font: .headline) }
                }
            }
            .areaList()
        }
        // Under the title, always: the tab bar's own search field doesn't show beside the player.
        .searchable(text: $query, placement: .navigationBarDrawer(displayMode: .always), prompt: "Songs, artists, labels, uploads")
        .onSubmit(of: .search) {
            let q = query
            Task {
                async let ytm: Void = client.search(query: q)
                async let labels = MusicBrainzLabels.search(q)
                _ = await ytm
                labelResults = await labels
            }
        }
        .onChange(of: query) { _, newValue in
            if newValue.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                labelResults = []
            }
        }
    }
}
