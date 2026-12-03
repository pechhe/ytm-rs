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

    enum FilterMode: String, CaseIterable, Identifiable {
        case all = "All"
        case liked = "Liked"
        case uploads = "Uploads"
        var id: String { rawValue }
    }

    private var filteredTracks: [TrackRecordDTO] {
        switch filterMode {
        case .all: return store.tracks
        case .liked: return store.tracks.filter { $0.liked_at != nil }
        case .uploads: return store.tracks.filter { $0.is_upload }
        }
    }

    var body: some View {
        NavigationStack {
            List {
                // The account's playlists, as YouTube Music's library lists them
                if !client.playlists.isEmpty {
                    Section("Playlists (\(client.playlists.count))") {
                        ForEach(client.playlists) { pl in
                            NavigationLink {
                                PlaylistDetailView(playlistId: pl.id, title: pl.title)
                            } label: {
                                HStack(spacing: 12) {
                                    ArtworkView(url: pl.artURL, placeholder: "music.note.list")
                                    VStack(alignment: .leading, spacing: 2) {
                                        Text(pl.title).font(.body.weight(.medium)).lineLimit(1)
                                        Text(pl.subtitle).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                                    }
                                }
                            }
                        }
                    }
                } else if client.isSignedIn, let status = client.lastStatus {
                    Section("Playlists") {
                        Text(status).font(.caption).foregroundStyle(.secondary)
                    }
                }

                // Playlist Folders Section (synced from Spotify / Mac ytm-rs / iCloud snapshot)
                Section {
                    if store.folders.isEmpty {
                        Text("No playlist folders yet. Import Spotify folders on Mac or tap + to create one.")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    } else {
                        ForEach(store.folders) { folder in
                            DisclosureGroup(
                                isExpanded: Binding(
                                    get: { !folder.collapsed },
                                    set: { _ in store.toggleFolder(id: folder.id) }
                                )
                            ) {
                                if folder.playlist_ids.isEmpty {
                                    Text("Empty folder")
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                } else {
                                    ForEach(folder.playlist_ids, id: \.self) { pid in
                                        let pl = client.playlists.first(where: { $0.id == pid })
                                        NavigationLink {
                                            PlaylistDetailView(playlistId: pid, title: pl?.title ?? pid)
                                        } label: {
                                            HStack {
                                                Image(systemName: "music.note.list")
                                                    .foregroundStyle(.pink)
                                                Text(pl?.title ?? pid)
                                                    .font(.subheadline)
                                            }
                                        }
                                    }
                                }
                            } label: {
                                Label {
                                    HStack {
                                        Text(folder.name).fontWeight(.medium)
                                        Spacer()
                                        Text("\(folder.playlist_ids.count)")
                                            .font(.caption)
                                            .foregroundStyle(.secondary)
                                    }
                                } icon: {
                                    Image(systemName: "folder.fill")
                                        .foregroundStyle(.pink)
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
                } header: {
                    HStack {
                        Text("Playlist Folders")
                        Spacer()
                        Button {
                            showingNewFolder = true
                        } label: {
                            Image(systemName: "folder.badge.plus")
                        }
                    }
                }

                // Unified Library & Uploads Section
                Section {
                    Picker("Filter", selection: $filterMode) {
                        ForEach(FilterMode.allCases) { mode in
                            Text(mode.rawValue).tag(mode)
                        }
                    }
                    .pickerStyle(.segmented)
                    .listRowInsets(EdgeInsets(top: 8, leading: 16, bottom: 8, trailing: 16))

                    if filteredTracks.isEmpty {
                        ContentUnavailableView(
                            "No Tracks Indexed",
                            systemImage: "music.note",
                            description: Text("Sign in to YouTube Music, import a Mac sync snapshot, or add local audio files.")
                        )
                    } else {
                        ForEach(Array(filteredTracks.enumerated()), id: \.element.id) { idx, track in
                            TrackRowView(track: track)
                                .contentShape(Rectangle())
                                .onTapGesture {
                                    player.playList(filteredTracks, startAt: idx)
                                }
                        }
                    }
                } header: {
                    HStack {
                        Text("Tracks (\(filteredTracks.count))")
                        Spacer()
                        if !filteredTracks.isEmpty {
                            Button("DJ Mix Play") {
                                let ordered = store.orderForDjMix(filteredTracks)
                                player.djMixEnabled = true
                                player.playList(ordered, startAt: 0)
                            }
                            .font(.caption.weight(.semibold))
                        }
                    }
                }
            }
            .navigationTitle("Library")
            .refreshable { await client.syncLibrary(into: store) }
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button {
                        showingAudioPicker = true
                    } label: {
                        Image(systemName: "plus.circle")
                    }
                    .accessibilityLabel("Add Local Audio")
                }
                if client.isSignedIn {
                    ToolbarItem(placement: .topBarLeading) {
                        Button {
                            Task { await client.syncLibrary(into: store) }
                        } label: {
                            if client.isSyncing {
                                ProgressView()
                            } else {
                                Image(systemName: "arrow.clockwise")
                            }
                        }
                    }
                }
            }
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

struct TrackRowView: View {
    let track: TrackRecordDTO

    var body: some View {
        HStack(spacing: 12) {
            ArtworkView(url: track.art_url, placeholder: track.is_upload ? "arrow.up.circle.fill" : "music.note")

            VStack(alignment: .leading, spacing: 3) {
                Text(track.title)
                    .font(.body.weight(.medium))
                    .lineLimit(1)
                HStack(spacing: 6) {
                    Text(track.artist)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                    if let bpm = track.bpm {
                        Text("\(Int(bpm.rounded())) BPM\(track.musical_key.map { " · \($0)" } ?? "")")
                            .font(.caption2.weight(.semibold))
                            .padding(.horizontal, 6)
                            .padding(.vertical, 1)
                            .background(Color.pink.opacity(0.16), in: Capsule())
                            .foregroundStyle(.pink)
                    }
                    if track.is_upload {
                        Text("Upload")
                            .font(.caption2.weight(.medium))
                            .padding(.horizontal, 6)
                            .padding(.vertical, 1)
                            .background(Color.purple.opacity(0.2), in: Capsule())
                            .foregroundStyle(.purple)
                    }
                }
            }
            Spacer()
            if track.play_count > 0 {
                Text("\(track.play_count)×")
                    .font(.caption2)
                    .foregroundStyle(.secondary)
            }
        }
        .padding(.vertical, 2)
    }
}

/// A playlist's songs, from the last sync, playable in order or as a DJ mix.
struct PlaylistDetailView: View {
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var player: DjAudioEngine

    let playlistId: String
    let title: String

    private var tracks: [TrackRecordDTO] {
        let byId = Dictionary(store.tracks.map { ($0.video_id, $0) }, uniquingKeysWith: { a, _ in a })
        return (client.playlistTrackIds[playlistId] ?? []).compactMap { byId[$0] }
    }

    var body: some View {
        let tracks = self.tracks
        List {
            if tracks.isEmpty {
                ContentUnavailableView(
                    "No Songs Yet",
                    systemImage: "music.note.list",
                    description: Text("Pull to sync this playlist from YouTube Music.")
                )
            } else {
                Section {
                    ForEach(Array(tracks.enumerated()), id: \.offset) { idx, track in
                        TrackRowView(track: track)
                            .contentShape(Rectangle())
                            .onTapGesture { player.playList(tracks, startAt: idx) }
                    }
                } header: {
                    HStack {
                        Text("\(tracks.count) songs")
                        Spacer()
                        Button("Shuffle") { player.playList(tracks.shuffled(), startAt: 0) }
                            .font(.caption.weight(.semibold))
                        Button("DJ Mix Play") {
                            player.djMixEnabled = true
                            player.playList(store.orderForDjMix(tracks), startAt: 0)
                        }
                        .font(.caption.weight(.semibold))
                    }
                }
            }
        }
        .navigationTitle(title)
        .navigationBarTitleDisplayMode(.inline)
        .refreshable { await client.syncLibrary(into: store) }
    }
}

/// A song's or playlist's cover, or a symbol while there's none.
struct ArtworkView: View {
    let url: String?
    let placeholder: String

    var body: some View {
        let box = RoundedRectangle(cornerRadius: 6)
        AsyncImage(url: url.flatMap(URL.init(string:))) { image in
            image.resizable().scaledToFill()
        } placeholder: {
            box.fill(Color.secondary.opacity(0.18))
                .overlay(Image(systemName: placeholder).foregroundStyle(.pink))
        }
        .frame(width: 44, height: 44)
        .clipShape(box)
    }
}
