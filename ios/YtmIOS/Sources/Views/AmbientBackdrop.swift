import SwiftUI
import UIKit

enum AmbientSettings {
    static let flowingKey = "flowingBackground"

    static func registerDefaults() {
        UserDefaults.standard.register(defaults: [flowingKey: true])
    }
}

/// Smoothly animatable Spotify-style luminous gradient with the native Metal PeachFlow silk field
/// layered directly ON TOP when Flowing Background is enabled.
struct AmbientGradientCanvas: View, Animatable {
    var r: Double
    var g: Double
    var b: Double
    var intensity: Double = 0.55
    /// True on Now Playing (rich colour carried all the way to the bottom, Spotify-style);
    /// false on browse pages (luminous colour wash fading cleanly into a hue-tinted dark base).
    var fullBleed: Bool = false

    @AppStorage(AmbientSettings.flowingKey) private var flowingEnabled: Bool = true
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.colorScheme) private var scheme
    @Environment(\.colorSchemeContrast) private var contrast
    @State private var startDate = Date()

    var animatableData: AnimatablePair<Double, AnimatablePair<Double, Double>> {
        get { AnimatablePair(r, AnimatablePair(g, b)) }
        set {
            r = newValue.first
            g = newValue.second.first
            b = newValue.second.second
        }
    }

    init(color: Color, intensity: Double = 0.55, fullBleed: Bool = false) {
        AmbientSettings.registerDefaults()
        let ui = UIColor(color)
        var red: CGFloat = 0.36
        var green: CGFloat = 0.28
        var blue: CGFloat = 0.42
        var alpha: CGFloat = 1
        ui.getRed(&red, green: &green, blue: &blue, alpha: &alpha)
        self.r = Double(red)
        self.g = Double(green)
        self.b = Double(blue)
        self.intensity = intensity
        self.fullBleed = fullBleed
    }

    private func spotifyGradient() -> some View {
        let topColor = Color(red: r, green: g, blue: b)
        if fullBleed {
            // Spotify Now Playing style: clean luminous hue at top carrying rich colour all the way down (never muddy black!).
            let upperMid = Color(red: r * 0.84, green: g * 0.84, blue: b * 0.86)
            let lowerMid = Color(red: r * 0.56, green: g * 0.56, blue: b * 0.59)
            let bottom = Color(red: max(0.06, r * 0.34), green: max(0.06, g * 0.34), blue: max(0.08, b * 0.37))
            return LinearGradient(
                stops: [
                    .init(color: topColor, location: 0.0),
                    .init(color: upperMid, location: 0.36),
                    .init(color: lowerMid, location: 0.72),
                    .init(color: bottom, location: 1.0),
                ],
                startPoint: .top,
                endPoint: .bottom
            )
        } else {
            // Spotify browse/playlist header style: clean luminous top glow fading smoothly into a subtly tinted obsidian base.
            let topLift = Color(
                red: min(1.0, r * (0.55 + intensity * 0.65)),
                green: min(1.0, g * (0.55 + intensity * 0.65)),
                blue: min(1.0, b * (0.55 + intensity * 0.65))
            )
            let mid = Color(red: r * 0.44, green: g * 0.44, blue: b * 0.47)
            let deep = Color(red: 0.048 + r * 0.08, green: 0.046 + g * 0.08, blue: 0.062 + b * 0.09)
            let deepest = Color(red: 0.032 + r * 0.04, green: 0.030 + g * 0.04, blue: 0.042 + b * 0.05)
            return LinearGradient(
                stops: [
                    .init(color: topLift, location: 0.0),
                    .init(color: mid, location: 0.28),
                    .init(color: deep, location: 0.64),
                    .init(color: deepest, location: 1.0),
                ],
                startPoint: .top,
                endPoint: .bottom
            )
        }
    }

    var body: some View {
        // Both the gradient and moving highlights sit behind system-colored labels.
        // Keep Now Playing's own dark palette independent of the phone's appearance.
        artwork
            .overlay {
                if !fullBleed {
                    readabilityWash
                }
            }
            .ignoresSafeArea()
    }

    private var readabilityWash: LinearGradient {
        let high = contrast == .increased
        let colors: [Color]
        if scheme == .light {
            // Lift the artwork hue itself toward white, not the near-black base
            // (which would turn even colorful albums gray).
            let scale = 0.24 / max(0.1, r, g, b)
            let tint = Color(red: 0.76 + r * scale, green: 0.76 + g * scale, blue: 0.76 + b * scale)
            colors = high ? [.white.opacity(0.92), .white] : [tint.opacity(0.9), .white.opacity(0.98)]
        } else {
            colors = [.black.opacity(high ? 0.46 : 0.20), .black.opacity(high ? 0.25 : 0.02)]
        }
        return LinearGradient(colors: colors, startPoint: .top, endPoint: .bottom)
    }

    @ViewBuilder private var artwork: some View {
        let base = spotifyGradient()
        if flowingEnabled && !reduceMotion {
            TimelineView(.animation(minimumInterval: 1.0 / 30.0)) { timeline in
                let elapsed = Float(timeline.date.timeIntervalSince(startDate)) + 6.0
                GeometryReader { geo in
                    base
                        .colorEffect(
                            ShaderLibrary.peachFlowField(
                                .float2(Float(geo.size.width), Float(geo.size.height)),
                                .float(elapsed),
                                .float3(Float(r), Float(g), Float(b)),
                                .float(Float(fullBleed ? 0.68 : 0.56))
                            )
                        )
                }
            }
        } else {
            base
        }
    }
}

