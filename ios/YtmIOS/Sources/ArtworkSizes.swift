import Foundation

// Kept free of UIKit so ios/Tests/ArtworkSizesProbe.swift runs it on the host.

/// The sizes each picture was fetched at, so one already held can stand in while another
/// loads. The image cache lets covers go without saying so; the ones it has let go are
/// forgotten here when a picture is asked about, and all of them once there are more
/// pictures than `limit`, so this never outgrows what the cache holds by much.
struct ArtworkSizes {
    private var sizes: [String: Set<URL>] = [:]
    /// How many pictures are kept before the ones let go are looked for; twice what was
    /// left after the last look, so looking stays rare.
    private var sweepAt: Int
    private let limit: Int

    init(limit: Int = 256) {
        self.limit = limit
        sweepAt = limit
    }

    /// How many pictures and addresses are kept.
    var pictures: Int { sizes.count }
    var addresses: Int { sizes.values.reduce(0) { $0 + $1.count } }

    /// The picture an address is of, whatever size it asks for: the address up to the size
    /// `Artwork.sized` puts on it.
    static func picture(_ url: URL) -> String {
        let string = url.absoluteString
        guard string.contains("googleusercontent.com") || string.contains("ggpht.com"),
              let eq = string.lastIndex(of: "=")
        else { return string }
        return String(string[..<eq])
    }

    /// `url` was fetched; `held` says whether the cache still has an address.
    mutating func fetched(_ url: URL, held: (URL) -> Bool) {
        sizes[Self.picture(url), default: []].insert(url)
        guard sizes.count > sweepAt else { return }
        for picture in Array(sizes.keys) { keep(picture, held: held) }
        sweepAt = max(limit, sizes.count * 2)
    }

    /// The other addresses of `url`'s picture that the cache still has.
    mutating func others(of url: URL, held: (URL) -> Bool) -> [URL] {
        let picture = Self.picture(url)
        keep(picture, held: held)
        return (sizes[picture] ?? []).filter { $0 != url }
    }

    /// Forgets the addresses of `picture` the cache has let go, and the picture with none left.
    private mutating func keep(_ picture: String, held: (URL) -> Bool) {
        guard let kept = sizes[picture]?.filter(held) else { return }
        sizes[picture] = kept.isEmpty ? nil : kept
    }
}
