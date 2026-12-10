import SwiftUI

/// NTS: its Infinite Mixtapes to tune in as stations, and its episodes to browse (latest,
/// by genre or mood, or searched), each with its tracklist to make a playlist of.
struct RadioNtsView: View {
    @EnvironmentObject private var radio: RadioModel
    @State private var mixtapes: [RadioStation] = NtsCore.mixtapes(nil) ?? []
    @State private var genres: [NtsTag] = []
    @State private var moods: [NtsTag] = []
    @State private var browse: NtsBrowse = .recent
    @State private var pages = NtsPages()
    @State private var loading = false
    @State private var problem: String?
    @State private var query = ""
    /// The list being read: a newer pick, or clearing the search, supersedes it.
    @State private var listTask: Task<Void, Never>?
    #if DEBUG
    @State private var demoEpisode: NtsCard?
    #endif

    var body: some View {
        ScrollViewReader { scroll in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 14) {
                    Text("Infinite Mixtapes").font(.title3.bold())
                    Text("NTS's non-stop themed streams. Rewind them and ask what's playing, as with any station.")
                        .font(.subheadline).foregroundStyle(.secondary)
                    LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 14), count: 3), spacing: 16) {
                        ForEach(mixtapes) { StationCell(station: $0, offerSave: true) }
                    }
                    Text("Episodes").font(.title3.bold()).padding(.top, 10).id("episodes")
                    chips
                    episodes
                }
                .padding(.horizontal, 20)
                .padding(.bottom, 24)
            }
            #if DEBUG
            .task {
                guard Demo.isOn, let demo = Demo.nts else { return }
                if demo == "episodes" {
                    try? await Task.sleep(for: .seconds(1))
                    scroll.scrollTo("episodes", anchor: .top)
                } else {
                    demoEpisode = NtsCard(path: demo, title: "", date: nil, location: "", image: nil)
                }
            }
            .navigationDestination(item: $demoEpisode) { NtsEpisodeView(card: $0) }
            #endif
        }
        .searchable(text: $query, placement: .navigationBarDrawer(displayMode: .always), prompt: "Search NTS episodes")
        .onSubmit(of: .search) {
            let words = query.trimmingCharacters(in: .whitespacesAndNewlines)
            if !words.isEmpty { show(.search(words)) }
        }
        .onChange(of: query) { _, q in
            if q.isEmpty, case .search = browse { show(.recent) }
        }
        .navigationDestination(for: NtsCard.self) { NtsEpisodeView(card: $0) }
        .task { await readTags() }
        .task { await readMixtapes() }
        .task { if pages.cards.isEmpty { show(browse) } }
    }

    // MARK: Episodes

    private var chips: some View {
        VStack(alignment: .leading, spacing: 8) {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) {
                    chip(Text("Recently added"), .recent)
                    if case .search(let words) = browse { chip(Text(verbatim: "“\(words)”"), browse) }
                    ForEach(genres) { chip(Text(verbatim: $0.name), .genre($0)) }
                }
            }
            if !moods.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 8) {
                        ForEach(moods) { chip(Text(verbatim: $0.name), .mood($0)) }
                    }
                }
            }
        }
        .scrollClipDisabled()
    }

    private func chip(_ label: Text, _ pick: NtsBrowse) -> some View {
        let on = pick == browse
        return Button { show(pick) } label: {
            label.font(.subheadline.weight(.semibold)).lineLimit(1)
                .padding(.horizontal, 14).padding(.vertical, 8)
                .foregroundStyle(on ? Color(.systemBackground) : .primary)
                .background(on ? AnyShapeStyle(.primary) : AnyShapeStyle(.fill.secondary), in: Capsule())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(on ? .isSelected : [])
    }

    @ViewBuilder private var episodes: some View {
        if let problem, pages.cards.isEmpty {
            Text(verbatim: problem).font(.subheadline).foregroundStyle(.secondary)
        } else if !loading, pages.cards.isEmpty {
            Text("No episodes found.").font(.subheadline).foregroundStyle(.secondary)
        }
        LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 14), count: 2), alignment: .leading, spacing: 18) {
            ForEach(pages.cards) { card in
                NavigationLink(value: card) { EpisodeCard(card: card) }.buttonStyle(.plain)
            }
        }
        if loading {
            ProgressView().frame(maxWidth: .infinity).padding(.vertical, 8)
        } else if let next = pages.next {
            // The first page, or the next, failed: asked for again. Else there's more.
            Button(problem == nil ? "Show more" : "Try again") { read(browse, from: next) }
                .buttonStyle(.bordered).buttonBorderShape(.capsule).tint(.primary)
                .frame(maxWidth: .infinity)
        }
    }

    /// The first page of `pick`'s episodes, in place of what's shown.
    private func show(_ pick: NtsBrowse) {
        browse = pick
        pages = NtsPages()
        read(pick, from: 0)
    }

    /// The page from `offset` (where the one before said the next starts), after those shown.
    private func read(_ pick: NtsBrowse, from offset: Int) {
        listTask?.cancel()
        loading = true
        problem = nil
        listTask = Task {
            let (kind, value) = pick.kind
            var listing: NtsListing?
            var why: String?
            do {
                guard let url = NtsCore.url(kind, value, offset: offset) else { throw NtsError.unreadable }
                listing = try await NtsReader.shared.read(url) { NtsCore.listing($0, offset: offset) }
            } catch {
                why = String(localized: "Can't reach NTS right now.")
            }
            guard !Task.isCancelled, pick == browse else { return }
            loading = false
            problem = why
            if let listing { pages.add(listing) }
        }
    }

    private func readTags() async {
        for moods in [false, true] {
            guard let url = NtsCore.url(moods ? "moods" : "genres"),
                  let tags = try? await NtsReader.shared.read(url, { NtsCore.tags($0, moods: moods) }) else { continue }
            if moods { self.moods = tags } else { genres = tags }
        }
    }

    /// NTS's current list, over those built in.
    private func readMixtapes() async {
        guard let url = NtsCore.url("mixtapes"),
              let read = try? await NtsReader.shared.read(url, { NtsCore.mixtapes($0).flatMap { $0.isEmpty ? nil : $0 } }) else { return }
        mixtapes = read
    }
}

