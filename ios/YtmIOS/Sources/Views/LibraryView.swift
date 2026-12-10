import SwiftUI
import UniformTypeIdentifiers

struct LibraryView: View {
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var player: DjAudioEngine

    @State private var showingNewFolder = false
    @State private var newFolderName = ""
    @State private var showingAudioPicker = false
    @State private var filterMode: FilterMode = .all
    @State private var path = NavigationPath()
    @State private var showingSettings = false
    @State private var newSmartAlbumList: AlbumListDTO?
    /// The smart playlist the rule editor has open: a new one, or one swiped to edit.
    @State private var editingSmartPlaylist: SmartPlaylistDTO?

    enum FilterMode: String, CaseIterable, Identifiable {
        case all, liked, uploads
        var id: String { rawValue }

        var title: LocalizedStringResource {
            switch self {
            case .all: "All"
            case .liked: "Liked"
            case .uploads: "Uploads"
            }
        }
    }

    private var filteredTracks: [TrackRecordDTO] {
        switch filterMode {
        case .all: return store.tracks
        case .liked: return store.tracks.filter { $0.liked_at != nil }
        case .uploads: return store.tracks.filter { $0.is_upload }
        }
    }

    var body: some View {
        NavigationStack(path: $path) {
            List {
                // Songs and albums saved to listen to later
                ListenLaterSection()

                // The account's playlists, as YouTube Music's library lists them
                if !client.playlists.isEmpty {
                    Section("Playlists") {
                        ForEach(client.playlists) { pl in
                            NavigationLink(value: PlaylistRoute(id: pl.id, title: pl.title)) {
                                PlaylistRow(title: pl.title, subtitle: pl.subtitle) {
                                    ArtworkView(url: pl.artURL, placeholder: "music.note.list", size: 48, corner: 8)
                                }
                            }
                        }
                    }
                } else if client.isSignedIn, let status = client.lastStatus {
                    Section("Playlists") {
                        Text(status).font(.subheadline).foregroundStyle(.secondary)
                    }
                }

                // Playlist folders, synced from Spotify, the Mac app or a sync snapshot
                if !store.folders.isEmpty {
                    Section("Folders") {
                        ForEach(store.folders) { folder in
                            DisclosureGroup(
                                isExpanded: Binding(
                                    get: { !folder.collapsed },
                                    set: { _ in store.toggleFolder(id: folder.id) }
                                )
                            ) {
                                ForEach(folder.playlist_ids, id: \.self) { pid in
                                    let pl = client.playlists.first(where: { $0.id == pid })
                                    NavigationLink(value: PlaylistRoute(id: pid, title: pl?.title ?? pid)) {
                                        PlaylistRow(title: pl?.title ?? pid, subtitle: pl?.subtitle) {
                                            ArtworkView(url: pl?.artURL, placeholder: "music.note.list", size: 48, corner: 8)
                                        }
                                    }
                                }
                            } label: {
                                Label {
                                    LabeledContent(folder.name, value: "\(folder.playlist_ids.count)")
                                } icon: {
                                    Image(systemName: "folder")
                                }
                            }
                            .swipeActions {
                                Button(role: .destructive) {
                                    store.deleteFolder(id: folder.id)
                                } label: {
                                    Label("Delete", systemImage: "trash")
                                }
                            }
                        }
                    }
                }

                // Playlists that fill themselves by rules, kept here and synced with the Mac
                SmartPlaylistsSection { editingSmartPlaylist = $0 }

                // Saved albums, and album lists: hand-picked, or filled by rules
                AlbumListsSection(newList: newAlbumList)

                Section {
                    Picker("Filter", selection: $filterMode) {
                        ForEach(FilterMode.allCases) { mode in
                            Text(mode.title).tag(mode)
                        }
                    }
                    .pickerStyle(.segmented)
                    .listRowSeparator(.hidden)

                    if filteredTracks.isEmpty {
                        ContentUnavailableView(
                            "No Songs",
                            systemImage: "music.note",
                            description: Text("Sign in to YouTube Music, import a Mac sync snapshot, or add audio files.")
                        )
                        .listRowSeparator(.hidden)
                    } else {
                        let tracks = filteredTracks
                        ForEach(Array(tracks.enumerated()), id: \.element.id) { idx, track in
                            SongRow(track: track)
                                .songRowActions(track.toInput()) {
                                    player.pick(tracks, startAt: idx, context: .library)
                                }
                        }
                    }
                } header: {
                    Text("Songs")
                }
            }
            .listStyle(.plain)
            .headerProminence(.increased)
            .navigationTitle("Library")
            .navigationDestination(for: PlaylistRoute.self) { route in
                PlaylistDetailView(playlistId: route.id, title: route.title)
            }
            .navigationDestination(for: AlbumsRoute.self) { route in
                switch route {
                case .saved: SavedAlbumsView()
                case .list(let id): AlbumListDetailView(listId: id)
                }
            }
            .navigationDestination(for: SmartPlaylistRoute.self) { route in
                if let playlist = store.smartPlaylists.first(where: { $0.id == route.id }) {
                    SmartPlaylistDetailView(playlist: playlist)
                } else {
                    ContentUnavailableView("Smart Playlist Deleted", systemImage: "sparkles")
                }
            }
            .navigationDestination(for: ListenLaterRoute.self) { _ in ListenLaterView() }
            .navigationDestination(for: SongListRoute.self) { SongListView(route: $0) }
            .refreshable { await client.syncLibrary(into: store) }
            .areaList()
            .toolbar {
                if client.isSyncing {
                    ToolbarItem(placement: .topBarTrailing) { ProgressView() }
                }
                ToolbarItem(placement: .topBarTrailing) {
                    Menu {
                        Button {
                            showingAudioPicker = true
                        } label: {
                            Label("Add Audio Files", systemImage: "waveform.badge.plus")
                        }
                        Button {
                            showingNewFolder = true
                        } label: {
                            Label("New Folder", systemImage: "folder.badge.plus")
                        }
                        Button {
                            editingSmartPlaylist = .new()
                        } label: {
                            Label("New Smart Playlist", systemImage: "sparkles.rectangle.stack")
                        }
                        Button {
                            newAlbumList(smart: false)
                        } label: {
                            Label("New Album List", systemImage: "square.stack.badge.plus")
                        }
                        Button {
                            newAlbumList(smart: true)
                        } label: {
                            Label("New Smart Album List", systemImage: "sparkles")
                        }
                    } label: {
                        Label("Add", systemImage: "plus")
                    }
                }
                ToolbarItem(placement: .topBarTrailing) {
                    AccountButton { showingSettings = true }
                }
            }
            .sheet(isPresented: $showingSettings) { SettingsView() }
            .sheet(item: $newSmartAlbumList) { AlbumListEditorSheet(draft: $0, isNew: true) }
            .sheet(item: $editingSmartPlaylist) { sp in
                SmartPlaylistEditorSheet(playlist: sp) { store.upsertSmartPlaylist($0) }
            }
            #if DEBUG
            .onAppear {
                if Demo.panel == "settings" { showingSettings = true }
                if ["albumlist", "albumeditor"].contains(Demo.panel), path.isEmpty,
                   let list = store.albumLists.first(where: { $0.isSmart == (Demo.panel == "albumeditor") }) {
                    path.append(AlbumsRoute.list(list.id))
                }
                if Demo.panel == "albums", path.isEmpty { path.append(AlbumsRoute.saved) }
                if Demo.panel == "smart", path.isEmpty, let sp = store.smartPlaylists.first { path.append(SmartPlaylistRoute(id: sp.id)) }
                if Demo.panel == "playlist", path.isEmpty, let pl = client.playlists.first(where: { $0.id == "PLdemo1" }) {
                    path.append(PlaylistRoute(id: pl.id, title: pl.title))
                }
            }
            #endif
            .alert("New Playlist Folder", isPresented: $showingNewFolder) {
                TextField("Folder name", text: $newFolderName)
                Button("Create") {
                    let trimmed = newFolderName.trimmingCharacters(in: .whitespacesAndNewlines)
                    if !trimmed.isEmpty {
                        store.upsertFolder(id: "folder-\(UUID().uuidString)", name: trimmed)
                        newFolderName = ""
                    }
                }
                Button("Cancel", role: .cancel) { newFolderName = "" }
            }
            .fileImporter(
                isPresented: $showingAudioPicker,
                allowedContentTypes: [.audio],
                allowsMultipleSelection: true
            ) { result in
                guard case let .success(urls) = result else { return }
                let docs = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask).first!
                    .appendingPathComponent("Uploads", isDirectory: true)
                try? FileManager.default.createDirectory(at: docs, withIntermediateDirectories: true)
                for url in urls {
                    let accessed = url.startAccessingSecurityScopedResource()
                    defer { if accessed { url.stopAccessingSecurityScopedResource() } }
                    let dest = docs.appendingPathComponent(url.lastPathComponent)
                    if !FileManager.default.fileExists(atPath: dest.path) {
                        try? FileManager.default.copyItem(at: url, to: dest)
                    }
                    let title = dest.deletingPathExtension().lastPathComponent
                    let input = TrackInputDTO(
                        video_id: dest.absoluteString,
                        title: title,
                        artist: "Local Upload",
                        album: nil,
                        duration_secs: nil,
                        art_url: nil,
                        is_upload: true
                    )
                    store.upsertTrack(input, liked: true)
                    player.analyzeLocalFile(url: dest, videoId: dest.absoluteString)
                }
            }
        }
    }
}

