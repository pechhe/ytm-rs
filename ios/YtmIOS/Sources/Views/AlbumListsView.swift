import SwiftUI

/// Where Library's albums go: the saved albums, or an album list by its id.
enum AlbumsRoute: Hashable {
    case saved
    case list(String)
}

/// A saved album's songs, from its page, as an artist's release opens.
func albumSongsRoute(_ album: SavedAlbumDTO) -> SongListRoute {
    let release = YtmRelease(id: album.browse_id, title: album.title, kind: "Album", year: album.year.map(Int.init),
                             artURL: album.art_url, playlistId: nil, explicit: false)
    let line = [String(localized: "Album"), album.year.map { String($0) }, album.artist].compactMap { $0 }.joined(separator: " · ")
    return SongListRoute(title: album.title, source: .release(release, artist: album.artist, artistId: ""), artURL: album.art_url, subtitle: line)
}

/// Library's Albums: each album list, then the saved albums.
struct AlbumListsSection: View {
    @EnvironmentObject private var store: YtmCoreStore
    let newList: (Bool) -> Void

    var body: some View {
        let saved = store.savedAlbums.filter { $0.saved_at != nil }
        Section {
            ForEach(store.albumLists) { list in
                NavigationLink(value: AlbumsRoute.list(list.id)) {
                    AlbumListRow(list: list)
                }
                .swipeActions {
                    Button(role: .destructive) {
                        store.deleteAlbumList(id: list.id)
                    } label: {
                        Label("Delete", systemImage: "trash")
                    }
                }
            }
            NavigationLink(value: AlbumsRoute.saved) {
                PlaylistRow(title: String(localized: "Saved Albums"), subtitle: String(localized: "\(saved.count) albums")) {
                    AlbumMosaic(urls: saved.prefix(4).map(\.art_url), symbol: "square.stack", size: 48)
                }
            }
        } header: {
            HStack {
                Text("Albums")
                Spacer()
                Menu {
                    Button { newList(false) } label: { Label("New Album List", systemImage: "square.stack.badge.plus") }
                    Button { newList(true) } label: { Label("New Smart Album List", systemImage: "sparkles") }
                } label: {
                    Image(systemName: "plus.circle").font(.title3)
                }
                .accessibilityLabel("New Album List")
            }
        }
    }
}

/// An album list in a list: its first albums' covers, its name, its kind and size.
struct AlbumListRow: View {
    @EnvironmentObject private var store: YtmCoreStore
    let list: AlbumListDTO

    var body: some View {
        let albums = (store.albumSections[list.id] ?? []).flatMap(\.albums)
        PlaylistRow(title: list.name, subtitle: list.isSmart
            ? String(localized: "Smart album list · \(albums.count) albums")
            : String(localized: "Album list · \(albums.count) albums")) {
            AlbumMosaic(urls: albums.prefix(4).map(\.album.art_url), symbol: list.isSmart ? "sparkles" : "square.stack", size: 48)
        }
    }
}

/// Up to four covers in a square (one fills it), or a symbol when there are none.
struct AlbumMosaic: View {
    let urls: [String?]
    let symbol: String
    let size: CGFloat

    var body: some View {
        let shown = urls.compactMap { $0 }
        Group {
            if shown.count >= 4 {
                let half = size / 2
                VStack(spacing: 0) {
                    HStack(spacing: 0) { ArtworkView(url: shown[0], placeholder: symbol, size: half, corner: 0); ArtworkView(url: shown[1], placeholder: symbol, size: half, corner: 0) }
                    HStack(spacing: 0) { ArtworkView(url: shown[2], placeholder: symbol, size: half, corner: 0); ArtworkView(url: shown[3], placeholder: symbol, size: half, corner: 0) }
                }
            } else {
                ArtworkView(url: shown.first, placeholder: symbol, size: size, corner: 0)
            }
        }
        .frame(width: size, height: size)
        .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
    }
}

/// An album in a list: its cover, title, artist and year, genres, and its stars and
/// liked songs.
struct AlbumRow: View {
    let album: SavedAlbumDTO
    var stars: UInt8?
    var likedSongs: UInt32 = 0

