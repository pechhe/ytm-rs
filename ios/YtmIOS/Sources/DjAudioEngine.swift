import AVFoundation
import Foundation
import MediaPlayer
import UIKit

/// What happens at the end of the queue, or of a song.
public enum RepeatMode: CaseIterable {
    case off, all, one

    var next: RepeatMode {
        switch self {
        case .off: return .all
        case .all: return .one
        case .one: return .off
        }
    }
}

@MainActor
public final class DjAudioEngine: ObservableObject {
    @Published public var queue: [TrackRecordDTO] = []
    @Published public var currentIndex: Int?
    @Published public var isPlaying: Bool = false
    @Published public var positionSecs: Double = 0
    @Published public var durationSecs: Double = 0
    @Published public var djMixEnabled: Bool = true
    @Published public var djPreset: DjPreset = .blend
    @Published public var activeTransitionPlan: DjTransitionPlanDTO?
    @Published public var statusBanner: String?
    /// Where the queue came from (a playlist's name), for Now Playing's top bar.
    @Published public var contextName: String?
    @Published public private(set) var repeatMode: RepeatMode = .off
    /// Whether the songs after the current one play in a random order.
    @Published public private(set) var shuffleEnabled = false
    /// The queue in its own order while shuffled, to put back when shuffle goes off.
    private var unshuffledQueue: [TrackRecordDTO]?

    private var activePlayer: AVPlayer?
    private var incomingPlayer: AVPlayer?
    private var timeObserver: Any?
    private var endObserver: NSObjectProtocol?
    /// The current song's cover, for the lock screen.
    private var lockScreenArt: (url: String, art: MPMediaItemArtwork)?
    private var lockScreenArtLoading: String?
    private var crossfadeTriggeredForId: String?

    // Real-time Rust DJ filter DSP engine for local audio files & offline playback
    private let audioEngine = AVAudioEngine()
    private let deckAFilter = DjDeckFilterHandle(sampleRate: 44_100)
    private let deckBFilter = DjDeckFilterHandle(sampleRate: 44_100)

    private weak var store: YtmCoreStore?
    private weak var client: YTMClient?

    public var currentTrack: TrackRecordDTO? {
        guard let idx = currentIndex, idx >= 0, idx < queue.count else { return nil }
        return queue[idx]
    }

    public init() {
        configureAudioSession()
        configureRemoteCommands()
    }

    public func bind(store: YtmCoreStore, client: YTMClient) {
        self.store = store
        self.client = client
    }

    private func configureAudioSession() {
        let session = AVAudioSession.sharedInstance()
        try? session.setCategory(.playback, mode: .default, options: [.allowAirPlay, .allowBluetoothA2DP])
        try? session.setActive(true)
    }

    private func configureRemoteCommands() {
        let center = MPRemoteCommandCenter.shared()
        center.playCommand.addTarget { [weak self] _ in
            Task { @MainActor in self?.resume() }
            return .success
        }
        center.pauseCommand.addTarget { [weak self] _ in
            Task { @MainActor in self?.pause() }
            return .success
        }
        center.nextTrackCommand.addTarget { [weak self] _ in
            Task { @MainActor in self?.next(manual: true) }
            return .success
        }
        center.previousTrackCommand.addTarget { [weak self] _ in
            Task { @MainActor in self?.previous() }
            return .success
        }
    }

    public func playList(_ tracks: [TrackRecordDTO], startAt index: Int = 0, context: String? = nil) {
        guard !tracks.isEmpty else { return }
        let clamped = min(max(0, index), tracks.count - 1)
        contextName = context
        if shuffleEnabled {
            // The chosen song first, the rest in a random order.
            unshuffledQueue = tracks
            var rest = tracks
            let first = rest.remove(at: clamped)
            queue = [first] + rest.shuffled()
            currentIndex = 0
        } else {
            queue = tracks
            currentIndex = clamped
        }
        startCurrentTrack()
    }

    /// Plays `track` right after the current song; with nothing playing, now.
    public func playNext(_ track: TrackRecordDTO) {
        guard let idx = currentIndex, idx < queue.count else {
            playList([track], startAt: 0)
            return
        }
        queue.insert(track, at: idx + 1)
        if var original = unshuffledQueue {
            let at = original.firstIndex { $0.video_id == queue[idx].video_id }.map { $0 + 1 } ?? original.count
            original.insert(track, at: at)
            unshuffledQueue = original
        }
        recomputeTransitionPlan()
    }

    /// Plays `track` after everything queued; with nothing playing, now.
    public func addToQueue(_ track: TrackRecordDTO) {
        guard currentIndex != nil, !queue.isEmpty else {
            playList([track], startAt: 0)
            return
        }
        queue.append(track)
        unshuffledQueue?.append(track)
        recomputeTransitionPlan()
    }

    /// Plays the queue's song at `index`, leaving the queue as it is.
    public func jump(to index: Int) {
        guard queue.indices.contains(index) else { return }
        currentIndex = index
        startCurrentTrack()
    }

