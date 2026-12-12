import SwiftUI
import UniformTypeIdentifiers

/// Spotify-style Mobile Library:
/// - Four categories, with an independent offline filter.
/// - No flat "All Songs" dump — Liked Songs, Listen Later, and Uploads sit as pinned playlists
/// - Recents / A-Z sort toggle + List / Grid toggle
/// - Green downloaded badges across downloaded songs, playlists, and albums
struct LibraryView: View {
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var downloads: OfflineDownloadManager
    @Environment(\.openArtist) private var openArtist

    @State private var category: LibraryCategory = .playlists
    @State private var downloadedOnly = false
    @State private var confirmClearDownloads = false
    @State private var sortMode: LibrarySort = .custom
    @State private var gridLayout = false
    @State private var reordering = false
    @State private var showingNewFolder = false
    @State private var newFolderName = ""
    @State private var showingNewDivider = false
    @State private var newDividerLabel = ""
    @State private var editingDivider: PlaylistDividerDTO?
    @State private var editDividerLabel = ""
    @State private var expandedFolders: Set<String> = []
    @State private var showingAudioPicker = false
    @State private var path = NavigationPath()
    @State private var showingSettings = false
    @State private var newSmartAlbumList: AlbumListDTO?
    @State private var editingSmartPlaylist: SmartPlaylistDTO?

    enum LibraryCategory: String, CaseIterable, Identifiable {
        case playlists, albums, artists, labels
        var id: String { rawValue }
        var symbol: String {
            switch self {
            case .playlists: "music.note.list"
            case .albums: "square.stack.fill"
            case .artists: "music.mic"
            case .labels: "opticaldisc.fill"
            }
        }
        var title: String {
            switch self {
            case .playlists: "Playlists"
            case .albums: "Albums"
            case .artists: "Artists"
            case .labels: "Labels"
            }
        }
    }

    enum LibrarySort: String, CaseIterable {
        case custom = "Custom order"
        case recents = "Recents"
        case alphabetical = "A–Z"

        var next: LibrarySort {
            switch self {
            case .custom: .recents
            case .recents: .alphabetical
            case .alphabetical: .custom
            }
        }
    }

    private var likedCount: Int {
        if let entries = client.playlistEntries["LM"], !entries.isEmpty { return entries.count }
        return store.tracks.reduce(0) { $0 + ($1.liked_at != nil ? 1 : 0) }
    }

    private var uploadTracks: [TrackRecordDTO] {
        store.tracks.filter(\.is_upload)
    }

    private func isPinned(_ id: String) -> Bool {
        store.isPlaylistPinned(id)
    }

    private func togglePin(_ id: String) {
        store.togglePinnedPlaylist(id)
    }

    private enum UnifiedPlaylistItem: Identifiable {
        case regular(YtmPlaylistSummary)
        case smart(SmartPlaylistDTO)
        case folder(PlaylistFolderDTO)
        case divider(PlaylistDividerDTO)

        var id: String {
            switch self {
            case .regular(let p): p.id
            case .smart(let sp): sp.id
            case .folder(let f): "folder:\(f.id)"
            case .divider(let d): "divider:\(d.id)"
            }
        }
        var title: String {
            switch self {
            case .regular(let p): p.title
            case .smart(let sp): sp.name
            case .folder(let f): f.name
            case .divider(let d): d.label
            }
        }
        var isSmart: Bool {
            if case .smart = self { return true }
            return false
        }
    }

    private var pinnedPlaylistItems: [UnifiedPlaylistItem] {
        let mirrorIds = Set(store.smartPlaylists.compactMap(\.ytm_mirror_playlist_id))
        let smartTitles = Set(store.smartPlaylists.map { $0.name.lowercased() })
        let regById = Dictionary(uniqueKeysWithValues: client.playlists.filter { $0.id != "LM" && !mirrorIds.contains($0.id) && !smartTitles.contains($0.title.lowercased()) }.map { ($0.id, $0) })
        let smartById = Dictionary(uniqueKeysWithValues: store.smartPlaylists.map { ($0.id, $0) })
        var out: [UnifiedPlaylistItem] = []
        for id in store.libraryLayout.pinned_ids {
            if let sp = smartById[id] {
                out.append(.smart(sp))
            } else if let pl = regById[id] {
                out.append(.regular(pl))
            }
        }
        return out
    }

    private var unifiedPlaylists: [UnifiedPlaylistItem] {
        let mirrorIds = Set(store.smartPlaylists.compactMap(\.ytm_mirror_playlist_id))
        let smartTitles = Set(store.smartPlaylists.map { $0.name.lowercased() })
        let pinned = Set(store.libraryLayout.pinned_ids)
        let assigned = Set(store.folders.flatMap(\.playlist_ids))

        var pool: [String: UnifiedPlaylistItem] = [:]
        var defaultKeys: [String] = []

        for f in store.folders {
            let k = "folder:\(f.id)"
            defaultKeys.append(k)
            pool[k] = .folder(f)
        }
        for d in store.libraryLayout.dividers {
            let k = "divider:\(d.id)"
            defaultKeys.append(k)
            pool[k] = .divider(d)
        }
        for sp in store.smartPlaylists where !pinned.contains(sp.id) && !assigned.contains(sp.id) {
            defaultKeys.append(sp.id)
            pool[sp.id] = .smart(sp)
        }
        for pl in client.playlists where pl.id != "LM" && !mirrorIds.contains(pl.id) && !smartTitles.contains(pl.title.lowercased()) && !pinned.contains(pl.id) && !assigned.contains(pl.id) {
            defaultKeys.append(pl.id)
            pool[pl.id] = .regular(pl)
        }

        switch sortMode {
        case .custom:
            var out: [UnifiedPlaylistItem] = []
            for k in store.libraryLayout.order {
                if let item = pool.removeValue(forKey: k) { out.append(item) }
            }
            for k in defaultKeys {
                if let item = pool.removeValue(forKey: k) { out.append(item) }
            }
            return out
        case .recents:
            return defaultKeys.compactMap { pool[$0] }
        case .alphabetical:
            return defaultKeys.compactMap { pool[$0] }.sorted {
                $0.title.localizedCaseInsensitiveCompare($1.title) == .orderedAscending
            }
        }
    }

    private func playlistsInFolder(_ folder: PlaylistFolderDTO) -> [UnifiedPlaylistItem] {
        let mirrorIds = Set(store.smartPlaylists.compactMap(\.ytm_mirror_playlist_id))
        let regById = Dictionary(uniqueKeysWithValues: client.playlists.filter { $0.id != "LM" && !mirrorIds.contains($0.id) }.map { ($0.id, $0) })
        let smartById = Dictionary(uniqueKeysWithValues: store.smartPlaylists.map { ($0.id, $0) })
        return folder.playlist_ids.compactMap { id in
            if let sp = smartById[id] { return .smart(sp) }
            if let pl = regById[id] { return .regular(pl) }
            return nil
        }
    }

    private func playlistHasDownloads(_ id: String) -> Bool {
        if downloads.isCollectionDownloaded(id) || downloads.isCollectionDownloading(id) { return true }
        if id == "LM" {
            return store.tracks.contains { $0.liked_at != nil && downloads.isDownloaded($0.video_id) }
        }
        if id == "listen-later" {
            return downloads.autoDownloadListenLater || store.listenLater.contains { item in
                item.kind == .song ? downloads.isDownloaded(item.item_id) : item.tracks.contains { downloads.isDownloaded($0.video_id) }
            }
        }
        if id == "uploads" {
            return uploadTracks.contains { downloads.isDownloaded($0.video_id) }
        }
        if let entries = client.playlistEntries[id] {
            return entries.contains { downloads.isDownloaded($0.videoId) }
        }
        return false
    }

    private var filteredPinnedPlaylists: [UnifiedPlaylistItem] {
        guard downloadedOnly else { return pinnedPlaylistItems }
        return pinnedPlaylistItems.filter { item in
            switch item {
            case .regular(let pl): playlistHasDownloads(pl.id)
            case .smart(let sp): downloads.isCollectionDownloaded(sp.id)
            case .folder, .divider: false
            }
        }
    }