    var body: some View {
        HStack(spacing: 12) {
            ArtworkView(url: album.art_url, placeholder: "square.stack", size: 56, corner: 6)
            VStack(alignment: .leading, spacing: 2) {
                Text(album.title).font(.body).lineLimit(1)
                Text([album.artist, album.year.map { String($0) }].compactMap { $0 }.joined(separator: " · "))
                    .font(.subheadline).foregroundStyle(.secondary).lineLimit(1)
                let genres = album.genres?.all ?? []
                if !genres.isEmpty {
                    Text(genres.prefix(3).joined(separator: ", ")).font(.caption).foregroundStyle(.tertiary).lineLimit(1)
                }
            }
            .alignmentGuide(.listRowSeparatorLeading) { $0[.leading] }
            Spacer(minLength: 4)
            VStack(alignment: .trailing, spacing: 4) {
                if let stars, stars > 0 {
                    Text(String(repeating: "★", count: Int(stars))).font(.caption).foregroundStyle(.orange)
                        .accessibilityLabel(String(localized: "\(Int(stars)) stars"))
                }
                if likedSongs > 0 {
                    Label(String(likedSongs), systemImage: "heart.fill").labelStyle(.titleAndIcon).font(.caption).foregroundStyle(.secondary)
                        .accessibilityLabel(String(localized: "\(Int(likedSongs)) liked songs"))
                }
            }
        }
    }
}

/// The library's saved albums, newest saved first, each to open, play or put in a list.
struct SavedAlbumsView: View {
    @EnvironmentObject private var store: YtmCoreStore
    @State private var query = ""

    var body: some View {
        let albums = store.savedAlbums.filter { $0.saved_at != nil && matches($0, query) }
        List {
            if albums.isEmpty {
                ContentUnavailableView(
                    query.isEmpty ? "No Saved Albums" : "No Results",
                    systemImage: "square.stack",
                    description: Text(query.isEmpty ? "Pull to sync Library from YouTube Music." : "No saved album matches that.")
                )
                .listRowSeparator(.hidden)
            }
            ForEach(albums) { album in
                NavigationLink(value: albumSongsRoute(album)) {
                    AlbumRow(album: album)
                }
                .contextMenu { AlbumActions(album: album) }
            }
        }
        .listStyle(.plain)
        .navigationTitle("Saved Albums")
        .toolbarTitleDisplayMode(.large)
        .searchable(text: $query, prompt: Text("Find by title or artist"))
        .areaList()
    }
}

/// Whether an album's title or artist has `query` in it.
private func matches(_ album: SavedAlbumDTO, _ query: String) -> Bool {
    let q = query.trimmingCharacters(in: .whitespaces)
    return q.isEmpty || album.title.localizedCaseInsensitiveContains(q) || album.artist.localizedCaseInsensitiveContains(q)
}

/// Play an album, and put it in a manual list.
struct AlbumActions: View {
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var player: DjAudioEngine
    let album: SavedAlbumDTO

    var body: some View {
        Button {
            Task { await playAlbum(album, shuffled: false) }
        } label: {
            Label("Play", systemImage: "play.fill")
        }
        Button {
            Task { await playAlbum(album, shuffled: true) }
        } label: {
            Label("Shuffle", systemImage: "shuffle")
        }
        let llState = store.listenLaterAlbumState(album.browse_id)
        if llState == .unlistened {
            Button {
                store.removeListenLater(id: "album:\(album.browse_id)")
                client.notice = String(localized: "Removed from Listen Later")
            } label: {
                Label("Remove from Listen Later", systemImage: "checkmark.circle.fill")
            }
        } else {
            Button {
                ListenLaterActions.saveAlbum(
                    albumId: album.browse_id,
                    title: album.title,
                    artist: album.artist,
                    artURL: album.art_url,
                    store: store,
                    client: client
                )
            } label: {
                Label(
                    llState == .listened ? "Save to Listen Later again" : "Save to Listen Later",
                    systemImage: "checklist"
                )
            }
        }
        let manual = store.albumLists.filter { !$0.isSmart }
        if !manual.isEmpty {
            Menu {
                ForEach(manual) { list in
                    Button(list.name) {
                        let added = store.addToAlbumList(id: list.id, albums: [album.input])
                        client.notice = added ? String(localized: "Added to \(list.name)") : String(localized: "Already in \(list.name)")
                    }
                }
            } label: {
                Label("Add to Album List", systemImage: "square.stack.badge.plus")
            }
        }
    }