extension LibraryView {
    /// A manual list, named and saved, opened to add albums to; a smart one to set its rules.
    private func newAlbumList(smart: Bool) {
        if smart {
            newSmartAlbumList = .new(name: String(localized: "Smart Album List"), smart: true)
            return
        }
        let n = store.albumLists.filter { !$0.isSmart }.count + 1
        let list = AlbumListDTO.new(name: String(localized: "Album List \(n)"), smart: false)
        if store.saveAlbumList(list) { path.append(AlbumsRoute.list(list.id)) }
    }
}

/// A playlist the library opens.
struct PlaylistRoute: Hashable {
    let id: String
    let title: String
}

/// A playlist in a list: its cover, title and what it holds.
struct PlaylistRow<Cover: View>: View {
    let title: String
    var subtitle: String?
    @ViewBuilder let cover: () -> Cover

    var body: some View {
        HStack(spacing: 12) {
            cover()
            VStack(alignment: .leading, spacing: 2) {
                Text(title).font(.body).lineLimit(1)
                if let subtitle, !subtitle.isEmpty {
                    Text(subtitle).font(.subheadline).foregroundStyle(.secondary).lineLimit(1)
                }
            }
            .alignmentGuide(.listRowSeparatorLeading) { $0[.leading] }
        }
    }
}

