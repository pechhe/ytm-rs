import AVFoundation
import MediaPlayer
import XCTest
@testable import EngineHost

/// Simulator tests hosted in the app so AVPlayer has an audio session.
@MainActor
final class HandoffEngineTests: XCTestCase {
    func testMixLaunchKeepsTheChosenPhraseAndRecoversOnTheNextBar() {
        XCTAssertEqual(DjMixTiming.launch(now: 18.4, cue: 20, bar: 1.5, end: 45), 20)
        XCTAssertEqual(DjMixTiming.launch(now: 20.1, cue: 20, bar: 1.5, end: 45), 21.5)
        XCTAssertLessThan(DjMixTiming.launch(now: 20.1, cue: 20, bar: 1.5, end: 21), 21)
    }

    func testBothDecksStayMatchedUntilIncomingIsAtNativeTempo() {
        for nextBpm: Float in [118, 132] {
            let ratio = 124 / nextBpm
            for ramp in [false, true] {
                var last = ratio
                for step in 0...100 {
                    let rates = DjMixTiming.rates(ratio: ratio, progress: Double(step) / 100, ramp: ramp)
                    XCTAssertEqual(rates.outgoing * 124, rates.incoming * nextBpm, accuracy: 0.001)
                    XCTAssertLessThan(abs(rates.incoming - last), 0.003)
                    last = rates.incoming
                }
                XCTAssertEqual(last, 1)
            }
        }
    }

    func testLockScreenFollowsBackToBackMixesWithRoundedDurations() async throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        func song(_ title: String, seconds: Double) throws -> TrackRecordDTO {
            let url = dir.appendingPathComponent(title + ".caf")
            try makeTone(at: url, seconds: seconds, amplitude: 0)
            return TrackRecordDTO(queued: TrackInputDTO(
                video_id: url.absoluteString, title: title, artist: "Fixture", album: nil,
                duration_secs: UInt32(seconds.rounded()), art_url: nil, is_upload: false
            ))
        }
        // The second fade starts late: its song is already well into playback
        // when the first mix hands over. Its clock stops at 5.8, not 6 seconds.
        let songs = try [song("First", seconds: 3.8), song("Next", seconds: 5.8), song("Third", seconds: 10)]
        let engine = DjAudioEngine()
        defer { engine.pause() }
        engine.playList(songs, context: .playlist("test", name: "Test"))
        for title in ["Next", "Third"] {
            let playing = await waitUntil(.seconds(10)) {
                let info = MPNowPlayingInfoCenter.default().nowPlayingInfo
                return engine.currentTrack?.title == title && engine.isRendering
                    && info?[MPMediaItemPropertyTitle] as? String == title
                    && (info?[MPNowPlayingInfoPropertyPlaybackRate] as? Double ?? 0) > 0
            }
            guard playing else { return XCTFail("Playback and Now Playing did not advance to \(title)") }
            XCTAssertGreaterThan(engine.playerSeconds ?? 0, 0.5, "Keep the incoming song playing rather than restarting it")
        }
    }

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

    /// A station that has no sound to give doesn't play as far as the paired Mac is told:
    /// neither while it connects nor once it needs Retry, which it keeps offering here.
    func testStationWithNothingToPlayIsNotPlaying() async throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let radio = RadioModel()
        let playback = HandoffAppPlayback(player: DjAudioEngine(), radio: radio, store: YtmCoreStore(directory: dir))
        defer { radio.stop() }
        // Nothing listens on the discard port: it connects, and retries, with no audio.
        radio.tune(RadioStation(name: "Refused", url: "http://127.0.0.1:9/stream.mp3", about: "", added: true))
        let connecting = playback.current().state
        XCTAssertFalse(connecting.idle)
        XCTAssertNotNil(connecting.radio)
        XCTAssertFalse(radio.isPaused)
        XCTAssertFalse(connecting.playing, "A station with no audio yet must not report playing")

        // An address that isn't a stream fails at once and needs Retry.
        radio.tune(RadioStation(name: "Not a stream", url: "ftp://127.0.0.1/stream.mp3", about: "", added: true))
        let failed = await waitUntil(.seconds(5)) { radio.needsRetry }
        guard failed else { return XCTFail("The station that isn't a stream never needed Retry") }
        XCTAssertFalse(radio.isPaused, "Not paused: only the missing audio says it isn't playing")
        let state = playback.current().state
        XCTAssertFalse(state.idle)
        XCTAssertEqual(state.radio?.station_name, "Not a stream")
        XCTAssertFalse(state.playing, "A station needing Retry must not report playing")
        XCTAssertEqual(radio.playPauseIcon, "arrow.clockwise", "Retry stays on the station's controls")
    }

    /// A station plays while its sound comes out, and stops counting once what it held has
    /// played out after the stream gave up. Needs a server whose stream sends a few seconds
    /// of audio and then refuses to reconnect: `TEST_RUNNER_YTM_RADIO_DRAIN_URL`.
    func testStationPlaysOnlyUntilItsHeldAudioRunsOut() async throws {
        guard let url = ProcessInfo.processInfo.environment["YTM_RADIO_DRAIN_URL"] else {
            throw XCTSkip("Set TEST_RUNNER_YTM_RADIO_DRAIN_URL to a draining stream")
        }
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let radio = RadioModel()
        let playback = HandoffAppPlayback(player: DjAudioEngine(), radio: radio, store: YtmCoreStore(directory: dir))
        defer { radio.stop() }
        radio.tune(RadioStation(name: "Drain", url: url, about: "", added: true))

        let sounding = await waitUntil(.seconds(15)) { playback.current().state.playing }
        XCTAssertTrue(sounding, "A station whose sound comes out reports playing")
        XCTAssertTrue(radio.isRendering)
        let gaveUp = await waitUntil(.seconds(30)) { radio.streamGaveUp }
        XCTAssertTrue(gaveUp, "The stream never gave up")
        if gaveUp, !radio.needsRetry {
            XCTAssertTrue(playback.current().state.playing, "Held audio still playing after the stream gave up counts")
        }
        let playedOut = await waitUntil(.seconds(60)) { radio.needsRetry }
        guard playedOut else { return XCTFail("The held audio never played out") }
        XCTAssertFalse(radio.isPaused)
        XCTAssertFalse(playback.current().state.playing, "A played-out station must not report playing")
    }

    private func makeTone(at url: URL, seconds: Double = 20, amplitude: Double = 0.2) throws {
        let format = try XCTUnwrap(AVAudioFormat(standardFormatWithSampleRate: 44_100, channels: 1))
        let file = try AVAudioFile(forWriting: url, settings: format.settings)
        let buffer = try XCTUnwrap(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(seconds * 44_100)))
        buffer.frameLength = buffer.frameCapacity
        let samples = try XCTUnwrap(buffer.floatChannelData)[0]
        for frame in 0..<Int(buffer.frameLength) {
            samples[frame] = Float(sin(Double(frame) * 2 * .pi * 440 / 44_100) * amplitude)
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