    private func playAlbum(_ album: SavedAlbumDTO, shuffled: Bool) async {
        let route = albumSongsRoute(album)
        do {
            let songs = try await route.songs(client)
            ArtistPage.play(shuffled ? songs.shuffled() : songs, at: 0, context: album.title, store: store, player: player)
        } catch {
            client.notice = String(localized: "Couldn't play \(album.title): \(error.localizedDescription)")
        }
    }
}

/// An album list's albums: a manual one's in its order, to add to, reorder and take out
/// of; a smart one's those its rules match, a section a period when it repeats.
struct AlbumListDetailView: View {
    @EnvironmentObject private var store: YtmCoreStore
    let listId: String
    @State private var picking = false
    @State private var editing: AlbumListDTO?
    @State private var renaming = false
    @State private var newName = ""

    var body: some View {
        if let list = store.albumLists.first(where: { $0.id == listId }) {
            content(list)
        } else {
            ContentUnavailableView("Album List Deleted", systemImage: "square.stack", description: Text("This album list was deleted."))
        }
    }

    @ViewBuilder
    private func content(_ list: AlbumListDTO) -> some View {
        let sections = store.albumSections[list.id] ?? []
        let total = sections.reduce(0) { $0 + $1.albums.count }
        List {
            if total == 0 {
                ContentUnavailableView(
                    list.isSmart ? "No Matches" : "No Albums Yet",
                    systemImage: list.isSmart ? "sparkles" : "square.stack",
                    description: Text(list.isSmart ? "No saved albums match these rules yet." : "Add albums from your library.")
                )
                .listRowSeparator(.hidden)
                if !list.isSmart {
                    Button { picking = true } label: { Label("Add Albums", systemImage: "plus") }
                }
            } else if list.isSmart {
                ForEach(sections.filter { !$0.albums.isEmpty || list.series == nil }, id: \.name) { section in
                    Section {
                        ForEach(section.albums) { m in
                            NavigationLink(value: albumSongsRoute(m.album)) {
                                AlbumRow(album: m.album, stars: m.stars, likedSongs: m.liked_songs)
                            }
                            .contextMenu { AlbumActions(album: m.album) }
                        }
                    } header: {
                        if list.series != nil { Text("\(section.name) · \(section.albums.count)") }
                    }
                }
            } else {
                Section {
                    ForEach(sections.first?.albums ?? []) { m in
                        NavigationLink(value: albumSongsRoute(m.album)) {
                            AlbumRow(album: m.album, stars: m.stars, likedSongs: m.liked_songs)
                        }
                        .contextMenu { AlbumActions(album: m.album) }
                    }
                    .onMove { from, to in move(list, from: from, to: to) }
                    .onDelete { remove(list, at: $0) }
                } footer: {
                    Text("\(total) albums")
                }
            }
        }
        .listStyle(.plain)
        .navigationTitle(list.name)
        .toolbarTitleDisplayMode(.large)
        .areaList()
        .toolbar {
            if list.isSmart {
                ToolbarItem(placement: .topBarTrailing) {
                    Button("Edit") { editing = list }
                }
            } else {
                ToolbarItem(placement: .topBarTrailing) {
                    Button { picking = true } label: { Label("Add Albums", systemImage: "plus") }
                }
                if total > 0 {
                    ToolbarItem(placement: .topBarTrailing) { EditButton() }
                }
            }
            ToolbarItem(placement: .topBarTrailing) {
                Menu {
                    Button {
                        newName = list.name
                        renaming = true
                    } label: {
                        Label("Rename", systemImage: "pencil")
                    }
                    Button(role: .destructive) {
                        store.deleteAlbumList(id: list.id)
                    } label: {
                        Label("Delete Album List", systemImage: "trash")
                    }
                } label: {
                    Label("More", systemImage: "ellipsis.circle")
                }
            }
        }
        .sheet(isPresented: $picking) { AlbumPickerSheet(list: list) }
        .sheet(item: $editing) { draft in
            AlbumListEditorSheet(draft: draft, isNew: false)
        }
        .alert("Rename Album List", isPresented: $renaming) {
            TextField("Name", text: $newName)
            Button("Save") {
                var renamed = list
                renamed.name = newName.trimmingCharacters(in: .whitespacesAndNewlines)
                renamed.updated_at = Int64(Date().timeIntervalSince1970)
                if !renamed.name.isEmpty { store.saveAlbumList(renamed) }
            }
            Button("Cancel", role: .cancel) {}
        }
        #if DEBUG
        .onAppear {
            if Demo.panel == "albumeditor", list.isSmart, editing == nil { editing = list }
        }
        #endif
    }

