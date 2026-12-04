#if DEBUG
import AVFoundation
import MediaPlayer
import SwiftUI

/// Debug builds only, via --radio-debug. This is a probe, not the Radio screen.
struct RadioDebugView: View {
    @EnvironmentObject private var radio: RadioModel
    @State private var report: [String] = []

    var body: some View {
        NavigationStack {
            List {
                Section("Stations") {
                    ForEach(radio.stations) { station in
                        Button(station.name) { radio.tune(station) }
                    }
                }
                Section("Playback") {
                    Text(verbatim: radio.currentStation?.name ?? String(localized: "No station selected"))
                    Text(verbatim: radio.nowPlaying ?? String(localized: "No stream title"))
                    Text(verbatim: healthDescription)
                    Text("\(playbackStatus) · \(seconds(radio.behindLive)) s behind")
                    if let r = radio.bufferRange {
                        Text("\(seconds(Double(r.upperBound - r.lowerBound) / 1_000)) s buffered")
                    }
                    Button("Back 30 seconds") { radio.rewind() }
                    Button("Go Live") { radio.goLive() }
                    Button(radio.isPaused ? String(localized: "Play") : String(localized: "Pause")) {
                        radio.isPaused ? radio.resume() : radio.pause()
                    }
                }
                Section("Capture") {
                    Button("What's This Song?") { radio.identify() }
                    Text(verbatim: captureDescription)
                }
                if !report.isEmpty {
                    Section("Probe Results") {
                        ForEach(Array(report.enumerated()), id: \.offset) { _, line in
                            Text(verbatim: line).font(.footnote.monospaced())
                        }
                    }
                }
            }
            .navigationTitle("Radio Debug")
        }
        .task {
            let args = ProcessInfo.processInfo.arguments
            if args.contains("--radio-fixtures") { fixtureProbe() }
            if args.contains("--radio-interruption-check") {
                let passed = (try? radio.interruptionProbe()) == true
                if passed { record("PASS: An interruption without resume preserved the rewind position.") }
                else { record("FAIL: An interruption without resume did not preserve paused playback.") }
            }
            if args.contains("--radio-failure-check") {
                if radio.failureProbe() { record("PASS: A failed station took the player and offered Retry only with nothing left to play.") }
                else { record("FAIL: A failed station didn't take the player, or offered Retry with audio left to play.") }
            }
            if args.contains("--radio-dedupe-check") {
                if RadioModel.dedupeProbe() { record("PASS: A song asked about again after another was caught returned its first capture.") }
                else { record("FAIL: A song asked about again after another was caught was saved twice, or matched the wrong capture.") }
            }
            if args.contains("--radio-handed-logo-check") {
                if radio.handedLogoProbe() { record("PASS: A handed-over station drew the logo sent until its own was found, on the same tune.") }
                else { record("FAIL: A handed-over station's own logo didn't replace the one sent, or counted as a new tune.") }
            }
            if args.contains("--radio-lock-logo-check") {
                if await radio.lockScreenLogoProbe() { record("PASS: The lock screen drew a station's logo once found, kept it once drawn, and drew one that failed at first once a later try had it.") }
                else { record("FAIL: The lock screen kept the station's tile after its logo was found, lost a logo it had drawn, or never tried a failed logo again.") }
            }
            if args.contains("--radio-schedule-check") {
                if RadioFormat.scheduleDayProbe() { record("PASS: Today's schedule ended at local midnight on the days the clocks change, with tomorrow's shows apart.") }
                else { record("FAIL: Today's schedule ended at the wrong time on a day the clocks change, or mixed in tomorrow's shows.") }
            }
            if args.contains("--radio-shows-check") {
                if await radio.showsProbe() { record("PASS: A schedule was kept at once with the pictures already read, though others were slow, and a forgotten station's old read left the new line-up alone.") }
                else { record("FAIL: A slow picture held up the schedule or hid a picture already read, or a forgotten station's old read overwrote the new line-up.") }
            }
            // `--radio-denied-check <url>`: a stream that refuses before sending any audio.
            if let i = args.firstIndex(of: "--radio-denied-check"), args.indices.contains(i + 1) { await deniedProbe(args[i + 1]) }
            // `--radio-rewind-check <url>`: a stream that sends some audio, drops, and refuses
            // to reconnect.
            if let i = args.firstIndex(of: "--radio-rewind-check"), args.indices.contains(i + 1) { await rewindProbe(args[i + 1]) }
            if args.contains("--radio-live-check") { await liveProbe() }
        }
    }

