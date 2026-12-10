import SwiftUI

/// A smart playlist Library opens, by its id: what it is when it opens, edits and all.
struct SmartPlaylistRoute: Hashable {
    let id: String
}

/// Library's Smart Playlists: each one, with its first songs' covers and how many match
/// (the store's previews, worked out off the main thread), opening its songs; a swipe
/// edits it or deletes it.
struct SmartPlaylistsSection: View {
    @EnvironmentObject private var store: YtmCoreStore
    let edit: (SmartPlaylistDTO) -> Void

    var body: some View {
        Section {
            if store.smartPlaylists.isEmpty {
                Button {
                    edit(.new())
                } label: {
                    PlaylistRow(title: String(localized: "New Smart Playlist"), subtitle: String(localized: "Fills itself by rules")) {
                        Image(systemName: "sparkles")
                            .font(.title3)
                            .foregroundStyle(.tint)
                            .frame(width: 48, height: 48)
                            .background(.fill.tertiary, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                    }
                }
                .buttonStyle(.plain)
            }
            ForEach(store.smartPlaylists) { sp in
                // Worked out off the main thread; until then, the name alone.
                let preview = store.smartPlaylistPreviews[sp.id]
                NavigationLink(value: SmartPlaylistRoute(id: sp.id)) {
                    PlaylistRow(title: sp.name, subtitle: preview.map { String(localized: "\($0.count) songs") }) {
                        MosaicArtwork(urls: preview?.covers ?? [])
                    }
                }
                .swipeActions {
                    Button(role: .destructive) {
                        store.deleteSmartPlaylist(id: sp.id)
                    } label: {
                        Label("Delete", systemImage: "trash")
                    }
                    Button {
                        edit(sp)
                    } label: {
                        Label("Edit", systemImage: "slider.horizontal.3")
                    }
                    .tint(.blue)
                }
            }
        } header: {
            HStack {
                Text("Smart Playlists")
                Spacer()
                Button { edit(.new()) } label: {
                    Image(systemName: "plus.circle").font(.title3)
                }
                .accessibilityLabel("New Smart Playlist")
            }
        }
    }
}

extension SmartPlaylistDTO {
    /// A new smart playlist, as the editor opens it: the songs liked in the last 30 days.
    static func new() -> SmartPlaylistDTO {
        let now = Int64(Date().timeIntervalSince1970)
        return SmartPlaylistDTO(
            id: "smart-\(UUID().uuidString)",
            name: String(localized: "New Smart Playlist"),
            match_all: true,
            rules: [SmartRuleNodeDTO(SmartRuleDTO(field: "LikedDate", op: "InLastDays", value: "30"))],
            sort_by: "LikedDate",
            sort_desc: true,
            limit: 100,
            ytm_mirror_playlist_id: nil,
            created_at: now,
            updated_at: now
        )
    }
}

struct SmartPlaylistDetailView: View {
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var player: DjAudioEngine
    let playlist: SmartPlaylistDTO
    @State private var matches: [TrackRecordDTO] = []

    var body: some View {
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
        .task(id: "\(playlist.id)-\(playlist.updated_at)-\(store.tracks.count)-\(client.smartPlaylistAccountScope ?? "")") {
            matches = await store.evaluateSmartPlaylistAsync(playlist, djOrder: false, accountScope: client.smartPlaylistAccountScope)
        }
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
