import AVFoundation
import Foundation
import MediaPlayer
import os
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

/// A song in the queue. Its own id tells the same song queued twice apart.
public struct QueueItem: Identifiable {
    public let id = UUID()
    public let track: TrackRecordDTO
    /// The playlist entry it was picked from, so its menu can take it out of there.
    public fileprivate(set) var origin: PlaylistOrigin?

    public init(_ track: TrackRecordDTO, from origin: PlaylistOrigin? = nil) {
        self.track = track
        self.origin = origin
    }
}

@MainActor
public final class DjAudioEngine: ObservableObject {
    @Published public private(set) var queue: [QueueItem] = []
    @Published public var currentIndex: Int?
    @Published public var isPlaying: Bool = false
    @Published public var positionSecs: Double = 0
    @Published public var durationSecs: Double = 0
    @Published public var djMixEnabled: Bool = true
    @Published public var djPreset: DjPreset = .blend
    @Published public var activeTransitionPlan: DjTransitionPlanDTO?
    @Published public private(set) var playbackError: String?
    /// Where the queue came from (a playlist's name), for Now Playing's top bar.
    @Published public var contextName: String?
    @Published public private(set) var repeatMode: RepeatMode = .off
    /// Whether the songs after the current one play in a random order.
    @Published public private(set) var shuffleEnabled = false
    /// The queue in its own order while shuffled, to put back when shuffle goes off.
    private var unshuffledQueue: [QueueItem]?

    private var activePlayer: AVPlayer?
    private var incomingPlayer: AVPlayer?
    private var timeObserver: Any?
    private var endObserver: NSObjectProtocol?
    /// The current song's cover, for the lock screen.
    private var lockScreenArt: (url: String, art: MPMediaItemArtwork)?
    private var lockScreenArtLoading: String?
    /// Each start of a song gets its own: what its player reports comes from it only while
    /// it's this. The same song twice in the queue is two plays.
    private var playToken = 0
    /// The play fading out into the next song.
    private var fadingToken: Int?
    private var attachedToken: Int?
    /// Where play `token` starts: a song moved here from another device.
    private var startOffset: (token: Int, seconds: Double)?
    /// The start `playList(_:startAt:context:from:paused:)` is asking for.
    private var carriedStart: (seconds: Double, paused: Bool)?
    /// The play whose stream is being looked up.
    private var lookupToken: Int?
    /// A play to arrive paused: started paused, or paused before its audio arrived. The
    /// latest pause or play asked for decides, whatever it started as.
    private var heldToken: Int?
    /// The play still seeking to where it was moved from: it plays once there.
    private var seekingToken: Int?
    /// The play whose move here went wrong: its seek there, or its getting ready paused
    /// there, didn't finish.
    private var carryFailedToken: Int?
    /// The carried seek that completed, and the play proved decoded by rendering or preroll.
    private var carriedSeekToken: Int?
    private var primedToken: Int?
    private var priming: NSKeyValueObservation?
    private var primeAttempt = 0

    // Real-time Rust DJ filter DSP engine for local audio files & offline playback
    private let audioEngine = AVAudioEngine()
    private let deckAFilter = DjDeckFilterHandle(sampleRate: 44_100)
    private let deckBFilter = DjDeckFilterHandle(sampleRate: 44_100)

    private weak var store: YtmCoreStore?
    private weak var client: YTMClient?

    public var currentItem: QueueItem? {
        guard let idx = currentIndex, queue.indices.contains(idx) else { return nil }
        return queue[idx]
    }

    public var currentTrack: TrackRecordDTO? { currentItem?.track }

    /// Each start of a song is a new playback, a repeat of it too; seeks and pauses aren't.
    @Published public private(set) var playbackInstance = 0
    /// The current play's audio is loaded, not still being looked up.
    public var isLoaded: Bool { activePlayer != nil && attachedToken == playToken }
    /// Loaded, at any position it was moved here from, and able to play.
    public var isReady: Bool { isLoaded && seekingToken != playToken && activePlayer?.currentItem?.status == .readyToPlay }
    /// Ready, and its sound is coming out.
    public var isRendering: Bool { isReady && activePlayer?.timeControlStatus == .playing }
    /// Ready paused, with its sound decoded at where it was moved from.
    public var isPrimed: Bool { isReady && primedToken == playToken }
    /// The current play was moved here and couldn't get to where it was moved from.
    public var carryFailed: Bool { carryFailedToken == playToken }
    /// The current play's audio couldn't load.
    public var loadFailed: Bool { isLoaded && activePlayer?.currentItem?.status == .failed }
    /// Where the current play's player actually is.
    public var playerSeconds: Double? {
        guard isLoaded, let seconds = activePlayer?.currentTime().seconds, seconds.isFinite else { return nil }
        return seconds
    }

