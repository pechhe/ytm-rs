import AVFoundation
import Combine
import MediaPlayer
import YtmCoreC

@MainActor
public final class RadioModel: ObservableObject {
    public enum Health: Equatable {
        case idle, connecting, ready, reconnecting(String), failed(String), ended
    }

    public enum CaptureState: Equatable {
        case idle, listening, identifying, matching, noMatch, saved(RadioCapture), failed(String)
    }

    @Published public private(set) var stations: [RadioStation] = []
    @Published public private(set) var currentStation: RadioStation?
    @Published public private(set) var nowPlaying: String?
    @Published public private(set) var health: Health = .idle
    @Published public private(set) var isPaused = false
    @Published public private(set) var isLive = false
    /// Seconds between the audible playhead and the newest recorded audio.
    @Published public private(set) var behindLive: TimeInterval = 0
    /// Times are milliseconds since the Unix epoch.
    @Published public private(set) var bufferRange: ClosedRange<Int64>?
    @Published public private(set) var position: Int64?
    @Published public private(set) var captures: [RadioCapture] = []
    @Published public private(set) var captureState: CaptureState = .idle
    /// The radio has the playback session: the mini player, Now Playing and the lock
    /// screen are its, until a song takes over.
    @Published public private(set) var ownsPlayback = false

    private weak var store: YtmCoreStore?
    private var imports: AnyCancellable?
    private var ownership: AnyCancellable?
    private var network: Task<Void, Never>?
    private var poll: Task<Void, Never>?
    private var capture: Task<Void, Never>?
    private var ring: RadioRing?
    private var output: RadioOutput?
    private var interrupted = false
    private var followingLive = true
    private var lastLiveRefresh: ContinuousClock.Instant?
    private let recognition = RadioRecognition()

    public init() {
        stations = radioJSON([RadioStation].self, ytm_core_radio_stations_json(nil)) ?? []
        PlaybackSession.shared.register(.radio, .init(
            play: { [weak self] in self?.resume() }, pause: { [weak self] in self?.pause() },
            previous: { [weak self] in self?.rewind() }, next: { [weak self] in self?.goLive() },
            // A song started over the radio pauses it in place: the station keeps
            // recording, so its rewind is still there when it's played again.
            yield: { [weak self] in self?.pause() },
            interruption: { [weak self] began, resume in self?.interruption(began: began, resume: resume) }
        ))
        ownership = PlaybackSession.shared.$owner.sink { [weak self] in self?.ownsPlayback = $0 == .radio }
    }

    deinit { network?.cancel(); poll?.cancel(); capture?.cancel() }

    public func bind(store: YtmCoreStore) {
        self.store = store
        stations = store.radioStations()
        captures = store.radioCaptures()
        imports = store.$radioImportRevision.dropFirst().sink { [weak self, weak store] _ in
            guard let self, let store else { return }
            self.stations = store.radioStations()
            self.captures = store.radioCaptures()
        }
    }

    public func searchStations(_ query: String) async throws -> [RadioStation] {
        let query = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !query.isEmpty else { return [] }
        var endpoint = URLComponents(string: "https://all.api.radio-browser.info/json/stations/search")!
        endpoint.queryItems = [("name", query), ("limit", "40"), ("hidebroken", "true"), ("order", "votes"), ("reverse", "true")]
            .map { URLQueryItem(name: $0.0, value: $0.1) }
        var request = URLRequest(url: endpoint.url!, timeoutInterval: 10)
        request.setValue(RadioStream.agent, forHTTPHeaderField: "User-Agent")
        let (data, response) = try await URLSession.shared.data(for: request)
        _ = try RadioStream.checked(response)
        guard let found = String(decoding: data, as: UTF8.self).withCString({ radioJSON([RadioStation].self, ytm_radio_directory_json($0)) }) else {
            throw RadioError.unsupported
        }
        return found.filter { URL(string: $0.url).map(RadioStream.supported) == true }
    }

    @discardableResult
    public func addStation(name: String, url: String) throws -> RadioStation {
        let name = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let url = URL(string: url.trimmingCharacters(in: .whitespacesAndNewlines)), RadioStream.supported(url), !name.isEmpty else {
            throw RadioError.unsupported
        }
        if let existing = stations.first(where: { !$0.added && $0.url == url.absoluteString }) { return existing }
        guard let store, store.saveRadioStation(url: url.absoluteString, name: name) else { throw RadioError.storage }
        stations = store.radioStations()
        return stations.first { $0.url == url.absoluteString } ?? .init(name: name, url: url.absoluteString, about: "", added: true)
    }

