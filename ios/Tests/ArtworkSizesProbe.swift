// Run on the host with swiftc ios/YtmIOS/Sources/ArtworkSizes.swift ios/Tests/ArtworkSizesProbe.swift -o /tmp/ytm-artwork-sizes-probe && /tmp/ytm-artwork-sizes-probe
import Foundation

/// The sizes covers were fetched at: one held stands in for another of the same picture,
/// and covers the cache has let go aren't kept, however many are fetched.
@main
struct ArtworkSizesProbe {
    static func cover(_ picture: Int, px: Int) -> URL {
        URL(string: "https://yt3.googleusercontent.com/cover\(picture)=w\(px)-h\(px)-l90-rj")!
    }

    static func main() async {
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

        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let row = cover(1, px: 132), player = cover(1, px: 900), collection = cover(2, px: 600)
        let png = Data(base64Encoded: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=")!
        let server = Covers(png)
        let store = OfflineArtwork(directory: root) { await server.fetch($0) }
        let index = [row.absoluteString, player.absoluteString, collection.absoluteString, nil]
        await store.sync(index, revision: 1)
        check(await server.requests.isEmpty, "no backfill while offline")
        await store.setOnline(true)
        check(await server.requests.filter { $0 == player }.count == 1, "shared cover backfilled once at full resolution")
        check((try? FileManager.default.contentsOfDirectory(atPath: root.path).count) == 1, "invalid bytes never committed")
        let restart = OfflineArtwork(directory: root) { _ in nil }
        check(await restart.data(for: row) == png, "a cold list can read the downloaded player cover")
        check(await restart.data(for: player) == png, "player cover survives restart")
        check(await restart.data(for: collection) == nil, "missing collection art doesn't prevent track persistence")
        await store.setOnline(false)
        await server.restore()
        await store.setOnline(true)
        check(await server.requests == [cover(2, px: 900)], "reconnect retries missing art only")
        check(await restart.data(for: collection) == png, "collection cover survives restart")
        await store.sync([row.absoluteString, collection.absoluteString], revision: 2)
        check(await restart.data(for: player) == png, "removing one reference preserves shared art")
        await store.sync([collection.absoluteString], revision: 3)
        await store.sync(index, revision: 2)
        check(await restart.data(for: row) == nil, "last removal survives a stale index update")
        check(await restart.data(for: collection) == png, "unrelated art survives removal")
        _ = await store.data(for: player)
        check(await restart.data(for: player) == nil, "browsing never persists undownloaded art")
        await store.sync([], revision: 4)
        check(await restart.data(for: collection) == nil, "clear removes collection covers")

        // Hold a backfill response until after clear has completed.
        let started = AsyncStream<Void>.makeStream(), resume = AsyncStream<Void>.makeStream()
        let slow = OfflineArtwork(directory: root) { _ in
            started.continuation.finish()
            for await _ in resume.stream {}
            return png
        }
        await slow.setOnline(true)
        let download = Task { await slow.sync([row.absoluteString], revision: 1) }
        for await _ in started.stream {}
        await slow.sync([], revision: 2)
        resume.continuation.finish()
        await download.value
        check(await restart.data(for: player) == nil, "late response doesn't resurrect cleared art")

        if failures.isEmpty {
            print("ArtworkSizesProbe: all checks passed")
        } else {
            failures.forEach { print("FAIL: \($0)") }
            exit(1)
        }
    }
}

private actor Covers {
    let image: Data
    var available = false
    var requests: [URL] = []

    init(_ image: Data) { self.image = image }

    func restore() {
        requests.removeAll()
        available = true
    }

    func fetch(_ url: URL) -> Data {
        requests.append(url)
        if url == ArtworkSizesProbe.cover(2, px: 900), !available { return Data("broken".utf8) }
        return image
    }
}
