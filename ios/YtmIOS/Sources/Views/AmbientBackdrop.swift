import SwiftUI

/// Rich, atmospheric gradient backdrop driven by either the artwork currently on screen
/// (playlists, albums) or the currently playing track across top-level tabs.
struct AmbientGradientCanvas: View {
    let color: Color
    var intensity: Double = 0.44

    private static let deepBase = Color(red: 0.045, green: 0.042, blue: 0.058)
    private static let deepestBase = Color(red: 0.025, green: 0.024, blue: 0.032)

    var body: some View {
        ZStack {
            LinearGradient(
                stops: [
                    .init(color: color.opacity(intensity), location: 0.0),
                    .init(color: color.opacity(intensity * 0.42), location: 0.34),
                    .init(color: Self.deepBase, location: 0.68),
                    .init(color: Self.deepestBase, location: 1.0),
                ],
                startPoint: .top,
                endPoint: .bottom
            )
            RadialGradient(
                colors: [color.opacity(intensity * 0.48), .clear],
                center: UnitPoint(x: 0.25, y: 0.04),
                startRadius: 10,
                endRadius: 340
            )
        }
        .ignoresSafeArea()
        .animation(.easeInOut(duration: 0.7), value: color)
    }
}

/// Applies a dynamic ambient gradient based on the currently playing track's cover artwork.
struct PlayingAmbientModifier: ViewModifier {
    @EnvironmentObject private var player: DjAudioEngine
    @State private var resolved: Color = Self.idleTint
    var intensity: Double = 0.38

    private static let idleTint = Color(red: 0.36, green: 0.22, blue: 0.34)

    func body(content: Content) -> some View {
        content
            .scrollContentBackground(.hidden)
            .background {
                AmbientGradientCanvas(color: resolved, intensity: intensity)
            }
            .task(id: player.currentTrack?.art_url ?? "") {
                guard let art = player.currentTrack?.art_url,
                      let url = Artwork.url(art, px: 200)
                else {
                    resolved = Self.idleTint
                    return
                }
                if let cached = ArtworkLoader.shared.backdropColorNow(url) {
                    resolved = Color(uiColor: cached)
                }
                if let fresh = await ArtworkLoader.shared.backdropColor(url) {
                    resolved = Color(uiColor: fresh)
                }
            }
    }
}

/// Applies a dynamic ambient gradient based on a specific cover artwork on screen
/// (e.g. a playlist cover, album cover, or custom theme tint for Liked Songs / Uploads).
struct ArtworkAmbientModifier: ViewModifier {
    let artURL: String?
    let fallback: Color
    var intensity: Double = 0.50
    @State private var resolved: Color?

    func body(content: Content) -> some View {
        content
            .scrollContentBackground(.hidden)
            .background {
                AmbientGradientCanvas(color: resolved ?? fallback, intensity: intensity)
            }
            .task(id: artURL ?? "") {
                guard let art = artURL, let url = Artwork.url(art, px: 200) else {
                    resolved = nil
                    return
                }
                if let cached = ArtworkLoader.shared.backdropColorNow(url) {
                    resolved = Color(uiColor: cached)
                }
                if let fresh = await ArtworkLoader.shared.backdropColor(url) {
                    resolved = Color(uiColor: fresh)
                }
            }
    }
}

extension View {
    func playingAmbientBackground(intensity: Double = 0.38) -> some View {
        modifier(PlayingAmbientModifier(intensity: intensity))
    }

    func artworkAmbientBackground(
        artURL: String?,
        fallback: Color = Color(red: 0.34, green: 0.22, blue: 0.36),
        intensity: Double = 0.50
    ) -> some View {
        modifier(ArtworkAmbientModifier(artURL: artURL, fallback: fallback, intensity: intensity))
    }
}
