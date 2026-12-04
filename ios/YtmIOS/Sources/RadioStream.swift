import AudioToolbox
import Foundation
import YtmCoreC

public struct RadioStation: Codable, Hashable, Identifiable {
    public var id: String { url }
    public let name: String
    public let url: String
    public let about: String
    public let added: Bool
    /// Its logo's address, when it has one (see `RadioLogos`): else its tile shows its name.
    public var logo: String? = nil
}

public struct RadioCapture: Codable, Hashable, Identifiable {
    public let id: String
    public let station: String
    public let heard_at_ms: Int64
    public let title: String
    public let artist: String
    public let track_json: String?
    public let sure: Bool
}

/// A show on a station, from its own schedule (the Rust `radio::shows::Show`).
public struct RadioShow: Codable, Hashable {
    public let title: String
    public let hosts: String?
    /// Milliseconds since the Unix epoch.
    public let start_ms: Int64
    public let end_ms: Int64
    public let about: String?
    /// Its picture, square, about 640 px.
    public let image: String?
    /// The show's own ID at its station, the same for each episode where it has one: how
    /// following tells shows apart (see the Rust `radio::follow`).
    public var key: String? = nil

    func isOn(at ms: Int64) -> Bool { start_ms <= ms && ms < end_ms }
}

/// A station's line-up as `ytm_radio_lineup_json` reads it: the shows, when to read it
/// again, and what to fetch next for what the listings left out.
struct RadioLineup: Decodable {
    let shows: [RadioShow]
    let refresh_at_ms: Int64
    let more_requests: [String]
}

enum RadioError: LocalizedError {
    case unsupported, badResponse(Int), decode(OSStatus), noAudio, rateLimited, storage

    var errorDescription: String? {
        switch self {
        case .unsupported: String(localized: "Unsupported radio stream")
        case .badResponse(let status): String(localized: "The radio service returned HTTP \(status).")
        case .decode(let code): String(localized: "The radio audio could not be decoded (\(code)).")
        case .noAudio: String(localized: "Not enough audio is buffered yet.")
        case .rateLimited: String(localized: "Recognition is temporarily rate limited.")
        case .storage: String(localized: "The radio library could not be saved.")
        }
    }
}

func radioJSON<T: Decodable>(_ type: T.Type, _ ptr: UnsafeMutablePointer<CChar>?) -> T? {
    guard let ptr else { return nil }
    defer { ytm_core_free_string(ptr) }
    return try? JSONDecoder().decode(type, from: Data(String(cString: ptr).utf8))
}

/// The Rust ring synchronizes its readers and writer. ARC keeps this handle alive
/// through networking, playback and a capture even when the selected station changes.
final class RadioRing: @unchecked Sendable {
    struct Block {
        let bytes: Data
        let sequence: UInt64
        let at: Int64
        let line: Int64
        let codec: Int32
        let startsVariant: Bool

        func followsGap(expecting sequence: UInt64, after previousLine: Int64?) -> Bool {
            self.sequence != sequence || previousLine.map { line - $0 > 1_000 } == true
        }

        func needsDecoderReset(expecting sequence: UInt64, after previousLine: Int64?) -> Bool {
            startsVariant || followsGap(expecting: sequence, after: previousLine)
        }
    }

    private let handle: OpaquePointer
    private let variantLock = NSLock()
    private var variantStarts: Set<UInt64> = []
    private let liveLock = NSLock()
    private var live = LiveEdge()
    struct LiveEdge {
        var primed = true
        var delay: Int64 = 1_500
        var tolerance: Int64 = 1_500
    }
    var liveEdge: LiveEdge { liveLock.withLock { live } }
    /// The newest HLS segment: when it arrived and how long it is.
    private var newestSegment: (arrival: Int64, ms: Int64)?

    /// How far the station has got past the newest audio held: an HLS station is a segment
    /// ahead of it by the time the next one arrives, so the newest held moment ages until
    /// then. Nothing for a continuous stream.
    func aheadOfHeld(now: Int64 = RadioRing.now) -> Int64 {
        liveLock.withLock { newestSegment.map { min($0.ms, max(0, now - $0.arrival)) } ?? 0 }
    }

    /// Segments, from HLS, rather than a continuous stream.
    var isSegmented: Bool { liveLock.withLock { newestSegment != nil } }