/// Play and Shuffle, side by side, at the top of a playlist.
struct PlayShuffleButtons: View {
    let play: () -> Void
    let shuffle: () -> Void

    var body: some View {
        HStack(spacing: 12) {
            Button(action: play) {
                Label("Play", systemImage: "play.fill").frame(maxWidth: .infinity)
            }
            Button(action: shuffle) {
                Label("Shuffle", systemImage: "shuffle").frame(maxWidth: .infinity)
            }
        }
        .font(.body.weight(.semibold))
        .buttonStyle(.bordered)
        .controlSize(.large)
        .listRowSeparator(.hidden)
        .listRowInsets(EdgeInsets(top: 4, leading: 20, bottom: 12, trailing: 20))
    }
}

/// How long `tracks` play for, for a playlist's footer.
func songsSummary(_ tracks: [TrackRecordDTO]) -> String {
    let secs = tracks.reduce(0) { $0 + Int($1.duration_secs ?? 0) }
    let songs = String(localized: "\(tracks.count) songs")
    guard secs > 0 else { return songs }
    let length = Duration.seconds(secs).formatted(.units(allowed: [.hours, .minutes], width: .wide))
    return "\(songs), \(length)"
}

/// A playlist's songs, from the last sync, playable in order or shuffled.
struct PlaylistDetailView: View {
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var player: DjAudioEngine

    let playlistId: String
    let title: String

    /// Each entry, as the queue takes it: its song, and where in this playlist it is.
    private var items: [QueueItem] {
        let byId = Dictionary(store.tracks.map { ($0.video_id, $0) }, uniquingKeysWith: { a, _ in a })
        return (client.playlistEntries[playlistId] ?? []).compactMap { entry in
            byId[entry.videoId].map { QueueItem($0, from: PlaylistOrigin(playlistId: playlistId, entry: entry)) }
        }
    }

    var body: some View {
        let items = self.items
        List {
            if items.isEmpty {
                ContentUnavailableView(
                    "No Songs Yet",
                    systemImage: "music.note.list",
                    description: Text("Pull to sync this playlist from YouTube Music.")
                )
                .listRowSeparator(.hidden)
            } else {
                Section {
                    PlayShuffleButtons {
                        player.playList(items, startAt: 0, context: .playlist(playlistId, name: title))
                    } shuffle: {
                        player.playList(items.shuffled(), startAt: 0, context: .playlist(playlistId, name: title))
                    }
                    ForEach(Array(items.enumerated()), id: \.offset) { idx, item in
                        SongRow(track: item.track, origin: item.origin)
                            .songRowActions(item.track.toInput(), from: item.origin) {
                                player.pick(items, startAt: idx, context: .playlist(playlistId, name: title))
                            }
                    }
                } footer: {
                    Text(songsSummary(items.map(\.track)))
                }
            }
        }
        .listStyle(.plain)
        .navigationTitle(title)
        // Large, though layout B's area titles are inline.
        .toolbarTitleDisplayMode(.large)
        .refreshable { await client.syncLibrary(into: store) }
        .areaList()
    }
}

/// The account, and Settings: where Apple Music keeps them, at the top of Library.
struct AccountButton: View {
    @EnvironmentObject private var client: YTMClient
    let open: () -> Void

    var body: some View {
        Button(action: open) {
            Image(systemName: client.isSignedIn ? "person.crop.circle.fill" : "person.crop.circle")
        }
        .accessibilityLabel("Account and Settings")
    }
}
