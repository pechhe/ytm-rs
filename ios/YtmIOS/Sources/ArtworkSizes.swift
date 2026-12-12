import CryptoKit
import Foundation
import ImageIO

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

    /// Don't decode a downloaded full-size cover at player resolution for every row.
    static func pixelLimit(_ url: URL) -> Int {
        let picture = ArtworkSizes.picture(url)
        let suffix = url.absoluteString.dropFirst(picture.count)
        guard suffix.hasPrefix("=w"), let width = Int(suffix.dropFirst(2).prefix(while: \.isNumber)),
              width > 0 else { return 1024 }
        return min(1024, width)
    }

    /// Now Playing's cover, in pixels.
    static let nowPlayingPx = 900
}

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

/// The downloads index owns the files. Rows, the lock screen and backfill share
/// one full-size request per downloaded picture, not a disk cache for browsing.
actor OfflineArtwork {
    private let directory: URL
    private let fetch: @Sendable (URL) async -> Data?
    private var wanted: [String: URL] = [:]
    private var revision = 0
    private var loading: [URL: Task<Data?, Never>] = [:]
    private var pending = Set<String>()
    private var online = false
    private var filling = false

    init(directory: URL, fetch: @escaping @Sendable (URL) async -> Data? = { url in
        guard let (data, response) = try? await URLSession.shared.data(from: url),
              (response as? HTTPURLResponse).map({ (200..<300).contains($0.statusCode) }) ?? true
        else { return nil }
        return data
    }) {
        self.directory = directory
        self.fetch = fetch
    }

    private func filename(_ picture: String) -> String {
        SHA256.hash(data: Data(picture.utf8)).map { String(format: "%02x", $0) }.joined()
    }

    func sync(_ addresses: [String?], revision next: Int) async {
        guard next > revision else { return }
        var current = [String: URL]()
        for address in addresses {
            guard let url = Artwork.url(address, px: Artwork.nowPlayingPx),
                  url.scheme == "https" || url.scheme == "http" else { continue }
            current[ArtworkSizes.picture(url)] = url
        }
        let fm = FileManager.default
        if revision == 0 || current.isEmpty {
            // Also clean up after an interrupted removal.
            let keep = Set(current.keys.map(filename))
            for file in (try? fm.contentsOfDirectory(atPath: directory.path)) ?? [] where !keep.contains(file) {
                try? fm.removeItem(at: directory.appendingPathComponent(file))
            }
        } else {
            for picture in wanted.keys where current[picture] == nil {
                try? fm.removeItem(at: directory.appendingPathComponent(filename(picture)))
            }
        }
        pending.formIntersection(current.keys)
        pending.formUnion(current.keys.filter { wanted[$0] == nil })
        wanted = current
        revision = next
        await backfill()
    }

    func setOnline(_ connected: Bool) async {
        guard connected != online else { return }
        online = connected
        if connected {
            pending.formUnion(wanted.keys)
            await backfill()
        }
    }

    private func backfill() async {
        guard !filling else { return }
        filling = true
        defer { filling = false }
        while online, let picture = pending.popFirst(), let url = wanted[picture] {
            _ = await data(for: url)
            await Task.yield()
        }
    }

    private func valid(_ data: Data) -> Bool {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil),
              CGImageSourceGetStatus(source) == .statusComplete else { return false }
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceThumbnailMaxPixelSize: 8,
            kCGImageSourceShouldCacheImmediately: true,
        ]
        return CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary) != nil
            && CGImageSourceGetStatusAtIndex(source, 0) == .statusComplete
    }

    func data(for url: URL) async -> Data? {
        let picture = ArtworkSizes.picture(url)
        // A cold player can ask before the first index snapshot arrives.
        if revision == 0 || wanted[picture] != nil {
            let file = directory.appendingPathComponent(filename(picture))
            if let data = try? Data(contentsOf: file), valid(data) { return data }
        }
        let request = wanted[picture] ?? url
        if let task = loading[request] { return await task.value }
        let task = Task<Data?, Never> {
            defer { loading[request] = nil }
            guard let data = await fetch(request) else { return nil }
            // Removal or clear may have happened during the request.
            if wanted[picture] == request {
                guard valid(data) else { return nil }
                try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
                try? data.write(to: directory.appendingPathComponent(filename(picture)), options: .atomic)
            }
            return data
        }
        loading[request] = task
        return await task.value
    }
}