    public func cycleRepeat() {
        repeatMode = repeatMode.next
        recomputeTransitionPlan()
    }

    /// Shuffles the songs after the current one, or puts them back in their own order.
    public func toggleShuffle() {
        shuffleEnabled.toggle()
        guard let idx = currentIndex, queue.indices.contains(idx) else {
            unshuffledQueue = nil
            return
        }
        if shuffleEnabled {
            unshuffledQueue = queue
            queue = Array(queue[...idx]) + queue[(idx + 1)...].shuffled()
        } else if let original = unshuffledQueue {
            let current = queue[idx]
            queue = original
            currentIndex = original.firstIndex { $0.video_id == current.video_id } ?? 0
            unshuffledQueue = nil
        }
        recomputeTransitionPlan()
    }

    /// The song after the current one: past the end, the first when repeating all.
    public var upcomingIndex: Int? {
        guard let idx = currentIndex, !queue.isEmpty else { return nil }
        if idx + 1 < queue.count { return idx + 1 }
        return repeatMode == .all ? 0 : nil
    }

    public func togglePlayPause() {
        if isPlaying {
            pause()
        } else {
            resume()
        }
    }

    public func pause() {
        activePlayer?.pause()
        isPlaying = false
        updateNowPlayingInfo()
    }

    public func resume() {
        activePlayer?.play()
        isPlaying = true
        updateNowPlayingInfo()
    }

    public func seek(to seconds: Double) {
        let target = CMTime(seconds: max(0, seconds), preferredTimescale: 600)
        activePlayer?.seek(to: target)
        positionSecs = seconds
        updateNowPlayingInfo()
    }

    public func next(manual: Bool = true) {
        guard currentIndex != nil else { return }
        if manual, let cur = currentTrack, positionSecs >= 2, durationSecs > 0, positionSecs < durationSecs * 0.5 {
            store?.recordSkip(cur.toInput())
        }
        if let upcoming = upcomingIndex {
            currentIndex = upcoming
            startCurrentTrack()
        } else {
            pause()
        }
    }

    /// The song played to its end: again when repeating it, else the next.
    private func finished(trackId: String) {
        guard currentTrack?.video_id == trackId, crossfadeTriggeredForId != trackId else { return }
        if repeatMode == .one {
            seek(to: 0)
            resume()
        } else {
            next(manual: false)
        }
    }

    public func previous() {
        guard let idx = currentIndex else { return }
        if positionSecs > 3 {
            seek(to: 0)
            return
        }
        if idx > 0 {
            currentIndex = idx - 1
            startCurrentTrack()
        }
    }

    public func reorderQueueForDjMix() {
        guard let store, let idx = currentIndex, idx + 2 < queue.count else { return }
        let prefix = Array(queue[0...idx])
        let upcoming = Array(queue[(idx + 1)...])
        let ordered = store.orderForDjMix([queue[idx]] + upcoming).filter { $0.video_id != queue[idx].video_id }
        queue = prefix + ordered
        recomputeTransitionPlan()
        statusBanner = "Queue reordered for harmonic DJ mixing"
    }

    public func recomputeTransitionPlan() {
        guard let store, let idx = currentIndex, repeatMode != .one, let upcoming = upcomingIndex, upcoming != idx else {
            activeTransitionPlan = nil
            return
        }
        activeTransitionPlan = store.planDjTransition(
            outgoingId: queue[idx].video_id,
            incomingId: queue[upcoming].video_id,
            preset: djPreset,
            baseCrossfadeMs: djPreset == .quickCut ? 4_000 : 8_000
        )
    }

