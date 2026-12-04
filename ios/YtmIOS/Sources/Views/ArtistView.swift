import SwiftUI
import UIKit

/// An artist page to open: by its id, or by the name a song credits (songs here carry
/// names, not ids), found by searching.
struct ArtistRoute: Identifiable, Hashable {
    let browseId: String?
    let name: String

    var id: String { browseId ?? "name:\(name)" }

    /// The first artist a song credits ("Doja Cat, The Weeknd": Doja Cat).
    static func credited(_ artist: String) -> ArtistRoute? {
        let first = artist.components(separatedBy: ", ").first?.trimmingCharacters(in: .whitespaces) ?? ""
        return first.isEmpty ? nil : ArtistRoute(browseId: nil, name: first)
    }
}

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

/// The colours an artist page takes from the foot of their photo, so the photo runs into
/// the page: that colour, the text on it, and the fill of what's raised on it.
struct ArtistTint: Equatable {
    let background: Color
    /// Light text (a dark page) or dark.
    let dark: Bool

    static let fallback = ArtistTint(background: Color(red: 0.16, green: 0.15, blue: 0.17), dark: true)

    init(background: Color, dark: Bool) {
        self.background = background
        self.dark = dark
    }

    /// A colour toned to sit under text: never so saturated that it shouts, and clearly to
    /// one side of the middle: a pale colour stays pale under dark text; anything else is
    /// taken down to where white text reads on it well (contrast 6:1 and up).
    init(_ color: UIColor) {
        var h: CGFloat = 0, s: CGFloat = 0, b: CGFloat = 0
        color.getHue(&h, saturation: &s, brightness: &b, alpha: nil)
        s = min(s, 0.7)
        func luminance(_ b: CGFloat) -> CGFloat {
            var r: CGFloat = 0, g: CGFloat = 0, bl: CGFloat = 0
            UIColor(hue: h, saturation: s, brightness: b, alpha: 1).getRed(&r, green: &g, blue: &bl, alpha: nil)
            func lin(_ c: CGFloat) -> CGFloat { c <= 0.04045 ? c / 12.92 : pow((c + 0.055) / 1.055, 2.4) }
            return 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(bl)
        }
        let light = luminance(b) >= 0.45
        if light {
            b = min(b, 0.95)
        } else {
            while b > 0.1, luminance(b) > 0.125 { b -= 0.01 }
            b = max(b, 0.1)
        }
        self.init(background: Color(uiColor: UIColor(hue: h, saturation: s, brightness: b, alpha: 1)), dark: !light)
    }

    var raised: Color { dark ? .white.opacity(0.14) : .black.opacity(0.08) }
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

    private enum Busy { case play, station, subscribe }