    public init() {
        PlaybackSession.shared.register(.music, .init(
            play: { [weak self] in self?.resume() }, pause: { [weak self] in self?.pause() },
            previous: { [weak self] in self?.previous() }, next: { [weak self] in self?.next(manual: true) },
            yield: { [weak self] in self?.yieldAudio() }
        ))
    }

    public func bind(store: YtmCoreStore, client: YTMClient) {
        self.store = store
        self.client = client
    }

    /// Takes the audio session for music. While the system refuses it, the player says why
    /// in words, and play asks again; once it's given, that's cleared.
    private func acquireAudio() -> Bool {
        do {
            #if DEBUG
            if Demo.audioBusy, !demoRefused {
                demoRefused = true
                throw NSError(domain: NSOSStatusErrorDomain, code: AVAudioSession.ErrorCode.insufficientPriority.rawValue)
            }
            #endif
            try PlaybackSession.shared.activate(.music)
            playbackError = nil
            return true
        } catch {
            // The code itself, for Console: the player shows only what it means.
            Self.log.error("The audio session was refused: \(error as NSError, privacy: .public)")
            playbackError = Self.problem(starting: error)
            return false
        }
    }

    private static let log = Logger(subsystem: "com.henrypetch.ytmrs", category: "playback")

    #if DEBUG
    /// `-YtmDemoAudioBusy YES`: the first time the session is asked for, it's refused.
    private var demoRefused = false
    #endif

    /// Why the audio session wasn't given, for the player: the system's own text names an
    /// error code, not a reason.
    static func problem(starting error: Error) -> String {
        switch AVAudioSession.ErrorCode(rawValue: (error as NSError).code) {
        case .insufficientPriority?, .cannotInterruptOthers?:
            String(localized: "Another app is using audio. Tap play to try again.")
        case .siriIsRecording?:
            String(localized: "Siri is listening. Tap play to try again.")
        case .cannotStartPlaying?:
            String(localized: "Audio can't start in the background. Tap play to try again.")
        default:
            String(localized: "Couldn't start audio. Tap play to try again.")
        }
    }

    /// Why the song's audio couldn't be found, for the player, after its title.
    static func problem(loading error: Error) -> String {
        if let error = error as? YTMError, let reason = error.errorDescription {
            return String(localized: "Couldn't play this song: \(reason)")
        }
        switch (error as? URLError)?.code {
        case .notConnectedToInternet?, .networkConnectionLost?, .dataNotAllowed?, .internationalRoamingOff?:
            return String(localized: "You're offline. Tap play to try again.")
        case .some:
            return String(localized: "Couldn't reach YouTube Music. Tap play to try again.")
        case nil:
            return String(localized: "Couldn't play this song. Tap play to try again.")
        }
    }

    private func yieldAudio() {
        fadingToken = nil
        activePlayer?.pause()
        activePlayer?.volume = 1
        isPlaying = false
        // Invalidate an in-flight URL lookup, without disturbing an attached item.
        if attachedToken != playToken { playToken += 1 }
    }

    public func playList(_ tracks: [TrackRecordDTO], startAt index: Int = 0, context: String? = nil) {
        playList(tracks.map { QueueItem($0) }, startAt: index, context: context)
    }

    public func playList(_ items: [QueueItem], startAt index: Int = 0, context: String? = nil) {
        guard !items.isEmpty else { return }
        let clamped = min(max(0, index), items.count - 1)
        contextName = context
        if shuffleEnabled {
            // The chosen song first, the rest in a random order.
            unshuffledQueue = items
            var rest = items
            let first = rest.remove(at: clamped)
            queue = [first] + rest.shuffled()
            currentIndex = 0
        } else {
            unshuffledQueue = nil
            queue = items
            currentIndex = clamped
        }
        startCurrentTrack()
    }