    func hlsStarting() { liveLock.withLock { live.primed = false } }
    func hlsPrimed(longestSegment: Double) {
        // HLS publishes audio a segment at a time; leave enough runway for the
        // next publish and a half-segment playlist poll before reaching the head.
        let segment = Int64(min(30, max(1, longestSegment)) * 1_000)
        liveLock.withLock { live = LiveEdge(primed: true, delay: segment * 3 / 2, tolerance: segment / 2 + 1_000) }
    }

    init() { handle = ytm_radio_create()! }
    deinit { ytm_radio_destroy(handle) }

    var title: String? {
        guard let ptr = ytm_radio_title(handle) else { return nil }
        defer { ytm_core_free_string(ptr) }
        return String(cString: ptr)
    }

    func startBody(contentType: String, interval: Int) {
        _ = contentType.withCString { ytm_radio_start_body(handle, $0, max(0, interval)) }
    }

    func push(_ data: Data, at arrival: Int64 = RadioRing.now, segment: Int64 = 0, startsVariant: Bool = false) throws {
        guard !data.isEmpty else { return }
        if startsVariant {
            // Publish the boundary with the first block so readers never decode it
            // with the previous variant's configuration, even without a time gap.
            try variantLock.withLock {
                let first = seek(.max).map { $0 + 1 } ?? 0
                try append(data, at: arrival, segment: segment)
                if let oldest = seek(.min) {
                    variantStarts = variantStarts.filter { $0 >= oldest }
                }
                variantStarts.insert(first)
            }
        } else {
            try append(data, at: arrival, segment: segment)
        }
    }

    private func append(_ data: Data, at arrival: Int64, segment: Int64) throws {
        guard data.withUnsafeBytes({ ytm_radio_push(handle, $0.baseAddress?.assumingMemoryBound(to: UInt8.self), $0.count, arrival, segment) }) else {
            throw RadioError.unsupported
        }
        if segment > 0 { liveLock.withLock { newestSegment = (arrival, segment) } }
    }

    func span(at: Int64 = .max) -> YtmRadioSpan? {
        var s = YtmRadioSpan()
        return ytm_radio_span_at(handle, at, &s) ? s : nil
    }

    func seek(_ position: Int64) -> UInt64? {
        let sequence = ytm_radio_seek(handle, position)
        return sequence == .max ? nil : sequence
    }

    func read(_ sequence: UInt64) -> Block? {
        variantLock.withLock { readBlock(sequence) }
    }

    private func readBlock(_ sequence: UInt64) -> Block? {
        var info = YtmRadioBlock()
        let size = ytm_radio_read(handle, sequence, nil, 0, &info)
        guard size > 0 else { return nil }
        var data = Data(count: size)
        let actual = data.withUnsafeMutableBytes {
            ytm_radio_read(handle, sequence, $0.baseAddress?.assumingMemoryBound(to: UInt8.self), $0.count, &info)
        }
        // The oldest block can change between these calls if the buffer reaches its cap.
        guard actual > 0, actual <= size else { return nil }
        if actual < size { data.removeLast(size - actual) }
        return Block(bytes: data, sequence: info.sequence, at: info.at_ms, line: info.line_ms, codec: info.codec,
                     startsVariant: variantStarts.contains(info.sequence))
    }

    static var now: Int64 { Int64(Date().timeIntervalSince1970 * 1_000) }
}

// One URLSession per tuned station; HTTP timeouts apply to each read, not to
// the lifetime of the stream. Use the delegate to pass received Data straight to Rust.
enum RadioStream {
    static let agent = "PeachMusic (iOS radio)"
    private static let playlistLimit = 1 << 20
    // Match the shared core's FFI input limit for a complete segment.
    private static let segmentLimit = 8 << 20

    static var config: URLSessionConfiguration {
        let config = URLSessionConfiguration.ephemeral
        config.timeoutIntervalForRequest = 20
        config.httpAdditionalHeaders = ["User-Agent": agent]
        config.requestCachePolicy = .reloadIgnoringLocalCacheData
        return config
    }

    static func supported(_ url: URL) -> Bool {
        ["http", "https"].contains(url.scheme?.lowercased() ?? "") && url.host != nil
    }

    static func checked(_ response: URLResponse) throws -> HTTPURLResponse {
        guard let response = response as? HTTPURLResponse else { throw RadioError.unsupported }
        guard (200..<300).contains(response.statusCode) else { throw RadioError.badResponse(response.statusCode) }
        guard let url = response.url, supported(url) else { throw RadioError.unsupported }
        return response
    }

