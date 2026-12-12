// swiftc ios/YtmIOS/Sources/OfflineDownloads.swift ios/Tests/DownloadFallbackProbe.swift -o /tmp/ytm-fallback-scratch && /tmp/ytm-fallback-scratch
import AVFoundation
import Foundation

@main
struct DownloadFallbackProbe {
    @MainActor static func main() async {
        let direct = URL(string: "https://example.invalid/audio.m4a")!
        let hls = URL(string: "https://example.invalid/master.m3u8")!
        var failures = [String]()

        func check(_ name: String, alternate: URL = hls, resolves: Int, attempts: [URL], succeeds: Bool,
                   cancelDuringLookup: Bool = false, result: (URL) throws -> Bool) async {
            var lookups = 0
            var saved = [URL]()
            let success = try? await downloadPlayableAudio(preferred: direct, fallback: {
                lookups += 1
                if cancelDuringLookup { withUnsafeCurrentTask { $0?.cancel() } }
                return alternate
            }) { url in
                saved.append(url)
                return try result(url)
            }
            if lookups != resolves || saved != attempts || (success == true) != succeeds {
                failures.append(name)
            }
        }

        await check("preferred success", resolves: 0, attempts: [direct], succeeds: true) { _ in true }
        await check("HTTP rejection or unplayable", resolves: 1, attempts: [direct, hls], succeeds: true) { $0 == hls }
        await check("unrecognized media", resolves: 1, attempts: [direct, hls], succeeds: true) { url in
            if url == direct { throw AVError(.fileFormatNotRecognized) }
            return true
        }
        await check("response decoding failed", resolves: 1, attempts: [direct, hls], succeeds: true) { url in
            if url == direct { throw URLError(.cannotDecodeContentData) }
            return true
        }
        await check("same URL", alternate: direct, resolves: 1, attempts: [direct], succeeds: false) { _ in false }
        await check("both fail", resolves: 1, attempts: [direct, hls], succeeds: false) { _ in false }
        await check("write error", resolves: 0, attempts: [direct], succeeds: false) { _ in
            throw CocoaError(.fileWriteOutOfSpace)
        }
        await check("cancelled request", resolves: 0, attempts: [direct], succeeds: false) { _ in
            throw URLError(.cancelled)
        }
        await Task { @MainActor in
            await check("clear during first attempt", resolves: 0, attempts: [direct], succeeds: false) { _ in
                withUnsafeCurrentTask { $0?.cancel() }
                return false
            }
        }.value
        await Task { @MainActor in
            await check("clear during lookup", resolves: 1, attempts: [direct], succeeds: false,
                        cancelDuringLookup: true) { _ in false }
        }.value
        if !failures.isEmpty {
            failures.forEach { print("FAIL: \($0)") }
            exit(1)
        }
        print("DownloadFallbackProbe: all checks passed")
    }
}