    /// Plays `track` right after the current song; with nothing playing, now. `origin` is
    /// the playlist entry it was picked from.
    /// Plays `items` from `index`, `seconds` into the song, as another device was.
    public func playList(_ items: [QueueItem], startAt index: Int, context: String?, from seconds: Double, paused: Bool) {
        carriedStart = (seconds, paused)
        playList(items, startAt: index, context: context)
        carriedStart = nil
    }

    public func playNext(_ track: TrackRecordDTO, from origin: PlaylistOrigin? = nil) {
        let item = QueueItem(track, from: origin)
        guard let current = currentItem, let idx = currentIndex else {
            playList([item], startAt: 0)
            return
        }
        queue.insert(item, at: idx + 1)
        if var original = unshuffledQueue {
            let at = original.firstIndex { $0.id == current.id }.map { $0 + 1 } ?? original.count
            original.insert(item, at: at)
            unshuffledQueue = original
        }
        recomputeTransitionPlan()
    }

    /// Plays `track` after everything queued; with nothing playing, now. `origin` is the
    /// playlist entry it was picked from.
    public func addToQueue(_ track: TrackRecordDTO, from origin: PlaylistOrigin? = nil) {
        let item = QueueItem(track, from: origin)
        guard currentItem != nil else {
            playList([item], startAt: 0)
            return
        }
        queue.append(item)
        unshuffledQueue?.append(item)
        recomputeTransitionPlan()
    }

    /// The entry `removed` names left its playlist: the songs queued from it no longer
    /// offer to take it out.
    public func forget(_ removed: PlaylistOrigin) {
        func forget(_ items: inout [QueueItem]) {
            for i in items.indices {
                if let o = items[i].origin, o.playlistId == removed.playlistId, o.entry.isTaken(by: removed.entry) {
                    items[i].origin = nil
                }
            }
        }
        forget(&queue)
        if unshuffledQueue != nil { forget(&unshuffledQueue!) }
    }

    #if DEBUG
    /// Screenshot runs: `items` queued with the one at `index` showing, nothing playing.
    public func showDemoQueue(_ items: [QueueItem], at index: Int, context: String) {
        queue = items
        currentIndex = min(max(0, index), items.count - 1)
        contextName = context
        durationSecs = Double(currentTrack?.duration_secs ?? 200)
        positionSecs = 83
        recomputeTransitionPlan()
    }
    #endif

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
            // By the queue entry, not the song: it may be in the queue twice.
            let current = queue[idx].id
            queue = original
            currentIndex = original.firstIndex { $0.id == current } ?? 0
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

    /// Holds: a fade into the next song stops (so it can't move on by itself), and a song
    /// still loading arrives paused.
    public func pause() {
        fadingToken = nil
        // Capture rendering before AVPlayer switches to paused. If it hasn't rendered
        // yet but reached the carried position, preroll there instead.
        let needsPrime = isPlaying && carriedSeekToken == playToken && !carryFailed && !isPrimed
        if needsPrime && isRendering { primedToken = playToken }
        activePlayer?.pause()
        activePlayer?.volume = 1
        if attachedToken != playToken { heldToken = playToken }
        isPlaying = false
        if needsPrime, !isPrimed, let activePlayer { prime(activePlayer, token: playToken) }
        updateNowPlayingInfo()
    }

    public func resume() {
        guard currentTrack != nil, acquireAudio() else { return }
        if attachedToken != playToken || activePlayer == nil {
            if lookupToken == playToken {
                // Still loading: it plays when it arrives.
                heldToken = nil
                isPlaying = true
                updateNowPlayingInfo()
            } else {
                startCurrentTrack()
            }
            return
        }
        isPlaying = true
        // Ignore results from the paused attempt if another pause starts a new preroll.
        primeAttempt += 1
        priming = nil
        activePlayer?.cancelPendingPrerolls()
        // Mid-way to a carried-over start, it plays once there.
        if seekingToken != playToken { activePlayer?.play() }
        updateNowPlayingInfo()
    }

