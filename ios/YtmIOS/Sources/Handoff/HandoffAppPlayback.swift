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
            // Playing only while the station's sound comes out: not while it connects, nor once
            // it has given up with nothing left to play (Retry), so a Mac that plays on keeps
            // the controls.
            state.playing = radio.isRendering && !radio.needsRetry
            state.radio = HandoffRadio(station_id: station.url, station_name: station.name, live: radio.isLive,
                                       logo: HandoffRadio.fetchable(station.logo))
        } else if let index = player.currentIndex, let track = player.currentTrack {
            key = [2, player.playbackInstance]
            state.idle = false
            state.playing = player.isPlaying
            let duration = player.durationSecs > 0 ? player.durationSecs : Double(track.duration_secs ?? 0)
            state.duration_ms = UInt64(max(0, duration) * 1_000)
            state.position_ms = UInt64(max(0, player.positionSecs) * 1_000)
            state.track = Self.track(track)
            // The model trims this to what fits in a frame.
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

    /// The start in progress: what it is and the generation it plays as.
    private var starting: (generation: UInt64, radio: Bool, from: Double)?

    func start(_ snapshot: HandoffState, positionMs: UInt64) -> UInt64? {
        let from = Double(positionMs) / 1_000
        if let radio = snapshot.radio {
            var station = self.radio.stations.first { $0.url == radio.station_id }
                ?? RadioStation(name: radio.station_name, url: radio.station_id, about: "", added: false)
            // Its logo is the one here, else the one sent: one kept here without a logo shows it.
            if station.logo?.isEmpty ?? true { station.logo = radio.logoURL }
            // A station moves at Live: what was held behind it on the other device isn't here.
            self.radio.tune(station)
            if !snapshot.playing { self.radio.pause() }
        } else if let first = snapshot.track {
            let known = Dictionary(store.tracks.map { ($0.video_id, $0) }, uniquingKeysWith: { a, _ in a })
            let items = ([first] + snapshot.upcoming).map { QueueItem(known[$0.video_id] ?? Self.record($0)) }
            player.djMixEnabled = snapshot.dj_mode
            let wanted = player.repeatMode(named: snapshot.repeat)
            while player.repeatMode != wanted { player.cycleRepeat() }
            player.playList(items, startAt: 0, context: snapshot.context_name, from: from, paused: !snapshot.playing)
        } else {
            return nil
        }
        let generation = current().generation
        starting = (generation, snapshot.radio != nil, from)
        return generation
    }

    /// There means sound decoded at the position moved to: coming out if it's to play
    /// now, ready to if it's paused. Whichever was asked for last counts, a Resume or
    /// Pause meanwhile included.
    func started(_ generation: UInt64) -> Bool? {
        guard let starting, starting.generation == generation, current().generation == generation else { return false }
        if starting.radio {
            if case .failed = radio.health { return false }
            let there = radio.isPaused ? radio.isPrimed : radio.isRendering
            return there ? true : nil
        }
        if player.loadFailed || player.carryFailed || (player.playbackError != nil && !player.isLoaded) { return false }
        // From where it was moved: the seek there has finished.
        guard player.isReady, let at = player.playerSeconds, at >= starting.from - 1 else { return nil }
        let there = player.isPlaying ? player.isRendering : player.isPrimed
        return there ? true : nil
    }

    func abandon(_ generation: UInt64) {
        guard let starting, starting.generation == generation else { return }
        self.starting = nil
        guard current().generation == generation else { return }
        if starting.radio {
            radio.stop()
        } else {
            player.pause()
        }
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
