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
    @EnvironmentObject private var downloads: OfflineDownloadManager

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
    @State private var scrollOffset: CGFloat = 0

    private var navTitleOpacity: Double {
        Double(min(max((scrollOffset - 160) / 50, 0), 1))
    }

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

    private var summaryLine: String {
        let open = store.listenLater.filter { !$0.isListened }.count
        let done = store.listenLater.count - open
        if open == 0 && done == 0 { return String(localized: "Queue • Save songs & albums for later") }
        if done == 0 { return String(localized: "\(open) to listen") }
        return String(localized: "\(open) to listen · \(done) listened")
    }

    var body: some View {
        ScrollView {
            LazyVStack(spacing: 0) {
                GeometryReader { geo in
                    let minY = geo.frame(in: .named("ll-scroll")).minY
                    let collapse = max(0, -minY)
                    let scale = max(0.65, 1.0 - collapse / 360.0)
                    let alpha = max(0.0, 1.0 - collapse / 170.0)
                    HStack {
                        Spacer()
                        ListenLaterTileArtwork(size: 200, corner: 12)
                            .shadow(color: .black.opacity(0.45), radius: 18, y: 8)
                            .scaleEffect(scale)
                            .opacity(alpha)
                        Spacer()
                    }
                    .onChange(of: minY) { _, newY in
                        scrollOffset = max(0, -newY)
                    }
                }
                .frame(height: 212)

                VStack(alignment: .leading, spacing: 8) {
                    Text("Listen Later")
                        .font(.title2.bold())
                    Text(summaryLine)
                        .font(.caption)
                        .foregroundStyle(.secondary)

                    HStack(spacing: 12) {
                        // Auto-download toggle: keeps all unlistened Listen Later tracks downloaded automatically!
                        let llProgress = downloads.collectionProgress["listen-later"]
                        Button {
                            if llProgress != nil {
                                downloads.cancelCollection("listen-later")
                            } else {
                                Haptics.medium()
                                downloads.autoDownloadListenLater.toggle()
                                if downloads.autoDownloadListenLater {
                                    downloads.syncListenLaterAutoDownload(items: store.listenLater, client: client)
                                    client.notice = "Auto-downloading Listen Later…"
                                } else {
                                    downloads.removeCollection("listen-later")
                                    client.notice = "Listen Later auto-download off"
                                }
                            }
                        } label: {
                            if let p = llProgress {
                                Text("\(p.done)/\(p.total)")
                                    .font(.caption2.monospacedDigit())
                                    .padding(.horizontal, 9)
                                    .padding(.vertical, 6)
                                    .background(Color.secondary.opacity(0.18), in: Capsule())
                            } else {
                                HStack(spacing: 5) {
                                    if downloads.autoDownloadListenLater {
                                        DownloadedBadge(size: 14)
                                    } else {
                                        Image(systemName: "arrow.down.circle")
                                            .font(.caption.weight(.semibold))
                                    }
                                    Text(downloads.autoDownloadListenLater ? "Auto-download" : "Download")
                                        .font(.caption.weight(.semibold))
                                }
                                .padding(.horizontal, 11)
                                .padding(.vertical, 6)
                                .background(
                                    downloads.autoDownloadListenLater
                                        ? Color(red: 30 / 255, green: 215 / 255, blue: 96 / 255).opacity(0.20)
                                        : Color.secondary.opacity(0.16),
                                    in: Capsule()
                                )
                                .foregroundStyle(
                                    downloads.autoDownloadListenLater
                                        ? Color(red: 30 / 255, green: 215 / 255, blue: 96 / 255)
                                        : .primary
                                )
                            }
                        }
                        .buttonStyle(.plain)

                        if !listened.isEmpty {
                            Button {
                                let count = store.clearListenedListenLater()
                                if count > 0 {
                                    client.notice = String(localized: "Cleared \(count) listened items")
                                }
                            } label: {
                                Label("Clear listened", systemImage: "trash")
                                    .font(.caption.weight(.semibold))
                                    .padding(.horizontal, 11)
                                    .padding(.vertical, 6)
                                    .background(Color.secondary.opacity(0.16), in: Capsule())
                                    .foregroundStyle(.secondary)
                            }
                            .buttonStyle(.plain)
                        }

                        Spacer()

                        Button {
                            playUnlistened(shuffled: true)
                        } label: {
                            Image(systemName: "shuffle")
                                .font(.title3.weight(.semibold))
                                .foregroundStyle(.secondary)
                                .frame(width: 36, height: 36)
                        }
                        .buttonStyle(.plain)
                        .disabled(unlistened.isEmpty)

                        Button {
                            playUnlistened(shuffled: false)
                        } label: {
                            Image(systemName: "play.fill")
                                .font(.body.weight(.bold))
                                .foregroundStyle(.white)
                                .frame(width: 44, height: 44)
                                .background(Color.accentColor, in: Circle())
                        }
                        .buttonStyle(.plain)
                        .disabled(unlistened.isEmpty)
                    }
                    .padding(.top, 2)

                    if hasSongs && hasAlbums {
                        Picker("Filter", selection: $filter) {
                            ForEach(Filter.allCases) { f in
                                Text(f.title).tag(f)
                            }
                        }
                        .pickerStyle(.segmented)
                        .padding(.top, 4)
                    }
                }
                .padding(.horizontal, 16)
                .padding(.bottom, 12)

                if store.listenLater.isEmpty {
                    ContentUnavailableView(
                        "Nothing in Listen Later",
                        systemImage: "checklist",
                        description: Text("Use \"Save to Listen Later\" on any song or album to keep it here until you listen to it.")
                    )
                    .padding(.top, 24)
                } else {
                    if unlistened.isEmpty {
                        HStack(spacing: 10) {
                            Image(systemName: "checkmark.circle.fill")
                                .foregroundStyle(.tint)
                            Text("You're all caught up! Everything saved so far is in Listened below.")
                                .font(.subheadline)
                                .foregroundStyle(.secondary)
                        }
                        .padding(.horizontal, 16)
                        .padding(.vertical, 10)
                    } else {
                        let openSongs = unlistened.filter { $0.kind == .song }.map { $0.toTrackInput() }
                        ForEach(unlistened) { item in
                            itemRow(item, listened: false, songPlaylist: openSongs)
                                .padding(.horizontal, 16)
                                .padding(.vertical, 4)
                        }
                    }

                    if !listened.isEmpty {
                        VStack(alignment: .leading, spacing: 4) {
                            Button {
                                withAnimation(.easeInOut(duration: 0.18)) { showListened.toggle() }
                            } label: {
                                HStack(spacing: 6) {
                                    Text("Listened (\(listened.count))")
                                        .font(.subheadline.weight(.semibold))
                                        .foregroundStyle(.secondary)
                                    Spacer()
                                    Image(systemName: showListened ? "chevron.down" : "chevron.right")
                                        .font(.caption.weight(.semibold))
                                        .foregroundStyle(.tertiary)
                                }
                                .padding(.horizontal, 16)
                                .padding(.vertical, 10)
                            }
                            .buttonStyle(.plain)

                            if showListened {
                                let doneSongs = listened.filter { $0.kind == .song }.map { $0.toTrackInput() }
                                ForEach(listened) { item in
                                    itemRow(item, listened: true, songPlaylist: doneSongs)
                                        .opacity(0.55)
                                        .padding(.horizontal, 16)
                                        .padding(.vertical, 4)
                                }
                            }
                        }
                        .padding(.top, 12)
                    }
                }
            }
            .padding(.bottom, 96)
        }
        .coordinateSpace(name: "ll-scroll")
        .artworkAmbientBackground(
            artURL: nil,
            fallback: Color(red: 0.88, green: 0.34, blue: 0.24),
            intensity: 0.50
        )
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .principal) {
                Text("Listen Later")
                    .font(.subheadline.weight(.semibold))
                    .lineLimit(1)
                    .opacity(navTitleOpacity)
            }
        }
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
