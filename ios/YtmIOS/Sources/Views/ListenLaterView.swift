import SwiftUI

/// Navigation destination for the Listen Later screen inside Library.
struct ListenLaterRoute: Hashable {}

/// Entry row in Library leading to Listen Later, showing a cover mosaic and unlistened count.
struct ListenLaterSection: View {
    @EnvironmentObject private var store: YtmCoreStore

    var body: some View {
        let open = store.listenLater.filter { !$0.isListened }
        let listenedCount = store.listenLater.count - open.count
        let subtitle: String = {
            if open.isEmpty && listenedCount == 0 {
                return String(localized: "Songs and albums saved for later")
            } else if listenedCount == 0 {
                return String(localized: "\(open.count) to listen")
            } else {
                return String(localized: "\(open.count) to listen · \(listenedCount) listened")
            }
        }()

        Section {
            NavigationLink(value: ListenLaterRoute()) {
                HStack(spacing: 12) {
                    AlbumMosaic(
                        urls: open.prefix(4).map(\.art_url),
                        symbol: "checklist",
                        size: 48
                    )
                    .clipShape(RoundedRectangle(cornerRadius: 8))

                    VStack(alignment: .leading, spacing: 2) {
                        Text("Listen Later")
                            .font(.body)
                            .foregroundStyle(.primary)
                        Text(subtitle)
                            .font(.subheadline)
                            .foregroundStyle(.secondary)
                    }
                    .alignmentGuide(.listRowSeparatorLeading) { $0[.leading] }

                    Spacer(minLength: 4)

                    if !open.isEmpty {
                        Text("\(open.count)")
                            .font(.caption.weight(.semibold))
                            .foregroundStyle(.secondary)
                            .padding(.horizontal, 8)
                            .padding(.vertical, 3)
                            .background(.secondary.opacity(0.14), in: Capsule())
                    }
                }
            }
        }
    }
}

/// Full Listen Later view: unlistened songs and grouped albums at the top, with a
/// collapsible, greyed-out Listened section at the bottom.
struct ListenLaterView: View {
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var player: DjAudioEngine

    enum Filter: String, CaseIterable, Identifiable {
        case all, songs, albums
        var id: String { rawValue }
        var title: LocalizedStringResource {
            switch self {
            case .all: "All"
            case .songs: "Songs"
            case .albums: "Albums"
            }
        }
    }

    @State private var filter: Filter = .all
    @State private var showListened = false
    @State private var expandedAlbums: Set<String> = []

    private var hasSongs: Bool { store.listenLater.contains { $0.kind == .song } }
    private var hasAlbums: Bool { store.listenLater.contains { $0.kind == .album } }

    private var effectiveFilter: Filter {
        if filter == .songs && !hasSongs { return .all }
        if filter == .albums && !hasAlbums { return .all }
        return filter
    }

    private func matches(_ item: ListenLaterItemDTO) -> Bool {
        switch effectiveFilter {
        case .all: true
        case .songs: item.kind == .song
        case .albums: item.kind == .album
        }
    }

    private var unlistened: [ListenLaterItemDTO] {
        store.listenLater.filter { !$0.isListened && matches($0) }
    }

    private var listened: [ListenLaterItemDTO] {
        store.listenLater.filter { $0.isListened && matches($0) }
    }

    private var playableTracks: [TrackInputDTO] {
        unlistened.flatMap { item -> [TrackInputDTO] in
            switch item.kind {
            case .song:
                return [item.toTrackInput()]
            case .album:
                return item.tracks.filter { !$0.isListened }.map { $0.toTrackInput(album: item) }
            }
        }
    }

