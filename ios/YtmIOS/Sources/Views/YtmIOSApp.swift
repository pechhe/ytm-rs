import SwiftUI

@main
struct YtmIOSApp: App {
    @StateObject private var store = YtmCoreStore()
    @StateObject private var client = YTMClient()
    @StateObject private var player = DjAudioEngine()

    var body: some Scene {
        WindowGroup {
            RootTabView()
                .environmentObject(store)
                .environmentObject(client)
                .environmentObject(player)
                .preferredColorScheme(.dark)
                .onAppear {
                    player.bind(store: store, client: client)
                    #if DEBUG
                    if Demo.isOn {
                        Demo.seed(store: store, client: client, player: player)
                        return
                    }
                    #endif
                    if client.isSignedIn {
                        Task { await client.syncLibrary(into: store) }
                    }
                }
        }
    }
}

struct RootTabView: View {
    @EnvironmentObject private var player: DjAudioEngine
    @State private var showNowPlaying = false

    var body: some View {
        ZStack(alignment: .bottom) {
            TabView {
                LibraryView()
                    .tabItem { Label("Library", systemImage: "music.note.list") }

                SmartPlaylistsView()
                    .tabItem { Label("Smart", systemImage: "sparkles") }

                SearchView()
                    .tabItem { Label("Search", systemImage: "magnifyingglass") }

                SettingsView()
                    .tabItem { Label("Settings", systemImage: "gearshape") }
            }
            .tint(.pink)

            if let track = player.currentTrack {
                MiniPlayerBar(track: track)
                    .padding(.horizontal, 12)
                    .padding(.bottom, 54)
                    .onTapGesture { showNowPlaying = true }
            }
        }
        .songNotices()
        .fullScreenCover(isPresented: $showNowPlaying) {
            NowPlayingView()
        }
        #if DEBUG
        .onAppear {
            if Demo.isOn, Demo.panel != "library" { showNowPlaying = true }
        }
        #endif
    }
}

struct MiniPlayerBar: View {
    @EnvironmentObject private var player: DjAudioEngine
    let track: TrackRecordDTO