private struct EpisodeCard: View {
    let card: NtsCard

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            Color.clear
                .aspectRatio(1, contentMode: .fit)
                .overlay { ArtworkImage(url: card.image.flatMap(URL.init(string:)), placeholder: "radio") }
                .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
                .padding(.bottom, 4)
            Text(verbatim: card.title).font(.subheadline.weight(.semibold)).lineLimit(2)
            Text(verbatim: NtsFormat.aired(card.date, card.location)).font(.caption).foregroundStyle(.secondary).lineLimit(1)
        }
        .contentShape(Rectangle())
    }
}

enum NtsFormat {
    private static let day: DateFormatter = {
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_US_POSIX")
        f.timeZone = TimeZone(identifier: "UTC")
        f.dateFormat = "yyyy-MM-dd"
        return f
    }()

    /// "Dec 4, 2026 · Paris": when and where it aired, as much as is known.
    static func aired(_ date: String?, _ location: String) -> String {
        var utc = Calendar(identifier: .gregorian)
        utc.timeZone = TimeZone(identifier: "UTC") ?? .current
        let when = date.flatMap(day.date(from:)).map { $0.formatted(Date.FormatStyle(date: .abbreviated, time: .omitted, calendar: utc, timeZone: utc.timeZone)) }
        return [when, location.isEmpty ? nil : location].compactMap { $0 }.joined(separator: " · ")
    }

    /// Seconds into a mix as "4:05" or "1:02:30".
    static func clock(_ s: Int) -> String {
        s >= 3600 ? String(format: "%d:%02d:%02d", s / 3600, s / 60 % 60, s % 60) : String(format: "%d:%02d", s / 60, s % 60)
    }
}

