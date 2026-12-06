import SwiftUI

struct SearchView: View {
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var player: DjAudioEngine
    @Environment(\.openArtist) private var openArtist
    @Binding var query: String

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

                if !query.isEmpty, !client.searchResults.isEmpty {
                    Section("YouTube Music") {
                        ForEach(client.searchResults, id: \.video_id) { item in
                            SongRow(song: item)
                                .songRowActions(item) {
                                    store.upsertTrack(item, liked: nil)
                                    if let rec = store.tracks.first(where: { $0.video_id == item.video_id }) {
                                        player.pick([rec], startAt: 0, context: .search(query))
                                    }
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
            .navigationTitle("Search")
            .areaList()
        }
        // Under the title, always: the tab bar's own search field doesn't show beside the player.
        .searchable(text: $query, placement: .navigationBarDrawer(displayMode: .always), prompt: "Songs, artists, uploads")
        .onSubmit(of: .search) {
            Task { await client.search(query: query) }
        }
    }
}
