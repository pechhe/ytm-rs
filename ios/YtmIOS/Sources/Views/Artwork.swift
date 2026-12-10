import ImageIO
import SwiftUI
import UIKit

/// Song and playlist covers: where to fetch them at the size they're drawn.
enum Artwork {
    /// `url` asking Google's image CDN for a `px` square (`=w120-h120-l90-rj` and
    /// `=s88-c-k…` suffixes), as the desktop app's `model::sized` does. Lists hand out
    /// 60–120 px covers, which blur at Now Playing's size. Others stay as they are.
    static func sized(_ url: String, px: Int) -> String {
        guard url.contains("googleusercontent.com") || url.contains("ggpht.com"),
              let eq = url.lastIndex(of: "=")
        else { return url }
        let opts = url[url.index(after: eq)...].split(separator: "-").map(String.init)
        // A square that asked to be cropped to fill keeps that, or it comes back its own shape.
        let crop = opts.contains("p") || opts.contains("c")
        return "\(url[..<eq])=w\(px)-h\(px)\(crop ? "-p" : "")-l90-rj"
    }

    static func url(_ string: String?, px: Int) -> URL? {
        guard let string, !string.isEmpty else { return nil }
        return URL(string: sized(string, px: px))
    }

    /// Now Playing's cover, in pixels.
    static let nowPlayingPx = 900
}

/// Downloaded covers, kept in memory and cropped square, each fetched once however many
/// rows ask. Downloads outlive the view that asked, so a row scrolled away and back
/// doesn't start again (AsyncImage cancels its load as a List recycles the row, and
/// shows its placeholder from then on).
@MainActor
final class ArtworkLoader {
    static let shared = ArtworkLoader()

    private let images = NSCache<NSURL, UIImage>()
    private var loading: [URL: Task<UIImage?, Never>] = [:]
    private let colors = NSCache<NSURL, UIColor>()
    private var sizes = ArtworkSizes()

    init() {
        // Decoded pixels, not downloads: a 900 px Now Playing cover is about 3 MB.
        images.totalCostLimit = 80 * 1024 * 1024
        colors.countLimit = 200
    }

    /// What a decoded image holds in memory.
    private static func cost(_ image: UIImage) -> Int {
        guard let cg = image.cgImage else { return 0 }
        return cg.bytesPerRow * cg.height
    }

    func cached(_ url: URL) -> UIImage? {
        images.object(forKey: url as NSURL)
    }

    /// The same picture at another size, the largest still held: what a row or the player
    /// already shows, to draw at once while the size asked for loads.
    func standIn(for url: URL) -> UIImage? {
        let held = sizes.others(of: url) { cached($0) != nil }.compactMap(cached)
        return held.max { $0.size.width * $0.scale < $1.size.width * $1.scale }
    }

    /// Now Playing's cover and backdrop colour for `art`, fetched while its song is in the
    /// player, so Now Playing opens with both.
    func prepareNowPlaying(_ art: String?) async {
        guard let url = Artwork.url(art, px: Artwork.nowPlayingPx) else { return }
        _ = await backdropColor(url)
    }

    func image(_ url: URL) async -> UIImage? {
        if let hit = cached(url) { return hit }
        if let task = loading[url] { return await task.value }
        let task = Task<UIImage?, Never>.detached(priority: .userInitiated) {
            guard let (data, response) = try? await URLSession.shared.data(from: url),
                  (response as? HTTPURLResponse).map({ (200..<300).contains($0.statusCode) }) ?? true,
                  let image = Self.decodeDownsampled(data, maxPixelSize: 1024)
            else { return nil }
            let sq = Self.squared(image)
            return sq.preparingForDisplay() ?? sq
        }
        loading[url] = task
        let image = await task.value
        loading[url] = nil
        if let image {
            images.setObject(image, forKey: url as NSURL, cost: Self.cost(image))
            sizes.fetched(url) { cached($0) != nil }
        }
        return image
    }

    /// The cover's main colour if it's known already; else, while the cover loads, the
    /// colour of the same picture at the size already held (`standIn`).
    func backdropColorNow(_ url: URL) -> UIColor? {
        if let hit = colors.object(forKey: url as NSURL) { return hit }
        guard let fallback = standIn(for: url) else { return nil }
        let color = Self.dominantColor(fallback)
        colors.setObject(color, forKey: url as NSURL)
        return color
    }