// MARK: - An episode

/// An episode: its picture, when and where it aired, what it is, and its tracklist, with
/// Make playlist and Listen to the mix.
struct NtsEpisodeView: View {
    let card: NtsCard
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var alerts: RadioAlerts
    @EnvironmentObject private var radio: RadioModel
    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var onDemand: OnDemandRadioPlayer
    @Environment(\.openURL) private var openURL
    @State private var episode: NtsEpisode?
    @State private var problem: String?
    @State private var making = false

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                OnDemandMiniBar().padding(.horizontal, -20)
                Color.clear
                    .aspectRatio(1, contentMode: .fit)
                    .overlay { ArtworkImage(url: (episode?.image ?? card.image).flatMap(URL.init(string:)), placeholder: "radio") }
                    .clipShape(RoundedRectangle(cornerRadius: 18, style: .continuous))
                    .frame(maxWidth: 360)
                    .frame(maxWidth: .infinity)
                Text(verbatim: episode?.title ?? card.title).font(.title2.bold())
                Text(verbatim: NtsFormat.aired(episode?.date ?? card.date, episode?.location ?? card.location))
                    .font(.subheadline).foregroundStyle(.secondary)
                if let episode {
                    details(episode)
                } else if let problem {
                    Text(verbatim: problem).font(.subheadline).foregroundStyle(.secondary)
                } else {
                    ProgressView().frame(maxWidth: .infinity).padding(.top, 20)
                }
            }
            .padding(.horizontal, 20)
            .padding(.bottom, 24)
        }
        .areaList()
        .navigationTitle(Text(verbatim: episode?.title ?? card.title))
        .navigationBarTitleDisplayMode(.inline)
        .task { await read() }
        #if DEBUG
        .onChange(of: episode) { if Demo.isOn, Demo.ntsPlaylist, episode != nil { making = true } }
        #endif
        .sheet(isPresented: $making) {
            if let episode { NtsPlaylistSheet(episode: episode) }
        }
    }

    @ViewBuilder private func details(_ episode: NtsEpisode) -> some View {
        let tags = episode.genres + episode.moods
        if !tags.isEmpty {
            Text(verbatim: tags.joined(separator: " · ")).font(.footnote).foregroundStyle(.tertiary)
        }
        if !episode.description.isEmpty {
            Text(verbatim: episode.description).font(.subheadline)
        }
        // Side by side where both fit on one line each, else one above the other.
        ViewThatFits(in: .horizontal) {
            HStack(spacing: 10) { actions(episode) }.fixedSize(horizontal: true, vertical: false)
            VStack(spacing: 10) { actions(episode) }
        }
        .buttonBorderShape(.capsule)
        .controlSize(.large)
        .padding(.vertical, 4)
        HStack(alignment: .firstTextBaseline) {
            Text("Tracklist").font(.title3.bold())
            if !episode.tracklist.isEmpty {
                Text("\(episode.tracklist.count) tracks").font(.subheadline).foregroundStyle(.secondary)
            }
        }
        .padding(.top, 6)
        if episode.tracklist.isEmpty {
            Text("NTS has no tracklist for this episode.").font(.subheadline).foregroundStyle(.secondary)
        }
        let timed = episode.tracklist.contains { $0.offset_s != nil }
        LazyVStack(alignment: .leading, spacing: 0) {
            ForEach(Array(zip(episode.tracklist.indices, episode.tracklist)), id: \.0) { i, row in
                // A row naming no song (an unreleased "ID") is dimmed: nothing to look for.
                let named = episode.songs.indices.contains(i) && episode.songs[i] != nil
                HStack(spacing: 12) {
                    if timed {
                        Text(verbatim: row.offset_s.map(NtsFormat.clock) ?? "")
                            .font(.footnote.monospacedDigit()).foregroundStyle(.tertiary)
                            .frame(width: 52, alignment: .leading)
                    }
                    VStack(alignment: .leading, spacing: 2) {
                        Text(verbatim: row.title).font(.subheadline.weight(.semibold)).lineLimit(1)
                        Text(verbatim: row.artist).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                    }
                    .foregroundStyle(named ? .primary : .tertiary)
                    Spacer(minLength: 0)
                }
                .contentShape(Rectangle())
                .onTapGesture {
                    if let sec = row.offset_s, onDemand.current?.id == "nts:\(card.path)" {
                        onDemand.seek(to: Double(sec))
                    }
                }
                .padding(.vertical, 7)
                .accessibilityElement(children: .combine)
            }
        }
    }

    private func makeOnDemandEpisode(_ episode: NtsEpisode) -> OnDemandEpisode {
        let slug = card.path.split(separator: "/").dropFirst().first.map(String.init)
        return OnDemandEpisode(
            id: "nts:\(card.path)",
            source: .nts,
            showTitle: episode.title,
            episodeTitle: episode.title,
            showKey: slug,
            stationURL: OnDemandEpisode.ntsStationURL,
            stationName: "NTS",
            dateLabel: episode.date ?? "",
            synopsis: episode.description,
            imageURL: episode.image,
            webURL: episode.listen.first.flatMap { URL(string: $0.url) },
            streamHints: episode.listen.map(\.url),
            durationSecs: nil
        )
    }

    @ViewBuilder private func actions(_ episode: NtsEpisode) -> some View {
        let od = makeOnDemandEpisode(episode)
        let isPlayingThis = onDemand.current?.id == od.id && onDemand.isPlaying
        let followedId = alerts.follows.first(where: {
            (od.showKey != nil && $0.key == od.showKey)
                || $0.title.localizedCaseInsensitiveCompare(episode.title) == .orderedSame
        })?.id

        if !episode.listen.isEmpty {
            Button {
                if onDemand.current?.id == od.id {
                    onDemand.togglePlayPause()
                } else {
                    onDemand.play(od, stopMusic: { player.pause() }, stopLiveRadio: { radio.stop() })
                }
            } label: {
                Label(isPlayingThis ? "Pause episode" : "Play in Peach Music", systemImage: isPlayingThis ? "pause.fill" : "play.fill")
                    .font(.body.weight(.semibold)).lineLimit(1).frame(maxWidth: .infinity)
            }
            .buttonStyle(.borderedProminent).tint(.accentColor)
        }
        Button {
            if let followedId {
                alerts.unfollow(followedId)
            } else {
                alerts.follow(od.toRadioShow(), on: od.toRadioStation())
            }
        } label: {
            Label(followedId != nil ? "Following show" : "Follow show", systemImage: followedId != nil ? "bell.fill" : "bell")
                .font(.body.weight(.semibold)).lineLimit(1).frame(maxWidth: .infinity)
        }
        .buttonStyle(.bordered).tint(followedId != nil ? .accentColor : .primary)

        if episode.songCount > 0 {
            Button { making = true } label: {
                Label("Make playlist", systemImage: "text.badge.plus").font(.body.weight(.semibold)).lineLimit(1).frame(maxWidth: .infinity)
            }
            .buttonStyle(.bordered).tint(.primary)
            .accessibilityHint("Finds these songs on YouTube Music to save as a private playlist")
        }
        if let listen = episode.listen.first, let url = URL(string: listen.url) {
            Button { openURL(url) } label: {
                Label("Open in browser", systemImage: "safari").font(.body.weight(.semibold)).lineLimit(1).frame(maxWidth: .infinity)
            }
            .buttonStyle(.bordered).tint(.secondary)
        }
    }

    private func read() async {
        guard episode == nil else { return }
        do {
            guard let url = NtsCore.url("episode", card.path) else { throw NtsError.unreadable }
            episode = try await NtsReader.shared.read(url) { NtsCore.episode($0) }
        } catch {
            problem = String(localized: "Can't reach NTS right now.")
        }
    }
}