    var body: some View {
        ScrollView {
            VStack(spacing: 0) {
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
        .background(tint.background.ignoresSafeArea())
        .environment(\.colorScheme, tint.dark ? .dark : .light)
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
                    tint.background
                }
            }
            .clipped()
            .overlay {
                LinearGradient(stops: [
                    .init(color: tint.background.opacity(0), location: 0.45),
                    .init(color: tint.background.opacity(0.75), location: 0.82),
                    .init(color: tint.background, location: 1),
                ], startPoint: .top, endPoint: .bottom)
            }
            .overlay(alignment: .bottom) {
                Text(artist?.name ?? route.name)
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
            round(artist.subscribed ? "star.fill" : "star", label: artist.subscribed ? "Unsubscribe" : "Subscribe", busy: busy == .subscribe) {
                Task { await subscribe(artist) }
            }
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
                Circle().fill(tint.raised)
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
        .buttonStyle(.plain)
        .accessibilityLabel(label)
    }

    private func featured(_ release: YtmRelease, single: Bool, artist: YtmArtist) -> some View {
        let route = SongListRoute(title: release.title, playlistId: release.playlistId, artURL: release.artURL,
                                  subtitle: [artist.name, release.kind, release.year.map(String.init)].compactMap { $0 }.joined(separator: " · "))
        return NavigationLink(value: route) {
            HStack(spacing: 14) {
                ArtworkView(url: release.artURL, placeholder: "square.stack", size: 64, corner: 8)
                VStack(alignment: .leading, spacing: 2) {
                    Text(single ? "FEATURED SINGLE" : "FEATURED ALBUM")
                        .font(.caption2.weight(.semibold))
                        .foregroundStyle(.secondary)
                    HStack(spacing: 4) {
                        Text(release.title).font(.headline).lineLimit(1)
                        if release.explicit {
                            Image(systemName: "e.square.fill").font(.caption).foregroundStyle(.secondary)
                                .accessibilityLabel("Explicit")
                        }
                    }
                    Text([release.kind, release.year.map(String.init)].compactMap { $0 }.joined(separator: " · "))
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                }
                Spacer(minLength: 8)
                Button {
                    Task { await playList(release.playlistId, fallback: [], context: release.title) }
                } label: {
                    Image(systemName: "play.fill")
                        .font(.body.weight(.semibold))
                        .frame(width: 40, height: 40)
                        .background(Circle().fill(tint.raised))
                }
                .buttonStyle(.plain)
                .disabled(release.playlistId == nil)
                .accessibilityLabel("Play \(release.title)")
            }
            .padding(12)
            .background(RoundedRectangle(cornerRadius: 20, style: .continuous).fill(tint.raised))
            .contentShape(RoundedRectangle(cornerRadius: 20, style: .continuous))
        }
        .buttonStyle(.plain)
        .foregroundStyle(.primary)
    }

    private func topSongs(_ artist: YtmArtist) -> some View {
        let songs = artist.topSongs.map { YTMClient.input($0) }
        return VStack(alignment: .leading, spacing: 4) {
            NavigationLink(value: SongListRoute(title: String(localized: "Top Songs"), playlistId: artist.topSongsPlaylistId, artURL: nil, subtitle: artist.name)) {
                HStack(spacing: 4) {
                    Text("Top Songs").font(.title3.bold())
                    Image(systemName: "chevron.right").font(.subheadline.weight(.bold)).foregroundStyle(.secondary)
                }
            }
            .buttonStyle(.plain)
            .disabled(artist.topSongsPlaylistId == nil)
            .padding(.horizontal, 20)
            .padding(.bottom, 4)
            ForEach(Array(songs.enumerated()), id: \.element.video_id) { idx, song in
                SongRow(song: song, detail: song.album ?? song.artist)
                    .padding(.horizontal, 20)
                    .padding(.vertical, 6)
                    .songRowActions(song) { play(songs, at: idx, context: artist.name) }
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
                tint = ArtistTint(color)
            }
        } catch {
            problem = error.localizedDescription
        }
    }

    private func subscribe(_ artist: YtmArtist) async {
        busy = .subscribe
        defer { busy = nil }
        let now = await client.setSubscribed(artist, !artist.subscribed)
        self.artist?.subscribed = now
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

    private func play(_ songs: [TrackInputDTO], at index: Int, context: String) {
        ArtistPage.play(songs, at: index, context: context, store: store, player: player)
    }

    /// Plays songs from YouTube Music, kept in the store as a search result's are.
    static func play(_ songs: [TrackInputDTO], at index: Int, context: String, store: YtmCoreStore, player: DjAudioEngine) {
        guard !songs.isEmpty else { return }
        store.upsertTracks(songs)
        let byId = Dictionary(store.tracks.map { ($0.video_id, $0) }, uniquingKeysWith: { a, _ in a })
        let records = songs.compactMap { byId[$0.video_id] }
        let start = songs.indices.contains(index) ? records.firstIndex { $0.video_id == songs[index].video_id } ?? 0 : 0
        player.playList(records, startAt: start, context: context)
    }
}

/// A list of songs from YouTube Music: a release, or an artist's top songs.
struct SongListRoute: Hashable {
    let title: String
    let playlistId: String?
    let artURL: String?
    let subtitle: String
}

/// A release's (or an artist's top) songs, playable in order or shuffled.
struct SongListView: View {
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var player: DjAudioEngine

    let route: SongListRoute
    @State private var songs: [TrackInputDTO]?
    @State private var problem: String?

    var body: some View {
        List {
            Section {
                if let art = route.artURL {
                    VStack(spacing: 10) {
                        ArtworkView(url: art, placeholder: "square.stack", size: 220, corner: 10)
                            .shadow(color: .black.opacity(0.25), radius: 12, y: 6)
                        Text(route.subtitle).font(.subheadline).foregroundStyle(.secondary).multilineTextAlignment(.center)
                    }
                    .frame(maxWidth: .infinity)
                    .listRowSeparator(.hidden)
                }
                if let songs {
                    PlayShuffleButtons {
                        ArtistPage.play(songs, at: 0, context: route.title, store: store, player: player)
                    } shuffle: {
                        ArtistPage.play(songs.shuffled(), at: 0, context: route.title, store: store, player: player)
                    }
                    ForEach(Array(songs.enumerated()), id: \.offset) { idx, song in
                        SongRow(song: song)
                            .songRowActions(song) { ArtistPage.play(songs, at: idx, context: route.title, store: store, player: player) }
                    }
                } else if let problem {
                    Text(problem).foregroundStyle(.secondary)
                } else {
                    ProgressView().frame(maxWidth: .infinity)
                }
            }
        }
        .listStyle(.plain)
        .navigationTitle(route.title)
        .navigationBarTitleDisplayMode(.inline)
        .task {
            guard songs == nil, let id = route.playlistId else { return }
            do {
                songs = try await client.songs(ofPlaylist: id)
            } catch {
                problem = error.localizedDescription
            }
        }
    }
}