    private var filteredUnifiedPlaylists: [UnifiedPlaylistItem] {
        guard downloadedOnly else { return unifiedPlaylists }
        return unifiedPlaylists.filter { item in
            switch item {
            case .regular(let pl): playlistHasDownloads(pl.id)
            case .smart(let sp): downloads.isCollectionDownloaded(sp.id)
            case .folder, .divider: false
            }
        }
    }

    private var sortedAlbums: [SavedAlbumDTO] {
        var saved = store.savedAlbums.filter { $0.saved_at != nil }
        if downloadedOnly {
            saved = saved.filter { downloads.isCollectionDownloaded("album:\($0.browse_id)") }
        }
        switch sortMode {
        case .custom, .recents: return saved.sorted { ($0.saved_at ?? 0) > ($1.saved_at ?? 0) }
        case .alphabetical: return saved.sorted { $0.title.localizedCaseInsensitiveCompare($1.title) == .orderedAscending }
        }
    }

    private var libraryArtists: [PreferredArtistDTO] {
        var base = store.localHome.preferred_artists
        if downloadedOnly {
            let dlArtists = Set(downloads.tracks.values.map { $0.artist.lowercased() })
            base = base.filter { a in dlArtists.contains { $0.contains(a.name.lowercased()) } }
        }
        switch sortMode {
        case .custom, .recents: return base
        case .alphabetical: return base.sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
        }
    }

    private var sortedLabels: [SavedLabelDTO] {
        var labels = store.savedLabels
        if category == .labels, downloadedOnly {
            let offline = OfflineLabelIndex(downloads.tracks.values)
            labels = labels.filter { label in
                LabelCatalog.shared.pages[label.id]?.releases.contains(where: offline.contains) == true
            }
        }
        switch sortMode {
        case .custom, .recents: return labels
        case .alphabetical: return labels.sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
        }
    }