    public func removeStation(_ station: RadioStation) throws {
        guard station.added, let store, store.removeRadioStation(station.url) else { throw RadioError.storage }
        stations = store.radioStations()
    }

    public func tune(_ station: RadioStation) {
        stop()
        currentStation = station
        guard let url = URL(string: station.url), RadioStream.supported(url) else {
            health = .failed(RadioError.unsupported.localizedDescription)
            return
        }
        do {
            try PlaybackSession.shared.activate(.radio)
            let ring = RadioRing()
            let player = RadioOutput(ring: ring)
            try player.start()
            self.ring = ring
            self.output = player
            health = .connecting
            updateNowPlaying()
            network = Task { [weak self] in await self?.receive(url, ring: ring) }
            poll = Task { [weak self] in
                while !Task.isCancelled {
                    self?.refresh()
                    do { try await Task.sleep(for: .milliseconds(250)) } catch { return }
                }
            }
        } catch {
            PlaybackSession.shared.release(.radio)
            health = .failed(error.localizedDescription)
        }
    }

    public func stop() {
        network?.cancel(); network = nil
        poll?.cancel(); poll = nil
        capture?.cancel(); capture = nil
        output = nil
        ring = nil
        currentStation = nil
        nowPlaying = nil
        health = .idle
        isPaused = false
        isLive = false
        behindLive = 0
        position = nil
        bufferRange = nil
        captureState = .idle
        interrupted = false
        lastFailedChunk = nil
        followingLive = true
        lastLiveRefresh = nil
        PlaybackSession.shared.release(.radio)
    }

    /// The station's sound is coming out: not just tuned or buffering.
    public var isRendering: Bool { !isPaused && output?.rendered == true }
    /// Decoded sound is waiting at the playhead, so playing would sound at once.
    public var isPrimed: Bool { output?.buffered == true }

    public func pause() {
        guard let output else { return }
        isPaused = true
        followingLive = false
        isLive = false
        // The source keeps rendering zeros so background recording survives a pause.
        output.pause(true)
        updateNowPlaying()
    }

    public func resume() {
        guard let output else {
            if let currentStation { tune(currentStation) }
            return
        }
        do {
            try PlaybackSession.shared.activate(.radio)
            interrupted = false
            try output.start()
            if let span = ring?.span(), let line = output.positionLine, span.anchor_ms + line < span.oldest_ms {
                output.seek(span.oldest_ms)
            }
            output.pause(false)
            isPaused = false
            updateNowPlaying()
        } catch { health = .failed(error.localizedDescription) }
    }

    public func seek(to position: Int64) {
        if isPaused { resume() }
        followingLive = false
        output?.seek(position)
    }

    public func rewind(seconds: TimeInterval = 30) {
        guard let p = position ?? bufferRange?.upperBound, seconds.isFinite else { return }
        seek(to: p - Int64(min(10_800, max(0, seconds)) * 1_000))
    }

    public func goLive() {
        if isPaused { resume() }
        followingLive = true
        lastLiveRefresh = .now
        output?.seek(nil)
    }

    public func identify() {
        guard capture == nil, let station = currentStation, let ring, let span = ring.span() else { return }
        let at = min(span.live_ms, max(span.oldest_ms, position ?? span.live_ms))
        let from = max(span.oldest_ms, at - 12_000)
        captureState = .listening
        capture = Task { [weak self, recognition] in
            defer { if self?.ring === ring { self?.capture = nil } }
            do {
                let build = Task.detached(priority: .userInitiated) { try RadioFingerprint.make(ring: ring, from: from, to: at) }
                let fingerprint = try await withTaskCancellationHandler { try await build.value } onCancel: { build.cancel() }
                try Task.checkCancellation()
                guard let fingerprint else { self?.captureState = .failed(RadioError.noAudio.localizedDescription); return }
                self?.captureState = .identifying
                guard let heard = try await recognition.recognize(fingerprint) else {
                    if !Task.isCancelled { self?.captureState = .noMatch }
                    return
                }
                try Task.checkCancellation()
                self?.captureState = .matching
                let (track, sure) = (try? await recognition.match(heard)) ?? (nil, false)
                try Task.checkCancellation()
                let item = RadioCapture(id: UUID().uuidString, station: station.name, heard_at_ms: from,
                                        title: heard.title, artist: heard.subtitle ?? "", track_json: track, sure: sure)
                guard let store = self?.store, store.saveRadioCapture(item) else { throw RadioError.storage }
                self?.captures = store.radioCaptures()
                self?.captureState = .saved(item)
            } catch {
                if !Task.isCancelled { self?.captureState = .failed(error.localizedDescription) }
            }
        }
    }

