import Foundation

/// The colours an artist page takes from the foot of their photo, so the photo runs into
/// the page: that colour, the text on it, and the fill of what's raised on it, at rest and
/// pressed. Every text colour reads on every fill at WCAG AA (4.5:1). Foundation only, so
/// it can be checked on a Mac (`ios/Tests/ArtistPageProbe.swift`).
public struct ArtistTint: Equatable {
    public struct RGB: Equatable {
        public var r, g, b: Double

        public init(_ r: Double, _ g: Double, _ b: Double) {
            (self.r, self.g, self.b) = (r, g, b)
        }

        public func mix(_ o: RGB, _ t: Double) -> RGB {
            RGB(r + (o.r - r) * t, g + (o.g - g) * t, b + (o.b - b) * t)
        }

        public var luminance: Double {
            func lin(_ c: Double) -> Double { c <= 0.04045 ? c / 12.92 : pow((c + 0.055) / 1.055, 2.4) }
            return 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
        }

        public func contrast(_ o: RGB) -> Double {
            let (a, b) = (luminance, o.luminance)
            return (max(a, b) + 0.05) / (min(a, b) + 0.05)
        }

        /// From hue, saturation and brightness, each 0–1.
        public init(hue h: Double, saturation s: Double, brightness v: Double) {
            let i = Int((h * 6).rounded(.down)) % 6
            let f = h * 6 - (h * 6).rounded(.down)
            let p = v * (1 - s), q = v * (1 - f * s), t = v * (1 - (1 - f) * s)
            switch i {
            case 0: self.init(v, t, p)
            case 1: self.init(q, v, p)
            case 2: self.init(p, v, t)
            case 3: self.init(p, q, v)
            case 4: self.init(t, p, v)
            default: self.init(v, p, q)
            }
        }

        public var hsb: (h: Double, s: Double, b: Double) {
            let mx = max(r, g, b), mn = min(r, g, b), d = mx - mn
            var h = 0.0
            if d > 0 {
                if mx == r { h = ((g - b) / d).truncatingRemainder(dividingBy: 6) } else if mx == g { h = (b - r) / d + 2 } else { h = (r - g) / d + 4 }
                h /= 6
                if h < 0 { h += 1 }
            }
            return (h, mx > 0 ? d / mx : 0, mx)
        }
    }

    public static let white = RGB(1, 1, 1)
    public static let ink = RGB(0.07, 0.07, 0.08)

    public let background: RGB
    /// Light text (a dark page) or dark.
    public let dark: Bool

    public static let fallback = ArtistTint(background: RGB(0.16, 0.15, 0.17), dark: true)

    public init(background: RGB, dark: Bool) {
        self.background = background
        self.dark = dark
    }

    public var text: RGB { dark ? Self.white : Self.ink }
    /// Buttons and cards, and the same pressed.
    public var raised: RGB { background.mix(text, dark ? 0.12 : 0.07) }
    public var pressed: RGB { background.mix(text, dark ? 0.18 : 0.12) }

    /// The text that says less: as faint as reads on every fill.
    public var secondary: RGB {
        let fills = [background, raised, pressed]
        return stride(from: 0.6, through: 1.0, by: 0.02).lazy
            .map { self.background.mix(self.text, $0) }
            .first { c in fills.allSatisfy { c.contrast($0) >= 4.5 } } ?? text
    }

    /// A colour toned to sit under text: never so saturated that it shouts, and clearly to
    /// one side of the middle. A pale colour stays pale under dark text; anything else is
    /// taken down to where white text reads on it pressed, and so does fainter text (so the
    /// two still differ).
    public init(_ color: RGB) {
        var (h, s, b) = color.hsb
        s = min(s, 0.7)
        func tint(_ dark: Bool) -> ArtistTint {
            ArtistTint(background: RGB(hue: h, saturation: s, brightness: b), dark: dark)
        }
        func reads(_ t: ArtistTint) -> Bool { t.background.mix(t.text, 0.85).contrast(t.pressed) >= 4.5 }
        if RGB(hue: h, saturation: s, brightness: b).luminance >= 0.45 {
            // Paler until dark text reads on its pressed fill; less saturated past white.
            b = min(b, 0.97)
            while !reads(tint(false)), s > 0 { s = max(0, s - 0.02) }
            if reads(tint(false)) {
                self = tint(false)
                return
            }
        }
        while !reads(tint(true)), b > 0 { b = max(0, b - 0.01) }
        self = tint(true)
    }
}
