import SwiftUI

/// Home: what YouTube Music picks for the account, as the Mac's Home shows it. Mood chips
/// that filter it, then shelves: cards that play a song or open a release, a playlist or an
/// artist, and songs in columns (Quick picks). More shelves load as the end comes into view.
struct HomeView: View {
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var store: YtmCoreStore
    @AppStorage(Comet.retro) private var retro = true
    @State private var path = NavigationPath()
    @State private var showingSettings = false
    @State private var showingSignIn = false

    var body: some View {
        NavigationStack(path: $path) {
            content
                .playingAmbientBackground(intensity: 0.36)
                .navigationTitle("Home")
                .navigationBarTitleDisplayMode(retro ? .inline : .automatic)
                .navigationDestination(for: SongListRoute.self) { SongListView(route: $0) }
                .navigationDestination(for: PlaylistRoute.self) { PlaylistDetailView(playlistId: $0.id, title: $0.title) }
                .toolbar {
                    if retro {
                        ToolbarItem(placement: .principal) { CometTitle(asset: "Home", label: "Home", height: 36, font: .headline) }
                    }
                    ToolbarItem(placement: .topBarTrailing) {
                        AccountButton { showingSettings = true }
                    }
                }
                .sheet(isPresented: $showingSettings) { SettingsView() }
                .sheet(isPresented: $showingSignIn) { YouTubeSignInSheet { showingSignIn = false } }
        }
        // Signed in, the first time Home shows (or after a sign-in): load it.
        .task(id: client.isSignedIn) {
            if client.isSignedIn, !client.homeLoaded, !client.homeLoading { await client.loadHome() }
        }
    }

