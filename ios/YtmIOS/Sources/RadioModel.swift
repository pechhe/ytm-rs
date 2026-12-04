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
    /// The lock screen follows: a stream that gives up with nothing left to play is shown
    /// stopped there at once, held audio or not.
    @Published public private(set) var health: Health = .idle {
        didSet { if health != oldValue { updateNowPlaying() } }
    }
    @Published public private(set) var isPaused = false
    /// Live, and connected (see `RadioLive`).
    @Published public private(set) var isLive = false
    /// Seconds between the audible playhead and live (`RadioRing.live`).
    @Published public private(set) var behindLive: TimeInterval = 0
    /// The oldest moment held to live (`RadioRing.live`). Times are milliseconds since the
    /// Unix epoch.
    @Published public private(set) var bufferRange: ClosedRange<Int64>?
    @Published public private(set) var position: Int64?
    /// What the rewind bars draw: `bufferRange` and `position` steadied, so they glide
    /// rather than hop as the readings step, with the playhead pinned to the live end while
    /// live. Words say what's read.
    @Published private(set) var shown: RadioTimeline.Shown?
    @Published public private(set) var captures: [RadioCapture] = []
    @Published public private(set) var captureState: CaptureState = .idle
    /// "What's this song?" switched on: it names each song as it comes on, at the playhead,
    /// while the station plays (see `RadioCadence`). Off at launch, and stays on across
    /// stations until switched off.
    @Published public private(set) var capturing = false
    /// The radio has the playback session: the mini player, Now Playing and the lock
    /// screen are its, until a song takes over.
    @Published public private(set) var ownsPlayback = false
    /// Audio is still there to be heard: decoded and waiting, or held ahead of the playhead.
    @Published private var hasAudioLeft = false {
        didSet { if hasAudioLeft != oldValue { updateNowPlaying() } }
    }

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
    private var live = RadioLive()
    private var lastLiveRefresh: ContinuousClock.Instant?
    /// Since when playback following live has sat outside the live target's window.
    private var lagSince: ContinuousClock.Instant?
    /// A seek the output hasn't reached yet, and when it was asked for: until it gets
    /// there, what's left to hear is what's held after it, not after the old playhead.
    private var seeking: (to: Int64, at: ContinuousClock.Instant)?
    private let recognition = RadioRecognition()
    private var timeline = RadioTimeline()
    private var cadence = RadioCadence(now: 0)
    /// Which ask is `capture`'s: only it may say what it found, or end it.
    private var tickets = RadioCaptureTickets()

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
        #if DEBUG
        // Checks point search at a directory of their own: `-YtmRadioDirectory <url>`.
        if let other = UserDefaults.standard.string(forKey: "YtmRadioDirectory").flatMap(URLComponents.init(string:)) { endpoint = other }
        #endif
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
        cadence = RadioCadence(now: Self.uptime, busy: cadence.busy)
        do {
            // The radio is the player from here, whether or not the station plays: a song
            // gives way, and the mini player and Now Playing say why it won't.
            try PlaybackSession.shared.activate(.radio)
            guard let url = URL(string: station.url), RadioStream.supported(url) else { throw RadioError.unsupported }
            let ring = RadioRing()
            let player = RadioOutput(ring: ring)
            try player.start()
            self.ring = ring
            self.output = player
            health = .connecting
            network = Task { [weak self] in await self?.receive(url, ring: ring) }
            poll = Task { [weak self] in
                while !Task.isCancelled {
                    self?.refresh()
                    do { try await Task.sleep(for: .milliseconds(250)) } catch { return }
                }
            }
        } catch {
            health = .failed(error.localizedDescription)
        }
    }

    /// The stream gave up and there's nothing left to play: nothing was held, or what was
    /// has played to its end. Play is Retry then, a fresh connection: the Mac's `failed`.
    /// Until then what's held plays on, and the failure is only said.
    public var needsRetry: Bool {
        switch health {
        case .failed, .ended: !hasAudioLeft
        case .idle, .connecting, .ready, .reconnecting: false
        }
    }

    /// The stream has failed or ended: there's no live edge to go to any more.
    public var streamGaveUp: Bool {
        switch health {
        case .failed, .ended: true
        case .idle, .connecting, .ready, .reconnecting: false
        }
    }

    /// Go live does something: playback isn't live (see `RadioLive`), and the stream is still
    /// coming in. The Mac's rule.
    public var canGoLive: Bool {
        bufferRange != nil && !streamGaveUp && !live.isLive
    }

    /// Tunes the station in afresh: what was held ended with the stream.
    public func retry() {
        if let currentStation { tune(currentStation) }
    }

    /// The transport's middle button: Retry once the stream has given up, else play or pause.
    public func playPause() {
        if needsRetry { retry() } else if isPaused { resume() } else { pause() }
    }

    /// Nearer the end of what's held than this, with nothing decoded waiting, is the end.
    static let endSlackMs: Int64 = 1_000

    /// Whether there's audio left to hear: some decoded and waiting, or held ahead of a
    /// playhead that can still decode it.
    static func audioLeft(behindMs: Int64?, queued: Bool, decodable: Bool) -> Bool {
        if queued { return true }
        guard decodable, let behindMs else { return false }
        return behindMs >= endSlackMs
    }

    public func stop() {
        network?.cancel(); network = nil
        poll?.cancel(); poll = nil
        dropCapture()
        output = nil
        ring = nil
        currentStation = nil
        nowPlaying = nil
        health = .idle
        isPaused = false
        isLive = false
        hasAudioLeft = false
        behindLive = 0
        position = nil
        bufferRange = nil
        shown = nil
        timeline = RadioTimeline()
        interrupted = false
        lastFailedChunk = nil
        followingLive = true
        live = RadioLive()
        lastLiveRefresh = nil
        lagSince = nil
        seeking = nil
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
        live.left()
        isLive = false
        dropCapture()
        // The source keeps rendering zeros so background recording survives a pause.
        output.pause(true)
        updateNowPlaying()
    }

    /// Play: where the playhead is, or with nothing held left to hear, Retry.
    public func resume() {
        guard output != nil, !needsRetry else { return retry() }
        play()
    }

    /// Unpauses at the playhead. Never reconnects: that's only Retry's, or play's with
    /// nothing left to hear.
    private func play() {
        guard let output else { return }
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

    /// Into what's held, which plays from there, even once the stream has given up and
    /// played out: an explicit seek or rewind never reconnects, which would lose it.
    public func seek(to position: Int64) {
        guard let output else { return }
        let span = ring?.span()
        let to = span.map { min($0.live_ms, max($0.oldest_ms, position)) } ?? position
        seeking = (to, .now)
        if let span {
            hasAudioLeft = Self.audioLeft(behindMs: span.live_ms - to, queued: false, decodable: true)
        }
        if isPaused { play() }
        followingLive = false
        live.left()
        timeline.jump(to: to)
        dropCapture()
        cadence.moved(now: Self.uptime)
        output.seek(to)
    }

    public func rewind(seconds: TimeInterval = 30) {
        guard let p = position ?? bufferRange?.upperBound, seconds.isFinite else { return }
        seek(to: p - Int64(min(10_800, max(0, seconds)) * 1_000))
    }

    public func goLive() {
        // A stream that's given up has no live edge: playback would jump to the end of
        // what's held, and stop there.
        guard !streamGaveUp else { return }
        if isPaused { resume() }
        followingLive = true
        live.went()
        // Live at once: until the output gets there, its playhead is the old one.
        seeking = ring?.live().map { ($0.at, .now) }
        lastLiveRefresh = .now
        timeline.jump(to: nil)
        dropCapture()
        cadence.moved(now: Self.uptime)
        output?.seek(nil)
    }

    /// The rewind bar's VoiceOver adjustment: `seconds` later or earlier, within what's held.
    /// Reaching live while the stream is still coming in follows it again.
    public func nudge(seconds: Int64) {
        guard let range = bufferRange else { return }
        let to = (position ?? range.upperBound) + seconds * 1_000
        if !streamGaveUp, to >= range.upperBound - Self.liveMs {
            goLive()
        } else {
            let to = min(range.upperBound, max(range.lowerBound, to))
            seek(to: to)
            // Where it's going, at once: swipes in quick succession each go on from the last.
            position = to
            behindLive = Double(range.upperBound - to) / 1_000
        }
    }

    /// "What's this song?" on or off. Switched on, it asks at once.
    public func setCapturing(_ on: Bool) {
        guard on != capturing else { return }
        capturing = on
        cadence = RadioCadence(now: Self.uptime, busy: cadence.busy)
        if !on { dropCapture() }
    }

    /// The ask under way, if any, is no longer wanted (a seek, a pause, a stop, a new station,
    /// or switched off): it's cancelled, and nothing it finds is said, saved or counted.
    private func dropCapture() {
        tickets.void()
        if capture != nil {
            capture?.cancel(); capture = nil
            captureState = .idle
        }
    }

    /// How much of the stream one question to Shazam is about.
    static let listenMs: Int64 = 12_000

    /// Song capture's turn, each refresh: asks about the `listenMs` up to the playhead when
    /// it's due, while the station plays and that much is held.
    private func captureIfDue() {
        guard capturing, capture == nil, !isPaused, hasAudioLeft, let range = bufferRange, let at = position,
              at - range.lowerBound >= Self.listenMs,
              cadence.ready(now: Self.uptime, playing: true) else { return }
        identify { [weak self] in self?.cadence.asked(now: Self.uptime, $0) }
    }

    /// Seconds on a steady clock, for song capture's cadence.
    private static var uptime: Double { ProcessInfo.processInfo.systemUptime }

    /// Asks Shazam once what's at the playhead (the debug probe's, and song capture's), and
    /// says what came of it. Only while it's still capture's own ask (see `dropCapture`):
    /// checked after every wait, before asking Shazam, and before saving or saying.
    func identify(then done: ((RadioCadence.Asked) -> Void)? = nil) {
        guard capture == nil, let station = currentStation, let ring, let span = ring.span() else { return }
        // At the playhead, or, not heard yet, live: the Mac's.
        let at = min(span.live_ms, max(span.oldest_ms, position ?? ring.live()?.at ?? span.live_ms))
        let from = max(span.oldest_ms, at - Self.listenMs)
        let ticket = tickets.take()
        captureState = .listening
        capture = Task { [weak self, recognition] in
            /// Still capture's own ask: not cancelled, and nothing has made it stale.
            @MainActor func owns() -> Bool {
                guard !Task.isCancelled, let self else { return false }
                return self.tickets.owns(ticket)
            }
            var outcome = RadioCadence.Asked.nothing
            defer {
                if owns() {
                    self?.capture = nil
                    done?(outcome)
                }
            }
            do {
                let build = Task.detached(priority: .userInitiated) { try RadioFingerprint.make(ring: ring, from: from, to: at) }
                let fingerprint = try await withTaskCancellationHandler { try await build.value } onCancel: { build.cancel() }
                guard owns() else { return }
                guard let fingerprint else { self?.captureState = .failed(RadioError.noAudio.localizedDescription); return }
                self?.captureState = .identifying
                let found = try await recognition.recognize(fingerprint)
                guard owns() else { return }
                guard let heard = found else {
                    self?.captureState = .noMatch
                    return
                }
                outcome = .named
                // Asked again about the song already caught (still on, or gone back to):
                // that entry, not a second one.
                if let again = self?.store?.radioCapture(near: from, station: station.name, title: heard.title,
                                                         artist: heard.subtitle ?? "", withinMs: Self.sameSongMs) {
                    self?.captureState = .saved(again)
                    return
                }
                self?.captureState = .matching
                let (track, sure) = (try? await recognition.match(heard)) ?? (nil, false)
                guard owns() else { return }
                let item = RadioCapture(id: UUID().uuidString, station: station.name, heard_at_ms: from,
                                        title: heard.title, artist: heard.subtitle ?? "", track_json: track, sure: sure)
                guard let store = self?.store, store.saveRadioCapture(item) else { throw RadioError.storage }
                self?.captures = store.radioCaptures()
                self?.captureState = .saved(item)
            } catch {
                if case RadioError.rateLimited = error {
                    // Shazam's wait holds whoever asked.
                    let until = Self.uptime + (await recognition.waitLeft())
                    self?.cadence.wait(until: until)
                    outcome = .busy(until: until)
                }
                if owns() { self?.captureState = .failed(error.localizedDescription) }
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
        // Live, as on the Mac: the station's present held back, which runs on smoothly
        // between an HLS station's segments, rather than the newest audio held, which steps.
        let (liveAt, holdBack) = ring.live() ?? (latest.live_ms, 0)
        bufferRange = span.oldest_ms...max(span.oldest_ms, liveAt)
        position = current == nil ? nil : span.position_ms
        let behind = position.map { max(0, liveAt - $0) }
        behindLive = Double(behind ?? 0) / 1_000
        if let failure = output.failure { health = .failed(failure) }
        else {
            switch health {
            case .connecting, .reconnecting:
                if ring.seek(.max) != lastFailedChunk { health = .ready }
            default: break
            }
        }
        // Until the output is heard where it was sent, as it was sent.
        let atLive = live.read(behindMs: seeking == nil ? behind : nil, holdBackMs: holdBack, playing: !isPaused)
        isLive = atLive && current != nil && health == .ready
        // A station's connect burst (Rinse FM sends 16 s) or a reconnection can append
        // seconds ahead of the starting playhead, and the offset then holds: playback
        // doesn't drift. Bring it back to live: at once when it's far out, and when it's
        // only just outside live's window once it has stayed there long enough not to be
        // jitter. Only in follow-live mode, never during rewind.
        let window = holdBack / 4 + 1_000
        let following = followingLive && !isPaused && current != nil && ring.primed && output.failure == nil
        let lag = behind ?? 0
        lagSince = following && lag > window ? lagSince ?? .now : nil
        let settled = lagSince.map { $0.duration(to: .now) >= .milliseconds(max(4_000, holdBack * 3 / 2)) } ?? false
        if following, lag > window + 2_000 || settled,
           lastLiveRefresh.map({ $0.duration(to: .now) >= .seconds(2) }) ?? true {
            lastLiveRefresh = .now
            lagSince = nil
            output.seek(nil)
        }
        // The output takes a moment to get to a seek: until then, the old playhead's (perhaps
        // played out) isn't what's left.
        if let seek = seeking, (current.map { abs($0 - seek.to) <= Self.endSlackMs } ?? false)
            || seek.at.duration(to: .now) >= .seconds(2) {
            seeking = nil
        }
        hasAudioLeft = seeking.map { latest.live_ms - $0.to >= Self.endSlackMs }
            ?? Self.audioLeft(behindMs: current == nil ? nil : span.behind_ms,
                              queued: output.buffered, decodable: output.failure == nil)
        // Until the output reaches a seek, its playhead is the old one: the bars stay where
        // the seek went.
        shown = timeline.show(range: span.oldest_ms...max(span.oldest_ms, liveAt), position: seeking == nil ? position : nil,
                              pinned: isLive, coming: !streamGaveUp, moving: !isPaused && current != nil,
                              holdsMs: RadioFormat.holdsMs, now: Self.uptime)
        captureIfDue()
        if changedTitle || isLive != oldLive { updateNowPlaying() }
    }

    private var lastFailedChunk: UInt64?

    /// Nearer live than this is live (see `RadioLive`): the Mac's `LIVE_MS`.
    static let liveMs: Int64 = 8_000
    /// The same song heard again within this long is the same airing: the Mac's `SAME_SONG`.
    static let sameSongMs: Int64 = 15 * 60_000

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
    /// What's held, for probes: a fresh connection replaces it.
    var heldAudio: ObjectIdentifier? { ring.map(ObjectIdentifier.init) }

    /// The failure rules without a stream: a station whose address isn't a stream still
    /// takes the player from a song, to say why; and what's held plays on through a failure,
    /// with Retry only once it's played out.
    func failureProbe() -> Bool {
        stop()
        defer { stop() }
        try? PlaybackSession.shared.activate(.music)
        tune(RadioStation(name: "Broken Station", url: "sample:not-a-stream", about: "", added: true))
        guard PlaybackSession.shared.owner == .radio, ownsPlayback, case .failed = health, needsRetry,
              MPNowPlayingInfoCenter.default().nowPlayingInfo?[MPNowPlayingInfoPropertyPlaybackRate] as? Double == 0 else {
            return false
        }
        // (ms behind live, decoded audio waiting, decoder still working) → audio left
        let cases: [(Int64?, Bool, Bool, Bool)] = [
            (nil, false, true, false),       // nothing held
            (300_000, false, true, true),    // held and behind: it plays on
            (400, false, true, false),       // played to the end
            (400, true, true, true),         // the last of it still to be heard
            (300_000, false, false, false),  // held, but it can't be decoded
        ]
        return cases.allSatisfy { Self.audioLeft(behindMs: $0.0, queued: $0.1, decodable: $0.2) == $0.3 }
    }

    /// Asking again about a song caught before another: A, then B, then rewound to A. It's
    /// A's capture, not a second one, however many were caught since (600 here, of other
    /// stations and songs, more than any page of the newest), in any case ("Élan" as "élan");
    /// and only on that station, within the airing. In a library of its own, through the bridge the model asks.
    static func dedupeProbe() -> Bool {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("radio-dedupe-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: dir) }
        let store = YtmCoreStore(directory: dir)
        let t: Int64 = 1_700_000_000_000
        func caught(_ id: String, _ station: String, _ title: String, _ at: Int64) -> Bool {
            store.saveRadioCapture(RadioCapture(id: id, station: station, heard_at_ms: at, title: title, artist: "Artist", track_json: nil, sure: true))
        }
        guard caught("a", "Rinse FM", "Song A", t), caught("b", "Rinse FM", "Song B", t + 4 * 60_000),
              caught("é", "Rinse FM", "Élan", t + 60_000),
              (0..<600).allSatisfy({ caught("other-\($0)", $0 % 2 == 0 ? "NTS 1" : "Rinse FM", "Other \($0)", t + 5 * 60_000 + Int64($0)) }),
              !store.radioCaptures().contains(where: { $0.id == "a" }) else { return false }
        func near(_ station: String, _ title: String, _ artist: String, _ at: Int64) -> String? {
            store.radioCapture(near: at, station: station, title: title, artist: artist, withinMs: sameSongMs)?.id
        }
        return near("Rinse FM", "song a", "ARTIST", t + 30_000) == "a"
            && near("Rinse FM", "Song B", "Artist", t + 4 * 60_000 + 10_000) == "b"
            // In any case beyond ASCII too.
            && near("Rinse FM", "élan", "artist", t + 60_000) == "é"
            && near("NTS 1", "Song A", "Artist", t + 30_000) == nil
            && near("Rinse FM", "Song A", "Artist", t + 16 * 60_000) == nil
    }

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
            MPNowPlayingInfoPropertyPlaybackRate: isPaused || needsRetry ? 0.0 : 1.0
        ]
    }
}