/// Applies a dynamic Spotify-style ambient gradient + optional Metal flow field based on the playing track.
struct PlayingAmbientModifier: ViewModifier {
    @EnvironmentObject private var player: DjAudioEngine
    var intensity: Double = 0.50
    @State private var resolved: Color = Color(red: 0.36, green: 0.28, blue: 0.42)

    private var artKey: String {
        player.currentTrack?.art_url ?? ""
    }

    func body(content: Content) -> some View {
        content
            .scrollContentBackground(.hidden)
            .background {
                AmbientGradientCanvas(color: resolved, intensity: intensity, fullBleed: false)
                    .animation(.easeInOut(duration: 1.05), value: resolved)
            }
            .task(id: artKey) {
                guard !artKey.isEmpty, let url = Artwork.url(artKey, px: 200) else {
                    withAnimation(.easeInOut(duration: 1.05)) {
                        resolved = Color(red: 0.36, green: 0.28, blue: 0.42)
                    }
                    return
                }
                if let cached = ArtworkLoader.shared.backdropColorNow(url) {
                    withAnimation(.easeInOut(duration: 1.05)) {
                        resolved = Color(uiColor: cached)
                    }
                }
                if let fresh = await ArtworkLoader.shared.backdropColor(url) {
                    withAnimation(.easeInOut(duration: 1.05)) {
                        resolved = Color(uiColor: fresh)
                    }
                }
            }
    }
}

/// Only the toolbar label needs to follow the cover as it scrolls away.
/// Don't invalidate the song list on each pixel of travel.
@Observable final class CoverScroll {
    private var titleOpacity = 0.0

    func title(_ text: Text) -> some View {
        FadingTitle(text: text, scroll: self)
    }

    private struct FadingTitle: View {
        let text: Text
        let scroll: CoverScroll

        var body: some View {
            text.font(.subheadline.weight(.semibold))
                .lineLimit(1)
                .opacity(scroll.titleOpacity)
        }
    }

    func update(minY: CGFloat) {
        let opacity = Double(min(max((-minY - 160) / 50, 0), 1))
        if opacity != titleOpacity { titleOpacity = opacity }
    }
}

/// Applies a dynamic Spotify-style ambient gradient + optional Metal flow field based on a specific cover URL.
struct ArtworkAmbientModifier: ViewModifier {
    let artURL: String?
    let fallback: Color
    var intensity: Double = 0.62
    @State private var resolved: Color?

    func body(content: Content) -> some View {
        content
            .scrollContentBackground(.hidden)
            .background {
                AmbientGradientCanvas(color: resolved ?? fallback, intensity: intensity, fullBleed: false)
                    .animation(.easeInOut(duration: 1.05), value: resolved ?? fallback)
            }
            .task(id: artURL ?? "") {
                guard let art = artURL, let url = Artwork.url(art, px: 200) else {
                    withAnimation(.easeInOut(duration: 1.05)) { resolved = nil }
                    return
                }
                if let cached = ArtworkLoader.shared.backdropColorNow(url) {
                    withAnimation(.easeInOut(duration: 1.05)) { resolved = Color(uiColor: cached) }
                }
                if let fresh = await ArtworkLoader.shared.backdropColor(url) {
                    withAnimation(.easeInOut(duration: 1.05)) { resolved = Color(uiColor: fresh) }
                }
            }
    }
}

extension View {
    func playingAmbientBackground(intensity: Double = 0.50) -> some View {
        modifier(PlayingAmbientModifier(intensity: intensity))
    }

    func artworkAmbientBackground(
        artURL: String?,
        fallback: Color = Color(red: 0.42, green: 0.28, blue: 0.48),
        intensity: Double = 0.62
    ) -> some View {
        modifier(ArtworkAmbientModifier(artURL: artURL, fallback: fallback, intensity: intensity))
    }
}
