import SwiftUI

struct SearchView: View {
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var player: DjAudioEngine
    @State private var query = ""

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
                if !localMatches.isEmpty {
                    Section("In Your Library & Uploads") {
                        ForEach(Array(localMatches.enumerated()), id: \.element.id) { idx, track in
                            TrackRowView(track: track)
                                .contentShape(Rectangle())
                                .onTapGesture { player.playList(localMatches, startAt: idx) }
                                .songContextMenu(track.toInput())
                        }
                    }
                }

                if !client.searchResults.isEmpty {
                    Section("YouTube Music") {
                        ForEach(client.searchResults, id: \.video_id) { item in
                            Button {
                                store.upsertTrack(item, liked: nil)
                                if let rec = store.tracks.first(where: { $0.video_id == item.video_id }) {
                                    player.playList([rec], startAt: 0)
                                }
                            } label: {
                                HStack(spacing: 12) {
                                    ArtworkView(url: item.art_url, placeholder: "music.note")
                                    VStack(alignment: .leading, spacing: 2) {
                                        Text(item.title).foregroundStyle(.primary).lineLimit(1)
                                        Text(item.artist).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                                    }
                                }
                            }
                            .songContextMenu(item)
                        }
                    }
                }
            }
            .navigationTitle("Search")
            .searchable(text: $query, prompt: "Songs, artists, uploads...")
            .onSubmit(of: .search) {
                Task { await client.search(query: query) }
            }
        }
    }
}
