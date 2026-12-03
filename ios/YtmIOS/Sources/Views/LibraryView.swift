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
                                        HStack {
                                            Image(systemName: "music.note.list")
                                                .foregroundStyle(.pink)
                                            Text(pl?.title ?? pid)
                                                .font(.subheadline)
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
            RoundedRectangle(cornerRadius: 6)
                .fill(track.is_upload ? Color.purple.opacity(0.25) : Color.secondary.opacity(0.18))
                .frame(width: 44, height: 44)
                .overlay(
                    Image(systemName: track.is_upload ? "arrow.up.circle.fill" : "music.note")
                        .foregroundStyle(track.is_upload ? .purple : .pink)
                )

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
