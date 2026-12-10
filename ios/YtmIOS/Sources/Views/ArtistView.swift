import SwiftUI
import UIKit

private struct OpenArtistKey: EnvironmentKey {
    static let defaultValue: (@MainActor (ArtistRoute) -> Void)? = nil
}

extension EnvironmentValues {
    /// Opens an artist's page; nil where none can open.
    var openArtist: (@MainActor (ArtistRoute) -> Void)? {
        get { self[OpenArtistKey.self] }
        set { self[OpenArtistKey.self] = newValue }
    }
}

extension View {
    /// Artist pages opened from inside this view come up over it, as a sheet that pages
    /// within itself (an artist's release, another artist).
    func artistPages(_ route: Binding<ArtistRoute?>) -> some View {
        environment(\.openArtist) { route.wrappedValue = $0 }
            .sheet(item: route) { ArtistSheet(start: $0) }
    }
}

/// The sheet artist pages open in, with its own stack: what they open goes on it.
private struct ArtistSheet: View {
    let start: ArtistRoute
    @State private var path = NavigationPath()

    var body: some View {
        NavigationStack(path: $path) {
            ArtistPage(route: start, isRoot: true)
                .navigationDestination(for: ArtistRoute.self) { ArtistPage(route: $0, isRoot: false) }
                .navigationDestination(for: SongListRoute.self) { SongListView(route: $0) }
        }
        .environment(\.openArtist) { path.append($0) }
    }
}

extension ArtistTint.RGB {
    init(_ color: UIColor) {
        var r: CGFloat = 0, g: CGFloat = 0, b: CGFloat = 0
        color.getRed(&r, green: &g, blue: &b, alpha: nil)
        self.init(Double(r), Double(g), Double(b))
    }

    var color: Color { Color(red: r, green: g, blue: b) }
}

/// A button on an artist page whose fill shows it's pressed, its label kept as it is (a
/// dimmed label would no longer read).
private struct RaisedButtonStyle<S: Shape>: ButtonStyle {
    let tint: ArtistTint
    let shape: S

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .foregroundStyle(tint.text.color)
            .background(shape.fill((configuration.isPressed ? tint.pressed : tint.raised).color))
            .contentShape(shape)
    }
}

/// An artist's page, as Apple Music shows one: their photo with their name, Subscribe,
/// Play (their top songs) and their station, their newest release, and their top songs,
/// all on the colour the photo ends in.
struct ArtistPage: View {
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var player: DjAudioEngine
    @Environment(\.dismiss) private var dismiss

    let route: ArtistRoute
    /// The sheet's first page, which closes it.
    let isRoot: Bool

    @State private var artist: YtmArtist?
    @State private var problem: String?
    @State private var tint = ArtistTint.fallback
    @State private var busy: Busy?
    @State private var subscribing = false

    private enum Busy { case play, station }

    var body: some View {
        ScrollView {
            LazyVStack(spacing: 0) {
                hero
                if let artist {
                    controls(artist)
                        .padding(.top, 18)
                    if let pick = artist.featured {
                        featured(pick.release, single: pick.single, artist: artist)
                            .padding(.horizontal, 16)
                            .padding(.top, 26)
                    }
                    if !artist.topSongs.isEmpty {
                        topSongs(artist)
                            .padding(.top, 26)
                    }
                } else if let problem {
                    ContentUnavailableView("Couldn't Load Artist", systemImage: "music.mic", description: Text(problem))
                        .padding(.top, 24)
                } else {
                    ProgressView().padding(.top, 40)
                }
            }
            .padding(.bottom, 32)
        }
        .scrollIndicators(.hidden)
        .ignoresSafeArea(edges: .top)
        .background(tint.background.color.ignoresSafeArea())
        .environment(\.colorScheme, tint.dark ? .dark : .light)
        // Its own text colour, which reads on its fills. Fainter text takes the tint's
        // `secondary` by name: `.secondary` is this colour faded, which wouldn't read.
        .foregroundStyle(tint.text.color)
        .animation(.easeInOut(duration: 0.4), value: tint)
        .navigationBarTitleDisplayMode(.inline)
        .toolbarBackground(.hidden, for: .navigationBar)
        .navigationBarBackButtonHidden(isRoot)
        .toolbar {
            if isRoot {
                ToolbarItem(placement: .topBarLeading) {
                    Button { dismiss() } label: { Image(systemName: "chevron.down") }
                        .accessibilityLabel("Close")
                }
            }
            if let artist {
                ToolbarItem(placement: .topBarTrailing) {
                    ShareLink(item: URL(string: "https://music.youtube.com/channel/\(artist.id)")!) {
                        Image(systemName: "square.and.arrow.up")
                    }
                    .accessibilityLabel("Share")
                }
            }
        }
        .task(id: route) { await load() }
    }