    nonisolated private static func decodeDownsampled(_ data: Data, maxPixelSize: Int) -> UIImage? {
        let srcOpts: [CFString: Any] = [kCGImageSourceShouldCache: false]
        guard let src = CGImageSourceCreateWithData(data as CFData, srcOpts as CFDictionary) else {
            return UIImage(data: data)
        }
        let thumbOpts: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceShouldCacheImmediately: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: maxPixelSize,
        ]
        if let cg = CGImageSourceCreateThumbnailAtIndex(src, 0, thumbOpts as CFDictionary) {
            return UIImage(cgImage: cg)
        }
        return UIImage(data: data)
    }

    /// The cover's main colour, toned for white text on top of it.
    func backdropColor(_ url: URL) async -> UIColor? {
        if let hit = colors.object(forKey: url as NSURL) { return hit }
        guard let image = await image(url) else { return nil }
        let color = await Task.detached(priority: .userInitiated) { Self.dominantColor(image) }.value
        colors.setObject(color, forKey: url as NSURL)
        return color
    }

    /// The colour along the foot of a picture: what a page under it runs on from it.
    func footColor(_ url: URL) async -> UIColor? {
        guard let image = await image(url) else { return nil }
        return await Task.detached(priority: .userInitiated) { Self.footColor(image) }.value
    }

    /// The average of a picture's bottom eighth.
    nonisolated static func footColor(_ image: UIImage) -> UIColor? {
        guard let cg = image.cgImage else { return nil }
        let n = 16
        var px = [UInt8](repeating: 0, count: n * n * 4)
        guard let ctx = CGContext(data: &px, width: n, height: n, bitsPerComponent: 8, bytesPerRow: n * 4,
                                  space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)
        else { return nil }
        ctx.interpolationQuality = .medium
        ctx.draw(cg, in: CGRect(x: 0, y: 0, width: n, height: n))
        // Rows from the top in memory: the last two are the foot.
        var sum = (r: 0, g: 0, b: 0)
        for i in stride(from: (n - 2) * n * 4, to: px.count, by: 4) {
            sum.r += Int(px[i]); sum.g += Int(px[i + 1]); sum.b += Int(px[i + 2])
        }
        let count = CGFloat(2 * n) * 255
        return UIColor(red: CGFloat(sum.r) / count, green: CGFloat(sum.g) / count, blue: CGFloat(sum.b) / count, alpha: 1)
    }

    /// A video's 16:9 (or 16:9 inside 4:3) thumbnail's middle square, as the desktop
    /// app's `square_crop_px` takes it; square covers as they are.
    nonisolated static func squared(_ image: UIImage) -> UIImage {
        guard let cg = image.cgImage else { return image }
        let w = CGFloat(cg.width), h = CGFloat(cg.height)
        let ratio = h > 0 ? w / h : 1
        let side: CGFloat
        if ratio > 1.6 {
            side = h
        } else if ratio > 1.2 {
            side = (h * 0.75).rounded(.down)
        } else {
            return image
        }
        let rect = CGRect(x: ((w - side) / 2).rounded(.down), y: ((h - side) / 2).rounded(.down), width: side, height: side)
        guard let cropped = cg.cropping(to: rect) else { return image }
        return UIImage(cgImage: cropped, scale: image.scale, orientation: image.imageOrientation)
    }

    /// The most common hue among the cover's coloured pixels (its average when it has
    /// barely any colour), brightness kept where white text still reads on it.
    nonisolated static func dominantColor(_ image: UIImage) -> UIColor {
        let fallback = UIColor(red: 0.25, green: 0.22, blue: 0.24, alpha: 1)
        guard let cg = image.cgImage else { return fallback }
        let n = 24
        var px = [UInt8](repeating: 0, count: n * n * 4)
        guard let ctx = CGContext(data: &px, width: n, height: n, bitsPerComponent: 8, bytesPerRow: n * 4,
                                  space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)
        else { return fallback }
        ctx.interpolationQuality = .medium
        ctx.draw(cg, in: CGRect(x: 0, y: 0, width: n, height: n))

        let buckets = 18
        var weight = [CGFloat](repeating: 0, count: buckets)
        var sums = [(r: CGFloat, g: CGFloat, b: CGFloat)](repeating: (0, 0, 0), count: buckets)
        var avg = (r: CGFloat(0), g: CGFloat(0), b: CGFloat(0))
        for i in stride(from: 0, to: px.count, by: 4) {
            let r = CGFloat(px[i]) / 255, g = CGFloat(px[i + 1]) / 255, b = CGFloat(px[i + 2]) / 255
            avg.r += r; avg.g += g; avg.b += b
            var hue: CGFloat = 0, sat: CGFloat = 0, bri: CGFloat = 0
            UIColor(red: r, green: g, blue: b, alpha: 1).getHue(&hue, saturation: &sat, brightness: &bri, alpha: nil)
            guard sat > 0.14, bri > 0.18 else { continue }
            let k = min(buckets - 1, Int(hue * CGFloat(buckets)))
            // Penalise muddy brown/olive-tan buckets slightly so clean cool/vibrant hues win (like Spotify!)
            let muddyPenalty: CGFloat = (hue > 0.04 && hue < 0.16 && sat < 0.62) ? 0.42 : 1.0
            let w = (0.35 + sat * 1.4) * bri * muddyPenalty
            weight[k] += w
            sums[k].r += r * w; sums[k].g += g * w; sums[k].b += b * w
        }
        let count = CGFloat(n * n)
        var color = UIColor(red: avg.r / count, green: avg.g / count, blue: avg.b / count, alpha: 1)
        if let best = weight.indices.max(by: { weight[$0] < weight[$1] }), weight[best] > count * 0.03 {
            let w = weight[best]
            color = UIColor(red: sums[best].r / w, green: sums[best].g / w, blue: sums[best].b / w, alpha: 1)
        }
        var hue: CGFloat = 0, sat: CGFloat = 0, bri: CGFloat = 0
        color.getHue(&hue, saturation: &sat, brightness: &bri, alpha: nil)
        // Spotify-clean luminance & chroma: luminous & airy, never dark or muddy, always legible under white text.
        let cleanSat = min(max(sat * 0.88, sat > 0.08 ? 0.16 : sat), 0.56)
        let cleanBri = min(max(bri * 0.92, 0.45), 0.58)
        return UIColor(hue: hue, saturation: cleanSat, brightness: cleanBri, alpha: 1)
    }
}

