import Combine
import Foundation
import UIKit

extension HandoffModel {
    /// The app's: this iPhone, its Keychain, and both links.
    static func app() -> HandoffModel {
        var name = UIDevice.current.name.filter { !$0.isNewline && $0.unicodeScalars.allSatisfy { !CharacterSet.controlCharacters.contains($0) } }
        while name.utf8.count > 128 { name.removeLast() }
        if name.isEmpty { name = "iPhone" }
        let local = HandoffDevice(id: HandoffKeychain.deviceID(), name: name, kind: "iphone")
        return HandoffModel(local: local, vault: HandoffKeychain(), links: HandoffLinks())
    }
}

/// The handoff's view of this iPhone's player and radio, whichever owns playback.
@MainActor
final class HandoffAppPlayback: HandoffPlayback {
    private let player: DjAudioEngine
    private let radio: RadioModel
    private let store: YtmCoreStore
    private let session = PlaybackSession.shared
    /// Counts station starts, including the same station tuned again.
    private var tunes = 0
    private var watch: AnyCancellable?
    private var generation: UInt64 = 0
    private var lastKey: [Int] = []

    init(player: DjAudioEngine, radio: RadioModel, store: YtmCoreStore) {
        self.player = player
        self.radio = radio
        self.store = store
        watch = radio.$currentStation.sink { [weak self] station in
            if station != nil { self?.tunes += 1 }
        }
    }

    var changes: AnyPublisher<Void, Never> {
        player.objectWillChange
            .merge(with: radio.objectWillChange)
            .merge(with: session.$owner.map { _ in () })
            .eraseToAnyPublisher()
    }

    func current() -> (state: HandoffState, generation: UInt64) {
        var state = HandoffState.idle(HandoffDevice(id: "", name: "", kind: "iphone"))
        let key: [Int]
        if session.owner == .radio, let station = radio.currentStation {
            key = [1, tunes]
            state.idle = false
            state.playing = !radio.isPaused
            state.radio = HandoffRadio(station_id: station.url, station_name: station.name, live: radio.isLive)
        } else if let index = player.currentIndex, let track = player.currentTrack {
            key = [2, player.playbackInstance]
            state.idle = false
            state.playing = player.isPlaying
            let duration = player.durationSecs > 0 ? player.durationSecs : Double(track.duration_secs ?? 0)
            state.duration_ms = UInt64(max(0, duration) * 1_000)
            state.position_ms = UInt64(max(0, player.positionSecs) * 1_000)
            state.track = Self.track(track)
            state.upcoming = player.queue.dropFirst(index + 1).prefix(200).map { Self.track($0.track) }
            state.current_index = UInt32(index)
            state.context_name = player.contextName
            state.repeat = switch player.repeatMode {
            case .off: "off"
            case .all: "all"
            case .one: "one"
            }
            state.shuffle = player.shuffleEnabled
            state.dj_mode = player.djMixEnabled
        } else {
            key = [0]
        }
        if key != lastKey {
            lastKey = key
            generation += 1
        }
        return (state, generation)
    }

    private static func track(_ t: TrackRecordDTO) -> HandoffTrack {
        HandoffTrack(video_id: t.video_id, title: t.title, artists: t.artist.isEmpty ? [] : [t.artist], album: t.album,
                     artwork_url: t.art_url, duration_ms: UInt64(t.duration_secs ?? 0) * 1_000)
    }

    func apply(_ command: HandoffCommand) {
        switch command {
        case .pause: session.pause()
        case .resume: session.play()
        case .next: session.next()
        case .prev: session.previous()
        case .seekTo(let ms):
            if session.owner == .music { player.seek(to: Double(ms) / 1_000) }
        case .pullRequest: break
        }
    }

    func pause() {
        session.pause()
    }

    func start(_ snapshot: HandoffState, positionMs: UInt64, deadline: Date) async -> Bool {
        if let radio = snapshot.radio {
            let station = self.radio.stations.first { $0.url == radio.station_id }
                ?? RadioStation(name: radio.station_name, url: radio.station_id, about: "", added: false)
            // A station moves at Live: what was held behind it on the other device isn't here.
            self.radio.tune(station)
            let ok = await wait(until: deadline) { [weak self] in
                guard let self else { return false }
                if case .failed = self.radio.health { return false }
                return self.radio.position == nil ? nil : true
            }
            if ok, !snapshot.playing { self.radio.pause() }
            return ok
        }
        guard let first = snapshot.track else { return false }
        let known = Dictionary(store.tracks.map { ($0.video_id, $0) }, uniquingKeysWith: { a, _ in a })
        let items = ([first] + snapshot.upcoming).map { QueueItem(known[$0.video_id] ?? Self.record($0)) }
        player.djMixEnabled = snapshot.dj_mode
        player.playList(items, startAt: 0, context: snapshot.context_name, from: Double(positionMs) / 1_000, paused: !snapshot.playing)
        let target = player.playbackInstance
        let wanted = player.repeatMode(named: snapshot.repeat)
        while player.repeatMode != wanted { player.cycleRepeat() }
        let from = Double(positionMs) / 1_000
        return await wait(until: deadline) { [weak self] in
            guard let self, self.player.playbackInstance == target else { return false }
            if self.player.statusBanner != nil, !self.player.isPlaying { return false }
            guard self.player.isLoaded else { return nil }
            // Paused, loaded is ready; playing, it has to be moving.
            return !snapshot.playing || self.player.positionSecs > from + 0.05 ? true : nil
        }
    }

    /// Polls `check` (nil: not yet) until it answers or the deadline passes.
    private func wait(until deadline: Date, _ check: @escaping () -> Bool?) async -> Bool {
        while Date() < deadline {
            if Task.isCancelled { return false }
            if let answer = check() { return answer }
            try? await Task.sleep(for: .milliseconds(100))
        }
        return false
    }

    private static func record(_ t: HandoffTrack) -> TrackRecordDTO {
        TrackRecordDTO(video_id: t.video_id, title: t.title, artist: t.artists.joined(separator: ", "), album: t.album,
                       duration_secs: t.duration_ms > 0 ? UInt32(t.duration_ms / 1_000) : nil, art_url: t.artwork_url,
                       is_upload: false, liked_at: nil, first_seen_at: 0, play_count: 0, skip_count: 0, last_played_at: nil,
                       release_year: nil, bpm: nil, musical_key: nil, beat_offset_ms: nil, outro_cue_ms: nil, intro_cue_ms: nil,
                       source: "handoff", spotify_uri: nil)
    }
}

private extension DjAudioEngine {
    func repeatMode(named name: String) -> RepeatMode {
        switch name {
        case "one": .one
        case "all": .all
        default: .off
        }
    }
}