    private func move(_ list: AlbumListDTO, from: IndexSet, to: Int) {
        var changed = list
        changed.items.move(fromOffsets: from, toOffset: to)
        changed.updated_at = Int64(Date().timeIntervalSince1970)
        store.saveAlbumList(changed)
    }

    private func remove(_ list: AlbumListDTO, at offsets: IndexSet) {
        let shown = store.albumSections[list.id]?.first?.albums.map(\.album.browse_id) ?? []
        let gone = Set(offsets.compactMap { shown.indices.contains($0) ? shown[$0] : nil })
        var changed = list
        changed.items.removeAll { gone.contains($0.album_id) }
        changed.updated_at = Int64(Date().timeIntervalSince1970)
        store.saveAlbumList(changed)
    }
}

/// The saved albums not yet in a manual list, to tick and add.
struct AlbumPickerSheet: View {
    @EnvironmentObject private var store: YtmCoreStore
    @Environment(\.dismiss) private var dismiss
    let list: AlbumListDTO
    @State private var query = ""
    @State private var picked: [String] = []

    var body: some View {
        let inList = Set(list.items.map(\.album_id))
        let albums = store.savedAlbums.filter { $0.saved_at != nil && !inList.contains($0.browse_id) && matches($0, query) }
        NavigationStack {
            List {
                if albums.isEmpty {
                    Text("No more saved albums to add.").foregroundStyle(.secondary)
                }
                ForEach(albums) { album in
                    Button {
                        if let i = picked.firstIndex(of: album.browse_id) { picked.remove(at: i) } else { picked.append(album.browse_id) }
                    } label: {
                        HStack {
                            AlbumRow(album: album)
                            Image(systemName: picked.contains(album.browse_id) ? "checkmark.circle.fill" : "circle")
                                .font(.title3)
                                .foregroundStyle(picked.contains(album.browse_id) ? Color.accentColor : .secondary)
                        }
                    }
                    .buttonStyle(.plain)
                }
            }
            .listStyle(.plain)
            .searchable(text: $query, prompt: Text("Find by title or artist"))
            .navigationTitle("Add Albums")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button(picked.isEmpty ? String(localized: "Add") : String(localized: "Add \(picked.count)")) {
                        let byId = Dictionary(store.savedAlbums.map { ($0.browse_id, $0) }, uniquingKeysWith: { a, _ in a })
                        store.addToAlbumList(id: list.id, albums: picked.compactMap { byId[$0]?.input })
                        dismiss()
                    }
                    .disabled(picked.isEmpty)
                }
            }
        }
    }
}

// MARK: - Smart album list editor

/// What a smart list's rules can be about, and how each is tested (`AlbumField`).
enum AlbumRuleField: String, CaseIterable, Identifiable {
    case Stars, SavedDate, LikedSongs, FirstLiked, Artist, Year, Genre
    var id: String { rawValue }

    var title: LocalizedStringResource {
        switch self {
        case .Stars: "Album Stars"
        case .SavedDate: "Date Saved"
        case .LikedSongs: "Liked Songs on It"
        case .FirstLiked: "First Song Liked"
        case .Artist: "Artist"
        case .Year: "Year"
        case .Genre: "Genre"
        }
    }

    var isDate: Bool { self == .SavedDate || self == .FirstLiked }

    /// The operators it takes, as ytm-core's `AlbumField::allowed_ops`.
    var ops: [String] {
        let date = ["InLastDays", "NotInLastDays", "InThis", "Between", "After", "Before", "IsSet", "IsNotSet"]
        switch self {
        case .Stars: return ["GreaterOrEqual", "LessOrEqual", "Equals", "IsSet", "IsNotSet"]
        case .SavedDate: return Array(date.prefix(6))
        case .FirstLiked: return date
        case .LikedSongs: return ["GreaterOrEqual", "LessOrEqual", "Equals", "Between"]
        case .Artist: return ["Contains", "Equals", "NotContains"]
        case .Year: return ["Equals", "Before", "After", "Between"]
        case .Genre: return ["Contains", "IsAnyOf", "NotContains"]
        }
    }

    /// A new rule on it, as ytm-core's `AlbumField::default_rule`.
    var defaultRule: AlbumRuleDTO {
        let value = switch self {
        case .Stars: "4"
        case .SavedDate, .FirstLiked: "90"
        case .LikedSongs: "3"
        case .Year: "2020"
        case .Artist, .Genre: ""
        }
        return AlbumRuleDTO(field: rawValue, op: ops[0], value: value)
    }