    public func removeCapture(_ capture: RadioCapture) throws {
        guard let store, store.removeRadioCapture(capture.id) else { throw RadioError.storage }
        captures = store.radioCaptures()
    }

    private func receive(_ url: URL, ring: RadioRing) async {
        var retry = RadioStream.Retry()
        var hlsCursor: RadioStream.HLSCursor?
        while !Task.isCancelled {
            let before = ring.seek(.max)
            do {
                try await RadioStream.run(url: url, into: ring, hlsCursor: &hlsCursor)
                if !Task.isCancelled { health = .ended }
                return
            } catch {
                if Task.isCancelled { return }
                let message = error.localizedDescription
                guard let delay = retry.delay(after: error, previousChunk: before, ring: ring) else {
                    health = .failed(message)
                    return
                }
                lastFailedChunk = ring.seek(.max)
                health = .reconnecting(message)
                do { try await Task.sleep(for: delay) } catch { return }
            }
        }
    }

    private func refresh() {
        guard let ring, let output, let latest = ring.span() else { return }
        if !interrupted { try? output.start() }
        let current = output.positionLine.map { latest.anchor_ms + $0 }
        let span = current.flatMap { ring.span(at: $0) } ?? latest
        let title = ring.title
        let oldLive = isLive
        let changedTitle = nowPlaying != title
        if changedTitle { nowPlaying = title }
        bufferRange = span.oldest_ms...span.live_ms
        position = current == nil ? nil : span.position_ms
        behindLive = Double(span.behind_ms) / 1_000
        let live = ring.liveEdge
        isLive = current != nil && !isPaused && span.behind_ms <= live.delay + live.tolerance
        // A fast initial burst or reconnection can append seconds ahead of the
        // starting playhead. Correct only in follow-live mode, never during rewind.
        if followingLive, !isPaused, current != nil, live.primed, output.failure == nil,
           span.behind_ms > live.delay + live.tolerance + 2_000,
           lastLiveRefresh.map({ $0.duration(to: .now) >= .seconds(2) }) ?? true {
            lastLiveRefresh = .now
            output.seek(nil)
        }
        if let failure = output.failure { health = .failed(failure) }
        else {
            switch health {
            case .connecting, .reconnecting:
                if ring.seek(.max) != lastFailedChunk { health = .ready }
            default: break
            }
        }
        if changedTitle || isLive != oldLive { updateNowPlaying() }
    }

    private var lastFailedChunk: UInt64?

    private func interruption(began: Bool, resume: Bool) {
        interrupted = began || !resume
        guard !began else { return }
        if resume {
            try? PlaybackSession.shared.activate(.radio)
            try? output?.start()
        } else {
            // Leave the playhead untouched and let the user restart the engine.
            pause()
        }
    }

    #if DEBUG
    /// Exercise the model transition directly, without a live stream or a system interruption.
    func interruptionProbe() throws -> Bool {
        guard let station = stations.first else { return false }
        stop()
        defer { stop() }
        try PlaybackSession.shared.activate(.radio)
        currentStation = station
        output = RadioOutput(ring: RadioRing())
        let rewoundPosition: Int64 = 18_500
        position = rewoundPosition
        behindLive = 30
        followingLive = false
        updateNowPlaying()

        interruption(began: true, resume: false)
        interruption(began: false, resume: false)
        guard isPaused, !isLive, !followingLive, position == rewoundPosition, behindLive == 30,
              MPNowPlayingInfoCenter.default().nowPlayingInfo?[MPNowPlayingInfoPropertyPlaybackRate] as? Double == 0 else {
            return false
        }
        resume()
        return !isPaused && position == rewoundPosition && !followingLive
            && MPNowPlayingInfoCenter.default().nowPlayingInfo?[MPNowPlayingInfoPropertyPlaybackRate] as? Double == 1
    }
    #endif

    private func updateNowPlaying() {
        guard PlaybackSession.shared.owner == .radio, let station = currentStation else { return }
        MPNowPlayingInfoCenter.default().nowPlayingInfo = [
            MPMediaItemPropertyTitle: nowPlaying ?? station.name,
            MPMediaItemPropertyArtist: station.name,
            MPNowPlayingInfoPropertyIsLiveStream: isLive,
            MPNowPlayingInfoPropertyPlaybackRate: isPaused ? 0.0 : 1.0
        ]
    }
}
