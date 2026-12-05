import AVFoundation
import YtmCoreC

struct RadioFingerprint: Codable, Sendable {
    let samplems: UInt32
    let uri: String

    static func make(ring: RadioRing, from: Int64, to: Int64) throws -> RadioFingerprint? {
        guard let span = ring.span(), var cursor = ring.seek(from) else { return nil }
        try Task.checkCancellation()
        let start = (from - span.anchor_ms) * 16
        let end = (to - span.anchor_ms) * 16
        if cursor > 0 { cursor -= 1 } // Decoder priming, outside the requested window.
        let format = AVAudioFormat(standardFormatWithSampleRate: 16_000, channels: 1)!
        var decoder: RadioDecoder?
        var samples = [Float]()
        var previous: Int64?
        var lastSample: Int64?
        while let block = ring.read(cursor), block.line * 16 < end {
            try Task.checkCancellation()
            if block.needsDecoderReset(expecting: cursor, after: previous) { decoder = nil }
            if block.followsGap(expecting: cursor, after: previous) {
                // Never join two unrelated stretches of audio across a reconnect.
                samples.removeAll(keepingCapacity: true)
                lastSample = nil
            }
            if decoder == nil { decoder = try RadioDecoder(codec: block.codec, output: format) }
            var index = block.line * 16
            for buf in try decoder?.feed(block.bytes) ?? [] {
                let count = Int64(buf.frameLength)
                let first = max(index, start, lastSample ?? start)
                let after = min(index + count, end)
                if first < after, let data = buf.floatChannelData?[0] {
                    samples.append(contentsOf: UnsafeBufferPointer(start: data + Int(first - index), count: Int(after - first)))
                    lastSample = after
                }
                index += count
            }
            previous = block.line
            cursor = block.sequence + 1
        }
        guard samples.count >= 48_000, samples.contains(where: { abs($0) > 0.001 }) else { return nil }
        return samples.withUnsafeBufferPointer { radioJSON(Self.self, ytm_radio_fingerprint_json($0.baseAddress, $0.count)) }
    }
}

/// The same serialized fingerprint and request as desktop; ShazamKit's signature
/// objects aren't made from the desktop wire format. Only the fingerprint leaves iOS.
actor RadioRecognition {
    struct Heard: Decodable {
        let title: String
        let subtitle: String?
    }

    private var retryAt: ContinuousClock.Instant?
    private let search = YTMAPI(cookie: nil) // Never write a recognition lookup to account history.

    func recognize(_ fingerprint: RadioFingerprint) async throws -> Heard? {
        if let retryAt, retryAt > .now { throw RadioError.rateLimited }
        let url = URL(string: "https://amp.shazam.com/discovery/v5/en/US/android/-/tag/\(UUID().uuidString)/\(UUID().uuidString.lowercased())?sync=true&webv3=true&sampling=true&connected=&shazamapiversion=v3&sharehub=true&video=v3")!
        var req = URLRequest(url: url, timeoutInterval: 8)
        req.httpMethod = "POST"
        req.setValue("Dalvik/2.1.0 (Linux; U; Android 6.0.1; SM-G920F Build/MMB29K)", forHTTPHeaderField: "User-Agent")
        req.setValue("en_US", forHTTPHeaderField: "Content-Language")
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        let now = RadioRing.now
        req.httpBody = try JSONSerialization.data(withJSONObject: [
            "geolocation": ["altitude": 300, "latitude": 45, "longitude": 2],
            "signature": ["samplems": fingerprint.samplems, "timestamp": now, "uri": fingerprint.uri],
            "timestamp": now, "timezone": "Europe/Paris"
        ])
        let (data, response) = try await URLSession.shared.data(for: req)
        if let http = response as? HTTPURLResponse, http.statusCode == 429 {
            let seconds = Int(http.value(forHTTPHeaderField: "Retry-After") ?? "") ?? 60
            retryAt = .now + .seconds(min(3_600, max(0, seconds)))
            throw RadioError.rateLimited
        }
        _ = try RadioStream.checked(response)
        struct Response: Decodable { let track: Heard? }
        return try JSONDecoder().decode(Response.self, from: data).track
    }

    /// Seconds until Shazam may be asked again, after it said to wait.
    func waitLeft() -> Double {
        guard let retryAt else { return 0 }
        let left = retryAt - ContinuousClock.now
        return max(0, Double(left.components.seconds) + Double(left.components.attoseconds) / 1e18)
    }

    func match(_ heard: Heard) async throws -> (String?, Bool) {
        guard let (hit, sure) = try await Self.find(title: heard.title, artist: heard.subtitle ?? "", in: search) else { return (nil, false) }
        return (try Self.capture(hit), sure)
    }

    /// The song YouTube Music has for `title` by `artist`, searched signed out (never in an
    /// account's history), and whether it's surely that song: one of the top five with
    /// the same title and artist, else the top hit, unsure. An NTS tracklist's playlist
    /// matches its rows this way too.
    static func find(title: String, artist: String, in search: YTMAPI) async throws -> (YtmTrack, sure: Bool)? {
        best(of: try await search.searchSongs("\(title) \(artist)"), title: title, artist: artist)
    }

    static func best(of hits: [YtmTrack], title: String, artist: String) -> (YtmTrack, sure: Bool)? {
        let same = { (a: String, b: String) in a.compare(b, options: [.caseInsensitive, .widthInsensitive]) == .orderedSame }
        if let sure = hits.prefix(5).first(where: { same($0.title, title) && same($0.artist, artist) }) { return (sure, true) }
        return hits.first.map { ($0, false) }
    }

    /// The song a capture keeps, as JSON.
    static func capture(_ hit: YtmTrack) throws -> String {
        // Encode the desktop Track shape, not the iOS search-result DTO; the same row
        // must reopen on desktop and absent enrichment comes back as nil/defaults.
        // The credit as shown, with the first credited artist's page where the match has it
        // (names can be shared; the parse gives none for a later artist's), and their name
        // beside it, parsed from the match's runs: the credit can name several in one
        // ("Diplo & DJ Fresh"), and the library looks the first up by it.
        var credit: [String: Any] = ["name": hit.artist]
        if let id = hit.artistId { credit["id"] = id }
        var track: [String: Any] = ["id": hit.videoId, "title": hit.title, "artists": [credit], "thumbs": []]
        if let first = hit.firstArtist, ArtistName.starts(hit.artist, with: first) { track["first_artist"] = first }
        if let album = hit.album { track["album"] = ["name": album] }
        if let duration = hit.durationSecs { track["duration"] = duration }
        if let art = hit.artURL { track["thumbs"] = [["url": art, "width": 0, "height": 0]] }
        return String(decoding: try JSONSerialization.data(withJSONObject: track), as: UTF8.self)
    }
}