/// A cover filling its frame, a symbol on a tile while there's none.
struct ArtworkImage: View {
    let url: URL?
    var placeholder = "music.note"

    /// The cover shown, with the address it came from: a load that finishes after the view
    /// moved on to another cover (a recycled row, the next song) is never drawn.
    @State private var loaded: (url: URL, image: UIImage)?

    /// From the first frame, the cover if it's held already, else the same picture at
    /// whatever size is (the player's, as Now Playing opens out of it).
    private var shown: UIImage? {
        guard let url else { return nil }
        if let loaded, loaded.url == url { return loaded.image }
        return ArtworkLoader.shared.cached(url) ?? ArtworkLoader.shared.standIn(for: url)
    }

    var body: some View {
        ZStack {
            if let image = shown {
                Image(uiImage: image).resizable().scaledToFill()
            } else {
                Rectangle().fill(Color.secondary.opacity(0.18))
                    .overlay {
                        GeometryReader { geo in
                            Image(systemName: placeholder)
                                .font(.system(size: max(14, geo.size.width * 0.28)))
                                .foregroundStyle(.pink)
                                .frame(maxWidth: .infinity, maxHeight: .infinity)
                        }
                    }
            }
        }
        .task(id: url) {
            guard let url else {
                loaded = nil
                return
            }
            if let hit = ArtworkLoader.shared.cached(url) {
                loaded = (url, hit)
                return
            }
            let image = await ArtworkLoader.shared.image(url)
            guard !Task.isCancelled, let image else { return }
            loaded = (url, image)
        }
    }
}

/// A song's or playlist's cover at list size, or a symbol while there's none.
struct ArtworkView: View {
    let url: String?
    let placeholder: String
    var size: CGFloat = 44
    var corner: CGFloat = 6

    var body: some View {
        ArtworkImage(url: Artwork.url(url, px: Int(size * 3)), placeholder: placeholder)
            .frame(width: size, height: size)
            .clipShape(RoundedRectangle(cornerRadius: corner, style: .continuous))
    }
}
