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
        .sheet(isPresented: $showNowPlaying) {
            NowPlayingSheet()
        }
    }
}

struct MiniPlayerBar: View {
    @EnvironmentObject private var player: DjAudioEngine
    let track: TrackRecordDTO

    var body: some View {
        HStack(spacing: 12) {
            RoundedRectangle(cornerRadius: 8)
                .fill(Color.pink.opacity(0.22))
                .frame(width: 42, height: 42)
                .overlay(Image(systemName: player.djMixEnabled ? "waveform.circle.fill" : "music.note").foregroundStyle(.pink))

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
