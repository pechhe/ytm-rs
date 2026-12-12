import SwiftUI
import UIKit

/// A stationary pool of light above the title. Only the artwork color interpolates.
struct AmbientGradientCanvas: View, Animatable {
    var r: Double
    var g: Double
    var b: Double
    var intensity: Double = 0.55
    var fullBleed: Bool = false

    @AppStorage(Comet.retro) private var retro = true
    @Environment(\.colorScheme) private var scheme
    @Environment(\.colorSchemeContrast) private var contrast

    var animatableData: AnimatablePair<Double, AnimatablePair<Double, Double>> {
        get { AnimatablePair(r, AnimatablePair(g, b)) }
        set {
            r = newValue.first
            g = newValue.second.first
            b = newValue.second.second
        }
    }

    init(color: Color, intensity: Double = 0.55, fullBleed: Bool = false) {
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

    var body: some View {
        artwork.ignoresSafeArea()
    }

    @ViewBuilder private var artwork: some View {
        let tint = Color(red: r, green: g, blue: b)
        if !retro {
            if fullBleed { Color.black } else { Color(.systemBackground) }
        } else if fullBleed {
            // Now Playing keeps color behind the controls in either appearance.
            let upperMid = Color(red: r * 0.84, green: g * 0.84, blue: b * 0.86)
            let lowerMid = Color(red: r * 0.56, green: g * 0.56, blue: b * 0.59)
            let bottom = Color(red: max(0.06, r * 0.34), green: max(0.06, g * 0.34), blue: max(0.08, b * 0.37))
            LinearGradient(
                stops: [
                    .init(color: tint, location: 0.0),
                    .init(color: upperMid, location: 0.36),
                    .init(color: lowerMid, location: 0.72),
                    .init(color: bottom, location: 1.0),
                ],
                startPoint: .top,
                endPoint: .bottom
            )
        } else {
            let light = scheme == .light
            let strength = (light ? 0.4 : 0.82) * min(1.15, intensity / 0.5)
                * (contrast == .increased ? 0.55 : 1.0)
            let base = light ? Color.white : Color(red: 0.043, green: 0.04, blue: 0.061)
            base.overlay {
                LinearGradient(colors: [tint.opacity(0.11 * strength), .clear],
                               startPoint: .top, endPoint: UnitPoint(x: 0.5, y: 0.64))
                EllipticalGradient(colors: [tint.opacity(0.60 * strength), .clear],
                                   center: UnitPoint(x: 0.20, y: -0.13), endRadiusFraction: 0.70)
            }
        }
    }
}

/// Browsing follows the playing track.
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

/// Detail pages follow their own cover.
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