    @ViewBuilder private var content: some View {
        if client.isSignedIn {
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 28) {
                    if !chipSelected && !store.localHome.isEmpty {
                        localYourMusic
                    }
                    VStack(alignment: .leading, spacing: 14) {
                        Text("Discover")
                            .font(.headline)
                            .foregroundStyle(Color.primary.opacity(0.76))
                            .accessibilityAddTraits(.isHeader)
                            .padding(.horizontal, 16)
                        if !client.homeChips.isEmpty {
                            HomeChips(chips: client.homeChips, loading: client.homeFiltering) { chip in
                                await client.loadHome(chipParams: chip.params)
                            }
                        }
                    }
                    feed
                }
                .padding(.top, 4)
                .padding(.bottom, 20)
            }
            .refreshable {
                store.refreshLocalHome()
                await client.refreshHome()
            }
            .areaList()
        } else {
            ContentUnavailableView {
                Label("Your Home on YouTube Music", systemImage: "house")
            } description: {
                Text("Sign in to see your mixes, what you played lately, and picks for you.")
            } actions: {
                Button("Sign In") { showingSignIn = true }
                    .buttonStyle(.borderedProminent)
            }
        }
    }

    private var chipSelected: Bool {
        client.homeChips.contains { $0.selected }
    }

    @ViewBuilder private var localYourMusic: some View {
        let lh = store.localHome
        VStack(alignment: .leading, spacing: 16) {
            Text("Your Music")
                .font(.headline)
                .foregroundStyle(Color.primary.opacity(0.76))
                .accessibilityAddTraits(.isHeader)
                .padding(.horizontal, 16)

            if !lh.jump_back_in.isEmpty {
                LocalTrackShelf(title: "Jump back in", tracks: lh.jump_back_in)
            }

            let openListenLater = store.listenLater.filter { !$0.isListened }
            if !openListenLater.isEmpty {
                VStack(alignment: .leading, spacing: 2) {
                    HStack {
                        Text("Listen Later (\(openListenLater.count))")
                            .font(.title3.bold())
                            .accessibilityAddTraits(.isHeader)
                        Spacer()
                        NavigationLink("See All") { ListenLaterView() }
                            .font(.subheadline.weight(.semibold))
                            .foregroundStyle(.primary)
                            .frame(minHeight: 44)
                    }
                    .padding(.horizontal, 16)
                    if openListenLater.count == 1, let item = openListenLater.first {
                        LocalListenLaterCard(item: item, single: true)
                            .padding(.horizontal, 16)
                    } else {
                        ScrollView(.horizontal, showsIndicators: false) {
                            HStack(alignment: .top, spacing: 14) {
                                ForEach(openListenLater.prefix(12)) { item in
                                    LocalListenLaterCard(item: item, single: false)
                                }
                            }
                            .padding(.horizontal, 16)
                        }
                    }
                }
            }

            if !lh.forgotten_favorites.isEmpty {
                LocalTrackShelf(title: "Forgotten favorites", tracks: lh.forgotten_favorites)
            }

            if !lh.recent_uploads.isEmpty {
                LocalTrackShelf(title: "Recent uploads & grabs", tracks: lh.recent_uploads)
            }
        }
    }

    /// Under the chips: the shelves (with why Home didn't load again over them, if it
    /// didn't), or why there are none, or their shapes while the first load comes.
    @ViewBuilder private var feed: some View {
        if !client.homeShelves.isEmpty {
            if let error = client.homeError {
                HomeErrorBanner(message: error) { await client.refreshHome() }
            }
            ForEach(client.homeShelves.filter { !( !chipSelected && !store.localHome.jump_back_in.isEmpty && $0.title == "Listen again" ) }) { shelf in
                HomeShelfView(shelf: shelf)
            }
            .opacity(client.homeFiltering ? 0.4 : 1)
            .allowsHitTesting(!client.homeFiltering)
            .animation(.easeInOut(duration: 0.2), value: client.homeFiltering)
            more
        } else if let error = client.homeError, !client.homeLoading {
            ContentUnavailableView {
                Label("Couldn't Load Home", systemImage: "exclamationmark.triangle")
            } description: {
                Text(error)
            } actions: {
                Button("Try Again") { Task { await client.refreshHome() } }
                    .buttonStyle(.bordered)
            }
            .padding(.top, 40)
        } else if client.homeLoaded, !client.homeLoading {
            ContentUnavailableView {
                Label("Nothing Here Yet", systemImage: "house")
            } description: {
                Text(client.homeSelectedChip == nil
                     ? String(localized: "YouTube Music has nothing on Home for now.")
                     : String(localized: "YouTube Music has nothing for this filter."))
            } actions: {
                if let chip = client.homeChips.first(where: \.selected) {
                    // A selected chip's params are the ones that clear it.
                    Button("Clear Filter") { Task { await client.loadHome(chipParams: chip.params) } }
                        .buttonStyle(.borderedProminent)
                }
                Button("Try Again") { Task { await client.refreshHome() } }
                    .buttonStyle(.bordered)
            }
            .padding(.top, 40)
        } else {
            HomePlaceholder()
        }
    }

    /// The end of the shelves: the next ones loading as it comes into view, or why they didn't.
    @ViewBuilder private var more: some View {
        if let token = client.homeContinuation {
            Group {
                if let error = client.homeMoreError {
                    VStack(spacing: 8) {
                        Text(error).font(.footnote).foregroundStyle(.secondary).multilineTextAlignment(.center)
                        Button("Load More") { Task { await client.loadMoreHome() } }
                            .buttonStyle(.bordered)
                    }
                } else {
                    ProgressView()
                        // Each page's token once, and again once Home itself is done loading,
                        // which holds more shelves back meanwhile.
                        .task(id: "\(token)|\(client.homeLoading)") {
                            if !client.homeLoading { await client.loadMoreHome() }
                        }
                }
            }
            .frame(maxWidth: .infinity)
            .padding(.horizontal, 16)
        }
    }
}