    func opTitle(_ op: String) -> String {
        switch op {
        case "InLastDays": String(localized: "in the last")
        case "NotInLastDays": String(localized: "not in the last")
        case "InThis": String(localized: "in this")
        case "Between": String(localized: "between")
        case "After": isDate ? String(localized: "on or after") : String(localized: "after")
        case "Before": isDate ? String(localized: "on or before") : String(localized: "before")
        case "IsSet": String(localized: "is set")
        case "IsNotSet": String(localized: "is not set")
        case "GreaterOrEqual": String(localized: "at least")
        case "LessOrEqual": String(localized: "at most")
        case "Equals": String(localized: "is")
        case "Contains": String(localized: "contains")
        case "NotContains": String(localized: "doesn’t contain")
        case "IsAnyOf": String(localized: "is any of")
        default: op
        }
    }
}

private let albumSorts: [(String, LocalizedStringResource)] = [
    ("SavedDate", "Date Saved"), ("FirstLiked", "First Song Liked"), ("LikedSongs", "Liked Songs"),
    ("Stars", "Stars"), ("Title", "Title"), ("Artist", "Artist"), ("Year", "Year"),
]

private let windowUnits: [(String, LocalizedStringResource)] = [("days", "Days"), ("weeks", "Weeks"), ("months", "Months"), ("years", "Years")]

/// A smart album list's name, rules, order, limit and repeating window, with how many
/// albums it matches as it stands.
struct AlbumListEditorSheet: View {
    @EnvironmentObject private var store: YtmCoreStore
    @Environment(\.dismiss) private var dismiss
    /// The list as it stands, but for its top-level rules: `rows`.
    @State private var draft: AlbumListDTO
    @State private var rows: [AlbumNodeRow]
    let isNew: Bool
    @State private var problem: String?
    /// What the rules match, worked out a moment after the last change; nil until then.
    @State private var preview: String?

    init(draft: AlbumListDTO, isNew: Bool) {
        _draft = State(initialValue: draft)
        _rows = State(initialValue: draft.rules.map(AlbumNodeRow.init))
        self.isNew = isNew
    }

    /// The list as edited.
    private var edited: AlbumListDTO {
        var list = draft
        list.rules = rows.map(\.node)
        return list
    }