    private var healthDescription: String {
        switch radio.health {
        case .idle: String(localized: "Radio is idle")
        case .connecting: String(localized: "Connecting to radio…")
        case .ready: String(localized: "Radio is connected")
        case .reconnecting(let message): String(localized: "Reconnecting to radio: \(message)")
        case .failed(let message): String(localized: "Radio failed: \(message)")
        case .ended: String(localized: "The radio stream ended.")
        }
    }

    private var playbackStatus: String {
        if radio.isPaused { return String(localized: "Paused") }
        if radio.isLive { return String(localized: "Live") }
        return String(localized: "Behind live")
    }

    private var captureDescription: String {
        switch radio.captureState {
        case .idle: return String(localized: "Ready to identify a song")
        case .listening: return String(localized: "Listening…")
        case .identifying: return String(localized: "Identifying the song…")
        case .matching: return String(localized: "Looking for a match on YouTube Music…")
        case .noMatch: return String(localized: "No song was recognized.")
        case .saved(let capture):
            if capture.track_json != nil {
                return String(localized: "Saved: \(capture.title) — \(capture.artist) (matched on YouTube Music)")
            }
            return String(localized: "Saved: \(capture.title) — \(capture.artist) (no YouTube Music match)")
        case .failed(let message): return String(localized: "Capture failed: \(message)")
        }
    }

    private func seconds(_ value: Double) -> String { value.formatted(.number.precision(.fractionLength(1))) }

    private func result(_ success: Bool) -> String { success ? String(localized: "Yes") : String(localized: "No") }

    private func record(_ message: LocalizedStringResource) {
        let line = String(localized: message)
        FileHandle.standardOutput.write(Data("RADIO_PROBE \(line)\n".utf8))
        report.append(line)
    }

