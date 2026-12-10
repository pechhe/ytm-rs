import SwiftUI

/// One thing a song menu offers: run it, pick from more (a playlist), or share a link.
struct SongAction: Identifiable {
    enum Kind {
        case run(() -> Void)
        case choose([SongAction])
        case share(URL)
    }

    let id: String
    let title: String
    let icon: String
    var role: ButtonRole?
    let kind: Kind
}

/// The song menu, as the desktop app's right-click one has it (`ui::widgets::song_actions`)
/// less what this app has no page or plumbing for. Rows' long-press menus and Now
/// Playing's "…" both show this list, in its groups.
@MainActor
enum SongActions {
    static func groups(
        for track: TrackInputDTO,
        from origin: PlaylistOrigin?,
        store: YtmCoreStore,
        client: YTMClient,
        player: DjAudioEngine
    ) -> [[SongAction]] {
        let local = track.video_id.hasPrefix("file://")
        let online = client.isSignedIn && !local
        let liked = store.tracksById[track.video_id]?.liked_at != nil

        var account: [SongAction] = []
        if online {
            account.append(SongAction(id: "like", title: liked ? String(localized: "Remove from Liked Music") : String(localized: "Like"), icon: liked ? "heart.slash" : "heart", kind: .run {
                Task { await client.setLiked(track, !liked, store: store) }
            }))
            let lists = client.editablePlaylists
            if !lists.isEmpty {
                account.append(SongAction(id: "add", title: String(localized: "Add to playlist"), icon: "plus.circle", kind: .choose(lists.map { list in
                    SongAction(id: "add-\(list.id)", title: list.title, icon: "music.note.list", kind: .run {
                        Task { await client.add(track, to: list, store: store) }
                    })
                })))
            }
            if let origin, client.canRemove(origin) {
                account.append(SongAction(id: "remove", title: String(localized: "Remove from this playlist"), icon: "minus.circle", role: .destructive, kind: .run {
                    Task {
                        if await client.remove(origin) { player.forget(origin) }
                    }
                }))
            }
        }
        if !local {
            let dl = OfflineDownloadManager.shared
            if dl.isDownloaded(track.video_id) {
                account.append(SongAction(id: "remove-download", title: String(localized: "Remove Download"), icon: "arrow.down.circle.fill", role: .destructive, kind: .run {
                    dl.removeDownload(videoId: track.video_id)
                    client.notice = String(localized: "Removed download")
                }))
            } else if !dl.isDownloading(track.video_id) {
                account.append(SongAction(id: "download", title: String(localized: "Download"), icon: "arrow.down.circle", kind: .run {
                    dl.download(track: track, client: client)
                    client.notice = String(localized: "Downloading \(track.title)…")
                }))
            }
        }
        if !local, let link = URL(string: "https://music.youtube.com/watch?v=\(track.video_id)") {
            account.append(SongAction(id: "share", title: String(localized: "Share"), icon: "square.and.arrow.up", kind: .share(link)))
        }

        /// The song as the queue holds it, saved to the library first when it isn't (a search result).
        func record() -> TrackRecordDTO? {
            store.ensureRecord(for: track)
        }
        // Queued with the entry it's from, as a play from the playlist is, so its menu
        // there can still take it out.
        let listenLaterAction: SongAction = {
            switch store.listenLaterSongState(track.video_id) {
            case .notSaved:
                return SongAction(id: "listen-later", title: String(localized: "Save to Listen Later"), icon: "checklist", kind: .run {
                    let outcome = store.saveListenLaterSong(track)
                    if let msg = outcome.notice(title: track.title) { client.notice = msg }
                })
            case .unlistened:
                return SongAction(id: "listen-later", title: String(localized: "Remove from Listen Later"), icon: "checkmark.circle.fill", kind: .run {
                    store.removeListenLater(id: "song:\(track.video_id)")
                    client.notice = String(localized: "Removed from Listen Later")
                })
            case .listened:
                return SongAction(id: "listen-later", title: String(localized: "Save to Listen Later again"), icon: "checklist", kind: .run {
                    let outcome = store.saveListenLaterSong(track)
                    if let msg = outcome.notice(title: track.title) { client.notice = msg }
                })
            }
        }()
        let queue = [
            SongAction(id: "next", title: String(localized: "Play next"), icon: "text.insert", kind: .run {
                if let rec = record() {
                    player.playNext(rec, from: origin)
                    client.notice = String(localized: "Plays next")
                }
            }),
            SongAction(id: "queue", title: String(localized: "Add to queue"), icon: "text.append", kind: .run {
                if let rec = record() {
                    player.addToQueue(rec, from: origin)
                    client.notice = String(localized: "Added to queue")
                }
            }),
            listenLaterAction,
        ]
        return [account, queue].filter { !$0.isEmpty }
    }
}