    @State private var genres: [String] = []

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("Name", text: $draft.name)
                }
                Section {
                    Picker("Match", selection: $draft.match_all) {
                        Text("All Rules").tag(true)
                        Text("Any Rule").tag(false)
                    }
                    .pickerStyle(.segmented)
                    ForEach($rows) { $row in
                        if let rule = Binding($row.node.rule) {
                            AlbumRuleEditor(rule: rule, genres: genres)
                        } else if case .group(let group) = row.node {
                            VStack(alignment: .leading, spacing: 2) {
                                Label("Rule group (\(group.rules.count) rules)", systemImage: "folder")
                                Text("Made on the Mac. Edit it there; it’s kept as it is.")
                                    .font(.caption)
                            }
                            .foregroundStyle(.secondary)
                            .deleteDisabled(true)
                        }
                    }
                    .onDelete { rows.removeRules(atOffsets: $0, fallback: AlbumRuleField.Stars.defaultRule) }
                    Button {
                        rows.append(AlbumNodeRow(.rule(AlbumRuleField.Stars.defaultRule)))
                    } label: {
                        Label("Add Rule", systemImage: "plus.circle")
                    }
                } header: {
                    Text("Rules")
                } footer: {
                    Text("Only albums saved in your library match. Genres come from MusicBrainz and Spotify.")
                }

                Section("Order") {
                    Picker("Sort By", selection: $draft.sort_by) {
                        ForEach(albumSorts, id: \.0) { Text($0.1).tag($0.0) }
                    }
                    Toggle("Highest or Newest First", isOn: $draft.sort_desc)
                    Toggle("Limit", isOn: Binding(get: { draft.limit != nil }, set: { draft.limit = $0 ? 25 : nil }))
                    if let limit = draft.limit {
                        Stepper(value: Binding(get: { limit }, set: { draft.limit = $0 }), in: 1...1000) {
                            Text("\(limit) albums")
                        }
                    }
                }

                Section {
                    Toggle("One Section per Period", isOn: Binding(
                        get: { draft.series != nil },
                        set: { draft.series = $0 ? .seasons() : nil }
                    ))
                    if let series = draft.series {
                        // Read as it was drawn: switched off, the editor going away reads none.
                        SeriesEditor(series: Binding(get: { draft.series ?? series }, set: { new in
                            if draft.series != nil { draft.series = new }
                        }))
                    }
                } header: {
                    Text("Repeat")
                } footer: {
                    Text("Groups the albums by when they were saved or first liked: a season, a year, or any stretch you like.")
                }

                Section {
                    if let preview {
                        Text(preview).foregroundStyle(.secondary)
                    } else {
                        ProgressView()
                    }
                }
            }
            .task(id: edited) {
                // A moment after the last change, worked out off the main thread.
                try? await Task.sleep(nanoseconds: 250_000_000)
                guard !Task.isCancelled else { return }
                let list = edited
                let sections = await store.albumListSections(list)
                guard !Task.isCancelled else { return }
                preview = Self.describe(sections, repeating: list.series != nil)
            }
            .task { genres = store.albumGenres() }
            .navigationTitle(isNew ? "New Smart Album List" : "Edit Smart Album List")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") {
                        var list = edited
                        list.name = list.name.trimmingCharacters(in: .whitespacesAndNewlines)
                        list.updated_at = Int64(Date().timeIntervalSince1970)
                        if store.saveAlbumList(list) {
                            dismiss()
                        } else {
                            problem = String(localized: "Couldn’t save this album list.")
                        }
                    }
                    .disabled(draft.name.trimmingCharacters(in: .whitespaces).isEmpty)
                }
            }
            .alert(problem ?? "", isPresented: Binding(get: { problem != nil }, set: { if !$0 { problem = nil } })) {
                Button("OK", role: .cancel) {}
            }
        }
    }

    /// How many albums the rules match now, or, repeating, how many periods and the first.
    private static func describe(_ sections: [AlbumSectionDTO]?, repeating: Bool) -> String {
        guard let sections else {
            return String(localized: "Choose a start date for the periods.")
        }
        if repeating {
            let shown = sections.filter { !$0.albums.isEmpty }.prefix(3).map { "\($0.name) (\($0.albums.count))" }
            return String(localized: "\(sections.count) periods: \(shown.joined(separator: ", "))")
        }
        return String(localized: "Matches \(sections.reduce(0) { $0 + $1.albums.count }) albums")
    }
}

/// One rule: Not, what it's about, how it's tested, and its values.
struct AlbumRuleEditor: View {
    @Binding var rule: AlbumRuleDTO
    let genres: [String]

