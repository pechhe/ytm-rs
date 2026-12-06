import SwiftUI
import UniformTypeIdentifiers

struct JsonSyncDocument: FileDocument {
    static var readableContentTypes: [UTType] { [.json] }
    var text: String

    init(text: String) { self.text = text }
    init(configuration: ReadConfiguration) throws {
        if let data = configuration.file.regularFileContents,
           let str = String(data: data, encoding: .utf8) {
            text = str
        } else {
            text = "{}"
        }
    }
    func fileWrapper(configuration: WriteConfiguration) throws -> FileWrapper {
        FileWrapper(regularFileWithContents: Data(text.utf8))
    }
}

struct SmartPlaylistsView: View {
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var player: DjAudioEngine

    @State private var editingPlaylist: SmartPlaylistDTO?
    @State private var showingSyncImporter = false
    @State private var showingSyncExporter = false
    @State private var exportDoc: JsonSyncDocument?

    var body: some View {
        NavigationStack {
            List {
                Section {
                    ForEach(store.smartPlaylists) { sp in
                        let matches = store.evaluateSmartPlaylist(sp, djOrder: false, accountScope: client.smartPlaylistAccountScope)
                        NavigationLink {
                            SmartPlaylistDetailView(playlist: sp)
                        } label: {
                            PlaylistRow(title: sp.name, subtitle: String(localized: "\(matches.count) songs")) {
                                MosaicArtwork(urls: MosaicArtwork.covers(matches))
                            }
                        }
                        .swipeActions {
                            Button(role: .destructive) {
                                store.deleteSmartPlaylist(id: sp.id)
                            } label: {
                                Label("Delete", systemImage: "trash")
                            }
                            Button {
                                editingPlaylist = sp
                            } label: {
                                Label("Edit", systemImage: "slider.horizontal.3")
                            }
                            .tint(.blue)
                        }
                    }
                }
            }
            .listStyle(.plain)
            .overlay {
                if store.smartPlaylists.isEmpty {
                    ContentUnavailableView("No Smart Playlists", systemImage: "sparkles", description: Text("Tap + to make a playlist that fills itself by rules."))
                }
            }
            .navigationTitle("Smart Playlists")
            .areaList()
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Menu {
                        Button {
                            if let json = store.exportSyncSnapshotJSON() {
                                exportDoc = JsonSyncDocument(text: json)
                                showingSyncExporter = true
                            }
                        } label: {
                            Label("Export Sync Snapshot", systemImage: "square.and.arrow.up")
                        }
                        Button {
                            showingSyncImporter = true
                        } label: {
                            Label("Import Mac Sync Snapshot", systemImage: "square.and.arrow.down")
                        }
                    } label: {
                        Label("Sync with Mac", systemImage: "arrow.triangle.2.circlepath")
                    }
                }
                ToolbarItem(placement: .topBarTrailing) {
                    Button {
                        let now = Int64(Date().timeIntervalSince1970)
                        editingPlaylist = SmartPlaylistDTO(
                            id: "smart-\(UUID().uuidString)",
                            name: "New Smart Playlist",
                            match_all: true,
                            rules: [SmartRuleNodeDTO(SmartRuleDTO(field: "LikedDate", op: "InLastDays", value: "30"))],
                            sort_by: "LikedDate",
                            sort_desc: true,
                            limit: 100,
                            ytm_mirror_playlist_id: nil,
                            created_at: now,
                            updated_at: now
                        )
                    } label: {
                        Label("New Smart Playlist", systemImage: "plus")
                    }
                }
            }
            .sheet(item: $editingPlaylist) { sp in
                SmartPlaylistEditorSheet(playlist: sp) { saved in
                    store.upsertSmartPlaylist(saved)
                }
            }
            .fileExporter(
                isPresented: $showingSyncExporter,
                document: exportDoc,
                contentType: .json,
                defaultFilename: "ytm-rs-sync.json"
            ) { result in
                if case .success = result {
                    client.notice = String(localized: "Exported sync snapshot")
                }
            }
            .fileImporter(
                isPresented: $showingSyncImporter,
                allowedContentTypes: [.json],
                allowsMultipleSelection: false
            ) { result in
                guard case let .success(urls) = result, let url = urls.first else { return }
                let accessed = url.startAccessingSecurityScopedResource()
                defer { if accessed { url.stopAccessingSecurityScopedResource() } }
                if let json = try? String(contentsOf: url, encoding: .utf8) {
                    let count = store.mergeSyncSnapshotJSON(json)
                    client.notice = count >= 0 ? String(localized: "Merged \(count) songs from the Mac snapshot") : String(localized: "That file isn’t a sync snapshot")
                }
            }
        }
    }
}

struct SmartPlaylistDetailView: View {
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var player: DjAudioEngine
    let playlist: SmartPlaylistDTO

    var body: some View {
        let matches = store.evaluateSmartPlaylist(playlist, djOrder: false, accountScope: client.smartPlaylistAccountScope)
        List {
            if matches.isEmpty {
                ContentUnavailableView("No Matches", systemImage: "sparkles", description: Text("No songs match these rules yet."))
                    .listRowSeparator(.hidden)
            } else {
                Section {
                    PlayShuffleButtons {
                        player.playList(matches, startAt: 0, context: .smartPlaylist(playlist.id, name: playlist.name))
                    } shuffle: {
                        player.playList(matches.shuffled(), startAt: 0, context: .smartPlaylist(playlist.id, name: playlist.name))
                    }
                    ForEach(Array(matches.enumerated()), id: \.element.id) { idx, track in
                        SongRow(track: track)
                            .songRowActions(track.toInput()) {
                                player.pick(matches, startAt: idx, context: .smartPlaylist(playlist.id, name: playlist.name))
                            }
                    }
                } footer: {
                    Text(songsSummary(matches))
                }
            }
        }
        .listStyle(.plain)
        .navigationTitle(playlist.name)
        // Large, though layout B's area titles are inline.
        .toolbarTitleDisplayMode(.large)
        .areaList()
    }
}