/// The song menu as menu items: a song row's long-press and its "…" button.
struct SongMenuItems: View {
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var player: DjAudioEngine
    @Environment(\.openArtist) private var openArtist

    let track: TrackInputDTO
    /// The playlist entry the song is shown or playing from.
    var origin: PlaylistOrigin?

    var body: some View {
        let groups = SongActions.groups(for: track, from: origin, store: store, client: client, player: player)
        ForEach(groups.indices, id: \.self) { i in
            Section {
                ForEach(groups[i]) { item($0) }
            }
        }
        if let openArtist, let route = ArtistRoute.of(track) {
            Section {
                Button { openArtist(route) } label: { Label("Go to Artist", systemImage: "music.mic") }
            }
        }
    }

    @ViewBuilder
    private func item(_ action: SongAction) -> some View {
        switch action.kind {
        case let .run(run):
            Button(role: action.role, action: run) { Label(action.title, systemImage: action.icon) }
        case let .choose(options):
            Menu {
                ForEach(options) { option in
                    if case let .run(run) = option.kind {
                        Button(action: run) { Label(option.title, systemImage: option.icon) }
                    }
                }
            } label: {
                Label(action.title, systemImage: action.icon)
            }
        case let .share(url):
            ShareLink(item: url) { Label(action.title, systemImage: action.icon) }
        }
    }
}

/// The song menu as a sheet: Now Playing's "…".
struct SongActionSheet: View {
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var player: DjAudioEngine
    @Environment(\.dismiss) private var dismiss
    @Environment(\.openArtist) private var openArtist

    let track: TrackInputDTO
    /// The playlist entry the song is shown or playing from.
    var origin: PlaylistOrigin?

    var body: some View {
        let groups = SongActions.groups(for: track, from: origin, store: store, client: client, player: player)
        NavigationStack {
            List {
                Section {
                    HStack(spacing: 12) {
                        ArtworkView(url: track.art_url, placeholder: "music.note", size: 52)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(track.title).font(.headline).lineLimit(1)
                            Text(track.artist).font(.subheadline).foregroundStyle(.secondary).lineLimit(1)
                        }
                    }
                }
                ForEach(groups.indices, id: \.self) { i in
                    Section {
                        ForEach(groups[i]) { row($0) }
                    }
                }
                if let openArtist, let route = ArtistRoute.of(track) {
                    Section {
                        Button { openArtist(route) } label: {
                            Label("Go to Artist", systemImage: "music.mic").symbolRenderingMode(.monochrome)
                        }
                        .foregroundStyle(.primary)
                    }
                }
            }
            .listSectionSpacing(.compact)
            .contentMargins(.top, 4, for: .scrollContent)
            .toolbar(.hidden, for: .navigationBar)
        }
    }

    @ViewBuilder
    private func row(_ action: SongAction) -> some View {
        let label = Label(action.title, systemImage: action.icon).symbolRenderingMode(.monochrome)
        switch action.kind {
        case let .run(run):
            Button(role: action.role) {
                run()
                dismiss()
            } label: { label }
            .foregroundStyle(action.role == .destructive ? .red : .primary)
        case let .choose(options):
            NavigationLink {
                List(options) { option in
                    Button {
                        if case let .run(run) = option.kind { run() }
                        dismiss()
                    } label: {
                        Label(option.title, systemImage: option.icon)
                    }
                    .foregroundStyle(.primary)
                }
                .navigationTitle(action.title)
                .navigationBarTitleDisplayMode(.inline)
            } label: { label.foregroundStyle(.primary) }
        case let .share(url):
            ShareLink(item: url) { label }
                .foregroundStyle(.primary)
        }
    }
}

/// A song menu action's outcome, shown along the top for a moment.
struct SongNotice: ViewModifier {
    @EnvironmentObject private var client: YTMClient

    func body(content: Content) -> some View {
        content.overlay(alignment: .top) {
            if let notice = client.notice {
                Text(notice)
                    .font(.subheadline.weight(.medium))
                    .padding(.horizontal, 16)
                    .padding(.vertical, 10)
                    .background(.ultraThinMaterial, in: Capsule())
                    .padding(.top, 8)
                    .transition(.move(edge: .top).combined(with: .opacity))
                    .task(id: notice) {
                        try? await Task.sleep(for: .seconds(2.5))
                        if client.notice == notice { client.notice = nil }
                    }
            }
        }
        .animation(.easeInOut(duration: 0.25), value: client.notice)
    }
}

extension View {
    func songNotices() -> some View { modifier(SongNotice()) }
}