    private func fixtureProbe() {
        let documents = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0]
        for (name, type) in [("test.mp3", "audio/mpeg"), ("test-lc.aac", "audio/aac"), ("test-he.aac", "audio/aacp"), ("test.ts", "video/mp2t")] {
            do {
                let clip = try Data(contentsOf: documents.appendingPathComponent("RadioFixtures/\(name)"))
                let ring = RadioRing()
                ring.startBody(contentType: type, interval: 0)
                if name.hasSuffix(".ts") {
                    try ring.push(clip, at: 20_000, segment: 4_000)
                } else {
                    // Deliberately split headers and frames at a nonaligned boundary.
                    for start in stride(from: 0, to: clip.count, by: 137) {
                        try ring.push(clip.subdata(in: start..<min(clip.count, start + 137)), at: 20_000)
                    }
                }
                guard let span = ring.span(at: 18_500), span.live_ms == 20_000, span.behind_ms == 1_500,
                      (3_600...4_250).contains(span.live_ms - span.oldest_ms),
                      let seq = ring.seek(18_500), let block = ring.read(seq), block.at <= 18_500, block.at > 18_100,
                      let fingerprint = try RadioFingerprint.make(ring: ring, from: span.oldest_ms, to: span.live_ms),
                      fingerprint.samplems >= 3_300 else { throw RadioError.noAudio }
                let decoder = try RadioDecoder(codec: block.codec, output: RadioOutput.format)
                let sample = try decoder.feed(block.bytes).reduce(0) { $0 + Int($1.frameLength) }
                guard sample > 0, let source = decoder.sourceFormat, source.mSampleRate == 48_000 else { throw RadioError.noAudio }
                if name == "test-he.aac", ![kAudioFormatMPEG4AAC_HE, kAudioFormatMPEG4AAC_HE_V2].contains(source.mFormatID) {
                    record("FAIL \(name): Apple did not select HE-AAC (format \(source.mFormatID))")
                    continue
                }
                record("PASS \(name): seek #\(seq), behind 1500 ms, fingerprint \(fingerprint.samplems) ms, stereo PCM \(sample) frames at 48 kHz")
            } catch { record("FAIL \(name): \(error.localizedDescription)") }
        }
        record("Fixtures finished")
    }

    private func wait(_ maxSeconds: Int, for condition: () -> Bool) async -> Bool {
        let deadline = ContinuousClock.now + .seconds(maxSeconds)
        while !condition() && .now < deadline {
            do { try await Task.sleep(for: .milliseconds(200)) } catch { return false }
        }
        return condition()
    }

    private var meetsLiveThreshold: Bool {
        // A network failure can change health before the next playback refresh.
        guard radio.health == .ready, radio.position != nil else { return false }
        // Only HLS plays further back to ride out segment publishing jitter.
        return radio.isSegmented ? radio.behindLive < 15 : radio.isLive
    }

    private func liveProbe() async {
        let names = ["Rinse FM", "NTS 1", "BBC Radio 6 Music"]
        for name in names {
            if Task.isCancelled { return }
            guard let station = radio.stations.first(where: { $0.name == name }) else {
                record("FAIL: Station not found: \(name)")
                continue
            }
            radio.tune(station)
            _ = await wait(30) { meetsLiveThreshold || failed }
            guard meetsLiveThreshold, let first = radio.position else {
                record("FAIL \(name): \(healthDescription)")
                continue
            }
            let start = ContinuousClock.now
            _ = await wait(75) { (radio.position ?? first) - first >= 58_000 || failed }
            let ms = (radio.position ?? first) - first
            let elapsed = start.duration(to: .now).formatted(.units(allowed: [.seconds], fractionalPart: .show(length: 1)))
            let title = radio.nowPlaying ?? String(localized: "No stream title")
            record("\(name): Advanced \(ms) ms in \(elapsed); \(healthDescription); stream title: \(title)")
            guard ms >= 58_000, !failed, let before = radio.position else { continue }
            radio.pause()
            let edge = radio.bufferRange?.upperBound ?? 0
            let grew = await wait(15) { (radio.bufferRange?.upperBound ?? 0) >= edge + 1_000 || failed }
            record("\(name): Buffer grew while paused: \(result(grew)); playhead changed by \((radio.position ?? before) - before) ms")
            radio.resume()
            radio.rewind()
            let rewound = await wait(5) { (radio.position ?? before) <= before - 27_000 }
            record("\(name): Rewound: \(result(rewound)); \(seconds(radio.behindLive)) s behind live")
            radio.goLive()
            let live = await wait(10) { meetsLiveThreshold }
            record("\(name): Returned to live: \(result(live)); \(seconds(radio.behindLive)) s behind live")
            if radio.captures.isEmpty && name != "Rinse FM" {
                radio.identify()
                _ = await wait(30) {
                    switch radio.captureState {
                    case .failed, .noMatch, .saved: true
                    default: false
                    }
                }
                record("\(name): capture \(captureDescription)")
            }
        }
        record("Live checks finished")
    }

    private func deniedProbe(_ url: String) async {
        radio.tune(RadioStation(name: "Denied", url: url, about: "", added: true))
        let retry = await wait(30) { radio.needsRetry }
        let rate = MPNowPlayingInfoCenter.default().nowPlayingInfo?[MPNowPlayingInfoPropertyPlaybackRate] as? Double
        if retry, radio.bufferRange == nil, rate == 0 {
            record("PASS: A stream refused before any audio offered Retry and showed playback stopped.")
        } else {
            record("FAIL: A stream refused before any audio left playback shown as playing, or offered no Retry.")
        }
        radio.stop()
    }

    /// A station that held audio, failed and played it out; a song takes over, then Back 30 s.
    /// That replays what's held, on the same buffer: it never reconnects.
    private func rewindProbe(_ url: String) async {
        defer { radio.stop() }
        radio.tune(RadioStation(name: "Played Out", url: url, about: "", added: true))
        guard await wait(60, for: { radio.streamGaveUp }), let range = radio.bufferRange, range.upperBound - range.lowerBound > 40_000 else {
            return record("FAIL: The rewind check's stream didn't hold 40 s of audio and then give up.")
        }
        // To its last second, to play out.
        radio.seek(to: range.upperBound - 1_500)
        guard await wait(15, for: { radio.needsRetry }), let held = radio.heldAudio, let range = radio.bufferRange else {
            return record("FAIL: The rewind check's held audio didn't play out to Retry.")
        }
        try? PlaybackSession.shared.activate(.music)
        guard radio.isPaused, !radio.ownsPlayback else {
            return record("FAIL: A song didn't take over from the played-out station.")
        }
        radio.rewind()
        let replayed = await wait(5) { radio.position.map { $0 <= range.upperBound - 25_000 } ?? false }
        let from = radio.position
        let playing = await wait(5) { from.flatMap { from in radio.position.map { $0 >= from + 1_500 } } ?? false }
        if replayed, playing, radio.heldAudio == held, radio.bufferRange == range, radio.streamGaveUp,
           !radio.isPaused, !radio.needsRetry, radio.ownsPlayback {
            record("PASS: Back 30 s on a played-out station a song had taken over replayed what was held, without reconnecting.")
        } else {
            record("FAIL: Back 30 s on a played-out station a song had taken over reconnected, or didn't play what was held.")
        }
    }

    private var failed: Bool {
        if case .failed = radio.health { return true }
        return false
    }
}
#endif