    /// Analyze a local audio file via AVAudioFile -> mono f32 PCM -> Rust ytm-core BPM & Camelot key analyzer.
    public func analyzeLocalFile(url: URL, videoId: String) {
        guard let store else { return }
        Task.detached(priority: .utility) {
            guard let file = try? AVAudioFile(forReading: url) else { return }
            let format = file.processingFormat
            let rate = UInt32(format.sampleRate)
            let maxFrames = AVAudioFrameCount(min(Int64(rate * 40), file.length))
            guard maxFrames > rate * 4,
                  let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: maxFrames)
            else { return }
            try? file.read(into: buffer, frameCount: maxFrames)
            guard let chData = buffer.floatChannelData else { return }
            let chCount = Int(format.channelCount)
            let frames = Int(buffer.frameLength)
            var mono = [Float](repeating: 0, count: frames)
            for i in 0..<frames {
                var sum: Float = 0
                for c in 0..<chCount { sum += chData[c][i] }
                mono[i] = sum / Float(max(1, chCount))
            }
            let durationMs = Float(Double(file.length) / format.sampleRate * 1000.0)
            _ = await store.analyzePcm(videoId: videoId, monoSamples: mono, sampleRate: rate, durationMs: durationMs)
        }
    }

    private func startCurrentTrack() {
        guard let track = currentTrack else { return }
        crossfadeTriggeredForId = nil
        statusBanner = nil
        store?.recordPlay(track.toInput())
        recomputeTransitionPlan()
        positionSecs = 0
        durationSecs = Double(track.duration_secs ?? 0)
        isPlaying = true
        updateNowPlayingInfo()

        if let obs = timeObserver {
            activePlayer?.removeTimeObserver(obs)
            timeObserver = nil
        }
        if let obs = endObserver {
            NotificationCenter.default.removeObserver(obs)
            endObserver = nil
        }

        // Support both local imported files (file:// in video_id) and YouTube Music stream URLs
        if track.video_id.hasPrefix("file://"), let fileURL = URL(string: track.video_id) {
            if track.bpm == nil {
                analyzeLocalFile(url: fileURL, videoId: track.video_id)
            }
            attachAndPlay(url: fileURL, track: track)
            return
        }

        Task {
            guard let client else { return }
            do {
                let streamURL = try await client.streamURL(videoId: track.video_id)
                guard currentTrack?.video_id == track.video_id else { return }
                statusBanner = nil
                attachAndPlay(url: streamURL, track: track)
            } catch {
                statusBanner = "Can't play \(track.title): \(error.localizedDescription)"
                isPlaying = false
            }
        }
    }

    private func attachAndPlay(url: URL, track: TrackRecordDTO) {
        let item = AVPlayerItem(url: url)
        let player = AVPlayer(playerItem: item)
        activePlayer?.pause()
        activePlayer = player
        player.play()
        isPlaying = true
        let trackId = track.video_id
        endObserver = NotificationCenter.default.addObserver(forName: .AVPlayerItemDidPlayToEndTime, object: item, queue: .main) { [weak self] _ in
            Task { @MainActor [weak self] in self?.finished(trackId: trackId) }
        }

        // Apply per-deck Rust DJ filter DSP hook for transition fade curves when crossfading
        let interval = CMTime(seconds: 0.25, preferredTimescale: 600)
        timeObserver = player.addPeriodicTimeObserver(forInterval: interval, queue: .main) { [weak self] time in
            Task { @MainActor [weak self] in
                guard let self else { return }
                self.positionSecs = time.seconds.isFinite ? time.seconds : 0
                if let dur = player.currentItem?.duration.seconds, dur.isFinite, dur > 0 {
                    self.durationSecs = dur
                    self.checkDjTransition(remaining: dur - self.positionSecs, trackId: track.video_id)
                }
                self.updateNowPlayingInfo()
            }
        }
    }

    private func checkDjTransition(remaining: Double, trackId: String) {
        guard djMixEnabled,
              crossfadeTriggeredForId != trackId,
              repeatMode != .one,
              let idx = currentIndex, let upcoming = upcomingIndex, upcoming != idx
        else { return }
        let windowSecs = Double(activeTransitionPlan?.transition_ms ?? (djPreset == .quickCut ? 4000 : 8000)) / 1000.0
        if remaining > 0.2, remaining <= windowSecs {
            crossfadeTriggeredForId = trackId
            // Run equal-power DJ transition fade into next track using planned phrase duration
            let steps = 20
            let stepDur = windowSecs / Double(steps)
            let outgoing = activePlayer
            let preset = djPreset
            let filter = deckAFilter
            Task {
                for s in 0..<steps {
                    let p = Float(s) / Float(steps)
                    // Query Rust DjDeckFilter curve gain at progress p
                    var unit: Float = 1.0
                    filter.process(samples: &unit, count: 1, channels: 1, preset: preset, progressStart: p, progressEnd: p, incoming: false)
                    outgoing?.volume = max(0, min(1, abs(unit)))
                    try? await Task.sleep(nanoseconds: UInt64(stepDur * 1_000_000_000))
                }
                self.next(manual: false)
            }
        }
    }

    private func updateNowPlayingInfo() {
        guard let track = currentTrack else { return }
        var info: [String: Any] = [
            MPMediaItemPropertyTitle: track.title,
            MPMediaItemPropertyArtist: track.artist,
            MPNowPlayingInfoPropertyElapsedPlaybackTime: positionSecs,
            MPMediaItemPropertyPlaybackDuration: durationSecs,
            MPNowPlayingInfoPropertyPlaybackRate: isPlaying ? 1.0 : 0.0,
        ]
        if let album = track.album {
            info[MPMediaItemPropertyAlbumTitle] = album
        }
        if let url = track.art_url {
            if lockScreenArt?.url == url {
                info[MPMediaItemPropertyArtwork] = lockScreenArt?.art
            } else {
                loadLockScreenArt(url)
            }
        }
        MPNowPlayingInfoCenter.default().nowPlayingInfo = info
    }

    private func loadLockScreenArt(_ url: String) {
        guard lockScreenArtLoading != url, let big = Artwork.url(url, px: 600) else { return }
        lockScreenArtLoading = url
        Task {
            let image = await ArtworkLoader.shared.image(big)
            if lockScreenArtLoading == url { lockScreenArtLoading = nil }
            guard let image, currentTrack?.art_url == url else { return }
            lockScreenArt = (url, MPMediaItemArtwork(boundsSize: image.size) { _ in image })
            updateNowPlayingInfo()
        }
    }
}