    private var field: AlbumRuleField { AlbumRuleField(rawValue: rule.field) ?? .Stars }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Picker("Field", selection: Binding(get: { rule.field }, set: { new in
                    let negate = rule.negate
                    rule = (AlbumRuleField(rawValue: new) ?? .Stars).defaultRule
                    rule.negate = negate
                })) {
                    ForEach(AlbumRuleField.allCases) { Text($0.title).tag($0.rawValue) }
                }
                .labelsHidden()
                Spacer()
                Toggle("Not", isOn: Binding(get: { rule.negate ?? false }, set: { rule.negate = $0 ? true : nil }))
                    .toggleStyle(.button)
                    .font(.subheadline)
            }
            Picker("Condition", selection: $rule.op) {
                ForEach(field.ops, id: \.self) { Text(field.opTitle($0)).tag($0) }
            }
            .onChange(of: rule.op) {
                rule.opChanged(isDate: field.isDate, today: AlbumRuleDTO.day.string(from: Date()))
            }
            values
        }
        .padding(.vertical, 4)
    }

    @ViewBuilder
    private var values: some View {
        switch (field, rule.op) {
        case (_, "IsSet"), (_, "IsNotSet"):
            EmptyView()
        case (.Stars, _):
            Picker("Stars", selection: $rule.value) {
                ForEach(1...5, id: \.self) { Text(verbatim: "\($0) ★").tag(String($0)) }
            }
            .pickerStyle(.segmented)
        case (_, "InThis"):
            Picker("Period", selection: $rule.value) {
                Text("Season").tag("season")
                Text("Week").tag("weeks")
                Text("Month").tag("months")
                Text("Year").tag("years")
            }
            .pickerStyle(.segmented)
        case (_, "InLastDays"), (_, "NotInLastDays"):
            TextField("Days, or a span like 6 months", text: $rule.value)
                .keyboardType(.numbersAndPunctuation)
        case (.SavedDate, _), (.FirstLiked, _):
            if rule.op == "Between" {
                DatePicker("From", selection: date($rule.value), displayedComponents: .date)
                DatePicker("To", selection: date($rule.value2), displayedComponents: .date)
            } else {
                DatePicker("Date", selection: date($rule.value), displayedComponents: .date)
            }
        case (.Genre, _):
            HStack {
                TextField(rule.op == "IsAnyOf" ? "jazz, soul, funk" : "house", text: $rule.value)
                    .textInputAutocapitalization(.never)
                if !genres.isEmpty {
                    Menu {
                        ForEach(genres.prefix(30), id: \.self) { g in
                            Button(g) {
                                let trimmed = rule.value.trimmingCharacters(in: .whitespaces)
                                rule.value = rule.op == "IsAnyOf" && !trimmed.isEmpty ? "\(trimmed), \(g)" : g
                            }
                        }
                    } label: {
                        Image(systemName: "tag")
                    }
                    .accessibilityLabel("Genres in your library")
                }
            }
        case (_, "Between"):
            HStack {
                TextField("From", text: $rule.value).keyboardType(.numberPad)
                Text("to").foregroundStyle(.secondary)
                TextField("To", text: $rule.value2).keyboardType(.numberPad)
            }
        case (.Artist, _):
            TextField("Artist", text: $rule.value)
        default:
            TextField(field == .Year ? "2020" : "3", text: $rule.value).keyboardType(.numberPad)
        }
    }

    /// A YYYY-MM-DD value as a date to pick, today while it isn't one.
    private func date(_ value: Binding<String>) -> Binding<Date> {
        Binding(get: { AlbumRuleDTO.day.date(from: value.wrappedValue) ?? Date() }, set: { value.wrappedValue = AlbumRuleDTO.day.string(from: $0) })
    }
}

/// A repeating window: which date, how long, from when, and how each period is named.
struct SeriesEditor: View {
    @Binding var series: AlbumSeriesDTO

    var body: some View {
        Picker("By", selection: $series.field) {
            Text(AlbumRuleField.SavedDate.title).tag("SavedDate")
            Text(AlbumRuleField.FirstLiked.title).tag("FirstLiked")
        }
        Picker("Period", selection: Binding(get: { kind }, set: { pick($0) })) {
            Text("Season").tag("season")
            Text("Month").tag("month")
            Text("Year").tag("year")
            if kind == "custom" { Text("Custom").tag("custom") }
        }
        .pickerStyle(.segmented)
        if kind == "custom" {
            Stepper(value: $series.length, in: 1...1000) {
                Text("Every \(Int(series.length))")
            }
            Picker("Unit", selection: $series.unit) {
                ForEach(windowUnits, id: \.0) { Text($0.1).tag($0.0) }
            }
            LabeledContent("Names") {
                TextField("{label} {year}", text: $series.name_template).multilineTextAlignment(.trailing)
            }
        }
        DatePicker("Starting", selection: Binding(
            get: { AlbumRuleDTO.day.date(from: series.anchor) ?? Date() },
            set: { series.anchor = AlbumRuleDTO.day.string(from: $0) }
        ), displayedComponents: .date)
    }

    /// Which of the ready-made periods this is, or `custom` (made on the Mac, say).
    private var kind: String {
        let s = series
        if s.unit == "months", s.length == 3, s.labels.count == 4, s.name_template == "{label} {year}" { return "season" }
        if s.unit == "months", s.length == 1, s.labels.isEmpty, s.name_template == "{month} {year}" { return "month" }
        if s.unit == "years", s.length == 1, s.labels.isEmpty, s.name_template == "{year}" { return "year" }
        return "custom"
    }

    private func pick(_ kind: String) {
        let year = Calendar.current.component(.year, from: Date())
        switch kind {
        case "season":
            series = .seasons(field: series.field)
        case "month":
            series = AlbumSeriesDTO(field: series.field, length: 1, unit: "months", anchor: "\(year)-01-01", labels: [], name_template: "{month} {year}", year_rule: "start")
        case "year":
            series = AlbumSeriesDTO(field: series.field, length: 1, unit: "years", anchor: "\(year)-01-01", labels: [], name_template: "{year}", year_rule: "start")
        default:
            break
        }
    }
}
