#if DEBUG
import AVFoundation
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
                    Text(radio.currentStation?.name ?? "—")
                    Text(radio.nowPlaying ?? "—")
                    Text(verbatim: "\(radio.health)")
                    Text(verbatim: "\(radio.isPaused ? "paused" : radio.isLive ? "live" : "shifted") · \(seconds(radio.behindLive)) s behind")
                    if let r = radio.bufferRange {
                        Text(verbatim: "\(seconds(Double(r.upperBound - r.lowerBound) / 1_000)) s buffered")
                    }
                    Button("Back 30 seconds") { radio.rewind() }
                    Button("Go Live") { radio.goLive() }
                    Button(radio.isPaused ? "Play" : "Pause") { radio.isPaused ? radio.resume() : radio.pause() }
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
                record(passed ? "PASS: interruption without resume preserved rewind" : "FAIL: interruption without resume")
            }
            if args.contains("--radio-live-check") { await liveProbe() }
        }
    }

    private var captureDescription: String {
        if case let .saved(c) = radio.captureState {
            return "saved: \(c.title) — \(c.artist) [YTM match: \(c.track_json != nil)]"
        }
        return String(describing: radio.captureState)
    }

    private func seconds(_ value: Double) -> String { String(format: "%.1f", value) }

    private func record(_ line: String) {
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

    private func liveProbe() async {
        let names = ["Rinse FM", "NTS 1", "BBC Radio 6 Music"]
        for name in names {
            if Task.isCancelled { return }
            guard let station = radio.stations.first(where: { $0.name == name }) else { record("FAIL: missing \(name)"); continue }
            radio.tune(station)
            _ = await wait(30) { radio.isLive || failed }
            guard let first = radio.position, radio.isLive, !failed else {
                record("FAIL \(name): \(radio.health)")
                continue
            }
            let start = ContinuousClock.now
            _ = await wait(75) { (radio.position ?? first) - first >= 58_000 || failed }
            let ms = (radio.position ?? first) - first
            record("\(name): advanced \(ms) ms in \(start.duration(to: .now)); \(radio.health); metadata: \(radio.nowPlaying ?? "none")")
            guard ms >= 58_000, !failed, let before = radio.position else { continue }
            radio.pause()
            let edge = radio.bufferRange?.upperBound ?? 0
            let grew = await wait(15) { (radio.bufferRange?.upperBound ?? 0) >= edge + 1_000 || failed }
            record("\(name): paused buffer growth \(grew), playhead delta \((radio.position ?? before) - before) ms")
            radio.resume()
            radio.rewind()
            let rewound = await wait(5) { (radio.position ?? before) <= before - 27_000 }
            record("\(name): rewound \(rewound), behind \(seconds(radio.behindLive)) s")
            radio.goLive()
            let live = await wait(10) { radio.isLive }
            record("\(name): go live \(live), behind \(seconds(radio.behindLive)) s")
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

    private var failed: Bool {
        if case .failed = radio.health { return true }
        return false
    }
}
#endif