/// Why Home didn't load again (a chip's, or a pull to refresh), over the shelves still
/// showing, with Try Again for the chip last asked for.
private struct HomeErrorBanner: View {
    let message: String
    let retry: () async -> Void

    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: "exclamationmark.triangle.fill")
                .foregroundStyle(.secondary)
            VStack(alignment: .leading, spacing: 1) {
                Text("Couldn't Load Home")
                    .font(.subheadline.weight(.semibold))
                Text(message)
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                    .lineLimit(2)
            }
            Spacer(minLength: 0)
            Button("Try Again") { Task { await retry() } }
                .buttonStyle(.bordered)
                .buttonBorderShape(.capsule)
        }
        .padding(12)
        .background(.fill.tertiary, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
        .padding(.horizontal, 16)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("Home error")
    }
}

/// Home's mood chips, in a row that scrolls. Tapping one filters Home; tapping the one
/// selected clears it (its params are the ones that do), as on the Mac.
private struct HomeChips: View {
    let chips: [YtmHomeChip]
    /// A chip's Home is loading.
    let loading: Bool
    let pick: (YtmHomeChip) async -> Void

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                ForEach(chips) { chip in
                    Button {
                        Task { await pick(chip) }
                    } label: {
                        Text(chip.title)
                            .font(.subheadline.weight(.medium))
                            .padding(.horizontal, 4)
                    }
                    .buttonBorderShape(.capsule)
                    .modify { button in
                        if chip.selected { button.buttonStyle(.borderedProminent) } else { button.buttonStyle(.bordered).tint(.primary) }
                    }
                    .accessibilityAddTraits(chip.selected ? .isSelected : [])
                }
            }
        }
        .contentMargins(.horizontal, 16, for: .scrollContent)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("Home chips")
        .accessibilityValue(loading ? String(localized: "Loading") : "")
    }
}

private extension View {
    func modify(@ViewBuilder _ body: (Self) -> some View) -> some View { body(self) }
}

/// One of Home's shelves: its title, then its cards, or its songs in columns.
private struct HomeShelfView: View {
    let shelf: YtmHomeShelf

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            VStack(alignment: .leading, spacing: 1) {
                if let strapline = shelf.strapline {
                    Text(strapline)
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(.secondary)
                }
                Text(shelf.title)
                    .font(.title3.bold())
                    .accessibilityAddTraits(.isHeader)
            }
            .padding(.horizontal, 16)
            switch shelf.kind {
            case let .cards(cards):
                HomeCards(cards: cards, context: shelf.title)
            case let .songs(tracks, rows):
                HomeSongColumns(songs: tracks.map { YTMClient.input($0) }, rows: rows, context: shelf.title)
            }
        }
    }
}

/// A shelf's songs (Quick picks), `rows` to a column, a column a page with the next one's
/// edge showing. A tap plays them from that song, as a list's songs do.
private struct HomeSongColumns: View {
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var player: DjAudioEngine
    let songs: [TrackInputDTO]
    let rows: Int
    let context: String

    var body: some View {
        let columns = stride(from: 0, to: songs.count, by: rows).map { Array($0..<min($0 + rows, songs.count)) }
        ScrollView(.horizontal, showsIndicators: false) {
            LazyHStack(alignment: .top, spacing: 16) {
                ForEach(columns, id: \.first) { column in
                    VStack(spacing: 0) {
                        ForEach(column, id: \.self) { i in
                            SongRow(song: songs[i])
                                .padding(.vertical, 6)
                                .songRowActions(songs[i]) {
                                    ArtistPage.play(songs, at: i, context: context, pick: true, store: store, player: player)
                                }
                            if i != column.last { Divider().padding(.leading, 60) }
                        }
                    }
                    .containerRelativeFrame(.horizontal) { width, _ in width * 0.86 }
                }
            }
            .scrollTargetLayout()
        }
        .contentMargins(.horizontal, 16, for: .scrollContent)
        .scrollTargetBehavior(.viewAligned)
    }
}

/// A shelf's cards, in a row that scrolls a card at a time.
private struct HomeCards: View {
    let cards: [YtmHomeCard]
    let context: String