    // MARK: Parts

    /// The photo, square, the name over its foot, running into the page's colour.
    private var hero: some View {
        Color.clear
            .aspectRatio(1, contentMode: .fit)
            .overlay {
                if let photo = artist?.photoURL {
                    // The `-p` crop the address asks for keeps the face in the square.
                    ArtworkImage(url: Artwork.url(photo, px: 1200), placeholder: "music.mic")
                } else {
                    tint.background.color
                }
            }
            .clipped()
            .overlay {
                LinearGradient(stops: [
                    .init(color: tint.background.color.opacity(0), location: 0.45),
                    .init(color: tint.background.color.opacity(0.75), location: 0.82),
                    .init(color: tint.background.color, location: 1),
                ], startPoint: .top, endPoint: .bottom)
            }
            .overlay(alignment: .bottom) {
                // Opened by id, the song's credit may name others too: theirs comes with the page.
                Text(artist?.name ?? (route.browseId == nil ? route.name : ""))
                    .font(.system(size: 34, weight: .bold))
                    .multilineTextAlignment(.center)
                    .lineLimit(2)
                    .minimumScaleFactor(0.6)
                    .foregroundStyle(.primary)
                    .padding(.horizontal, 24)
                    .padding(.bottom, 4)
                    .accessibilityAddTraits(.isHeader)
            }
    }

    private func controls(_ artist: YtmArtist) -> some View {
        HStack(spacing: 18) {
            // At once, and back if YouTube Music doesn't make the change.
            round(artist.subscribed ? "star.fill" : "star", label: artist.subscribed ? "Unsubscribe" : "Subscribe", busy: false) {
                Task { await subscribe(artist) }
            }
            .disabled(subscribing)
            .disabled(!client.isSignedIn || artist.channelId == nil)
            round("play.fill", label: "Play", busy: busy == .play) {
                Task { await playTop(artist) }
            }
            round("dot.radiowaves.left.and.right", label: "Station", busy: busy == .station) {
                Task { await playStation(artist) }
            }
            .disabled(artist.radio == nil)
        }
    }