    var body: some View {
        List {
            if store.listenLater.isEmpty {
                ContentUnavailableView(
                    "Nothing in Listen Later",
                    systemImage: "checklist",
                    description: Text("Use \"Save to Listen Later\" on any song or album to keep it here until you listen to it.")
                )
                .listRowSeparator(.hidden)
            } else {
                // Header actions + optional All / Songs / Albums filter
                Section {
                    if !unlistened.isEmpty {
                        PlayShuffleButtons {
                            playUnlistened(shuffled: false)
                        } shuffle: {
                            playUnlistened(shuffled: true)
                        }
                        .listRowSeparator(.hidden)
                    }

                    if hasSongs && hasAlbums {
                        Picker("Filter", selection: $filter) {
                            ForEach(Filter.allCases) { f in
                                Text(f.title).tag(f)
                            }
                        }
                        .pickerStyle(.segmented)
                        .listRowSeparator(.hidden)
                    }

                    if unlistened.isEmpty {
                        HStack(spacing: 10) {
                            Image(systemName: "checkmark.circle.fill")
                                .foregroundStyle(.tint)
                            Text("You're all caught up! Everything saved so far is in Listened below.")
                                .font(.subheadline)
                                .foregroundStyle(.secondary)
                        }
                        .padding(.vertical, 6)
                        .listRowSeparator(.hidden)
                    } else {
                        let openSongs = unlistened.filter { $0.kind == .song }.map { $0.toTrackInput() }
                        ForEach(unlistened) { item in
                            itemRow(item, listened: false, songPlaylist: openSongs)
                        }
                    }
                }

                // Collapsible, greyed-out Listened section at the bottom
                if !listened.isEmpty {
                    Section {
                        DisclosureGroup(isExpanded: $showListened) {
                            let doneSongs = listened.filter { $0.kind == .song }.map { $0.toTrackInput() }
                            ForEach(listened) { item in
                                itemRow(item, listened: true, songPlaylist: doneSongs)
                                    .opacity(0.55)
                            }
                            Button(role: .destructive) {
                                let count = store.clearListenedListenLater()
                                if count > 0 {
                                    client.notice = String(localized: "Cleared \(count) listened items")
                                }
                            } label: {
                                Label("Clear listened", systemImage: "trash")
                                    .font(.subheadline)
                            }
                        } label: {
                            HStack(spacing: 6) {
                                Text("Listened")
                                    .font(.subheadline.weight(.semibold))
                                    .foregroundStyle(.secondary)
                                Text("(\(listened.count))")
                                    .font(.subheadline)
                                    .foregroundStyle(.tertiary)
                            }
                        }
                    }
                }
            }
        }
        .listStyle(.plain)
        .navigationTitle("Listen Later")
        .toolbarTitleDisplayMode(.large)
        .areaList()
    }

    @ViewBuilder
    private func itemRow(_ item: ListenLaterItemDTO, listened: Bool, songPlaylist: [TrackInputDTO]) -> some View {
        switch item.kind {
        case .song:
            songRow(item, listened: listened, playlist: songPlaylist)
        case .album:
            albumRow(item, listened: listened)
        }
    }