    var body: some View {
        // The shelf's songs, played together from the one tapped.
        let songs = cards.compactMap { card -> TrackInputDTO? in
            if case let .song(track) = card.target { return YTMClient.input(track) }
            return nil
        }
        ScrollView(.horizontal, showsIndicators: false) {
            LazyHStack(alignment: .top, spacing: 14) {
                ForEach(Array(cards.enumerated()), id: \.offset) { _, card in
                    HomeCard(card: card, songs: songs, context: context)
                }
            }
            .scrollTargetLayout()
        }
        .contentMargins(.horizontal, 16, for: .scrollContent)
        .scrollTargetBehavior(.viewAligned)
    }
}

/// A card: its cover (round for an artist), title and line. A song plays; a release or a
/// playlist opens its songs (a playlist in the library, as the library shows it); an
/// artist opens their page.
private struct HomeCard: View {
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var player: DjAudioEngine
    @Environment(\.openArtist) private var openArtist
    let card: YtmHomeCard
    let songs: [TrackInputDTO]
    let context: String

    static let side: CGFloat = 144

    /// Its line, with the separator the app's lines have.
    private var line: String { card.subtitle.replacingOccurrences(of: " • ", with: " · ") }

    var body: some View {
        switch card.target {
        case let .song(track):
            let song = YTMClient.input(track)
            label.songRowActions(song) {
                let index = songs.firstIndex { $0.video_id == song.video_id } ?? 0
                return ArtistPage.play(songs, at: index, context: context, pick: true, store: store, player: player)
            }
        case let .playlist(id):
            if client.playlists.contains(where: { $0.id == id }) {
                NavigationLink(value: PlaylistRoute(id: id, title: card.title)) { label }.buttonStyle(.plain)
            } else {
                NavigationLink(value: SongListRoute(title: card.title, source: .playlist(id), artURL: card.artURL, subtitle: line)) { label }
                    .buttonStyle(.plain)
            }
        case let .album(browseId, playlistId):
            let release = YtmRelease(id: browseId, title: card.title, kind: "Album", year: nil, artURL: card.artURL,
                                     playlistId: playlistId, explicit: false)
            NavigationLink(value: SongListRoute(title: card.title, source: .release(release, artist: card.artist ?? "", artistId: card.artistId ?? ""),
                                                artURL: card.artURL, subtitle: line)) { label }
                .buttonStyle(.plain)
                .contextMenu {
                    let llState = store.listenLaterAlbumState(browseId)
                    if llState == .unlistened {
                        Button {
                            store.removeListenLater(id: "album:\(browseId)")
                            client.notice = String(localized: "Removed from Listen Later")
                        } label: {
                            Label("Remove from Listen Later", systemImage: "checkmark.circle.fill")
                        }
                    } else {
                        Button {
                            ListenLaterActions.saveAlbum(
                                albumId: browseId,
                                title: card.title,
                                artist: card.artist ?? "",
                                artistId: card.artistId,
                                artURL: card.artURL,
                                playlistId: playlistId,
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
                }
        case let .artist(id):
            Button { openArtist?(ArtistRoute(browseId: id, name: card.title)) } label: { label }
                .buttonStyle(.plain)
        }
    }

    private var label: some View {
        VStack(alignment: card.round ? .center : .leading, spacing: 6) {
            ArtworkView(url: card.artURL, placeholder: placeholder, size: Self.side, corner: card.round ? Self.side / 2 : 10)
            VStack(alignment: card.round ? .center : .leading, spacing: 1) {
                Text(card.title)
                    .font(.subheadline.weight(.semibold))
                    .lineLimit(1)
                if !line.isEmpty {
                    Text(line)
                        .font(.footnote)
                        .foregroundStyle(Color.primary.opacity(0.76))
                        .lineLimit(1)
                }
            }
            .multilineTextAlignment(card.round ? .center : .leading)
        }
        .frame(width: Self.side, alignment: card.round ? .center : .leading)
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
    }

    private var placeholder: String {
        switch card.target {
        case .song: "music.note"
        case .album: "square.stack"
        case .playlist: "music.note.list"
        case .artist: "music.mic"
        }
    }
}

/// Home's shelves before they come: their shapes, quietly.
private struct HomePlaceholder: View {
    var body: some View {
        VStack(alignment: .leading, spacing: 28) {
            ForEach(0..<3, id: \.self) { _ in
                VStack(alignment: .leading, spacing: 12) {
                    RoundedRectangle(cornerRadius: 5).frame(width: 150, height: 22)
                    HStack(alignment: .top, spacing: 14) {
                        ForEach(0..<3, id: \.self) { _ in
                            VStack(alignment: .leading, spacing: 8) {
                                RoundedRectangle(cornerRadius: 10).frame(width: HomeCard.side, height: HomeCard.side)
                                RoundedRectangle(cornerRadius: 3).frame(width: 110, height: 12)
                                RoundedRectangle(cornerRadius: 3).frame(width: 80, height: 10)
                            }
                        }
                    }
                }
            }
        }
        .foregroundStyle(.fill.tertiary)
        .padding(.horizontal, 16)
        .frame(maxWidth: .infinity, alignment: .leading)
        .clipped()
        .accessibilityElement()
        .accessibilityLabel("Loading Home")
    }
}


private struct LocalTrackShelf: View {
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var player: DjAudioEngine
    let title: String
    let tracks: [TrackRecordDTO]

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(title)
                .font(.title3.bold())
                .accessibilityAddTraits(.isHeader)
                .padding(.horizontal, 16)
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(alignment: .top, spacing: 14) {
                    ForEach(Array(tracks.enumerated()), id: \.element.id) { idx, track in
                        let input = track.toInput()
                        Button {
                            player.playList(tracks, startAt: idx, context: .named(title))
                        } label: {
                            VStack(alignment: .leading, spacing: 6) {
                                ArtworkView(url: track.art_url, placeholder: track.is_upload ? "arrow.up.circle.fill" : "music.note", size: HomeCard.side, corner: 10)
                                Text(store.displayTitle(for: input))
                                    .font(.subheadline.weight(.semibold))
                                    .lineLimit(2)
                                Text(store.displayArtist(for: input))
                                    .font(.footnote)
                                    .foregroundStyle(Color.primary.opacity(0.76))
                                    .lineLimit(2)
                            }
                            .multilineTextAlignment(.leading)
                            .frame(width: HomeCard.side, alignment: .leading)
                        }
                        .buttonStyle(.plain)
                        .contextMenu { SongMenuItems(track: input, origin: nil) }
                    }
                }
                .padding(.horizontal, 16)
            }
        }
    }
}