    private func round(_ symbol: String, label: LocalizedStringKey, busy: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            ZStack {
                if busy {
                    ProgressView()
                } else {
                    Image(systemName: symbol)
                        .font(.title2.weight(.semibold))
                        .foregroundStyle(.primary)
                }
            }
            .frame(width: 64, height: 64)
        }
        .buttonStyle(RaisedButtonStyle(tint: tint, shape: Circle()))
        .accessibilityLabel(label)
    }

    private func featured(_ release: YtmRelease, single: Bool, artist: YtmArtist) -> some View {
        let route = SongListRoute(title: release.title, source: .release(release, artist: artist.name, artistId: artist.id), artURL: release.artURL,
                                  subtitle: release.line(artist: artist.name))
        return NavigationLink(value: route) {
            HStack(spacing: 14) {
                ArtworkView(url: release.artURL, placeholder: "square.stack", size: 64, corner: 8)
                VStack(alignment: .leading, spacing: 2) {
                    Text(single ? "FEATURED SINGLE" : "FEATURED ALBUM")
                        .font(.caption2.weight(.semibold))
                        .foregroundStyle(tint.secondary.color)
                    HStack(spacing: 4) {
                        Text(release.title).font(.headline).lineLimit(1)
                        if release.explicit {
                            Image(systemName: "e.square.fill").font(.caption).foregroundStyle(tint.secondary.color)
                                .accessibilityLabel("Explicit")
                        }
                    }
                    Text(release.line())
                        .font(.subheadline)
                        .foregroundStyle(tint.secondary.color)
                }
                Spacer(minLength: 8)
                Button {
                    Task { await playRelease(route) }
                } label: {
                    Image(systemName: "play.fill")
                        .font(.body.weight(.semibold))
                        .frame(width: 40, height: 40)
                }
                .buttonStyle(RaisedButtonStyle(tint: tint, shape: Circle()))
                .accessibilityLabel("Play \(release.title)")
            }
            .padding(12)
        }
        .buttonStyle(RaisedButtonStyle(tint: tint, shape: RoundedRectangle(cornerRadius: 20, style: .continuous)))
    }

    private func topSongs(_ artist: YtmArtist) -> some View {
        let songs = artist.topSongs.map { YTMClient.input($0) }
        return VStack(alignment: .leading, spacing: 4) {
            NavigationLink(value: SongListRoute(title: String(localized: "Top Songs"), source: artist.topSongsPlaylistId.map { .playlist($0) } ?? .none,
                                                artURL: nil, subtitle: artist.name)) {
                HStack(spacing: 4) {
                    Text("Top Songs").font(.title3.bold())
                    Image(systemName: "chevron.right").font(.subheadline.weight(.bold)).foregroundStyle(tint.secondary.color)
                }
            }
            .buttonStyle(.plain)
            .disabled(artist.topSongsPlaylistId == nil)
            .padding(.horizontal, 20)
            .padding(.bottom, 4)
            ForEach(Array(songs.enumerated()), id: \.element.video_id) { idx, song in
                SongRow(song: song, detail: song.album ?? song.artist, ink: tint.secondary.color)
                    .padding(.horizontal, 20)
                    .padding(.vertical, 6)
                    .songRowActions(song) { play(songs, at: idx, context: artist.name, pick: true) }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    // MARK: Doing

    private func load() async {
        problem = nil
        do {
            var id = route.browseId
            if id == nil {
                id = try await client.findArtist(named: route.name)?.id
            }
            guard let id else {
                problem = String(localized: "YouTube Music has no artist called \(route.name).")
                return
            }
            let page = try await client.artist(id)
            artist = page
            if let url = Artwork.url(page.photoURL, px: 1200), let color = await ArtworkLoader.shared.footColor(url) {
                tint = ArtistTint(ArtistTint.RGB(color))
            }
        } catch {
            problem = error.localizedDescription
        }
    }

    /// The star turns at once, and back (with a notice) if YouTube Music doesn't make the
    /// change.
    private func subscribe(_ artist: YtmArtist) async {
        let want = !artist.subscribed
        subscribing = true
        self.artist?.subscribed = want
        defer { subscribing = false }
        if await !client.setSubscribed(artist, want), self.artist?.id == artist.id {
            self.artist?.subscribed = !want
        }
    }

    /// Every top song (the page lists five), else the five.
    private func playTop(_ artist: YtmArtist) async {
        busy = .play
        defer { busy = nil }
        await playList(artist.topSongsPlaylistId, fallback: artist.topSongs.map { YTMClient.input($0) }, context: artist.name)
    }

    private func playStation(_ artist: YtmArtist) async {
        busy = .station
        defer { busy = nil }
        do {
            play(try await client.station(of: artist), at: 0, context: String(localized: "\(artist.name) Station"))
        } catch {
            client.notice = String(localized: "Couldn't start the station: \(error.localizedDescription)")
        }
    }

    private func playRelease(_ route: SongListRoute) async {
        do {
            play(try await route.songs(client), at: 0, context: route.title)
        } catch {
            client.notice = String(localized: "Couldn't play \(route.title): \(error.localizedDescription)")
        }
    }

    private func playList(_ playlistId: String?, fallback: [TrackInputDTO], context: String) async {
        var songs = fallback
        if let playlistId {
            do {
                songs = try await client.songs(ofPlaylist: playlistId)
            } catch where fallback.isEmpty {
                client.notice = String(localized: "Couldn't play \(context): \(error.localizedDescription)")
            } catch {}
        }
        play(songs, at: 0, context: context)
    }

    @discardableResult
    private func play(_ songs: [TrackInputDTO], at index: Int, context: String, pick: Bool = false) -> PendingPick? {
        ArtistPage.play(songs, at: index, context: context, pick: pick, store: store, player: player)
    }

    /// Plays songs from YouTube Music, kept in the store as a search result's are; a song
    /// tapped in the list (`pick`) asks first while songs are queued: the question, returned.
    @discardableResult
    static func play(_ songs: [TrackInputDTO], at index: Int, context: String, pick: Bool = false, store: YtmCoreStore, player: DjAudioEngine) -> PendingPick? {
        guard !songs.isEmpty else { return nil }
        store.upsertTracks(songs)
        let byId = Dictionary(store.tracks.map { ($0.video_id, $0) }, uniquingKeysWith: { a, _ in a })
        let records = songs.compactMap { byId[$0.video_id] }
        let start = songs.indices.contains(index) ? records.firstIndex { $0.video_id == songs[index].video_id } ?? 0 : 0
        if pick {
            return player.pick(records, startAt: start, context: .named(context))
        }
        player.playList(records, startAt: start, context: .named(context))
        return nil
    }
}

/// A list of songs from YouTube Music: a release, or an artist's top songs.
struct SongListRoute: Hashable {
    enum Source: Hashable {
        case playlist(String)
        /// A release, by its playlist where known, else its page.
        case release(YtmRelease, artist: String, artistId: String)
        /// Nothing to load them from.
        case none
    }

    let title: String
    let source: Source
    let artURL: String?
    let subtitle: String

    func songs(_ client: YTMClient) async throws -> [TrackInputDTO] {
        switch source {
        case .playlist(let id):
            return try await client.songs(ofPlaylist: id)
        case .release(let r, let artist, let artistId):
            if let id = r.playlistId, let songs = try? await client.songs(ofPlaylist: id), !songs.isEmpty { return songs }
            return try await client.songs(ofRelease: r.id, title: r.title, artist: artist, artistId: artistId.isEmpty ? nil : artistId, artURL: r.artURL)
        case .none:
            return []
        }
    }
}

/// A release's (or an artist's top) songs, playable in order or shuffled.
struct SongListView: View {
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var downloads: OfflineDownloadManager

    let route: SongListRoute
    @State private var songs: [TrackInputDTO]?
    @State private var problem: String?
    @State private var scrollOffset: CGFloat = 0

    private var navTitleOpacity: Double {
        Double(min(max((scrollOffset - 160) / 50, 0), 1))
    }

    var body: some View {
        let isAlbumRoute: Bool = {
            if case .release = route.source { return true }
            return false
        }()

        ScrollView {
            LazyVStack(spacing: 0) {
                if let art = route.artURL {
                    GeometryReader { geo in
                        let minY = geo.frame(in: .named("alb-scroll")).minY
                        let collapse = max(0, -minY)
                        let scale = max(0.65, 1.0 - collapse / 360.0)
                        let alpha = max(0.0, 1.0 - collapse / 170.0)
                        HStack {
                            Spacer()
                            ArtworkView(url: Artwork.url(art, px: 544)?.absoluteString ?? art, placeholder: "square.stack", size: 210, corner: 10)
                                .shadow(color: .black.opacity(0.45), radius: 18, y: 8)
                                .scaleEffect(scale)
                                .opacity(alpha)
                            Spacer()
                        }
                        .onChange(of: minY) { _, newY in
                            scrollOffset = max(0, -newY)
                        }
                    }
                    .frame(height: 222)
                }

                VStack(alignment: .leading, spacing: 6) {
                    Text(route.title)
                        .font(.title2.bold())
                        .lineLimit(2)
                    if !route.subtitle.isEmpty {
                        Text(route.subtitle)
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                    if let songs, !songs.isEmpty {
                        HStack(spacing: 14) {
                            Spacer()
                            Button {
                                ArtistPage.play(songs.shuffled(), at: 0, context: route.title, store: store, player: player)
                            } label: {
                                Image(systemName: "shuffle")
                                    .font(.title3.weight(.semibold))
                                    .foregroundStyle(.secondary)
                                    .frame(width: 36, height: 36)
                            }
                            .buttonStyle(.plain)

                            Button {
                                ArtistPage.play(songs, at: 0, context: route.title, store: store, player: player)
                            } label: {
                                Image(systemName: "play.fill")
                                    .font(.body.weight(.bold))
                                    .foregroundStyle(.white)
                                    .frame(width: 44, height: 44)
                                    .background(Color.accentColor, in: Circle())
                            }
                            .buttonStyle(.plain)
                        }
                        .padding(.top, 2)
                    }
                }
                .padding(.horizontal, 16)
                .padding(.bottom, 12)

                if songs?.isEmpty == true {
                    Text("These songs aren't available.")
                        .foregroundStyle(.secondary)
                        .padding(.top, 24)
                } else if let songs {
                    ForEach(Array(songs.enumerated()), id: \.offset) { idx, song in
                        let heard = isAlbumRoute && store.listenLaterListenedAlbumTracks.contains(song.video_id)
                        HStack(spacing: 6) {
                            if heard {
                                Image(systemName: "checkmark.circle.fill")
                                    .font(.subheadline)
                                    .foregroundStyle(Color(red: 30 / 255, green: 215 / 255, blue: 96 / 255))
                            }
                            SongRow(song: song)
                        }
                        .padding(.horizontal, 16)
                        .padding(.vertical, 3)
                        .contentShape(Rectangle())
                        .songRowActions(song) { ArtistPage.play(songs, at: idx, context: route.title, pick: true, store: store, player: player) }
                    }
                } else if let problem {
                    Text(problem)
                        .foregroundStyle(.secondary)
                        .padding(.top, 24)
                } else {
                    ProgressView()
                        .frame(maxWidth: .infinity)
                        .padding(.top, 32)
                }
            }
            .padding(.bottom, 96)
        }
        .coordinateSpace(name: "alb-scroll")
        .artworkAmbientBackground(artURL: route.artURL, intensity: 0.52)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .principal) {
                Text(route.title)
                    .font(.subheadline.weight(.semibold))
                    .lineLimit(1)
                    .opacity(navTitleOpacity)
            }
        }
        .toolbar {
            if case let .release(release, artist, artistId) = route.source {
                ToolbarItem(placement: .topBarTrailing) {
                    let colId = "album:\(release.id)"
                    let isDone = downloads.isCollectionDownloaded(colId)
                    let progress = downloads.collectionProgress[colId]
                    Button {
                        if progress != nil {
                            downloads.cancelCollection(colId)
                        } else if isDone {
                            downloads.removeCollection(colId)
                            client.notice = "Removed album download"
                        } else if let songs {
                            downloads.downloadCollection(id: colId, title: release.title, kind: "album", artURL: release.artURL, tracks: songs, client: client)
                            client.notice = "Downloading \(release.title)…"
                        }
                    } label: {
                        if progress != nil {
                            ProgressView().controlSize(.small)
                        } else if isDone {
                            DownloadedBadge(size: 18)
                        } else {
                            Image(systemName: "arrow.down.circle")
                        }
                    }
                    .disabled(songs == nil)
                    .accessibilityLabel(isDone ? "Remove Download" : "Download Album")
                }
                ToolbarItem(placement: .topBarTrailing) {
                    let state = store.listenLaterAlbumState(release.id)
                    Button {
                        if state == .unlistened {
                            store.removeListenLater(id: "album:\(release.id)")
                            client.notice = String(localized: "Removed from Listen Later")
                        } else {
                            ListenLaterActions.saveAlbum(
                                albumId: release.id,
                                title: release.title,
                                artist: artist,
                                artistId: artistId.isEmpty ? nil : artistId,
                                artURL: release.artURL ?? route.artURL,
                                playlistId: release.playlistId,
                                tracks: songs ?? [],
                                store: store,
                                client: client
                            )
                        }
                    } label: {
                        Image(systemName: state == .unlistened ? "checkmark.circle.fill" : "checklist")
                    }
                    .accessibilityLabel(state == .unlistened ? "Remove from Listen Later" : "Save to Listen Later")
                }
            }
        }
        .task {
            guard songs == nil else { return }
            do {
                let loaded = try await route.songs(client)
                songs = loaded
                if case let .release(release, _, _) = route.source,
                   store.listenLaterAlbumState(release.id) != .notSaved,
                   !loaded.isEmpty
                {
                    store.setListenLaterAlbumTracks(albumId: release.id, tracks: loaded)
                }
            } catch {
                problem = error.localizedDescription
            }
        }
    }
}
