import SwiftUI
import UIKit

/// Smoothly animatable RGB gradient backdrop — SwiftUI interpolates the underlying RGB components
/// on every frame (~0.38s ease-out) whenever the playing track or artwork changes.
struct AmbientGradientCanvas: View, Animatable {
    var r: Double
    var g: Double
    var b: Double
    var intensity: Double = 0.44

    var animatableData: AnimatablePair<Double, AnimatablePair<Double, Double>> {
        get { AnimatablePair(r, AnimatablePair(g, b)) }
        set {
            r = newValue.first
            g = newValue.second.first
            b = newValue.second.second
        }
    }

    init(color: Color, intensity: Double = 0.44) {
        let ui = UIColor(color)
        var red: CGFloat = 0.28
        var green: CGFloat = 0.16
        var blue: CGFloat = 0.24
        var alpha: CGFloat = 1
        ui.getRed(&red, green: &green, blue: &blue, alpha: &alpha)
        self.r = Double(red)
        self.g = Double(green)
        self.b = Double(blue)
        self.intensity = intensity
    }

    private static let deepBase = Color(red: 0.045, green: 0.042, blue: 0.058)
    private static let deepestBase = Color(red: 0.025, green: 0.024, blue: 0.032)

    var body: some View {
        let color = Color(red: r, green: g, blue: b)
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
    }
}

/// Applies a dynamic ambient gradient based on the currently playing track's cover art.
struct PlayingAmbientModifier: ViewModifier {
    @EnvironmentObject private var player: DjAudioEngine
    var intensity: Double = 0.38
    @State private var resolved: Color = Color(red: 0.28, green: 0.16, blue: 0.24)

    private var artKey: String {
        player.currentTrack?.art_url ?? ""
    }

    func body(content: Content) -> some View {
        content
            .scrollContentBackground(.hidden)
            .background {
                AmbientGradientCanvas(color: resolved, intensity: intensity)
                    .animation(.easeInOut(duration: 0.38), value: resolved)
            }
            .task(id: artKey) {
                guard !artKey.isEmpty, let url = Artwork.url(artKey, px: 200) else {
                    withAnimation(.easeInOut(duration: 0.38)) {
                        resolved = Color(red: 0.28, green: 0.16, blue: 0.24)
                    }
                    return
                }
                if let cached = ArtworkLoader.shared.backdropColorNow(url) {
                    withAnimation(.easeInOut(duration: 0.38)) {
                        resolved = Color(uiColor: cached)
                    }
                }
                if let fresh = await ArtworkLoader.shared.backdropColor(url) {
                    withAnimation(.easeInOut(duration: 0.38)) {
                        resolved = Color(uiColor: fresh)
                    }
                }
            }
    }
}

/// Applies a dynamic ambient gradient based on a specific cover URL shown on screen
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
                    .animation(.easeInOut(duration: 0.38), value: resolved ?? fallback)
            }
            .task(id: artURL ?? "") {
                guard let art = artURL, let url = Artwork.url(art, px: 200) else {
                    withAnimation(.easeInOut(duration: 0.38)) { resolved = nil }
                    return
                }
                if let cached = ArtworkLoader.shared.backdropColorNow(url) {
                    withAnimation(.easeInOut(duration: 0.38)) { resolved = Color(uiColor: cached) }
                }
                if let fresh = await ArtworkLoader.shared.backdropColor(url) {
                    withAnimation(.easeInOut(duration: 0.38)) { resolved = Color(uiColor: fresh) }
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