    /// `url`'s body, refused once it's more than `limit` bytes, said or found.
    static func download(_ url: URL, client: URLSession, limit: Int) async throws -> (Data, HTTPURLResponse) {
        let (body, response) = try await client.bytes(from: url)
        do {
            let http = try checked(response)
            guard http.expectedContentLength <= Int64(limit) else { throw RadioError.unsupported }
            var data = Data()
            for try await byte in body {
                // Length can be absent or differ from the decoded response size.
                guard data.count < limit else { throw RadioError.unsupported }
                data.append(byte)
            }
            return (data, http)
        } catch {
            body.task.cancel()
            throw error
        }
    }

    struct Retry {
        private(set) var failures = 0

        mutating func delay(after error: Error, previousChunk: UInt64?, ring: RadioRing) -> Duration? {
            // The wall-clock edge can stay put when a burst adds audio and shifts the anchor.
            if ring.seek(.max) != previousChunk { failures = 0 }
            failures += 1
            switch error {
            case RadioError.unsupported, RadioError.badResponse(401), RadioError.badResponse(403): return nil
            default: break
            }
            return failures < 6 ? .seconds(min(20, 1 << failures)) : nil
        }
    }

    struct HLSCursor {
        let playlist: URL
        let sequence: UInt64
    }

    static func run(url: URL, into ring: RadioRing, hlsCursor: inout HLSCursor?) async throws {
        let client = URLSession(configuration: config)
        defer { client.invalidateAndCancel() }
        var next = url
        for _ in 0..<6 {
            guard supported(next) else { throw RadioError.unsupported }
            if next.pathExtension.lowercased() == "m3u8" {
                try await hls(next, client: client, ring: ring, cursor: &hlsCursor)
                return
            }
            switch try await Body(ring).run(next) {
            case .ended: throw URLError(.networkConnectionLost)
            case .playlist(let base, let text, let pls):
                if text.contains("#EXT-X-") {
                    try await hls(next, client: client, ring: ring, cursor: &hlsCursor)
                    return
                }
                let lines = text.split(whereSeparator: \.isNewline).map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
                let entry = pls ? lines.first(where: { $0.lowercased().hasPrefix("file1=") }).map { String($0.dropFirst(6)) }
                    : lines.first { !$0.isEmpty && !$0.hasPrefix("#") }
                guard let entry, let resolved = URL(string: entry, relativeTo: base)?.absoluteURL, resolved != next else { throw RadioError.unsupported }
                next = resolved
            }
        }
        throw RadioError.unsupported
    }

    private struct Playlist: Decodable {
        struct Segment: Decodable { let seconds: Double; let url: URL }
        let variant: URL?
        let first: UInt64?
        let target: Double?
        let segments: [Segment]?
        let ended: Bool?
    }

    private static func hls(_ start: URL, client: URLSession, ring: RadioRing, cursor: inout HLSCursor?) async throws {
        var url = start
        var variants = 0
        var firstMediaWindow = true
        if ring.span() == nil { ring.hlsStarting() }
        while !Task.isCancelled {
            guard supported(url) else { throw RadioError.unsupported }
            let (data, response) = try await download(url, client: client, limit: playlistLimit)
            let base = response.url ?? url
            let pl = base.absoluteString.withCString { b in
                String(decoding: data, as: UTF8.self).withCString { radioJSON(Playlist.self, ytm_radio_playlist_json(b, $0)) }
            }
            guard let pl else { throw RadioError.unsupported }
            if let variant = pl.variant {
                variants += 1
                guard variants <= 5 else { throw RadioError.unsupported }
                url = variant
                continue
            }
            guard let first = pl.first, let segments = pl.segments, first <= UInt64.max - UInt64(segments.count) else { throw RadioError.unsupported }
            let endExclusive = first + UInt64(segments.count)
            // A redirect can refresh its token without changing the media playlist.
            // The final response URL resolves relative paths, but the request URL scopes the cursor.
            let resume = cursor.flatMap { previous -> UInt64? in
                guard previous.playlist == url else { return nil }
                // On reconnect the same URL can serve a replacement encoder. Only a
                // window wholly behind the cursor starts a new sequence space.
                if firstMediaWindow && !segments.isEmpty && endExclusive <= previous.sequence { return nil }
                return previous.sequence + 1
            }
            if !segments.isEmpty { firstMediaWindow = false }
            var startsVariant = cursor != nil && resume == nil
            let from = max(first, resume ?? (endExclusive - UInt64(min(3, segments.count))))
            // Stamp this batch together, as the segments describe contiguous audio that
            // was already available when we read the playlist.
            let arrival = RadioRing.now
            do {
                defer {
                    // Let the player use what arrived even if the next segment failed.
                    if let longest = segments.map(\.seconds).filter(\.isFinite).max(), ring.span() != nil {
                        ring.hlsPrimed(longestSegment: longest)
                    }
                }
                for (offset, segment) in segments.enumerated().dropFirst(Int(min(from - first, UInt64(segments.count)))) {
                    try Task.checkCancellation()
                    guard supported(segment.url), (0.001...600).contains(segment.seconds) else { throw RadioError.unsupported }
                    let (bytes, _) = try await download(segment.url, client: client, limit: segmentLimit)
                    guard !bytes.isEmpty else { throw URLError(.zeroByteResource) }
                    try ring.push(bytes, at: arrival, segment: Int64((segment.seconds * 1_000).rounded()),
                                  startsVariant: startsVariant)
                    startsVariant = false
                    cursor = HLSCursor(playlist: url, sequence: first + UInt64(offset))
                }
            }
            if pl.ended == true { return }
            let delay = min(10, max(1, (pl.target ?? 6) / 2))
            try await Task.sleep(for: .seconds(delay.isFinite ? delay : 3))
        }
    }