// MARK: - Making a playlist

/// The tracklist matched on YouTube Music, shown before anything is saved: sure matches
/// ticked, closest matches there to tick, songs not found listed. Save makes a private
/// playlist named for the episode.
struct NtsPlaylistSheet: View {
    @StateObject private var match: NtsPlaylistMatch
    @ObservedObject private var saves = NtsSaves.shared
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var store: YtmCoreStore
    @Environment(\.dismiss) private var dismiss

    init(episode: NtsEpisode) {
        _match = StateObject(wrappedValue: NtsPlaylistMatch(episode: episode))
    }

    var body: some View {
        NavigationStack {
            List {
                Section {
                    ForEach(match.rows) { MatchRow(row: $0) { match.toggle($0) } }
                } header: {
                    status.textCase(nil)
                }
            }
            .listStyle(.insetGrouped)
            .navigationTitle(Text(verbatim: match.episode.playlist_name))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }.disabled(saving)
                }
                ToolbarItem(placement: .confirmationAction) {
                    if saving {
                        ProgressView()
                    } else {
                        Button("Save") { Task { await save() } }
                            .disabled(match.picked.isEmpty || !client.isSignedIn)
                    }
                }
            }
            .safeAreaInset(edge: .bottom) {
                if !client.isSignedIn {
                    Text("Sign in to YouTube Music to save playlists.")
                        .font(.footnote).foregroundStyle(.secondary)
                        .frame(maxWidth: .infinity).padding(12).background(.bar)
                }
            }
        }
        // Not closed mid-save: it closes itself once saved.
        .interactiveDismissDisabled(saving)
        .task { await match.run() }
    }

    /// This episode's playlist being saved, from this sheet or one closed before.
    private var saving: Bool { saves.saving.contains(match.episode.path) }

    private var status: some View {
        VStack(alignment: .leading, spacing: 4) {
            if match.isMatching {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text("Finding songs on YouTube Music… \(match.looked) of \(match.rows.count)")
                }
            } else {
                Text("Picked \(match.picked.count) of \(match.rows.count)")
            }
            Text("A private playlist, named for the episode. Closest matches aren't picked until you tick them.")
                .foregroundStyle(.secondary)
        }
        .font(.footnote)
        .padding(.bottom, 4)
    }

    private func save() async {
        await match.save(client: client, store: store)
        if match.savedId != nil { dismiss() }
    }
}