    var body: some View {
        NavigationStack(path: $path) {
            VStack(spacing: 0) {
                libraryTopHeader
                filterBar
                Divider().opacity(0.25)
                categoryBody
            }
            .playingAmbientBackground(intensity: 0.36)
            .toolbar(.hidden, for: .navigationBar)
            .navigationDestination(for: PlaylistRoute.self) { route in
                PlaylistDetailView(playlistId: route.id, title: route.title)
            }
            .navigationDestination(for: SpecialPlaylistRoute.self) { route in
                SpecialPlaylistDetailView(kind: route)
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
            .navigationDestination(for: LabelHitDTO.self) { LabelDetailView(hit: $0, offlineOnly: downloadedOnly) }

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
                        let fid = "folder-\(UUID().uuidString)"
                        store.upsertFolder(id: fid, name: trimmed)
                        var next = store.libraryLayout
                        let key = "folder:\(fid)"
                        if !next.order.contains(key) { next.order.append(key) }
                        store.saveLibraryLayout(next)
                        newFolderName = ""
                    }
                }
                Button("Cancel", role: .cancel) { newFolderName = "" }
            }
            .alert("New Divider / Group", isPresented: $showingNewDivider) {
                TextField("Group label (optional)", text: $newDividerLabel)
                Button("Create") {
                    store.upsertDivider(label: newDividerLabel)
                    newDividerLabel = ""
                }
                Button("Cancel", role: .cancel) { newDividerLabel = "" }
            }
            .alert("Rename Divider / Group", isPresented: Binding(
                get: { editingDivider != nil },
                set: { if !$0 { editingDivider = nil } }
            )) {
                TextField("Group label (blank = line)", text: $editDividerLabel)
                Button("Save") {
                    if let d = editingDivider {
                        store.upsertDivider(id: d.id, label: editDividerLabel)
                    }
                    editingDivider = nil
                }
                Button("Cancel", role: .cancel) { editingDivider = nil }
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

    // MARK: - Top Header + Filter Chips + Sort/Grid Strip

    private var libraryTopHeader: some View {
        HStack(spacing: 12) {
            CometTitle(asset: "Library", label: "Library")
            Spacer()
            if client.isSyncing {
                ProgressView().controlSize(.small)
            }
            Menu {
                Button { showingNewFolder = true } label: {
                    Label("New Folder", systemImage: "folder.badge.plus")
                }
                Button { editingSmartPlaylist = .new() } label: {
                    Label("New Smart Playlist", systemImage: "sparkles.rectangle.stack")
                }
                Button { newAlbumList(smart: false) } label: {
                    Label("New Album List", systemImage: "square.stack.badge.plus")
                }
                Button { newAlbumList(smart: true) } label: {
                    Label("New Smart Album List", systemImage: "sparkles")
                }
                Divider()
                Button { showingNewDivider = true } label: {
                    Label("New Divider / Group", systemImage: "minus")
                }
                Button { showingAudioPicker = true } label: {
                    Label("Import Audio Files", systemImage: "waveform.badge.plus")
                }
            } label: {
                Image(systemName: "plus")
                    .font(.title3.weight(.semibold))
                    .foregroundStyle(.primary)
                    .frame(width: 44, height: 44)
                    .contentShape(Rectangle())
            }
            AccountButton { showingSettings = true }
        }
        .padding(.horizontal, 16)
        .padding(.top, 6)
        .padding(.bottom, 4)
    }

    private var filterBar: some View {
        VStack(spacing: 4) {
            HStack(spacing: 4) {
                ForEach(LibraryCategory.allCases) { cat in
                    let selected = category == cat
                    Button {
                        Haptics.selection()
                        withAnimation(.easeInOut(duration: 0.16)) {
                            category = cat
                            reordering = false
                        }
                    } label: {
                        VStack(spacing: 4) {
                            Image(systemName: cat.symbol).font(.body.weight(.medium))
                            Text(cat.title).font(.caption.weight(.semibold)).lineLimit(1).minimumScaleFactor(0.8)
                        }
                        .dynamicTypeSize(...DynamicTypeSize.xxLarge)
                        .frame(maxWidth: .infinity, minHeight: 50)
                        .background(selected ? Color.primary : Color.clear, in: RoundedRectangle(cornerRadius: 14))
                        .foregroundStyle(selected ? Color(uiColor: .systemBackground) : .primary)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(cat.title)
                    .accessibilityAddTraits(selected ? .isSelected : [])
                }
            }
            .padding(4)
            .background(Color.primary.opacity(0.055), in: RoundedRectangle(cornerRadius: 18))
            .padding(.horizontal, 16)

            if downloadedOnly {
                HStack(spacing: 8) {
                    Text("\(downloads.downloadedIds.count) songs offline · \(downloads.formattedStorageSize)")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    Spacer()
                    if !downloads.downloadedIds.isEmpty {
                        Button("Clear all", role: .destructive) { confirmClearDownloads = true }
                            .font(.footnote.weight(.semibold))
                            .confirmationDialog("Remove all downloads from this iPhone?", isPresented: $confirmClearDownloads, titleVisibility: .visible) {
                                Button("Remove All Downloads", role: .destructive) {
                                    downloads.clearAllDownloads()
                                    client.notice = "Cleared offline downloads"
                                }
                            }
                    }
                }
                .padding(.horizontal, 16)
            }

            HStack {
                Button {
                    Haptics.selection()
                    sortMode = category == .playlists ? sortMode.next : (sortMode == .alphabetical ? .recents : .alphabetical)
                } label: {
                    HStack(spacing: 6) {
                        Image(systemName: "arrow.up.arrow.down")
                            .font(.footnote.weight(.semibold))
                        Text(category != .playlists && sortMode == .custom ? LibrarySort.recents.rawValue : sortMode.rawValue)
                            .font(.footnote.weight(.semibold))
                    }
                    .foregroundStyle(Color.primary.opacity(0.84))
                    .frame(minWidth: 44, minHeight: 44)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)

                Spacer(minLength: 0)
                Button {
                    Haptics.selection()
                    withAnimation(.easeInOut(duration: 0.16)) {
                        reordering = false
                        downloadedOnly.toggle()
                    }
                } label: {
                    Image(systemName: downloadedOnly ? "arrow.down.circle.fill" : "arrow.down.circle")
                        .font(.title3.weight(.medium))
                        .foregroundStyle(downloadedOnly ? DownloadedBadge.green : .primary)
                        .frame(width: 44, height: 44)
                        .background(downloadedOnly ? DownloadedBadge.green.opacity(0.12) : .clear, in: Circle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Downloaded only")
                .accessibilityAddTraits(downloadedOnly ? .isSelected : [])

                if category == .playlists && !gridLayout && !downloadedOnly {
                    Button {
                        withAnimation(.easeInOut(duration: 0.16)) {
                            if !reordering { sortMode = .custom }
                            reordering.toggle()
                        }
                    } label: {
                        Text(reordering ? "Done" : "Reorder")
                            .font(.footnote.weight(.semibold))
                            .foregroundStyle(Color.primary.opacity(0.84))
                            .frame(minWidth: 44, minHeight: 44)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .padding(.trailing, 10)
                }

                if category == .playlists || category == .albums {
                    Button {
                        withAnimation(.easeInOut(duration: 0.16)) {
                            reordering = false
                            gridLayout.toggle()
                        }
                    } label: {
                        Image(systemName: gridLayout ? "list.bullet" : "square.grid.2x2")
                            .font(.subheadline)
                            .foregroundStyle(Color.primary.opacity(0.84))
                            .frame(minWidth: 44, minHeight: 44)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(gridLayout ? "List view" : "Grid view")
                }
            }
            .padding(.horizontal, 16)
        }
        .padding(.top, 6)
    }

    @ViewBuilder private var categoryBody: some View {
        switch category {
        case .playlists: playlistsContent
        case .albums: albumsContent
        case .artists: artistsContent
        case .labels: labelsContent
        }
    }

    // MARK: - Playlists (Default, Spotify-style)

    @ViewBuilder private var playlistsContent: some View {
        if gridLayout {
            ScrollView {
                LazyVGrid(columns: [GridItem(.flexible(), spacing: 14), GridItem(.flexible(), spacing: 14)], spacing: 18) {
                    NavigationLink(value: SpecialPlaylistRoute.liked) {
                        GridTile(title: "Liked Songs", subtitle: "\(likedCount) songs", pinned: true, downloaded: downloads.isCollectionDownloaded("LM")) {
                            LikedTileArtwork(size: 160, corner: 12)
                        }
                    }
                    .buttonStyle(.plain)

                    NavigationLink(value: ListenLaterRoute()) {
                        GridTile(
                            title: "Listen Later",
                            subtitle: store.listenLaterUnlistenedCount > 0 ? "\(store.listenLaterUnlistenedCount) to listen" : "Up to date",
                            pinned: true,
                            downloaded: false
                        ) {
                            ListenLaterTileArtwork(size: 160, corner: 12)
                        }
                    }
                    .buttonStyle(.plain)

                    ForEach(pinnedPlaylistItems + unifiedPlaylists) { item in
                        switch item {
                        case .regular(let pl):
                            NavigationLink(value: PlaylistRoute(id: pl.id, title: pl.title)) {
                                GridTile(title: pl.title, subtitle: pl.subtitle.isEmpty ? "Playlist" : pl.subtitle, pinned: isPinned(pl.id), downloaded: downloads.isCollectionDownloaded(pl.id)) {
                                    ArtworkView(url: pl.artURL, placeholder: "music.note.list", size: 160, corner: 12)
                                }
                            }
                            .buttonStyle(.plain)
                            .contextMenu { playlistContextMenu(item) }
                        case .smart(let sp):
                            let preview = store.smartPlaylistPreviews[sp.id]
                            NavigationLink(value: SmartPlaylistRoute(id: sp.id)) {
                                GridTile(title: sp.name, subtitle: preview.map { "\($0.count) songs" } ?? "Smart playlist", pinned: isPinned(sp.id), downloaded: false) {
                                    if let preview, !preview.covers.isEmpty {
                                        MosaicArtwork(urls: preview.covers, size: 160, corner: 12)
                                    } else {
                                        ZStack {
                                            RoundedRectangle(cornerRadius: 12, style: .continuous)
                                                .fill(Color.accentColor.opacity(0.16))
                                            Image(systemName: "sparkles").font(.largeTitle).foregroundStyle(Color.accentColor)
                                        }
                                        .frame(width: 160, height: 160)
                                    }
                                }
                            }
                            .buttonStyle(.plain)
                            .contextMenu { playlistContextMenu(item) }
                        case .folder, .divider:
                            EmptyView()
                        }
                    }
                }
                .padding(16)
            }
            .refreshable { await client.syncLibrary(into: store) }
            .areaList()
        } else {
            List {
                // Pinned special playlists: Liked Songs, Listen Later, and Uploads & Grabs
                if !downloadedOnly || playlistHasDownloads("LM") {
                    NavigationLink(value: SpecialPlaylistRoute.liked) {
                        LibraryRow(
                            title: "Liked Songs",
                            subtitle: "Playlist • \(likedCount) songs",
                            pinned: true,
                            isSmart: false,
                            downloaded: downloads.isCollectionDownloaded("LM"),
                            downloading: downloads.isCollectionDownloading("LM")
                        ) {
                            LikedTileArtwork(size: 46, corner: 7)
                        }
                    }
                    .listRowInsets(EdgeInsets(top: 5, leading: 16, bottom: 5, trailing: 16))
                    .listRowSeparator(.hidden)
                    .listRowBackground(Color.clear)
                }

                if !downloadedOnly || playlistHasDownloads("listen-later") {
                    NavigationLink(value: ListenLaterRoute()) {
                        let count = store.listenLaterUnlistenedCount
                        LibraryRow(
                            title: "Listen Later",
                            subtitle: count > 0 ? "Queue • \(count) to listen" : "Queue • Up to date",
                            pinned: true,
                            isSmart: false,
                            downloaded: downloads.autoDownloadListenLater || downloads.isCollectionDownloaded("listen-later"),
                            downloading: downloads.isCollectionDownloading("listen-later")
                        ) {
                            ListenLaterTileArtwork(size: 46, corner: 7)
                        }
                    }
                    .listRowInsets(EdgeInsets(top: 5, leading: 16, bottom: 5, trailing: 16))
                    .listRowSeparator(.hidden)
                    .listRowBackground(Color.clear)
                }

                if !uploadTracks.isEmpty && (!downloadedOnly || playlistHasDownloads("uploads")) {
                    NavigationLink(value: SpecialPlaylistRoute.uploads) {
                        LibraryRow(
                            title: "Uploads & Grabs",
                            subtitle: "Playlist • \(uploadTracks.count) tracks",
                            pinned: true,
                            isSmart: false,
                            downloaded: downloads.isCollectionDownloaded("uploads"),
                            downloading: downloads.isCollectionDownloading("uploads")
                        ) {
                            UploadsTileArtwork(size: 46, corner: 7)
                        }
                    }
                    .listRowInsets(EdgeInsets(top: 5, leading: 16, bottom: 5, trailing: 16))
                    .listRowSeparator(.hidden)
                    .listRowBackground(Color.clear)
                }

                // Synced Pinned Playlists (Mac <-> iOS)
                ForEach(filteredPinnedPlaylists) { item in
                    playlistItemRow(item, pinned: true)
                        .contextMenu { playlistContextMenu(item) }
                }

                // Unified Reorderable Playlists, Smart Playlists, Folders, and First-Class Dividers!
                ForEach(filteredUnifiedPlaylists) { item in
                    switch item {
                    case .regular, .smart:
                        playlistItemRow(item, pinned: false)
                            .contextMenu { playlistContextMenu(item) }
                    case .divider(let div):
                        Group {
                            if div.label.isEmpty {
                                Rectangle()
                                    .fill(Color.secondary.opacity(0.25))
                                    .frame(height: 1)
                                    .padding(.vertical, 8)
                            } else {
                                HStack(spacing: 8) {
                                    Text(div.label)
                                        .font(.caption.weight(.semibold))
                                        .foregroundStyle(.secondary)
                                    Rectangle()
                                        .fill(Color.secondary.opacity(0.2))
                                        .frame(height: 1)
                                }
                                .padding(.top, 10)
                                .padding(.bottom, 4)
                            }
                        }
                        .listRowInsets(EdgeInsets(top: 2, leading: 16, bottom: 2, trailing: 16))
                        .listRowSeparator(.hidden)
                        .listRowBackground(Color.clear)
                        .contextMenu {
                            Button {
                                editingDivider = div
                                editDividerLabel = div.label
                            } label: {
                                Label("Rename Divider", systemImage: "pencil")
                            }
                            Button(role: .destructive) {
                                store.deleteDivider(id: div.id)
                            } label: {
                                Label("Delete Divider", systemImage: "trash")
                            }
                        }
                    case .folder(let folder):
                        let isOpen = expandedFolders.contains(folder.id)
                        Button {
                            withAnimation(.easeInOut(duration: 0.16)) {
                                if isOpen { expandedFolders.remove(folder.id) } else { expandedFolders.insert(folder.id) }
                            }
                        } label: {
                            HStack(spacing: 12) {
                                Text(folder.name)
                                    .font(.subheadline.weight(.semibold))
                                    .foregroundStyle(.primary)
                                    .lineLimit(1)
                                Spacer()
                                Image(systemName: isOpen ? "chevron.down" : "chevron.right")
                                    .font(.caption.weight(.semibold))
                                    .foregroundStyle(.secondary)
                            }
                            .padding(.vertical, 6)
                        }
                        .buttonStyle(.plain)
                        .listRowInsets(EdgeInsets(top: 4, leading: 16, bottom: 4, trailing: 16))
                        .listRowSeparator(.hidden)
                        .listRowBackground(Color.clear)
                        .contextMenu {
                            Button {
                                let cleanLabel = folder.name.allSatisfy { $0 == "~" || $0 == "-" || $0 == "─" || $0.isWhitespace } ? "" : folder.name
                                store.deleteFolder(id: folder.id)
                                store.upsertDivider(label: cleanLabel)
                            } label: {
                                Label("Convert to Divider", systemImage: "minus")
                            }
                            Button(role: .destructive) {
                                store.deleteFolder(id: folder.id)
                            } label: {
                                Label("Delete Folder", systemImage: "trash")
                            }
                        }

                        if isOpen && !reordering {
                            ForEach(playlistsInFolder(folder)) { child in
                                playlistItemRow(child, pinned: false)
                                    .padding(.leading, 14)
                                    .contextMenu { playlistContextMenu(child) }
                            }
                        }
                    }
                }
                .onMove { from, to in
                    var keys = unifiedPlaylists.map(\.id)
                    keys.move(fromOffsets: from, toOffset: to)
                    var next = store.libraryLayout
                    next.order = keys
                    store.saveLibraryLayout(next)
                }
            }
            .listStyle(.plain)
            .environment(\.editMode, .constant(reordering ? .active : .inactive))
            .refreshable { await client.syncLibrary(into: store) }
            .areaList()
        }
    }

    // MARK: - Albums (Clean transparent Spotify-style list & grid over ambient backdrop)

    @ViewBuilder private var albumsContent: some View {
        ScrollView {
            if gridLayout {
                if sortedAlbums.isEmpty {
                    ContentUnavailableView(
                        downloadedOnly ? "No Downloaded Albums" : "No Saved Albums",
                        systemImage: "opticaldisc",
                        description: Text(downloadedOnly ? "Download an album to listen offline." : "Save albums from Search or Home to see them here.")
                    )
                    .padding(.top, 48)
                } else {
                    LazyVGrid(columns: [GridItem(.flexible(), spacing: 14), GridItem(.flexible(), spacing: 14)], spacing: 18) {
                        ForEach(sortedAlbums) { album in
                            NavigationLink(value: albumSongsRoute(album)) {
                                GridTile(
                                    title: album.title,
                                    subtitle: album.artist,
                                    pinned: false,
                                    downloaded: downloads.isCollectionDownloaded("album:\(album.browse_id)")
                                ) {
                                    ArtworkView(url: album.art_url, placeholder: "opticaldisc", size: 160, corner: 10)
                                }
                            }
                            .buttonStyle(.plain)
                        }
                    }
                    .padding(.horizontal, 16)
                    .padding(.top, 4)
                    .padding(.bottom, 100)
                }
            } else {
                LazyVStack(alignment: .leading, spacing: 2) {
                    if !downloadedOnly && !store.albumLists.isEmpty {
                        Text("ALBUM LISTS")
                            .font(.caption.weight(.semibold))
                            .foregroundStyle(.secondary)
                            .padding(.horizontal, 16)
                            .padding(.top, 4)
                            .padding(.bottom, 4)
                        ForEach(store.albumLists) { list in
                            NavigationLink(value: AlbumsRoute.list(list.id)) {
                                LibraryRow(
                                    title: list.name,
                                    subtitle: list.isSmart ? "Smart Album List" : "Album List",
                                    pinned: false,
                                    isSmart: list.isSmart,
                                    downloaded: false,
                                    downloading: false
                                ) {
                                    ZStack {
                                        RoundedRectangle(cornerRadius: 7, style: .continuous)
                                            .fill(LinearGradient(colors: [Color.accentColor.opacity(0.32), Color.white.opacity(0.08)], startPoint: .topLeading, endPoint: .bottomTrailing))
                                            .frame(width: 46, height: 46)
                                        Image(systemName: list.isSmart ? "sparkles" : "square.stack")
                                            .font(.subheadline.weight(.semibold))
                                            .foregroundStyle(.white)
                                    }
                                }
                                .padding(.horizontal, 16)
                                .padding(.vertical, 5)
                            }
                            .buttonStyle(.plain)
                        }
                        if !sortedAlbums.isEmpty {
                            Text("SAVED ALBUMS")
                                .font(.caption.weight(.semibold))
                                .foregroundStyle(.secondary)
                                .padding(.horizontal, 16)
                                .padding(.top, 14)
                                .padding(.bottom, 4)
                        }
                    }

                    if sortedAlbums.isEmpty {
                        ContentUnavailableView(
                            downloadedOnly ? "No Downloaded Albums" : "No Saved Albums",
                            systemImage: "opticaldisc",
                            description: Text(downloadedOnly ? "Download an album to listen offline." : "Save albums from Search or Home to see them here.")
                        )
                        .padding(.top, 48)
                    } else {
                        ForEach(sortedAlbums) { album in
                            NavigationLink(value: albumSongsRoute(album)) {
                                LibraryRow(
                                    title: album.title,
                                    subtitle: ["Album", album.artist, album.year.map(String.init)].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " • "),
                                    pinned: false,
                                    downloaded: downloads.isCollectionDownloaded("album:\(album.browse_id)"),
                                    downloading: downloads.isCollectionDownloading("album:\(album.browse_id)")
                                ) {
                                    ArtworkView(url: album.art_url, placeholder: "opticaldisc", size: 46, corner: 7)
                                }
                                .padding(.horizontal, 16)
                                .padding(.vertical, 5)
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }
                .padding(.bottom, 100)
            }
        }
        .refreshable { await client.syncLibrary(into: store) }
        .areaList()
    }

    // MARK: - Artists (Clean transparent Spotify-style rows & circular avatars)

    private func artistArtworkURL(for name: String) -> String? {
        let lower = name.lowercased()
        return store.tracks.first(where: { $0.artist.lowercased().contains(lower) && $0.art_url != nil })?.art_url
    }

    @ViewBuilder private var artistsContent: some View {
        ScrollView {
            if libraryArtists.isEmpty {
                ContentUnavailableView(
                    downloadedOnly ? "No Downloaded Artists" : "No Artists Yet",
                    systemImage: "music.mic",
                    description: Text(downloadedOnly ? "Downloaded tracks will group their artists here." : "Artists you listen to and like will appear here.")
                )
                .padding(.top, 48)
            } else if gridLayout {
                LazyVGrid(columns: [GridItem(.flexible(), spacing: 14), GridItem(.flexible(), spacing: 14)], spacing: 18) {
                    ForEach(libraryArtists, id: \.name) { artist in
                        Button {
                            Haptics.tap()
                            if let openArtist {
                                openArtist(ArtistRoute(browseId: artist.artist_id ?? "", name: artist.name))
                            }
                        } label: {
                            VStack(spacing: 8) {
                                ArtworkView(url: artistArtworkURL(for: artist.name), placeholder: "music.mic", size: 150, corner: 75)
                                Text(artist.name)
                                    .font(.subheadline.weight(.semibold))
                                    .foregroundStyle(.primary)
                                    .lineLimit(1)
                            }
                        }
                        .buttonStyle(.plain)
                    }
                }
                .padding(.horizontal, 16)
                .padding(.top, 6)
                .padding(.bottom, 100)
            } else {
                LazyVStack(alignment: .leading, spacing: 2) {
                    ForEach(libraryArtists, id: \.name) { artist in
                        Button {
                            Haptics.tap()
                            if let openArtist {
                                openArtist(ArtistRoute(browseId: artist.artist_id ?? "", name: artist.name))
                            }
                        } label: {
                            LibraryRow(
                                title: artist.name,
                                subtitle: "Artist",
                                pinned: false,
                                downloaded: false,
                                downloading: false
                            ) {
                                ArtworkView(url: artistArtworkURL(for: artist.name), placeholder: "music.mic", size: 46, corner: 23)
                            }
                            .padding(.horizontal, 16)
                            .padding(.vertical, 5)
                        }
                        .buttonStyle(.plain)
                    }
                }
                .padding(.bottom, 100)
            }
        }
        .areaList()
    }

    // MARK: - Followed Record Labels (Clean transparent Spotify-style vinyl rows)

    @ViewBuilder private var labelsContent: some View {
        ScrollView {
            let labels = sortedLabels
            if labels.isEmpty {
                ContentUnavailableView(
                    downloadedOnly ? "No Downloaded Releases" : "No Followed Labels",
                    systemImage: "opticaldisc",
                    description: Text(downloadedOnly ? "No downloads match releases in your saved catalogs." : "Search for a record label and tap Follow Label to keep it here.")
                )
                .padding(.top, 48)
            } else {
                LazyVStack(alignment: .leading, spacing: 2) {
                    ForEach(labels) { saved in
                        let hit = saved.toHit()
                        NavigationLink(value: hit) {
                            LibraryRow(
                                title: hit.name,
                                subtitle: hit.subtitle,
                                pinned: false,
                                downloaded: downloadedOnly,
                                downloading: false
                            ) {
                                ArtworkView(url: LabelCatalog.shared.pages[hit.id]?.artwork, placeholder: "opticaldisc", size: 56, corner: 8)
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .contentShape(Rectangle())
                            .task(id: hit.id) { await LabelCatalog.shared.load(hit.id, cacheOnly: downloadedOnly) }
                            .padding(.horizontal, 16)
                            .padding(.vertical, 5)
                        }
                        .buttonStyle(.plain)
                        .contextMenu {
                            Button(role: .destructive) {
                                Haptics.warning()
                                store.removeSavedLabel(saved.id)
                            } label: {
                                Label("Unfollow Label", systemImage: "trash")
                            }
                        }
                    }
                }
                .padding(.bottom, 100)
            }
        }
        .areaList()
        .task(id: downloadedOnly) {
            if downloadedOnly {
                for label in store.savedLabels { await LabelCatalog.shared.load(label.id, cacheOnly: true) }
            }
        }
    }

    // MARK: - Downloaded (Offline)

    @ViewBuilder private var downloadedContent: some View {
        let downloadedTracks: [TrackRecordDTO] = downloads.tracks.values
            .sorted { $0.downloadedAt > $1.downloadedAt }
            .map { meta in
                store.tracksById[meta.videoId] ?? TrackRecordDTO(queued: TrackInputDTO(
                    video_id: meta.videoId,
                    title: meta.title,
                    artist: meta.artist,
                    album: meta.album,
                    duration_secs: meta.durationSecs,
                    art_url: meta.artURL,
                    is_upload: false
                ))
            }
        let downloadedCols = downloads.collections.values.sorted { $0.updatedAt > $1.updatedAt }

        List {
            if downloadedTracks.isEmpty && downloadedCols.isEmpty {
                ContentUnavailableView(
                    "No Downloads Yet",
                    systemImage: "arrow.down.circle",
                    description: Text("Download songs, albums, or playlists to listen offline without an internet connection.")
                )
                .listRowSeparator(.hidden)
            } else {
                Section {
                    HStack {
                        VStack(alignment: .leading, spacing: 2) {
                            Text("\(downloadedTracks.count) songs ready offline")
                                .font(.subheadline.weight(.semibold))
                            Text(downloads.formattedStorageSize)
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                        Spacer()
                        Button("Remove All", role: .destructive) {
                            downloads.clearAllDownloads()
                        }
                        .font(.caption.weight(.semibold))
                    }
                }

                if !downloadedCols.isEmpty {
                    Section("Downloaded Playlists & Albums") {
                        ForEach(downloadedCols) { col in
                            let progress = downloads.collectionProgress[col.id]
                            LibraryRow(
                                title: col.title,
                                subtitle: progress.map { "Downloading \($0.done)/\($0.total)…" } ?? "\(col.kind.capitalized) • \(col.trackIds.count) tracks",
                                pinned: false,
                                downloaded: downloads.isCollectionDownloaded(col.id),
                                downloading: progress != nil
                            ) {
                                ArtworkView(url: col.artURL, placeholder: col.kind == "album" ? "opticaldisc" : "music.note.list", size: 54, corner: 8)
                            }
                            .swipeActions(edge: .trailing) {
                                Button(role: .destructive) {
                                    downloads.removeCollection(col.id)
                                } label: {
                                    Label("Remove", systemImage: "trash")
                                }
                            }
                        }
                    }
                }

                if !downloadedTracks.isEmpty {
                    Section("Downloaded Songs") {
                        PlayShuffleButtons {
                            player.playList(downloadedTracks, startAt: 0, context: .named("Downloaded"))
                        } shuffle: {
                            player.playList(downloadedTracks.shuffled(), startAt: 0, context: .named("Downloaded"))
                        }
                        ForEach(Array(downloadedTracks.enumerated()), id: \.element.id) { idx, track in
                            SongRow(track: track)
                                .songRowActions(track.toInput()) {
                                    player.pick(downloadedTracks, startAt: idx, context: .named("Downloaded"))
                                }
                        }
                    }
                }
            }
        }
        .listStyle(.plain)
        .areaList()
    }
}

extension LibraryView {
    @ViewBuilder
    private func playlistItemRow(_ item: UnifiedPlaylistItem, pinned: Bool) -> some View {
        switch item {
        case .regular(let pl):
            NavigationLink(value: PlaylistRoute(id: pl.id, title: pl.title)) {
                LibraryRow(
                    title: pl.title,
                    subtitle: pl.subtitle.isEmpty ? "Playlist" : pl.subtitle,
                    pinned: pinned,
                    isSmart: false,
                    downloaded: downloads.isCollectionDownloaded(pl.id),
                    downloading: downloads.isCollectionDownloading(pl.id)
                ) {
                    ArtworkView(url: pl.artURL, placeholder: "music.note.list", size: 44, corner: 7)
                }
            }
            .listRowInsets(EdgeInsets(top: 5, leading: 16, bottom: 5, trailing: 16))
            .listRowSeparator(.hidden)
            .listRowBackground(Color.clear)
        case .smart(let sp):
            let preview = store.smartPlaylistPreviews[sp.id]
            NavigationLink(value: SmartPlaylistRoute(id: sp.id)) {
                LibraryRow(
                    title: sp.name,
                    subtitle: preview.map { "Playlist • \($0.count) songs" } ?? "Playlist",
                    pinned: pinned,
                    isSmart: true,
                    downloaded: false,
                    downloading: false
                ) {
                    if let preview, !preview.covers.isEmpty {
                        MosaicArtwork(urls: preview.covers, size: 44, corner: 7)
                    } else {
                        ZStack {
                            RoundedRectangle(cornerRadius: 7, style: .continuous)
                                .fill(Color.accentColor.opacity(0.15))
                                .frame(width: 44, height: 44)
                            Image(systemName: "sparkles")
                                .font(.body)
                                .foregroundStyle(Color.accentColor)
                        }
                    }
                }
            }
            .listRowInsets(EdgeInsets(top: 5, leading: 16, bottom: 5, trailing: 16))
            .listRowSeparator(.hidden)
            .listRowBackground(Color.clear)
            .swipeActions(edge: .trailing) {
                Button(role: .destructive) { store.deleteSmartPlaylist(id: sp.id) } label: {
                    Label("Delete", systemImage: "trash")
                }
                Button { editingSmartPlaylist = sp } label: {
                    Label("Edit", systemImage: "pencil")
                }
                .tint(.indigo)
            }
        case .folder, .divider:
            EmptyView()
        }
    }

    @ViewBuilder
    private func playlistContextMenu(_ item: UnifiedPlaylistItem) -> some View {
        Button {
            togglePin(item.id)
        } label: {
            Label(isPinned(item.id) ? "Unpin Playlist" : "Pin Playlist", systemImage: isPinned(item.id) ? "pin.slash" : "pin")
        }

        switch item {
        case .regular(let pl):
            let tracks = (client.playlistEntries[pl.id] ?? []).compactMap { store.tracksById[$0.videoId] }
            if !tracks.isEmpty {
                Button {
                    player.playList(tracks, startAt: 0, context: .playlist(pl.id, name: pl.title))
                } label: {
                    Label("Play", systemImage: "play.fill")
                }
                Button {
                    player.playList(tracks.shuffled(), startAt: 0, context: .playlist(pl.id, name: pl.title))
                } label: {
                    Label("Shuffle", systemImage: "shuffle")
                }
                let isDone = downloads.isCollectionDownloaded(pl.id)
                Button(role: isDone ? .destructive : nil) {
                    if isDone {
                        downloads.removeCollection(pl.id)
                    } else {
                        downloads.downloadCollection(
                            id: pl.id,
                            title: pl.title,
                            kind: "playlist",
                            artURL: pl.artURL,
                            tracks: tracks.map { $0.toInput() },
                            client: client
                        )
                    }
                } label: {
                    Label(isDone ? "Remove Download" : "Download", systemImage: isDone ? "arrow.down.circle.fill" : "arrow.down.circle")
                }
            }
        case .smart(let sp):
            Button {
                Task {
                    let tracks = await store.evaluateSmartPlaylistAsync(sp, djOrder: false, accountScope: client.smartPlaylistAccountScope)
                    if !tracks.isEmpty {
                        player.playList(tracks, startAt: 0, context: .smartPlaylist(sp.id, name: sp.name))
                    }
                }
            } label: {
                Label("Play", systemImage: "play.fill")
            }
            Button {
                editingSmartPlaylist = sp
            } label: {
                Label("Edit Smart Rules", systemImage: "slider.horizontal.3")
            }
            Divider()
            Button(role: .destructive) {
                store.deleteSmartPlaylist(id: sp.id)
            } label: {
                Label("Delete Playlist", systemImage: "trash")
            }
        case .folder, .divider:
            EmptyView()
        }
    }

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

// MARK: - Supporting Views & Routes

enum SpecialPlaylistRoute: Hashable {
    case liked
    case uploads
}

struct SpecialPlaylistDetailView: View {
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var downloads: OfflineDownloadManager
    let kind: SpecialPlaylistRoute

    @State private var coverScroll = CoverScroll()
    @State private var showMixControls = false

    private var title: String {
        switch kind {
        case .liked: "Liked Songs"
        case .uploads: "Uploads & Grabs"
        }
    }

    private var colId: String {
        switch kind {
        case .liked: "LM"
        case .uploads: "uploads"
        }
    }

    private var tracks: [TrackRecordDTO] {
        switch kind {
        case .liked:
            if let entries = client.playlistEntries["LM"], !entries.isEmpty {
                return entries.compactMap { store.tracksById[$0.videoId] }
            }
            return store.tracks.filter { $0.liked_at != nil }.sorted { ($0.liked_at ?? 0) > ($1.liked_at ?? 0) }
        case .uploads:
            return store.tracks.filter(\.is_upload).sorted { $0.first_seen_at > $1.first_seen_at }
        }
    }

    var body: some View {
        let list = tracks
        let isDone = downloads.isCollectionDownloaded(colId)
        let progress = downloads.collectionProgress[colId]
        let djOn = store.isDjPlaylist(colId)

        ScrollView {
            LazyVStack(spacing: 0) {
                Group {
                    if kind == .liked {
                        LikedTileArtwork(size: 200, corner: 12)
                    } else {
                        UploadsTileArtwork(size: 200, corner: 12)
                    }
                }
                .shadow(color: .black.opacity(0.45), radius: 18, y: 8)
                .visualEffect { content, geo in
                    let collapse = max(0, -geo.frame(in: .named("sp-scroll")).minY)
                    return content
                        .scaleEffect(max(0.65, 1.0 - collapse / 360.0))
                        .opacity(max(0.0, 1.0 - collapse / 170.0))
                }
                .frame(maxWidth: .infinity, minHeight: 212, alignment: .top)

                VStack(alignment: .leading, spacing: 8) {
                    Text(title)
                        .font(.title2.bold())
                    Text(songsSummary(list))
                        .font(.footnote)
                        .foregroundStyle(Color.primary.opacity(0.76))

                    HStack(spacing: 14) {
                        Button {
                            if progress != nil {
                                downloads.cancelCollection(colId)
                            } else if isDone {
                                downloads.removeCollection(colId)
                                client.notice = "Removed offline download"
                            } else {
                                downloads.downloadCollection(
                                    id: colId,
                                    title: title,
                                    kind: "playlist",
                                    artURL: list.first?.art_url,
                                    tracks: list.map { $0.toInput() },
                                    client: client
                                )
                                client.notice = "Downloading \(title)…"
                            }
                        } label: {
                            if let p = progress {
                                Text("\(p.done)/\(p.total)")
                                    .font(.caption2.monospacedDigit())
                                    .padding(.horizontal, 8)
                                    .padding(.vertical, 6)
                                    .background(Color.secondary.opacity(0.18), in: Capsule())
                            } else if isDone {
                                DownloadedBadge(size: 22)
                            } else {
                                Image(systemName: "arrow.down.circle")
                                    .font(.title3)
                                    .foregroundStyle(.secondary)
                            }
                        }
                        .buttonStyle(.plain)
                        .disabled(list.isEmpty)

                        Button {
                            Haptics.medium()
                            store.toggleDjPlaylist(colId)
                            let nowOn = store.isDjPlaylist(colId)
                            if nowOn {
                                player.djMixEnabled = true
                                player.djAutoMode = true
                                client.notice = "Auto DJ on for this playlist"
                            } else {
                                client.notice = "Auto DJ off for this playlist"
                            }
                        } label: {
                            HStack(spacing: 5) {
                                Image(systemName: "opticaldisc.fill").font(.caption.weight(.semibold))
                                Text("DJ Mix").font(.caption.weight(.semibold))
                            }
                            .padding(.horizontal, 11)
                            .padding(.vertical, 6)
                            .background(djOn ? Color.pink.opacity(0.24) : Color.secondary.opacity(0.16), in: Capsule())
                            .foregroundStyle(djOn ? Color.pink : .primary)
                        }
                        .buttonStyle(.plain)

                        Spacer()

                        Button {
                            if djOn { player.djMixEnabled = true }
                            player.playList(list.shuffled(), startAt: 0, context: .playlist(colId, name: title))
                        } label: {
                            Image(systemName: "shuffle")
                                .font(.title3.weight(.semibold))
                                .foregroundStyle(.secondary)
                                .frame(width: 36, height: 36)
                        }
                        .buttonStyle(.plain)
                        .disabled(list.isEmpty)

                        Button {
                            if djOn { player.djMixEnabled = true }
                            player.playList(list, startAt: 0, context: .playlist(colId, name: title))
                        } label: {
                            Image(systemName: "play.fill")
                                .font(.body.weight(.bold))
                                .foregroundStyle(.white)
                                .frame(width: 44, height: 44)
                                .background(Color.accentColor, in: Circle())
                        }
                        .buttonStyle(.plain)
                        .disabled(list.isEmpty)
                    }
                    .padding(.top, 2)
                }
                .padding(.horizontal, 16)
                .padding(.bottom, 12)

                if list.isEmpty {
                    ContentUnavailableView(
                        kind == .liked ? "No Liked Songs Yet" : "No Uploads Yet",
                        systemImage: kind == .liked ? "heart" : "arrow.up.circle",
                        description: Text(kind == .liked ? "Songs you like appear here." : "Tracks grabbed or uploaded to Peach Music appear here.")
                    )
                    .padding(.top, 24)
                } else {
                    ForEach(Array(list.enumerated()), id: \.element.id) { idx, track in
                        SongRow(track: track)
                            .padding(.horizontal, 16)
                            .padding(.vertical, 3)
                            .contentShape(Rectangle())
                            .songRowActions(track.toInput()) {
                                if djOn { player.djMixEnabled = true }
                                return player.pick(list, startAt: idx, context: .playlist(colId, name: title))
                            }
                    }
                }
            }
            .padding(.bottom, 96)
            .onGeometryChange(for: CGFloat.self) { geo in
                geo.frame(in: .named("sp-scroll")).minY
            } action: { minY in
                coverScroll.update(minY: minY)
            }
        }
        .coordinateSpace(name: "sp-scroll")
        .artworkAmbientBackground(
            artURL: nil,
            fallback: kind == .liked ? Color(red: 0.34, green: 0.28, blue: 0.78) : Color(red: 0.72, green: 0.32, blue: 0.24),
            intensity: 0.52
        )
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .principal) {
                coverScroll.title(Text(title))
            }
        }
        .sheet(isPresented: $showMixControls) {
            PlaylistDjMixSheet(playlistId: colId, title: title)
                .presentationDetents([.medium])
        }
        .refreshable { await client.syncLibrary(into: store) }
    }
}

private struct LibraryRow<Cover: View>: View {
    @Environment(\.dynamicTypeSize) private var typeSize
    let title: String
    let subtitle: String
    let pinned: Bool
    var isSmart: Bool = false
    let downloaded: Bool
    let downloading: Bool
    @ViewBuilder let cover: () -> Cover

    var body: some View {
        HStack(spacing: 12) {
            cover()
            VStack(alignment: .leading, spacing: 2) {
                Text(title).font(.subheadline.weight(.semibold)).lineLimit(typeSize.isAccessibilitySize ? 2 : 1)
                HStack(spacing: 5) {
                    if pinned {
                        Image(systemName: "pin.fill")
                            .font(.system(size: 10))
                            .foregroundStyle(DownloadedBadge.green)
                    }
                    if isSmart {
                        Image(systemName: "sparkles")
                            .font(.system(size: 11, weight: .semibold))
                            .foregroundStyle(Color.accentColor)
                    }
                    if downloaded {
                        DownloadedBadge(size: 12)
                    } else if downloading {
                        ProgressView().controlSize(.mini)
                    }
                    Text(subtitle)
                        .font(.footnote)
                        .foregroundStyle(Color.primary.opacity(0.76))
                        .lineLimit(typeSize.isAccessibilitySize ? 2 : 1)
                }
            }
            .alignmentGuide(.listRowSeparatorLeading) { $0[.leading] }
        }
    }
}

private struct GridTile<Cover: View>: View {
    @Environment(\.dynamicTypeSize) private var typeSize
    let title: String
    let subtitle: String
    let pinned: Bool
    let downloaded: Bool
    @ViewBuilder let cover: () -> Cover

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            cover()
                .frame(maxWidth: .infinity)
                .aspectRatio(1, contentMode: .fit)
                .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
            Text(title).font(.subheadline.weight(.semibold)).lineLimit(typeSize.isAccessibilitySize ? 2 : 1)
            HStack(spacing: 4) {
                if pinned {
                    Image(systemName: "pin.fill")
                        .font(.system(size: 10))
                        .foregroundStyle(DownloadedBadge.green)
                }
                if downloaded {
                    DownloadedBadge(size: 11)
                }
                Text(subtitle).font(.footnote).foregroundStyle(Color.primary.opacity(0.76)).lineLimit(typeSize.isAccessibilitySize ? 2 : 1)
            }
        }
    }
}

private struct LikedTileArtwork: View {
    let size: CGFloat
    let corner: CGFloat

    var body: some View {
        ZStack {
            RoundedRectangle(cornerRadius: corner, style: .continuous)
                .fill(LinearGradient(colors: [Color(red: 0.32, green: 0.24, blue: 0.92), Color(red: 0.65, green: 0.80, blue: 0.88)], startPoint: .topLeading, endPoint: .bottomTrailing))
            Image(systemName: "heart.fill")
                .font(.system(size: size * 0.42, weight: .semibold))
                .foregroundStyle(.white)
        }
        .frame(width: size, height: size)
    }
}

struct ListenLaterTileArtwork: View {
    @AppStorage(Comet.retro) private var retro = true
    let size: CGFloat
    let corner: CGFloat

    var body: some View {
        if retro, let image = Comet.image("ListenLater-symbol") {
            Image(uiImage: image).resizable().frame(width: size, height: size)
                .clipShape(RoundedRectangle(cornerRadius: corner)).accessibilityHidden(true)
        } else {
            ZStack {
                RoundedRectangle(cornerRadius: corner, style: .continuous)
                    .fill(LinearGradient(colors: [Color.orange, Color.pink], startPoint: .topLeading, endPoint: .bottomTrailing))
                Image(systemName: "checklist")
                    .font(.system(size: size * 0.40, weight: .semibold))
                    .foregroundStyle(.white)
            }
            .frame(width: size, height: size)
        }
    }
}

private struct UploadsTileArtwork: View {
    let size: CGFloat
    let corner: CGFloat

    var body: some View {
        ZStack {
            RoundedRectangle(cornerRadius: corner, style: .continuous)
                .fill(LinearGradient(colors: [Color.teal, Color.blue], startPoint: .topLeading, endPoint: .bottomTrailing))
            Image(systemName: "arrow.up.circle.fill")
                .font(.system(size: size * 0.42, weight: .semibold))
                .foregroundStyle(.white)
        }
        .frame(width: size, height: size)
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
func songsSummary(_ tracks: some Collection<TrackRecordDTO>) -> String {
    let secs = tracks.reduce(0) { $0 + Int($1.duration_secs ?? 0) }
    let songs = String(localized: "\(tracks.count) songs")
    guard secs > 0 else { return songs }
    let length = Duration.seconds(secs).formatted(.units(allowed: [.hours, .minutes], width: .wide))
    return "\(songs), \(length)"
}

/// A playlist's songs, from the last sync, playable in order or shuffled, with offline download support.
struct PlaylistDetailView: View {
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var downloads: OfflineDownloadManager

    let playlistId: String
    let title: String

    @State private var coverScroll = CoverScroll()
    @State private var showMixControls = false

    private typealias Row = (track: TrackRecordDTO, origin: PlaylistOrigin)

    // Queue identity belongs to a play action, not a render. Keep duplicate
    // songs distinct by retaining each playlist entry alongside its track.
    private var items: [Row] {
        (client.playlistEntries[playlistId] ?? []).compactMap { entry in
            store.tracksById[entry.videoId].map { ($0, PlaylistOrigin(playlistId: playlistId, entry: entry)) }
        }
    }

    private func queue(_ rows: [Row]) -> [QueueItem] {
        rows.map { QueueItem($0.track, from: $0.origin) }
    }

    private var isDjMix: Bool {
        store.isDjPlaylist(playlistId)
    }

    private var playlistArtURL: String? {
        client.playlists.first(where: { $0.id == playlistId })?.artURL
    }

    private func coverURLs(for items: [Row]) -> [String] {
        var urls: [String] = []
        var seen = Set<String>()
        for item in items {
            if let u = item.track.art_url, !u.isEmpty, seen.insert(u).inserted {
                urls.append(u)
                if urls.count >= 4 { break }
            }
        }
        return urls
    }

    var body: some View {
        let items = self.items
        let playlistArtURL = self.playlistArtURL.flatMap { $0.isEmpty ? nil : $0 }
        let coverURLs = playlistArtURL == nil ? coverURLs(for: items) : []
        let isDone = downloads.isCollectionDownloaded(playlistId)
        let progress = downloads.collectionProgress[playlistId]
        let djOn = isDjMix

        ScrollView {
            LazyVStack(spacing: 0) {
                Group {
                    if let art = playlistArtURL {
                        ArtworkView(url: Artwork.url(art, px: 544)?.absoluteString ?? art, placeholder: "music.note.list", size: 210, corner: 10)
                    } else if coverURLs.count >= 4 {
                        MosaicArtwork(urls: coverURLs, size: 210, corner: 10)
                    } else {
                        ArtworkView(url: coverURLs.first, placeholder: "music.note.list", size: 210, corner: 10)
                    }
                }
                .shadow(color: .black.opacity(0.45), radius: 18, y: 8)
                .visualEffect { content, geo in
                    let collapse = max(0, -geo.frame(in: .named("pl-scroll")).minY)
                    return content
                        .scaleEffect(max(0.65, 1.0 - collapse / 360.0))
                        .opacity(max(0.0, 1.0 - collapse / 170.0))
                }
                .frame(maxWidth: .infinity, minHeight: 222, alignment: .top)

                VStack(alignment: .leading, spacing: 8) {
                    Text(title)
                        .font(.title2.bold())
                        .lineLimit(2)

                    Text(songsSummary(items.lazy.map(\.track)))
                        .font(.footnote)
                        .foregroundStyle(Color.primary.opacity(0.76))

                    HStack(spacing: 14) {
                        Button {
                            if progress != nil {
                                downloads.cancelCollection(playlistId)
                            } else if isDone {
                                downloads.removeCollection(playlistId)
                                client.notice = "Removed playlist download"
                            } else {
                                let art = client.playlists.first(where: { $0.id == playlistId })?.artURL
                                downloads.downloadCollection(
                                    id: playlistId,
                                    title: title,
                                    kind: "playlist",
                                    artURL: art,
                                    tracks: items.map { $0.track.toInput() },
                                    client: client
                                )
                                client.notice = "Downloading \(title)…"
                            }
                        } label: {
                            if let p = progress {
                                Text("\(p.done)/\(p.total)")
                                    .font(.caption2.monospacedDigit())
                                    .padding(.horizontal, 8)
                                    .padding(.vertical, 6)
                                    .background(Color.secondary.opacity(0.18), in: Capsule())
                            } else if isDone {
                                DownloadedBadge(size: 22)
                            } else {
                                Image(systemName: "arrow.down.circle")
                                    .font(.title3)
                                    .foregroundStyle(.secondary)
                            }
                        }
                        .buttonStyle(.plain)
                        .disabled(items.isEmpty)

                        Button {
                            Haptics.medium()
                            store.toggleDjPlaylist(playlistId)
                            let nowOn = store.isDjPlaylist(playlistId)
                            if nowOn {
                                player.djMixEnabled = true
                                player.djAutoMode = true
                                client.notice = "Auto DJ on for this playlist"
                            } else {
                                client.notice = "Auto DJ off for this playlist"
                            }
                        } label: {
                            HStack(spacing: 5) {
                                Image(systemName: "opticaldisc.fill")
                                    .font(.caption.weight(.semibold))
                                Text("DJ Mix")
                                    .font(.caption.weight(.semibold))
                            }
                            .padding(.horizontal, 11)
                            .padding(.vertical, 6)
                            .background(djOn ? Color.pink.opacity(0.24) : Color.secondary.opacity(0.16), in: Capsule())
                            .foregroundStyle(djOn ? Color.pink : .primary)
                        }
                        .buttonStyle(.plain)

                        if djOn {
                            Button { showMixControls = true } label: {
                                Image(systemName: "slider.horizontal.3")
                                    .font(.subheadline.weight(.semibold))
                                    .foregroundStyle(Color.pink)
                                    .frame(width: 30, height: 30)
                                    .background(Color.pink.opacity(0.14), in: Circle())
                            }
                            .buttonStyle(.plain)
                            .accessibilityLabel("Mix controls")
                        }

                        Spacer()

                        Button {
                            if djOn { player.djMixEnabled = true }
                            player.playList(queue(items).shuffled(), startAt: 0, context: .playlist(playlistId, name: title))
                        } label: {
                            Image(systemName: "shuffle")
                                .font(.title3.weight(.semibold))
                                .foregroundStyle(.secondary)
                                .frame(width: 36, height: 36)
                        }
                        .buttonStyle(.plain)
                        .disabled(items.isEmpty)

                        Button {
                            if djOn { player.djMixEnabled = true }
                            player.playList(queue(items), startAt: 0, context: .playlist(playlistId, name: title))
                        } label: {
                            Image(systemName: "play.fill")
                                .font(.body.weight(.bold))
                                .foregroundStyle(.white)
                                .frame(width: 44, height: 44)
                                .background(Color.accentColor, in: Circle())
                        }
                        .buttonStyle(.plain)
                        .disabled(items.isEmpty)
                    }
                    .padding(.top, 2)
                }
                .padding(.horizontal, 16)
                .padding(.bottom, 12)

                if items.isEmpty {
                    ContentUnavailableView(
                        "No Songs Yet",
                        systemImage: "music.note.list",
                        description: Text("Pull to sync this playlist from YouTube Music.")
                    )
                    .padding(.top, 24)
                } else {
                    ForEach(items.indices, id: \.self) { idx in
                        let item = items[idx]
                        SongRow(track: item.track, origin: item.origin)
                            .padding(.horizontal, 16)
                            .padding(.vertical, 3)
                            .contentShape(Rectangle())
                            .songRowActions(item.track.toInput(), from: item.origin) {
                                if djOn { player.djMixEnabled = true }
                                return player.pick(queue(items), startAt: idx, context: .playlist(playlistId, name: title))
                            }
                    }
                }
            }
            .padding(.bottom, 96)
            .onGeometryChange(for: CGFloat.self) { geo in
                geo.frame(in: .named("pl-scroll")).minY
            } action: { minY in
                coverScroll.update(minY: minY)
            }
        }
        .coordinateSpace(name: "pl-scroll")
        .artworkAmbientBackground(
            artURL: playlistArtURL ?? coverURLs.first,
            intensity: 0.52
        )
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .principal) {
                coverScroll.title(Text(title))
            }
        }
        .sheet(isPresented: $showMixControls) {
            PlaylistDjMixSheet(playlistId: playlistId, title: title)
                .presentationDetents([.medium])
        }
        .refreshable { await client.syncLibrary(into: store) }
    }
}

private struct PlaylistDjMixSheet: View {
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var player: DjAudioEngine
    @Environment(\.dismiss) private var dismiss
    let playlistId: String
    let title: String

    var body: some View {
        NavigationStack {
            List {
                Section {
                    Toggle("DJ Mix for \(title)", isOn: Binding(
                        get: { store.isDjPlaylist(playlistId) },
                        set: { on in
                            if on != store.isDjPlaylist(playlistId) {
                                store.toggleDjPlaylist(playlistId)
                            }
                            if on { player.djMixEnabled = true }
                        }
                    ))
                    Toggle("Session DJ Mixing", isOn: $player.djMixEnabled)
                } footer: {
                    Text("Synced automatically between your iPhone and Mac. When on, tracks beat-match and blend seamlessly using the transition preset below.")
                }

                Section("Transition Style") {
                    Picker("Preset", selection: $player.djPreset) {
                        ForEach(DjPreset.allCases) { preset in
                            Text(preset.shortLabel).tag(preset)
                        }
                    }
                    .pickerStyle(.segmented)
                }

                if let plan = player.activeTransitionPlan {
                    Section("Next Transition") {
                        LabeledContent("Length", value: "\(plan.spec.bars) bars (\(String(format: "%.1fs", plan.len_ms / 1000)))")
                        LabeledContent("Entry Cue", value: String(format: "%.1fs", plan.mix_in_ms / 1000))
                        LabeledContent("Beatmatch", value: plan.spec.beatmatch ? "On" : "Off")
                    }
                }
            }
            .navigationTitle("DJ Mix Controls")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button("Done") { dismiss() }
                }
            }
        }
    }
}

/// The account, and Settings: where Apple Music keeps them, at the top of Library.
struct AccountButton: View {
    @EnvironmentObject private var client: YTMClient
    let open: () -> Void

    var body: some View {
        Button(action: open) {
            Image(systemName: client.isSignedIn ? "person.crop.circle.fill" : "person.crop.circle")
                .frame(minWidth: 44, minHeight: 44)
                .contentShape(Rectangle())
        }
        .accessibilityLabel("Account and Settings")
    }
}