    private final class Body: NSObject, URLSessionDataDelegate, @unchecked Sendable {
        enum Result {
            case ended
            case playlist(URL, String, Bool)
        }

        private let ring: RadioRing
        // The session delegate queue is serial. Only the delegate completes its continuation.
        private var response: HTTPURLResponse?
        private var playlist: Data?
        private var failure: Error?
        private let lock = NSLock()
        private var cancelled = false
        private var continuation: CheckedContinuation<Result, Error>?

        init(_ ring: RadioRing) { self.ring = ring }

        func run(_ url: URL) async throws -> Result {
            let session = URLSession(configuration: config, delegate: self, delegateQueue: nil)
            defer { session.finishTasksAndInvalidate() }
            var request = URLRequest(url: url)
            request.setValue("1", forHTTPHeaderField: "Icy-MetaData")
            let task = session.dataTask(with: request)
            return try await withTaskCancellationHandler {
                try await withCheckedThrowingContinuation { continuation in
                    let cancelled = lock.withLock {
                        self.continuation = continuation
                        return self.cancelled
                    }
                    if cancelled { task.cancel() } else { task.resume() }
                }
            } onCancel: {
                let started = self.lock.withLock {
                    self.cancelled = true
                    return self.continuation != nil
                }
                if started { task.cancel() }
            }
        }

        func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive response: URLResponse,
                        completionHandler: @escaping @Sendable (URLSession.ResponseDisposition) -> Void) {
            do {
                let http = try checked(response)
                self.response = http
                let type = (http.value(forHTTPHeaderField: "Content-Type") ?? "").lowercased()
                if type.contains("scpls") || type.contains("mpegurl") {
                    guard http.expectedContentLength <= Int64(playlistLimit) else { throw RadioError.unsupported }
                    playlist = Data()
                } else {
                    ring.startBody(contentType: type, interval: Int(http.value(forHTTPHeaderField: "icy-metaint") ?? "") ?? 0)
                }
                completionHandler(.allow)
            } catch {
                failure = error
                completionHandler(.cancel)
            }
        }

        func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive data: Data) {
            guard failure == nil else { return }
            do {
                if playlist != nil {
                    guard data.count <= playlistLimit - (playlist?.count ?? 0) else { throw RadioError.unsupported }
                    playlist?.append(data)
                } else {
                    try ring.push(data)
                }
            } catch {
                failure = error
                dataTask.cancel()
            }
        }

        func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
            let continuation = lock.withLock {
                let pending = self.continuation
                self.continuation = nil
                return pending
            }
            if let failure = failure ?? error { continuation?.resume(throwing: failure) }
            else if let playlist, let url = response?.url {
                let pls = response?.value(forHTTPHeaderField: "Content-Type")?.lowercased().contains("scpls") == true
                continuation?.resume(returning: .playlist(url, String(decoding: playlist, as: UTF8.self), pls))
            } else { continuation?.resume(returning: .ended) }
        }
    }
}