    private func songRow(_ item: ListenLaterItemDTO, listened: Bool, playlist: [TrackInputDTO]) -> some View {
        let track = item.toTrackInput()
        let isCurrent = player.currentTrack?.video_id == item.item_id
        return Button {
            let idx = playlist.firstIndex(where: { $0.video_id == item.item_id }) ?? 0
            ArtistPage.play(playlist.isEmpty ? [track] : playlist, at: idx, context: String(localized: "Listen Later"), pick: true, store: store, player: player)
        } label: {
            HStack(spacing: 12) {
                ArtworkView(url: item.art_url, placeholder: "music.note", size: 46, corner: 6)

                VStack(alignment: .leading, spacing: 2) {
                    Text(item.title)
                        .font(.body)
                        .foregroundStyle(isCurrent ? AnyShapeStyle(.tint) : AnyShapeStyle(.primary))
                        .lineLimit(1)
                    let sub = [item.artist, item.album_name].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · ")
                    Text(sub)
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }

                Spacer(minLength: 6)

                if listened {
                    Image(systemName: "checkmark.circle.fill")
                        .font(.subheadline)
                        .foregroundStyle(.tint)
                } else if let secs = item.duration_secs {
                    Text(formatDuration(secs))
                        .font(.caption.monospacedDigit())
                        .foregroundStyle(.secondary)
                }
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .swipeActions(edge: .leading, allowsFullSwipe: true) {
            Button {
                toggleListened(item, to: !listened)
            } label: {
                Label(
                    listened ? "Move to To Listen" : "Listened",
                    systemImage: listened ? "arrow.uturn.backward" : "checkmark.circle"
                )
            }
            .tint(listened ? .blue : .green)
        }
        .swipeActions(edge: .trailing, allowsFullSwipe: true) {
            Button(role: .destructive) {
                store.removeListenLater(id: item.id)
            } label: {
                Label("Remove", systemImage: "trash")
            }
        }
        .contextMenu {
            Button {
                let idx = playlist.firstIndex(where: { $0.video_id == item.item_id }) ?? 0
                ArtistPage.play(playlist.isEmpty ? [track] : playlist, at: idx, context: String(localized: "Listen Later"), store: store, player: player)
            } label: {
                Label("Play", systemImage: "play.fill")
            }
            Button {
                enqueue(track, next: true)
            } label: {
                Label("Play next", systemImage: "text.insert")
            }
            Button {
                enqueue(track, next: false)
            } label: {
                Label("Add to queue", systemImage: "text.append")
            }
            Divider()
            Button {
                toggleListened(item, to: !listened)
            } label: {
                Label(
                    listened ? "Move back to To Listen" : "Mark as listened",
                    systemImage: listened ? "arrow.uturn.backward" : "checkmark.circle"
                )
            }
            Button(role: .destructive) {
                store.removeListenLater(id: item.id)
            } label: {
                Label("Remove from Listen Later", systemImage: "trash")
            }
        }
    }

    private func albumRow(_ item: ListenLaterItemDTO, listened: Bool) -> some View {
        let total = item.totalTrackCount
        let heard = item.listenedTrackCount
        let isExpanded = expandedAlbums.contains(item.id)
        let progressText: String = {
            if total == 0 {
                return String(localized: "Album")
            } else if heard == 0 {
                return String(localized: "\(total) tracks")
            } else if listened || heard >= total {
                return String(localized: "\(total) tracks · Listened")
            } else {
                return String(localized: "\(heard) / \(total) listened")
            }
        }()

        return VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 12) {
                NavigationLink(value: item.albumSongRoute()) {
                    HStack(spacing: 12) {
                        ArtworkView(url: item.art_url, placeholder: "square.stack", size: 54, corner: 8)

                        VStack(alignment: .leading, spacing: 3) {
                            Text(item.title)
                                .font(.body.weight(.semibold))
                                .foregroundStyle(.primary)
                                .lineLimit(1)
                            let sub = item.artist.isEmpty ? progressText : "\(item.artist) · \(progressText)"
                            Text(sub)
                                .font(.subheadline)
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                            if total > 0 && heard > 0 && !listened {
                                ProgressView(value: Double(heard), total: Double(total))
                                    .tint(.accentColor)
                                    .frame(maxWidth: 160)
                            }
                        }
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)

                Spacer(minLength: 4)

                Button {
                    playAlbum(item, fromStart: listened)
                } label: {
                    Image(systemName: "play.circle.fill")
                        .font(.title2)
                        .foregroundStyle(.tint)
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Play \(item.title)")

                if !item.tracks.isEmpty {
                    Button {
                        withAnimation(.snappy(duration: 0.2)) {
                            if isExpanded {
                                expandedAlbums.remove(item.id)
                            } else {
                                expandedAlbums.insert(item.id)
                            }
                        }
                    } label: {
                        Image(systemName: isExpanded ? "chevron.down" : "chevron.right")
                            .font(.caption.weight(.semibold))
                            .foregroundStyle(.secondary)
                            .frame(width: 28, height: 28)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(isExpanded ? "Hide tracks" : "Show tracks")
                }
            }

            if isExpanded && !item.tracks.isEmpty {
                let allTracks = item.tracks.map { $0.toTrackInput(album: item) }
                VStack(spacing: 0) {
                    ForEach(Array(item.tracks.enumerated()), id: \.element.id) { idx, t in
                        let current = player.currentTrack?.video_id == t.video_id
                        Button {
                            ArtistPage.play(allTracks, at: idx, context: item.title, store: store, player: player)
                        } label: {
                            HStack(spacing: 10) {
                                if t.isListened {
                                    Image(systemName: "checkmark")
                                        .font(.caption2.weight(.bold))
                                        .foregroundStyle(.tint)
                                        .frame(width: 18)
                                } else {
                                    Text("\(idx + 1)")
                                        .font(.caption.monospacedDigit())
                                        .foregroundStyle(.tertiary)
                                        .frame(width: 18)
                                }
                                Text(t.title)
                                    .font(.subheadline)
                                    .foregroundStyle(current ? AnyShapeStyle(.tint) : (t.isListened ? AnyShapeStyle(.secondary) : AnyShapeStyle(.primary)))
                                    .lineLimit(1)
                                Spacer()
                                if let secs = t.duration_secs {
                                    Text(formatDuration(secs))
                                        .font(.caption2.monospacedDigit())
                                        .foregroundStyle(.tertiary)
                                }
                            }
                            .padding(.vertical, 6)
                            .padding(.leading, 12)
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                    }
                }
            }
        }
        .padding(.vertical, 2)
        .swipeActions(edge: .leading, allowsFullSwipe: true) {
            Button {
                toggleListened(item, to: !listened)
            } label: {
                Label(
                    listened ? "Move to To Listen" : "Listened",
                    systemImage: listened ? "arrow.uturn.backward" : "checkmark.circle"
                )
            }
            .tint(listened ? .blue : .green)
        }
        .swipeActions(edge: .trailing, allowsFullSwipe: true) {
            Button(role: .destructive) {
                store.removeListenLater(id: item.id)
            } label: {
                Label("Remove", systemImage: "trash")
            }
        }
        .contextMenu {
            Button {
                playAlbum(item, fromStart: listened)
            } label: {
                Label(!listened && heard > 0 && heard < total ? "Continue album" : "Play", systemImage: "play.fill")
            }
            if !listened && heard > 0 {
                Button {
                    playAlbum(item, fromStart: true)
                } label: {
                    Label("Play from beginning", systemImage: "backward.end")
                }
            }
            Divider()
            Button {
                toggleListened(item, to: !listened)
            } label: {
                Label(
                    listened ? "Move back to To Listen" : "Mark as listened",
                    systemImage: listened ? "arrow.uturn.backward" : "checkmark.circle"
                )
            }
            Button(role: .destructive) {
                store.removeListenLater(id: item.id)
            } label: {
                Label("Remove from Listen Later", systemImage: "trash")
            }
        }
    }

    private func playUnlistened(shuffled: Bool) {
        let tracks = playableTracks
        if !tracks.isEmpty {
            ArtistPage.play(
                shuffled ? tracks.shuffled() : tracks,
                at: 0,
                context: String(localized: "Listen Later"),
                store: store,
                player: player
            )
        } else if let album = unlistened.first(where: { $0.kind == .album }) {
            Task {
                if let loaded = try? await album.albumSongRoute().songs(client), !loaded.isEmpty {
                    store.setListenLaterAlbumTracks(albumId: album.item_id, tracks: loaded)
                    ArtistPage.play(
                        shuffled ? loaded.shuffled() : loaded,
                        at: 0,
                        context: album.title,
                        store: store,
                        player: player
                    )
                }
            }
        }
    }

    private func playAlbum(_ item: ListenLaterItemDTO, fromStart: Bool) {
        if !item.tracks.isEmpty {
            let tracks = item.tracks.map { $0.toTrackInput(album: item) }
            let start = fromStart ? 0 : item.firstUnlistenedIndex
            ArtistPage.play(tracks, at: start, context: item.title, store: store, player: player)
        } else {
            Task {
                if let loaded = try? await item.albumSongRoute().songs(client), !loaded.isEmpty {
                    store.setListenLaterAlbumTracks(albumId: item.item_id, tracks: loaded)
                    ArtistPage.play(loaded, at: 0, context: item.title, store: store, player: player)
                }
            }
        }
    }

    private func enqueue(_ track: TrackInputDTO, next: Bool) {
        let rec: TrackRecordDTO
        if let existing = store.tracks.first(where: { $0.video_id == track.video_id }) {
            rec = existing
        } else {
            store.upsertTrack(track)
            rec = store.tracks.first(where: { $0.video_id == track.video_id }) ?? TrackRecordDTO(queued: track)
        }
        if next {
            player.playNext(rec, from: nil)
            client.notice = String(localized: "Plays next")
        } else {
            player.addToQueue(rec, from: nil)
            client.notice = String(localized: "Added to queue")
        }
    }

    private func toggleListened(_ item: ListenLaterItemDTO, to listened: Bool) {
        store.setListenLaterListened(id: item.id, listened: listened)
        client.notice = listened
            ? String(localized: "Marked as listened")
            : String(localized: "Moved back to To Listen")
    }

    private func formatDuration(_ secs: UInt32) -> String {
        let m = secs / 60
        let s = secs % 60
        return String(format: "%d:%02d", m, s)
    }
}

/// Reusable helper for saving an album into Listen Later from anywhere on iOS (fetching
/// its tracklist in the background when not already loaded).
@MainActor
enum ListenLaterActions {
    static func saveAlbum(
        albumId: String,
        title: String,
        artist: String,
        artistId: String? = nil,
        artURL: String? = nil,
        playlistId: String? = nil,
        tracks: [TrackInputDTO] = [],
        store: YtmCoreStore,
        client: YTMClient
    ) {
        let outcome = store.saveListenLaterAlbum(
            albumId: albumId,
            title: title,
            artist: artist,
            artistId: artistId,
            artURL: artURL,
            tracks: tracks
        )
        if let msg = outcome.notice(title: title) {
            client.notice = msg
        }
        if tracks.isEmpty {
            let release = YtmRelease(
                id: albumId,
                title: title,
                kind: "Album",
                year: nil,
                artURL: artURL,
                playlistId: playlistId,
                explicit: false
            )
            let route = SongListRoute(
                title: title,
                source: .release(release, artist: artist, artistId: artistId ?? ""),
                artURL: artURL,
                subtitle: artist
            )
            Task {
                if let loaded = try? await route.songs(client), !loaded.isEmpty {
                    store.setListenLaterAlbumTracks(albumId: albumId, tracks: loaded)
                }
            }
        }
    }
}