private struct LocalListenLaterCard: View {
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var player: DjAudioEngine
    let item: ListenLaterItemDTO
    let single: Bool

    var body: some View {
        if item.kind == .album {
            NavigationLink(value: item.albumSongRoute()) { label }
                .buttonStyle(.plain)
        } else {
            Button {
                if let rec = store.ensureRecord(for: item.toTrackInput()) {
                    player.playList([rec], startAt: 0, context: .named("Listen Later"))
                }
            } label: { label }
            .buttonStyle(.plain)
        }
    }

    private var label: some View {
        let layout = single ? AnyLayout(HStackLayout(spacing: 12)) : AnyLayout(VStackLayout(alignment: .leading, spacing: 6))
        return layout {
            ArtworkView(url: item.art_url, placeholder: item.kind == .album ? "opticaldisc" : "music.note",
                        size: single ? 56 : HomeCard.side, corner: 8)
            VStack(alignment: .leading, spacing: 3) {
                Text(item.title)
                    .font(.subheadline.weight(.semibold))
                    .lineLimit(2)
                Text(item.artist)
                    .font(.footnote)
                    .foregroundStyle(Color.primary.opacity(0.76))
                    .lineLimit(2)
            }
            if single {
                Spacer(minLength: 4)
                Image(systemName: item.kind == .album ? "chevron.right" : "play.fill")
                    .foregroundStyle(Color.primary.opacity(0.8))
                    .frame(width: 44)
                    .accessibilityHidden(true)
            }
        }
        .multilineTextAlignment(.leading)
        .frame(width: single ? nil : HomeCard.side, alignment: .leading)
        .contentShape(Rectangle())
    }
}