    var body: some View {
        HStack(spacing: 12) {
            ArtworkView(url: track.art_url, placeholder: track.is_upload ? "arrow.up.circle.fill" : "music.note", size: 42, corner: 8)

            VStack(alignment: .leading, spacing: 2) {
                Text(track.title)
                    .font(.subheadline.weight(.semibold))
                    .lineLimit(1)
                if let banner = player.statusBanner {
                    Text(banner)
                        .font(.caption2)
                        .foregroundStyle(.orange)
                        .lineLimit(2)
                } else {
                HStack(spacing: 6) {
                        Text(track.artist)
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                        if let bpm = track.bpm {
                            Text("\(Int(bpm.rounded())) BPM\(track.musical_key.map { " · \($0)" } ?? "")")
                                .font(.caption2.weight(.semibold))
                                .foregroundStyle(.pink)
                        }
                    }
                }
            }

            Spacer()

            Button {
                player.togglePlayPause()
            } label: {
                Image(systemName: player.isPlaying ? "pause.fill" : "play.fill")
                    .font(.title3)
                    .foregroundStyle(.primary)
            }
            .buttonStyle(.plain)

            Button {
                player.next(manual: true)
            } label: {
                Image(systemName: "forward.fill")
                    .font(.body)
                    .foregroundStyle(.secondary)
            }
            .buttonStyle(.plain)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .background(.ultraThinMaterial, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
        .shadow(color: .black.opacity(0.35), radius: 10, y: 4)
    }
}

#if DEBUG
/// Screenshot runs, without signing in or playing audio: `-YtmDemo YES` fills the library
/// with real songs' covers and opens Now Playing; `-YtmDemoTrack N` picks the song,
/// `-YtmDemoPanel library|menu|dj|queue` what's open.
enum Demo {
    static var isOn: Bool { UserDefaults.standard.bool(forKey: "YtmDemo") }
    static var panel: String? { UserDefaults.standard.string(forKey: "YtmDemoPanel") }

    private static let songs: [(String, String, String, String, UInt32, String)] = [
        ("NMRhx71bGo4", "Let It Happen", "Tame Impala", "Currents", 468, "J67cuSWAzGMlj8d9orcAZjPHsl8RWcXIXkT1d8mGmx9jmXPvXkYpFzuLnucmaqJwVMqxPlSq1GbqPeQy"),
        ("NSTUVHsb9xw", "Happier Than Ever", "Billie Eilish", "Happier Than Ever", 299, "pWO2rD8Q-ewDGhzt6_WU4ML9IVEdSxys8ENJMKr1msKrGC1PDIFycSNbwhoT9zoDdTp4X7ioo2T42S0"),
        ("wU26xVT_vBU", "One More Time (Radio Edit)", "Daft Punk", "One More Time", 321, "_pY9BvNbeIpT2PUw_hQszOM3PZzmBRdi5uGNL8U6ZVE8AvApw7WqgMotzoGg7kk_ip8yj9VBkAJlgwv7_A"),
        ("Q6MhT4n9nKI", "Delilah (pull me out of this)", "Fred again.. & Delilah Montagu", "Actual Life 3", 251, "-Z36hDM3qPoz7zOQN0npbjGB1tAhuSNqmuKSGq_LmX7hzcqPOwf7HZTGfFq0dH4jevzJ5pL_GxwzfcbX"),
        ("JFaNw765L2E", "10% (feat. Kali Uchis)", "KAYTRANADA", "BUBBA", 187, "2N3HPOLUebBuocb-Qb-yx7VxPEg20RyFmOtA7pgoHJVxIyWbIkea5P5R1N5rIhLPg0ZeBxGOb7_TBOMGOQ"),
        ("VNg3MxYKSi0", "Latch (feat. Sam Smith)", "Disclosure", "Latch", 257, "G05aLusDwl3E2LE3jVnIQ_GERNgkzhhyUDU9tViR9Ajbl_QyQcg-2ucWf_EsibIV8z3ST7Y4OoijiZL9"),
        ("lXc8EHmFXOM", "Glue", "Bicep", "Bicep", 270, "z1XbjaEeIeXgmAsR3HuBZa9euPyg6LfqxsXhBRTCMWnqTJ7cj8-5kkztsnlfXFHllFdF_RUZP5Kxc7ZK"),
        ("J7p4bzqLvCw", "Blinding Lights", "The Weeknd", "Blinding Lights", 202, "R_cjQK3wwLPEzri1jerx-79zgzGocoKvwGU3NMONaTsaMM0Idd641pfB8r5jgfpn6I8JAoFtf9RBIcI"),
    ]

    @MainActor
    static func seed(store: YtmCoreStore, client: YTMClient, player: DjAudioEngine) {
        let inputs = songs.map { id, title, artist, album, secs, art in
            TrackInputDTO(video_id: id, title: title, artist: artist, album: album, duration_secs: secs,
                          art_url: "https://yt3.googleusercontent.com/\(art)=w120-h120-l90-rj", is_upload: false)
        }
        store.upsertTracks(Array(inputs.prefix(3)), liked: true)
        store.upsertTracks(Array(inputs.dropFirst(3)))
        let ids = inputs.map(\.video_id)
        client.showDemoPlaylists([
            YtmPlaylistSummary(id: "LM", title: "Liked Music", subtitle: "Auto playlist", artURL: nil),
            YtmPlaylistSummary(id: "PLdemo1", title: "Late Night Drives", subtitle: "Henry · 8 songs", artURL: inputs[0].art_url),
            YtmPlaylistSummary(id: "PLdemo2", title: "Warm-up", subtitle: "Henry · 5 songs", artURL: inputs[4].art_url),
        ], trackIds: ["LM": Array(ids.prefix(3)), "PLdemo1": ids, "PLdemo2": Array(ids.suffix(5))])
        let byId = Dictionary(store.tracks.map { ($0.video_id, $0) }, uniquingKeysWith: { a, _ in a })
        player.queue = ids.compactMap { byId[$0] }
        player.currentIndex = min(max(0, UserDefaults.standard.integer(forKey: "YtmDemoTrack")), player.queue.count - 1)
        player.contextName = "Late Night Drives"
        player.durationSecs = Double(player.currentTrack?.duration_secs ?? 200)
        player.positionSecs = 83
        player.recomputeTransitionPlan()
    }
}
#endif
