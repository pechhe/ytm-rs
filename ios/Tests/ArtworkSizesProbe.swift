// Run on the host with swiftc ios/YtmIOS/Sources/ArtworkSizes.swift ios/Tests/ArtworkSizesProbe.swift -o /tmp/ytm-artwork-sizes-probe && /tmp/ytm-artwork-sizes-probe
import Foundation

/// The sizes covers were fetched at: one held stands in for another of the same picture,
/// and covers the cache has let go aren't kept, however many are fetched.
@main
struct ArtworkSizesProbe {
    static func cover(_ picture: Int, px: Int) -> URL {
        URL(string: "https://yt3.googleusercontent.com/cover\(picture)=w\(px)-h\(px)-l90-rj")!
    }

    static func main() {
        var failures = [String]()
        func check(_ ok: Bool, _ what: String) { if !ok { failures.append(what) } }

        // The cache: what it holds, until it lets something go.
        var cache = Set<URL>()
        var sizes = ArtworkSizes(limit: 8)
        func fetch(_ url: URL) {
            cache.insert(url)
            sizes.fetched(url) { cache.contains($0) }
        }

        // The player's cover stands in for Now Playing's, and not for another picture's.
        fetch(cover(1, px: 90))
        check(sizes.others(of: cover(1, px: 900)) { cache.contains($0) } == [cover(1, px: 90)],
              "the size held stands in for the one asked for")
        check(sizes.others(of: cover(2, px: 900)) { cache.contains($0) }.isEmpty, "another picture's cover doesn't stand in")
        fetch(cover(1, px: 900))
        check(sizes.others(of: cover(1, px: 900)) { cache.contains($0) } == [cover(1, px: 90)], "a cover doesn't stand in for itself")
        let plain = URL(string: "https://example.com/show.jpg?w=300")!
        check(ArtworkSizes.picture(plain) == plain.absoluteString, "another host's address is its own picture")

        // Let go by the cache, a cover no longer stands in, and its picture isn't kept.
        cache.removeAll()
        check(sizes.others(of: cover(1, px: 900)) { cache.contains($0) }.isEmpty, "a cover let go doesn't stand in")
        check(sizes.pictures == 0 && sizes.addresses == 0,
              "a picture with no cover held is still kept (\(sizes.pictures) pictures, \(sizes.addresses) addresses)")

        // A long scroll: a thousand covers fetched, the cache holding the last four, none
        // asked about again.
        var recent = [URL]()
        for picture in 0..<1_000 {
            let url = cover(picture, px: 132)
            fetch(url)
            recent.append(url)
            if recent.count > 4 { cache.remove(recent.removeFirst()) }
        }
        check(sizes.pictures <= 16, "covers let go pile up: \(sizes.pictures) pictures kept for 4 held")
        check(sizes.addresses >= recent.count, "the covers still held aren't all kept")
        check(sizes.others(of: cover(999, px: 900)) { cache.contains($0) } == [cover(999, px: 132)], "a cover still held stands in")

        if failures.isEmpty {
            print("ArtworkSizesProbe: all checks passed")
        } else {
            failures.forEach { print("FAIL: \($0)") }
            exit(1)
        }
    }
}
