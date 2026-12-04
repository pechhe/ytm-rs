import AVFoundation
import XCTest
@testable import EngineHost

/// Simulator tests hosted in the app so AVPlayer has an audio session.
@MainActor
final class HandoffEngineTests: XCTestCase {
    func testPauseAfterRenderingKeepsCarriedPlaybackReady() async throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let url = dir.appendingPathComponent("tone.caf")
        try makeTone(at: url)

        let engine = DjAudioEngine()
        let playback = HandoffAppPlayback(player: engine, radio: RadioModel(), store: YtmCoreStore(directory: dir))
        defer { engine.pause() }
        var snapshot = HandoffState.idle(HandoffDevice(id: "mac", name: "Mac", kind: "mac"))
        snapshot.idle = false
        snapshot.playing = true
        snapshot.duration_ms = 20_000
        snapshot.track = HandoffTrack(video_id: url.absoluteString, title: "Tone", artists: [], album: nil,
                                      artwork_url: nil, duration_ms: 20_000)
        let generation = try XCTUnwrap(playback.start(snapshot, positionMs: 12_000))
        let rendered = await waitUntil(.seconds(5)) { playback.started(generation) == true }
        guard rendered else { return XCTFail("The carried seek never reached rendering") }
        engine.pause()
        XCTAssertEqual(engine.playerSeconds ?? 0, 12, accuracy: 1)
        XCTAssertFalse(engine.isPlaying)
        let settled = await waitUntil(.seconds(2)) { playback.started(generation) != nil }
        XCTAssertTrue(settled)
        XCTAssertEqual(playback.started(generation), true, "Pausing after rendering must not regress to a pending start")
    }

    private func makeTone(at url: URL) throws {
        let format = try XCTUnwrap(AVAudioFormat(standardFormatWithSampleRate: 44_100, channels: 1))
        let file = try AVAudioFile(forWriting: url, settings: format.settings)
        let buffer = try XCTUnwrap(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 20 * 44_100))
        buffer.frameLength = buffer.frameCapacity
        let samples = try XCTUnwrap(buffer.floatChannelData)[0]
        for frame in 0..<Int(buffer.frameLength) {
            samples[frame] = Float(sin(Double(frame) * 2 * .pi * 440 / 44_100) * 0.2)
        }
        try file.write(from: buffer)
    }

    private func waitUntil(_ timeout: Duration, _ condition: () -> Bool) async -> Bool {
        let deadline = ContinuousClock.now + timeout
        while !condition(), ContinuousClock.now < deadline {
            try? await Task.sleep(for: .milliseconds(20))
        }
        return condition()
    }
}