    public func seek(to seconds: Double) {
        if carriedSeekToken == playToken || seekingToken == playToken {
            // A different seek can't establish readiness at the carried position.
            carryFailedToken = playToken
            primeAttempt += 1
            priming = nil
            activePlayer?.cancelPendingPrerolls()
        }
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

    /// Play `token` reached its end, or faded out: again when repeating it, else the
    /// next. One the queue has moved on from by then is left alone.
    private func playEnded(_ token: Int) {
        guard token == playToken, PlaybackSession.shared.owner == .music else { return }
        if repeatMode == .one {
            // Playing it again is a new playback.
            playbackInstance += 1
            fadingToken = nil
            activePlayer?.volume = 1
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
        let ordered = store.orderForDjMix([queue[idx].track] + upcoming.map(\.track)).filter { $0.video_id != queue[idx].track.video_id }
        // Back to the queue's own entries, in the new order; any the order left out go last.
        var waiting = Dictionary(grouping: upcoming, by: \.track.video_id)
        var reordered: [QueueItem] = []
        for track in ordered {
            if let item = waiting[track.video_id]?.first {
                waiting[track.video_id]?.removeFirst()
                reordered.append(item)
            }
        }
        let placed = Set(reordered.map(\.id))
        queue = prefix + reordered + upcoming.filter { !placed.contains($0.id) }
        recomputeTransitionPlan()
    }

    public func recomputeTransitionPlan() {
        guard let store, let idx = currentIndex, repeatMode != .one, let upcoming = upcomingIndex, upcoming != idx else {
            activeTransitionPlan = nil
            return
        }
        activeTransitionPlan = store.planDjTransition(
            outgoingId: queue[idx].track.video_id,
            incomingId: queue[upcoming].track.video_id,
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
        guard acquireAudio() else {
            // The song picked shows, paused, with why; play starts it then. What played
            // before stops, and its reports no longer count.
            fadingToken = nil
            activePlayer?.pause()
            playToken += 1
            isPlaying = false
            positionSecs = 0
            durationSecs = Double(track.duration_secs ?? 0)
            return
        }
        playToken += 1
        playbackInstance += 1
        let token = playToken
        fadingToken = nil
        playbackError = nil
        heldToken = carriedStart?.paused == true ? token : nil
        seekingToken = nil
        priming = nil
        startOffset = carriedStart.map { (token, $0.seconds) }
        carriedStart = nil
        store?.recordPlay(track.toInput())
        recomputeTransitionPlan()
        positionSecs = startOffset?.seconds ?? 0
        durationSecs = Double(track.duration_secs ?? 0)
        isPlaying = heldToken != token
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
            attachAndPlay(url: fileURL, token: token)
            return
        }

        lookupToken = token
        Task {
            guard let client else { return }
            do {
                let streamURL = try await client.streamURL(videoId: track.video_id)
                guard token == playToken else { return }
                playbackError = nil
                attachAndPlay(url: streamURL, token: token)
            } catch {
                guard token == playToken else { return }
                lookupToken = nil
                // Shown under the song's title, which it needn't repeat.
                playbackError = Self.problem(loading: error)
                isPlaying = false
            }
        }
    }

    private func attachAndPlay(url: URL, token: Int) {
        let item = AVPlayerItem(url: url)
        let player = AVPlayer(playerItem: item)
        activePlayer?.pause()
        activePlayer = player
        attachedToken = token
        lookupToken = nil
        let start = startOffset?.token == token ? startOffset : nil
        startOffset = nil
        // Whatever was asked last, a Resume while it loaded included.
        let held = heldToken == token
        heldToken = nil
        isPlaying = !held
        if let start {
            // Play from the position it was moved from only once the seek there finishes.
            seekingToken = token
            positionSecs = start.seconds
            player.seek(to: CMTime(seconds: start.seconds, preferredTimescale: 600), toleranceBefore: .zero, toleranceAfter: .zero) { [weak self] finished in
                Task { @MainActor [weak self] in
                    guard let self, token == self.playToken else { return }
                    self.seekingToken = nil
                    let at = player.currentTime().seconds
                    if !finished || !at.isFinite || abs(at - start.seconds) > 1 {
                        // Not there: the move fails, rather than play from somewhere else.
                        self.carryFailedToken = token
                        self.isPlaying = false
                    } else if !self.carryFailed {
                        self.carriedSeekToken = token
                        if self.isPlaying { player.play() }
                        else { self.prime(player, token: token) }
                    }
                    self.updateNowPlayingInfo()
                }
            }
        } else if !held {
            player.play()
        }
        updateNowPlayingInfo()
        endObserver = NotificationCenter.default.addObserver(forName: .AVPlayerItemDidPlayToEndTime, object: item, queue: .main) { [weak self] _ in
            Task { @MainActor [weak self] in
                // A fade out moves on by itself.
                guard let self, self.fadingToken != token else { return }
                self.playEnded(token)
            }
        }

        // Apply per-deck Rust DJ filter DSP hook for transition fade curves when crossfading
        let interval = CMTime(seconds: 0.25, preferredTimescale: 600)
        timeObserver = player.addPeriodicTimeObserver(forInterval: interval, queue: .main) { [weak self] time in
            Task { @MainActor [weak self] in
                // Not mid-way to a carried-over start: that would show the song's beginning.
                guard let self, token == self.playToken, self.seekingToken != token else { return }
                self.positionSecs = time.seconds.isFinite ? time.seconds : 0
                if let dur = player.currentItem?.duration.seconds, dur.isFinite, dur > 0 {
                    self.durationSecs = dur
                    self.checkDjTransition(remaining: dur - self.positionSecs, token: token)
                }
                self.updateNowPlayingInfo()
            }
        }
    }

    /// Gets play `token`, paused where it was moved to, ready to sound at once: its audio
    /// there decoded, not just the item loaded.
    private func prime(_ player: AVPlayer, token: Int) {
        primeAttempt += 1
        let attempt = primeAttempt
        priming = player.currentItem?.observe(\.status, options: [.initial, .new]) { [weak self] item, _ in
            Task { @MainActor [weak self] in
                guard let self, token == self.playToken, attempt == self.primeAttempt,
                      self.priming != nil, item.status != .unknown else { return }
                self.priming = nil
                guard item.status == .readyToPlay else { return }
                // Played meanwhile: playing is its own proof.
                guard !self.isPlaying, player.rate == 0 else { return }
                player.preroll(atRate: 1) { [weak self] done in
                    Task { @MainActor [weak self] in
                        guard let self, token == self.playToken, attempt == self.primeAttempt else { return }
                        if done {
                            self.primedToken = token
                        } else if !self.isPlaying {
                            // Interrupted while still paused (by a seek): not there.
                            self.carryFailedToken = token
                        }
                        self.objectWillChange.send()
                    }
                }
            }
        }
    }

    private func checkDjTransition(remaining: Double, token: Int) {
        guard djMixEnabled, isPlaying, PlaybackSession.shared.owner == .music,
              fadingToken != token,
              repeatMode != .one,
              let idx = currentIndex, let upcoming = upcomingIndex, upcoming != idx
        else { return }
        let windowSecs = Double(activeTransitionPlan?.transition_ms ?? (djPreset == .quickCut ? 4000 : 8000)) / 1000.0
        if remaining > 0.2, remaining <= windowSecs {
            fadingToken = token
            // Run equal-power DJ transition fade into next track using planned phrase duration
            let steps = 20
            let stepDur = windowSecs / Double(steps)
            let outgoing = activePlayer
            let preset = djPreset
            let filter = deckAFilter
            Task { [weak self] in
                for s in 0..<steps {
                    // Skipped, or another song chosen, mid-fade: that play has it now.
                    guard let self, token == self.playToken, self.fadingToken == token else { return }
                    let p = Float(s) / Float(steps)
                    // Query Rust DjDeckFilter curve gain at progress p
                    var unit: Float = 1.0
                    filter.process(samples: &unit, count: 1, channels: 1, preset: preset, progressStart: p, progressEnd: p, incoming: false)
                    outgoing?.volume = max(0, min(1, abs(unit)))
                    try? await Task.sleep(nanoseconds: UInt64(stepDur * 1_000_000_000))
                }
                // Repeat-one chosen during the fade replays the song.
                guard let self, self.fadingToken == token else { return }
                self.playEnded(token)
            }
        }
    }

    private func updateNowPlayingInfo() {
        guard PlaybackSession.shared.owner == .music, let track = currentTrack else { return }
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