struct SmartPlaylistEditorSheet: View {
    @Environment(\.dismiss) private var dismiss
    @State var draft: SmartPlaylistDTO
    let onSave: (SmartPlaylistDTO) -> Void

    private let fields = ["LikedDate", "PlayCount", "SkipCount", "LastPlayed", "Artist", "Album", "Title", "Bpm", "MusicalKey", "Energy", "Bass", "ReleaseYear", "DurationSecs", "IsUpload"]
    private let ops = ["InLastDays", "NotInLastDays", "Between", "After", "Before", "IsSet", "IsNotSet", "GreaterOrEqual", "LessOrEqual", "Equals", "Contains", "NotContains", "HarmonicCompatible", "IsTrue", "IsFalse"]

    init(playlist: SmartPlaylistDTO, onSave: @escaping (SmartPlaylistDTO) -> Void) {
        _draft = State(initialValue: playlist)
        self.onSave = onSave
    }

    var body: some View {
        NavigationStack {
            Form {
                Section("Playlist") {
                    TextField("Name", text: $draft.name)
                    Toggle("Match ALL rules (AND)", isOn: $draft.match_all)
                }

                Section("Rules") {
                    ForEach(draft.rules.indices, id: \.self) { idx in
                        if let rule = Binding($draft.rules[idx].rule) {
                            VStack(alignment: .leading, spacing: 8) {
                                Picker("Field", selection: rule.field) {
                                    if !fields.contains(rule.wrappedValue.field) { Text(rule.wrappedValue.field).tag(rule.wrappedValue.field) }
                                    ForEach(fields, id: \.self) { Text($0).tag($0) }
                                }
                                .onChange(of: rule.wrappedValue.field) { old, new in
                                    // Sound levels take their own operator and values.
                                    if SoundLevelPicker.fields.contains(new) {
                                        rule.wrappedValue.op = "IsAnyOf"
                                        rule.wrappedValue.value = "high"
                                        rule.wrappedValue.value2 = ""
                                    } else if SoundLevelPicker.fields.contains(old) {
                                        rule.wrappedValue.op = "Equals"
                                        rule.wrappedValue.value = ""
                                    }
                                }
                                if SoundLevelPicker.fields.contains(rule.wrappedValue.field) {
                                    SoundLevelPicker(field: rule.wrappedValue.field, value: rule.value)
                                } else {
                                    Picker("Operator", selection: rule.op) {
                                        if !ops.contains(rule.wrappedValue.op) { Text(rule.wrappedValue.op).tag(rule.wrappedValue.op) }
                                        ForEach(ops, id: \.self) { Text($0).tag($0) }
                                    }
                                    TextField("Value (e.g. 30, 2025-06-01, 120, 8A)", text: rule.value)
                                    if rule.wrappedValue.op == "Between" {
                                        TextField("End value (e.g. 2025-08-31, 132)", text: rule.value2)
                                    }
                                }
                            }
                        } else if let group = draft.rules[idx].group {
                            Label("Rule group (\(group.rules.count) items)", systemImage: "folder")
                        } else {
                            Label("Unsupported rule", systemImage: "questionmark.circle")
                        }
                    }
                    .onDelete { draft.rules.remove(atOffsets: $0) }

                    Button {
                        draft.rules.append(SmartRuleNodeDTO(SmartRuleDTO(field: "LikedDate", op: "InLastDays", value: "30")))
                    } label: {
                        Label("Add Rule", systemImage: "plus.circle")
                    }
                }
            }
            .navigationTitle("Edit Smart Playlist")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") {
                        draft.updated_at = Int64(Date().timeIntervalSince1970)
                        onSave(draft)
                        dismiss()
                    }
                }
            }
        }
    }
}

/// An Energy or Bass rule's levels (ytm-core's `SoundLevel`): any of low, medium and
/// high, at least one.
struct SoundLevelPicker: View {
    static let fields: Set<String> = ["Energy", "Bass"]
    private static let levels = ["low", "medium", "high"]
    let field: String
    @Binding var value: String

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                ForEach(Self.levels, id: \.self) { level in
                    Toggle(label(level), isOn: chosen(level))
                        .toggleStyle(.button)
                }
            }
            Text("From the song’s sound, once it’s been analyzed for DJ mixing. Songs not yet analyzed don’t match.")
                .font(.footnote)
                .foregroundStyle(.secondary)
        }
    }

    private var selected: [String] {
        value.split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces).lowercased() }.filter(Self.levels.contains)
    }

    private func chosen(_ level: String) -> Binding<Bool> {
        Binding {
            selected.contains(level)
        } set: { on in
            let set = selected.filter { $0 != level } + (on ? [level] : [])
            guard !set.isEmpty else { return }
            value = Self.levels.filter(set.contains).joined(separator: ",")
        }
    }

    private func label(_ level: String) -> LocalizedStringKey {
        switch (field, level) {
        case ("Bass", "low"): return "Light"
        case ("Bass", "high"): return "Heavy"
        case (_, "low"): return "Low"
        case (_, "high"): return "High"
        default: return "Medium"
        }
    }
}
