import SwiftUI

struct SearchView: View {
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var player: DjAudioEngine
    @Binding var query: String
    /// Set by the bar's Search button: the cursor goes in the field, and this is cleared.
    @Binding var focus: Bool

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
                                .songRowActions(track.toInput()) { player.playList(local, startAt: idx) }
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
                                        player.playList([rec], startAt: 0)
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
        .focusingSearch($focus)
    }
}

private extension View {
    /// Puts the cursor in the search field each time `request` is set, then clears it.
    @ViewBuilder
    func focusingSearch(_ request: Binding<Bool>) -> some View {
        if #available(iOS 18.0, *) {
            modifier(SearchFocus(request: request))
        } else {
            self
        }
    }
}

@available(iOS 18.0, *)
private struct SearchFocus: ViewModifier {
    @Binding var request: Bool
    @FocusState private var focused: Bool

    func body(content: Content) -> some View {
        content
            .searchFocused($focused)
            .onChange(of: request, initial: true) { _, now in
                guard now else { return }
                focused = true
                request = false
            }
    }
}
