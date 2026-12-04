import AVFoundation
import Combine
import CryptoKit
import ImageIO
import MediaPlayer
import UIKit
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
    /// Counts station starts, including the same station tuned again; not a logo found
    /// for the station on.
    public private(set) var tunes = 0
    /// The logo the other device sent for the station on (see `tune`).
    private var handedLogo: String?
    @Published public private(set) var nowPlaying: String?
    /// The lock screen follows: a stream that gives up with nothing left to play is shown
    /// stopped there at once, held audio or not.
    @Published public private(set) var health: Health = .idle {
        didSet { if health != oldValue { updateNowPlaying() } }
    }
    @Published public private(set) var isPaused = false
    @Published public private(set) var isLive = false
    /// Seconds between the audible playhead and the station: the newest recorded audio, and
    /// for HLS how far the station has got since its newest segment arrived.
    @Published public private(set) var behindLive: TimeInterval = 0
    /// Times are milliseconds since the Unix epoch.
    @Published public private(set) var bufferRange: ClosedRange<Int64>?
    @Published public private(set) var position: Int64?
    @Published public private(set) var captures: [RadioCapture] = []
    @Published public private(set) var captureState: CaptureState = .idle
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
    private var lastLiveRefresh: ContinuousClock.Instant?
    /// Since when playback following live has sat outside the live target's window.
    private var lagSince: ContinuousClock.Instant?
    /// A seek the output hasn't reached yet, and when it was asked for: until it gets
    /// there, what's left to hear is what's held after it, not after the old playhead.
    private var seeking: (to: Int64, at: ContinuousClock.Instant)?
    private let recognition = RadioRecognition()
    /// Stations whose logo is being looked for, or was this run: by address and which time
    /// they were added, not name, so renaming one mid-look doesn't start a second look.
    private var logosAsked = Set<YtmCoreStore.RadioLogoWanted.Station>()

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
        findLogos()
        imports = store.$radioImportRevision.dropFirst().sink { [weak self, weak store] _ in
            guard let self, let store else { return }
            self.stationsChanged(store.radioStations())
            self.captures = store.radioCaptures()
            self.findLogos()
        }
    }

    /// The station list, read again: the station on takes a logo found for it since it
    /// was tuned in, for On air, the tape and the player, in place of none or of the one
    /// the other device sent. It's the same tune still.
    private func stationsChanged(_ list: [RadioStation]) {
        stations = list
        if let on = currentStation, on.logo == nil || on.logo == handedLogo,
           let logo = list.first(where: { $0.url == on.url })?.logo, !logo.isEmpty, logo != on.logo {
            currentStation?.logo = logo
        }
    }

    /// Looks for the logos of the user's stations that have none yet, off the main thread.
    /// A look that couldn't tell (offline, say) is tried again a little later, then next
    /// launch; what's found is kept only for the station it was begun for.
    private func findLogos() {
        guard let store else { return }
        for wanted in store.radioLogosWanted() where logosAsked.insert(wanted.station).inserted {
            Task { [weak self] in
                for attempt in UInt32(1)... {
                    let found: String?
                    do { found = try await RadioLogos.find(url: wanted.url, name: wanted.name) } catch {
                        let wait = ytm_radio_logo_retry_secs(attempt)
                        if wait == 0 || Task.isCancelled { return }
                        try? await Task.sleep(for: .seconds(Double(wait)))
                        continue
                    }
                    guard let self, let store = self.store, store.setRadioLogo(wanted, logo: found ?? "") else { return }
                    self.stationsChanged(store.radioStations())
                    return
                }
            }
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
        stationsChanged(store.radioStations())
        findLogos()
        return stations.first { $0.url == url.absoluteString } ?? .init(name: name, url: url.absoluteString, about: "", added: true)
    }

    public func removeStation(_ station: RadioStation) throws {
        guard station.added, let store, store.removeRadioStation(station.url) else { throw RadioError.storage }
        stations = store.radioStations()
    }

    /// Tunes `station` in. `handedLogo` is the logo the other device sent with it, if it
    /// was handed over: drawn while the station has none of its own here, until one is found.
    public func tune(_ station: RadioStation, handedLogo: String? = nil) {
        stop()
        var station = station
        if station.logo?.isEmpty ?? true { station.logo = handedLogo }
        self.handedLogo = handedLogo
        tunes += 1
        currentStation = station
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

    /// Go live does something: playback is a live distance or more behind, and the stream is
    /// still coming in. The Mac's rule.
    public var canGoLive: Bool {
        bufferRange != nil && !streamGaveUp && behindLive * 1_000 >= Double(Self.liveMs)
    }

    /// Tunes the station in afresh: what was held ended with the stream.
    public func retry() {
        if let currentStation { tune(currentStation, handedLogo: handedLogo) }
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
        capture?.cancel(); capture = nil
        output = nil
        ring = nil
        currentStation = nil
        handedLogo = nil
        nowPlaying = nil
        health = .idle
        isPaused = false
        isLive = false
        hasAudioLeft = false
        behindLive = 0
        position = nil
        bufferRange = nil
        captureState = .idle
        interrupted = false
        lastFailedChunk = nil
        followingLive = true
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
        isLive = false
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
        lastLiveRefresh = .now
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
                // Asked again about the song already caught: that entry, not a second one.
                if let again = self.flatMap({ Self.heardBefore(in: $0.captures, station: station.name, title: heard.title,
                                                               artist: heard.subtitle ?? "", at: from) }) {
                    self?.captureState = .saved(again)
                    return
                }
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
        // Behind the station, not just the newest audio held: an HLS station's newest segment
        // ages until the next arrives, so Live and "behind" don't flicker with each one.
        let behind = span.behind_ms + (health == .ready ? ring.aheadOfHeld() : 0)
        behindLive = Double(behind) / 1_000
        if let failure = output.failure { health = .failed(failure) }
        else {
            switch health {
            case .connecting, .reconnecting:
                if ring.seek(.max) != lastFailedChunk { health = .ready }
            default: break
            }
        }
        let live = ring.liveEdge
        // As on the Mac: live is connected and within `liveMs` of the newest audio, nothing
        // wider. An HLS station whose segments are long plays further back than that to
        // ride out its publishing, and says honestly how far.
        isLive = current != nil && !isPaused && health == .ready && behind < Self.liveMs
        // A station's connect burst (Rinse FM sends 16 s) or a reconnection can append
        // seconds ahead of the starting playhead, and the offset then holds: playback
        // doesn't drift. Bring it back to the live target: at once when it's far out, and
        // when it's only just outside the target's window once it has stayed there long
        // enough not to be jitter or an HLS segment's publish. Only in follow-live mode,
        // never during rewind.
        let window = live.delay + live.tolerance
        let following = followingLive && !isPaused && current != nil && live.primed && output.failure == nil
        lagSince = following && span.behind_ms > window ? lagSince ?? .now : nil
        let settled = lagSince.map { $0.duration(to: .now) >= .milliseconds(max(4_000, live.delay * 2)) } ?? false
        if following, span.behind_ms > window + 2_000 || settled,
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
        if changedTitle || isLive != oldLive { updateNowPlaying() }
    }

    private var lastFailedChunk: UInt64?

    /// Nearer live than this is live: the Mac's `LIVE_MS`.
    static let liveMs: Int64 = 8_000
    /// The same song heard again within this long is the same airing: the Mac's `SAME_SONG`.
    static let sameSongMs: Int64 = 15 * 60_000

    /// The song identified again: the capture of this song on this station in the same
    /// airing, the nearest if there are more, whatever was caught in between. The Mac's rule.
    static func heardBefore(in captures: [RadioCapture], station: String, title: String, artist: String, at: Int64) -> RadioCapture? {
        captures
            .filter {
                $0.station == station && abs(at - $0.heard_at_ms) < sameSongMs
                    && $0.title.caseInsensitiveCompare(title) == .orderedSame
                    && $0.artist.caseInsensitiveCompare(artist) == .orderedSame
            }
            .min { abs(at - $0.heard_at_ms) < abs(at - $1.heard_at_ms) }
    }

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
    /// The station is HLS, which plays further back than live to ride out its publishing.
    var isSegmented: Bool { ring?.isSegmented ?? false }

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

    /// A station handed over that's kept here without a logo: it draws the one the other
    /// device sent, until one is found for it here, which takes its place on the same tune.
    /// A station with a logo of its own here keeps it, and Retry keeps the one sent.
    func handedLogoProbe() -> Bool {
        let saved = stations
        stop()
        defer { stop(); stations = saved }
        let (sent, found) = ("https://peer.example/logo.png", "https://kiosk.example/logo.png")
        let kept = RadioStation(name: "Kiosk", url: "sample:handed-logo", about: "", added: true)
        stations = saved + [kept]
        tune(kept, handedLogo: sent)
        let tuned = tunes
        guard currentStation?.logo == sent else { return false }
        retry()
        guard currentStation?.logo == sent, tunes == tuned + 1 else { return false }
        var withLogo = kept
        withLogo.logo = found
        stationsChanged(saved + [withLogo])
        guard currentStation?.logo == found, tunes == tuned + 1 else { return false }
        tune(withLogo, handedLogo: sent)
        return currentStation?.logo == found
    }

    /// Asking again about a song caught before another: A, then B, then rewound to A. It's
    /// A's capture, not a second one; and only on that station, within the airing.
    static func dedupeProbe() -> Bool {
        let t: Int64 = 1_700_000_000_000
        func caught(_ id: String, _ title: String, _ at: Int64) -> RadioCapture {
            RadioCapture(id: id, station: "Rinse FM", heard_at_ms: at, title: title, artist: "Artist", track_json: nil, sure: true)
        }
        let captures = [caught("b", "Song B", t + 4 * 60_000), caught("a", "Song A", t)]
        return heardBefore(in: captures, station: "Rinse FM", title: "song a", artist: "ARTIST", at: t + 30_000)?.id == "a"
            && heardBefore(in: captures, station: "Rinse FM", title: "Song B", artist: "Artist", at: t + 4 * 60_000 + 10_000)?.id == "b"
            && heardBefore(in: captures, station: "NTS 1", title: "Song A", artist: "Artist", at: t + 30_000) == nil
            && heardBefore(in: captures, station: "Rinse FM", title: "Song A", artist: "Artist", at: t + 16 * 60_000) == nil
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

/// Station logos: looking for one for a station the user added, and the pictures
/// themselves. The shared core (`radio::logo`) says where to look, which pictures to try,
/// best first, and the bounds on each download; this fetches them. Each picture is
/// downloaded once, read as it comes, checked to be a logo (its size before it's decoded
/// whole), kept on disk under a budget (made `kept_side` a side if it's bigger), and drawn
/// from there through a memory cache with limits of its own.
enum RadioLogos {
    /// Why a download, or a picture, gave no logo.
    enum Miss: Error {
        /// It isn't there, or isn't a logo: asking again won't change that.
        case gone
        /// Offline, a timeout, a server's error: it may be there next time.
        case unsure
    }

    private struct Lead: Decodable {
        let favicon: String?
        let homepage: String?
    }

    private struct Limits: Decodable {
        let max_bytes: Int
        let max_page_bytes: Int
        let max_answer_bytes: Int
        let max_redirects: Int
        let deadline_secs: Double
        let kept_side: Int
    }

    private static let limits = radioJSON(Limits.self, ytm_radio_logo_limits_json())
        ?? Limits(max_bytes: 2 << 20, max_page_bytes: 1 << 20, max_answer_bytes: 4 << 20, max_redirects: 5, deadline_secs: 15, kept_side: 1024)
    /// The kept logos may take this much disk; the least recently drawn go first.
    private static let diskBudget = 16 << 20
    private static let directory = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0]
        .appendingPathComponent("station-logos", isDirectory: true)

    /// A logo for a station the user added: the first picture that's one, or nil once every
    /// place to look has said so for sure. Throws `Miss.unsure` when one couldn't say
    /// (offline, most likely), so it's looked for again later. What's found is kept, so it's
    /// drawn without being downloaded again.
    static func find(url: String, name: String) async throws -> String? {
        let lookups = url.withCString { u in name.withCString { radioJSON([String].self, ytm_radio_logo_lookups_json(u, $0)) } } ?? []
        var lead: Lead?
        for lookup in lookups {
            let body: Data
            do { body = try await fetch(lookup, cap: limits.max_answer_bytes, whole: true).body } catch Miss.gone { continue }
            // Not the directory's answer (a Wi-Fi sign-in page, say): it couldn't say.
            guard (try? JSONSerialization.jsonObject(with: body)) is [Any] else { throw Miss.unsure }
            let text = String(decoding: body, as: UTF8.self)
            lead = text.withCString { b in url.withCString { u in name.withCString { radioJSON(Lead.self, ytm_radio_logo_lead_json(b, u, $0)) } } }
            if lead != nil { break }
        }
        guard let lead else { return nil }
        var unsure = false
        var html: String?
        // The homepage as it came, and where from (where its redirects ended), which its
        // pictures' addresses are read from.
        var pageAt = lead.homepage
        if let page = lead.homepage {
            do {
                let (body, answered) = try await fetch(page, cap: limits.max_page_bytes, whole: false)
                if page.withCString({ p in answered.withCString { ytm_radio_logo_page_answered(p, $0) } }) {
                    html = String(decoding: body, as: UTF8.self)
                    pageAt = answered
                } else {
                    // Another site answered for it: a sign-in page in the way, most likely. Its
                    // pictures aren't the station's, and this look can't say there's none.
                    unsure = true
                }
            } catch {
                // Its icons weren't asked about.
                unsure = unsure || error as? Miss != .gone
            }
        }
        let candidates = cString(pageAt) { h in cString(html) { p in cString(lead.favicon) { f in
            radioJSON([String].self, ytm_radio_logo_candidates_json(h, p, f))
        } } } ?? []
        for candidate in candidates {
            do {
                _ = try await picture(candidate)
                return candidate
            } catch {
                unsure = unsure || error as? Miss != .gone
            }
        }
        if unsure { throw Miss.unsure }
        return nil
    }

    // MARK: Drawing

    /// Decoded logos in memory, apart from covers: a few dozen at most.
    @MainActor private final class Memory {
        static let shared = Memory()
        let images = NSCache<NSString, UIImage>()
        var loading: [String: Task<Result<UIImage, Miss>, Never>] = [:]
        /// Addresses that are no logo, not asked for again this run; and when one that may
        /// come failed, not asked for again for a minute.
        var gone = Set<String>()
        var failed: [String: ContinuousClock.Instant] = [:]

        init() {
            images.countLimit = 64
            images.totalCostLimit = 32 << 20
        }
    }

    /// The logo at `address`, if it's in memory.
    @MainActor static func cached(_ address: String) -> UIImage? {
        Memory.shared.images.object(forKey: address as NSString)
    }

    /// The logo at `address`: from memory, the disk, or downloaded and checked first. Nil if
    /// it's no logo, or can't be had now.
    @MainActor static func image(_ address: String) async -> UIImage? {
        let memory = Memory.shared
        if let hit = cached(address) { return hit }
        if memory.gone.contains(address) { return nil }
        if let at = memory.failed[address], at.duration(to: .now) < .seconds(60) { return nil }
        let task = memory.loading[address] ?? Task.detached(priority: .userInitiated) {
            do {
                guard let image = UIImage(data: try await picture(address)) else { return .failure(.gone) }
                return .success(image.preparingForDisplay() ?? image)
            } catch {
                return .failure(error as? Miss ?? .unsure)
            }
        }
        memory.loading[address] = task
        let result = await task.value
        memory.loading[address] = nil
        switch result {
        case let .success(image):
            let cost = image.cgImage.map { $0.bytesPerRow * $0.height } ?? 0
            memory.images.setObject(image, forKey: address as NSString, cost: cost)
            return image
        case .failure(.gone):
            memory.gone.insert(address)
        case .failure(.unsure):
            memory.failed[address] = .now
        }
        return nil
    }

    // MARK: Pictures

    /// The logo at `address`: kept in memory or on disk, else downloaded, checked and kept.
    /// A kept one is sealed with its digest and written whole or not at all (beside its
    /// place, then moved there), and checked again when it's read: one that isn't whole or
    /// a logo any more (cut short, say) is removed and downloaded again. One that can't be
    /// kept on disk is kept in memory.
    private static func picture(_ address: String) async throws -> Data {
        if let data = unkept.get(address) { return data }
        let file = directory.appendingPathComponent(SHA256.hash(data: Data(address.utf8)).map { String(format: "%02x", $0) }.joined())
        if let data = try? Data(contentsOf: file) {
            if let picture = unsealed(data), let checked = try? kept(picture) {
                // Touched, so trimming drops logos that aren't drawn any more.
                try? FileManager.default.setAttributes([.modificationDate: Date()], ofItemAtPath: file.path)
                return checked
            }
            try? FileManager.default.removeItem(at: file)
        }
        let (body, answered) = try await fetch(address, cap: limits.max_bytes, whole: true)
        let kept: Data
        do { kept = try self.kept(body) } catch Bad.noLogo { throw Miss.gone } catch {
            // A page where a picture should be, unless a redirect led there: it may be a
            // Wi-Fi sign-in page in the way.
            let gone = address.withCString { a in answered.withCString { ytm_radio_logo_no_picture_gone(a, $0) } }
            throw gone ? Miss.gone : Miss.unsure
        }
        do {
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            try sealed(kept).write(to: file, options: .atomic)
            trim()
        } catch {
            unkept.put(address, kept)
        }
        return kept
    }

    /// What a kept logo's file starts with: this, then the picture's SHA-256, then the
    /// picture. A picture cut short can still read as one (ImageIO draws what's there), so
    /// its digest says it's whole.
    private static let seal = Data("ytmlogo1".utf8)

    private static func sealed(_ picture: Data) -> Data {
        seal + Data(SHA256.hash(data: picture)) + picture
    }

    /// The picture in a kept logo's file, if it's whole.
    private static func unsealed(_ file: Data) -> Data? {
        guard file.count > seal.count + 32, file.prefix(seal.count) == seal else { return nil }
        let digest = file.dropFirst(seal.count).prefix(32), picture = Data(file.dropFirst(seal.count + 32))
        return Data(SHA256.hash(data: picture)) == digest ? picture : nil
    }

    /// Logos that couldn't be kept on disk (it's full, or can't be written to), kept here
    /// for the run instead, up to `diskBudget`, so they aren't downloaded again.
    private final class Unkept: @unchecked Sendable {
        private let lock = NSLock()
        private var logos: [(address: String, data: Data)] = []

        func get(_ address: String) -> Data? {
            lock.withLock { logos.first { $0.address == address }?.data }
        }

        func put(_ address: String, _ data: Data) {
            lock.withLock {
                logos.removeAll { $0.address == address }
                logos.append((address, data))
                // The oldest go first.
                while logos.count > 1, logos.reduce(0, { $0 + $1.data.count }) > RadioLogos.diskBudget { logos.removeFirst() }
            }
        }
    }

    private static let unkept = Unkept()

    /// Why a download isn't a logo.
    private enum Bad: Error {
        /// It's no picture at all: a page, or broken.
        case noPicture
        /// It's a picture, but not a logo: too small, say.
        case noLogo
    }

    /// Keeps the kept logos under their budget, the least recently drawn going first.
    private static func trim() {
        let keys: Set<URLResourceKey> = [.contentModificationDateKey, .fileSizeKey]
        guard let files = try? FileManager.default.contentsOfDirectory(at: directory, includingPropertiesForKeys: Array(keys)) else { return }
        let kept = files.compactMap { file -> (at: Date, size: Int, file: URL)? in
            guard let values = try? file.resourceValues(forKeys: keys) else { return nil }
            return (values.contentModificationDate ?? .distantPast, values.fileSize ?? 0, file)
        }
        var total = kept.reduce(0) { $0 + $1.size }
        for old in kept.sorted(by: { $0.at < $1.at }) where total > diskBudget {
            if (try? FileManager.default.removeItem(at: old.file)) != nil { total -= old.size }
        }
    }

    /// The picture to keep for a logo, if `data` is one: as it came if it's small enough,
    /// else made `kept_side` a side. Its size is read before it's decoded, so a huge one
    /// never is.
    private static func kept(_ data: Data) throws -> Data {
        guard !data.isEmpty,
              let source = CGImageSourceCreateWithData(data as CFData, [kCGImageSourceShouldCache: false] as CFDictionary),
              CGImageSourceGetStatusAtIndex(source, 0) == .statusComplete,
              let info = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
              let width = info[kCGImagePropertyPixelWidth] as? Int, let height = info[kCGImagePropertyPixelHeight] as? Int
        else { throw Bad.noPicture }
        guard ytm_radio_logo_usable(UInt32(clamping: width), UInt32(clamping: height)) else { throw Bad.noLogo }
        // Decoded whole (made smaller, if it's big), so one that's broken is no logo.
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceShouldCacheImmediately: true,
            kCGImageSourceThumbnailMaxPixelSize: min(max(width, height), limits.kept_side),
        ]
        guard let picture = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary) else { throw Bad.noPicture }
        if max(width, height) <= limits.kept_side { return data }
        guard let png = UIImage(cgImage: picture).pngData() else { throw Bad.noLogo }
        return png
    }

    // MARK: Downloads

    /// Nothing kept by the system (logos are kept above), and each download within
    /// `deadline_secs` all told.
    private static let session: URLSession = {
        let config = URLSessionConfiguration.ephemeral
        config.urlCache = nil
        config.requestCachePolicy = .reloadIgnoringLocalCacheData
        config.timeoutIntervalForRequest = 10
        config.timeoutIntervalForResource = limits.deadline_secs
        config.httpAdditionalHeaders = ["User-Agent": RadioStream.agent]
        return URLSession(configuration: config)
    }()

    /// Follows one download's redirects only to `http` or `https`, and `max_redirects` of
    /// them at most: one it won't follow ends the download with the redirect's answer.
    private final class Redirects: NSObject, URLSessionTaskDelegate, @unchecked Sendable {
        private var hops = 0

        func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                        newRequest request: URLRequest) async -> URLRequest? {
            hops += 1
            guard hops <= RadioLogos.limits.max_redirects, let scheme = request.url?.scheme?.lowercased(), scheme == "http" || scheme == "https"
            else { return nil }
            return request
        }
    }

    /// `address`'s body, read as it comes, and where it came from (where its redirects
    /// ended). One longer than `cap` is a miss if it has to be `whole`, else its first
    /// `cap` bytes.
    private static func fetch(_ address: String, cap: Int, whole: Bool) async throws -> (body: Data, answered: String) {
        guard let url = URL(string: address), let scheme = url.scheme?.lowercased(), scheme == "http" || scheme == "https" else { throw Miss.gone }
        let bytes: URLSession.AsyncBytes, response: URLResponse
        do { (bytes, response) = try await session.bytes(from: url, delegate: Redirects()) } catch { throw miss(error) }
        defer { bytes.task.cancel() }
        guard let http = response as? HTTPURLResponse else { throw Miss.gone }
        let answered = http.url?.absoluteString ?? address
        guard (200..<300).contains(http.statusCode) else {
            // A redirect left unfollowed (off the web, or one too many) is no client error:
            // it may be a sign-in page's doing, and pass.
            let gone = address.withCString { a in answered.withCString { ytm_radio_logo_gone(UInt16(clamping: http.statusCode), a, $0) } }
            throw gone ? Miss.gone : Miss.unsure
        }
        // Too big: a miss if its site said so, else it may be a sign-in page in the way.
        let kind = http.value(forHTTPHeaderField: "Content-Type")
        let tooBig = address.withCString { a in answered.withCString { b in
            cString(kind) { ytm_radio_logo_too_big_gone(a, b, $0) }
        } } ? Miss.gone : Miss.unsure
        if whole, http.expectedContentLength > cap { throw tooBig }
        var data = Data()
        data.reserveCapacity(min(max(Int(http.expectedContentLength), 0), cap))
        do {
            for try await byte in bytes {
                if data.count == cap {
                    if whole { throw tooBig }
                    break
                }
                data.append(byte)
            }
        } catch let error as Miss {
            throw error
        } catch {
            throw miss(error)
        }
        return (data, answered)
    }

    private static func miss(_ error: Error) -> Miss {
        switch (error as? URLError)?.code {
        // An address that can't be asked. A redirect that can't be followed (round and
        // round, or past the limit) may be a sign-in page's doing: it may pass.
        case .badURL?, .unsupportedURL?: .gone
        default: .unsure
        }
    }

    private static func cString<T>(_ string: String?, _ body: (UnsafePointer<CChar>?) -> T) -> T {
        guard let string else { return body(nil) }
        return string.withCString { body($0) }
    }
}