private struct MatchRow: View {
    let row: NtsPlaylistMatch.Row
    let toggle: (Int) -> Void

    var body: some View {
        HStack(spacing: 12) {
            ArtworkView(url: row.track?.art_url, placeholder: "music.note", size: 44, corner: 6)
                .opacity(row.track == nil ? 0.4 : 1)
            VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: row.row.title).font(.subheadline.weight(.semibold)).lineLimit(1)
                byline.font(.caption).foregroundStyle(.secondary).lineLimit(1)
            }
            Spacer(minLength: 4)
            switch row.found {
            case .looking:
                ProgressView()
            case .song:
                Image(systemName: row.picked ? "checkmark.circle.fill" : "circle")
                    .font(.title3)
                    .foregroundStyle(row.picked ? Color.pink : .secondary)
            case .missing, .failed:
                EmptyView()
            }
        }
        .contentShape(Rectangle())
        .onTapGesture { toggle(row.id) }
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(row.track == nil ? [] : row.picked ? [.isButton, .isSelected] : .isButton)
    }

    private var byline: Text {
        switch row.found {
        case .looking: Text(verbatim: row.row.artist)
        case .song(let t, true): Text(verbatim: "\(t.title) · \(t.artist)")
        case .song(let t, false): Text("Closest match: \(t.title) · \(t.artist)")
        case .missing: Text("\(row.row.artist) · not on YouTube Music")
        case .failed: Text("\(row.row.artist) · couldn't search")
        }
    }
}
