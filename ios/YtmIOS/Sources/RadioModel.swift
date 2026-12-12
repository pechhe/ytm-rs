import AVFoundation
import Combine
import CryptoKit
import ImageIO
import MediaPlayer
import SwiftUI
import UIKit
import YtmCoreC

/// High-frequency radio timeline clock isolated from `RadioModel` so 4x/sec ticks
/// only redraw rewind bars and live-offset labels instead of the entire app shell.
@MainActor
final class RadioClock: ObservableObject {
    @Published fileprivate(set) var behindLive: TimeInterval = 0
    @Published fileprivate(set) var bufferRange: ClosedRange<Int64>?
    @Published fileprivate(set) var position: Int64?
    @Published fileprivate(set) var shown: RadioTimeline.Shown?
}

@MainActor
public final class RadioModel: ObservableObject {
    public enum Health: Equatable {
        case idle, connecting, ready, reconnecting(String), failed(String), ended
    }

    public enum CaptureState: Equatable {
        case idle, listening, identifying, matching, noMatch, saved(RadioCapture), failed(String)
    }

    @Published public private(set) var stations: [RadioStation] = []
    /// The stations picked in the welcome, by address in the order picked: they come first
    /// in `listed`. Kept on this device only.
    @Published public var picks = UserDefaults.standard.stringArray(forKey: RadioPicks.key) ?? [] {
        didSet { UserDefaults.standard.set(picks, forKey: RadioPicks.key) }
    }
    /// The stations as Stations and On air list them: those picked first, then the rest.
    public var listed: [RadioStation] { RadioPicks.pickedFirst(stations, picks: picks, url: \.url) }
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
    /// Live, and connected (see `RadioLive`).
    @Published public private(set) var isLive = false
    let clock = RadioClock()
    /// Whether any buffered audio is currently held (flips only when buffering starts/stops).
    @Published public private(set) var hasBuffer = false
    /// Seconds between the audible playhead and live (`RadioRing.live`).
    public private(set) var behindLive: TimeInterval {
        get { clock.behindLive }
        set { if clock.behindLive != newValue { clock.behindLive = newValue } }
    }
    /// The oldest moment held to live (`RadioRing.live`). Times are milliseconds since the
    /// Unix epoch.
    public private(set) var bufferRange: ClosedRange<Int64>? {
        get { clock.bufferRange }
        set {
            if clock.bufferRange != newValue { clock.bufferRange = newValue }
            let present = newValue != nil
            if hasBuffer != present { hasBuffer = present }
        }
    }
    public private(set) var position: Int64? {
        get { clock.position }
        set { if clock.position != newValue { clock.position = newValue } }
    }
    /// What the rewind bars draw: `bufferRange` and `position` steadied, so they glide
    /// rather than hop as the readings step, with the playhead pinned to the live end while
    /// live. Words say what's read.
    private(set) var shown: RadioTimeline.Shown? {
        get { clock.shown }
        set { if clock.shown != newValue { clock.shown = newValue } }
    }
    @Published public private(set) var captures: [RadioCapture] = []
    @Published public private(set) var captureState: CaptureState = .idle
    /// "What's this song?" switched on: it names each song as it comes on, at the playhead,
    /// while the station plays (see `RadioCadence`). Off at launch, and stays on across
    /// stations until switched off.
    @Published public private(set) var capturing = false
    /// Each station's shows, earliest first, from its own schedule, by its address: kept
    /// across tuning, and read again when due (see `wantShows`). None for a station without
    /// a schedule, or until it's read.
    @Published public private(set) var lineups: [String: [RadioShow]] = [:]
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
    /// When each station's line-up is next read, and how it's going.
    private var showsReads: [String: ShowsRead] = [:]
    /// NTS episodes' details as read, by alias: they don't change, so they're read once.
    private var episodes: [String: String] = [:]
    /// The song and show heard when the lock screen was last told.
    @Published private var shownHeard: HeardKey?
    /// Pictures for the lock screen being downloaded, or that couldn't be.
    private var lockScreenArtLoading: Set<URL> = []
    private var lockScreenArtFailed: Set<URL> = []
    /// The station's own tile, drawn for the lock screen where there's no other picture:
    /// its logo once that has loaded (`logo`), else its name.
    private var stationArtwork: (url: String, logo: String?, art: MPMediaItemArtwork)?
    /// Logos being loaded for the lock screen (or waiting to be tried again), and how many
    /// tries of each have failed.
    private var lockScreenLogoLoading: Set<String> = []
    private var lockScreenLogoFailures: [String: Int] = [:]
    /// How long after a failed try a logo is tried again: this, then twice it, then four
    /// times (the logos' own loader waits a minute between tries of its own).
    private var lockScreenLogoRetry: Duration = .seconds(60)
    private static let lockScreenLogoTries = 4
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
    /// was tuned in, for On air, the tape, the player and the lock screen, in place of none
    /// or of the one the other device sent. It's the same tune still.
    private func stationsChanged(_ list: [RadioStation]) {
        stations = list
        if let on = currentStation, on.logo == nil || on.logo == handedLogo,
           let logo = list.first(where: { $0.url == on.url })?.logo, !logo.isEmpty, logo != on.logo {
            currentStation?.logo = logo
            updateNowPlaying()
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
        if station.url != currentStation?.url { forgetShows(station.url) }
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
        cadence = RadioCadence(now: Self.uptime, busy: cadence.busy)
        wantShows([station.url])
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
            // A refused audio session says why in words (`PlaybackSession.Refused`).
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
        hasBuffer && !streamGaveUp && !live.isLive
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
        dropCapture()
        output = nil
        ring = nil
        currentStation = nil
        handedLogo = nil
        shownHeard = nil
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
        let nextRange = span.oldest_ms...max(span.oldest_ms, liveAt)
        if bufferRange != nextRange { bufferRange = nextRange }
        let nextPos = current == nil ? nil : span.position_ms
        if position != nextPos { position = nextPos }
        let behind = nextPos.map { max(0, liveAt - $0) }
        let nextBehind = (Double(behind ?? 0) / 1_000).rounded(.toNearestOrEven)
        if behindLive != nextBehind { behindLive = nextBehind }
        if let failure = output.failure {
            if health != .failed(failure) { health = .failed(failure) }
        } else {
            switch health {
            case .connecting, .reconnecting:
                if ring.seek(.max) != lastFailedChunk { health = .ready }
            default: break
            }
        }
        // Until the output is heard where it was sent, as it was sent.
        let atLive = live.read(behindMs: seeking == nil ? behind : nil, holdBackMs: holdBack, playing: !isPaused)
        let nextLive = atLive && current != nil && health == .ready
        if isLive != nextLive { isLive = nextLive }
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
        let nextHasAudio = seeking.map { latest.live_ms - $0.to >= Self.endSlackMs }
            ?? Self.audioLeft(behindMs: current == nil ? nil : span.behind_ms,
                              queued: output.buffered, decodable: output.failure == nil)
        if hasAudioLeft != nextHasAudio { hasAudioLeft = nextHasAudio }
        // Until the output reaches a seek, its playhead is the old one: the bars stay where
        // the seek went.
        let nextShown = timeline.show(range: nextRange, position: seeking == nil ? position : nil,
                                      pinned: isLive, coming: !streamGaveUp, moving: !isPaused && current != nil,
                                      holdsMs: RadioFormat.holdsMs, now: Self.uptime)
        if shown != nextShown { shown = nextShown }
        captureIfDue()
        if let station = currentStation { wantShows([station.url]) }
        let heard = HeardKey(song: heardSong?.id, show: heardShow?.start_ms)
        let changedHeard = heard != shownHeard
        if changedHeard { shownHeard = heard }
        if changedTitle || changedHeard || isLive != oldLive { updateNowPlaying() }
    }

    private struct HeardKey: Equatable {
        let song: String?
        let show: Int64?
    }

    // MARK: - Shows

    private struct ShowsRead {
        /// When to read it again, in ms since the epoch: what's read is kept until then.
        var due: Int64 = 0
        /// When it was last wanted: one not wanted for a while is forgotten.
        var wanted: Int64 = 0
        var reading = false
        var failures = 0
        /// The read under way's, so one that finishes after its station was forgotten (and
        /// another read began) is told apart and left out.
        var read: UInt64 = 0
    }

    /// The last read's number: each read has its own.
    private var showsReadCount: UInt64 = 0
    #if DEBUG
    /// How many reads of each station's line-up have ended, kept or let go: for probes.
    private var showsReadsEnded: [String: Int] = [:]
    #endif
    /// Where line-ups are read from: the stations' schedules, or a probe's.
    private var showsSource = ShowsSource.live

    /// The station's line-up, as last read.
    public var lineup: [RadioShow] {
        currentStation.flatMap { lineups[$0.url] } ?? []
    }

    /// The show on now on the station streaming from `url`, for its row.
    public func showOnNow(_ url: String) -> RadioShow? {
        let now = RadioRing.now
        return lineups[url]?.last { $0.isOn(at: now) }
    }

    /// Reads the line-ups of these stations that are due (see the Rust `radio::shows`):
    /// again just after a show ends or every few minutes; a failed read keeps what was
    /// there and tries again sooner. A station without a schedule is never asked. Cheap
    /// enough to call often. The fetching and reading are off the main actor.
    public func wantShows(_ urls: [String]) {
        let now = RadioRing.now
        forgetUnwantedShows(now: now)
        for url in urls {
            var read = showsReads[url] ?? ShowsRead()
            read.wanted = now
            showsReads[url] = read
            guard !read.reading, read.due <= now else { continue }
            showsReadCount += 1
            read.reading = true
            read.read = showsReadCount
            showsReads[url] = read
            let (number, known) = (showsReadCount, episodes)
            Task { [weak self] in await self?.readShows(url, now: now, known: known, number: number) }
        }
    }

    /// Whether read `number` of the station's line-up is still the one under way.
    private func isReading(_ url: String, _ number: UInt64) -> Bool {
        showsReads[url].map { $0.reading && $0.read == number } ?? false
    }

    /// Reads the station's line-up off the main actor and keeps it, as soon as it's read,
    /// with the pictures of episodes already read: then the later shows' pictures not yet
    /// read, as a best effort apart, within their own time, so a slow picture can't cost
    /// the line-up or the pictures it has. A read that's no longer the station's
    /// (forgotten, and read again since) is let go.
    private func readShows(_ url: String, now: Int64, known: [String: String], number: UInt64) async {
        #if DEBUG
        defer { showsReadsEnded[url, default: 0] += 1 }
        #endif
        let source = showsSource
        let schedule = await Self.within(source.scheduleTime) { await Self.readSchedule(url, now: now, known: known, source) }
        guard isReading(url, number) else { return }
        guard case .read(let lineup, let responses, let missing, let read)? = schedule else {
            finishShows(url, schedule ?? .failed)
            return
        }
        keepLineup(url, lineup)
        // Followed shows' notifications, from the schedule as read: the pictures have no say.
        if let read { RadioAlerts.shared.lineupRead(read, url: url) }
        if !missing.isEmpty,
           let (richer, fetched) = await Self.within(source.picturesTime, { await Self.readPictures(url, responses, missing: missing, now: now, source) }) ?? nil,
           isReading(url, number) {
            keepEpisodes(fetched)
            keepLineup(url, richer)
        }
        if isReading(url, number) { showsReads[url]?.reading = false }
    }

    /// How long a station's line-up is kept unwanted: no longer shown, or the station gone.
    private static let showsKeptMs: Int64 = 30 * 60_000

    /// Forgets the line-ups no one has wanted for a while, but the station on's.
    private func forgetUnwantedShows(now: Int64) {
        for (url, read) in showsReads where now - read.wanted > Self.showsKeptMs && url != currentStation?.url {
            forgetShows(url)
        }
    }

    /// Forgets the station's line-up and when to read it: a read under way finds it gone.
    private func forgetShows(_ url: String) {
        showsReads[url] = nil
        lineups[url] = nil
    }

    /// The end of a read with no line-up to keep: the station has no schedule, or it couldn't
    /// be read in time. (One that's read is kept by `keepLineup`.)
    private func finishShows(_ url: String, _ result: ShowsResult) {
        guard var read = showsReads[url] else { return }
        read.reading = false
        switch result {
        case .read:
            break
        case .none:
            read.due = .max
        case .failed:
            // The Rust `retry_in_ms`: a minute, doubling, at most ten.
            read.failures += 1
            read.due = RadioRing.now + min(60_000 << Int64(min(read.failures - 1, 4)), 600_000)
        }
        showsReads[url] = read
    }

    /// The station's line-up as read, and when to read it again.
    private func keepLineup(_ url: String, _ lineup: RadioLineup) {
        guard var read = showsReads[url] else { return }
        read.failures = 0
        read.due = max(RadioRing.now + 30_000, lineup.refresh_at_ms)
        showsReads[url] = read
        let shows = RadioFake.added(to: lineup.shows, on: url)
        if lineups[url] != shows {
            lineups[url] = shows
            if url == currentStation?.url { updateNowPlaying() }
        }
    }

    /// The most episodes' details kept: a day or so of both NTS channels' shows.
    private static let episodesKept = 64

    private func keepEpisodes(_ fetched: [String: String]) {
        if episodes.count + fetched.count > Self.episodesKept { episodes = [:] }
        episodes.merge(fetched) { _, new in new }
    }

    private enum ShowsResult {
        /// The station has no schedule to read.
        case none
        /// With the responses it was read from, and the later shows' details not yet read;
        /// and the schedule as read, complete or not, for followed shows' notifications.
        case read(RadioLineup, responses: [ShowResponse], missing: [String], schedule: RadioSchedule?)
        case failed
    }

    struct ShowResponse: Encodable {
        let url: String
        let body: String
    }

    /// Where line-ups are read from, and how long they're given.
    struct ShowsSource {
        /// What to fetch for the schedule of the station streaming from `url`: nil for a
        /// station without one.
        var requests: @Sendable (_ url: String, _ now: Int64) -> [String]?
        /// Each of these, together; those that fail are left out.
        var fetch: @Sendable (_ urls: [String]) async -> [ShowResponse]
        /// The line-up these responses make.
        var lineup: @Sendable (_ url: String, _ responses: [ShowResponse], _ now: Int64) -> RadioLineup?
        /// The longest the schedule's read takes: past it, it's failed and tried again later,
        /// so a response trickling in can't hold up the station's line-up.
        var scheduleTime: Duration = .seconds(20)
        /// The longest the later shows' pictures take: past it, they're done without.
        var picturesTime: Duration = .seconds(15)

        static let live = ShowsSource(
            requests: { url, now in url.withCString { radioJSON([String].self, ytm_radio_show_requests_json($0, now)) } },
            fetch: { await RadioModel.fetch($0) },
            lineup: { RadioModel.lineup($0, $1, $2) })
    }

    /// The station's schedule, with what the listings left out (their later shows'
    /// pictures) from `known` episodes, already read; and those not yet read.
    private nonisolated static func readSchedule(_ url: String, now: Int64, known: [String: String], _ source: ShowsSource) async -> ShowsResult {
        guard let requests = source.requests(url, now) else { return .none }
        var responses = await source.fetch(requests)
        guard var lineup = source.lineup(url, responses, now) else { return .failed }
        var schedule = RadioSchedule.read(url: url, requests: requests, responses: responses.map { ($0.url, $0.body) }, now_ms: now)
        if let shows = schedule?.shows { schedule?.shows = RadioFake.added(to: shows, on: url) }
        var missing: [String] = []
        var cached: [ShowResponse] = []
        for request in lineup.more_requests {
            if let body = known[episodeAlias(request)] {
                cached.append(ShowResponse(url: request, body: body))
            } else {
                missing.append(request)
            }
        }
        if !cached.isEmpty {
            responses += cached
            lineup = source.lineup(url, responses, now) ?? lineup
        }
        return .read(lineup, responses: responses, missing: missing, schedule: schedule)
    }

    /// The line-up again with the `missing` details fetched (the later shows' pictures not
    /// yet read); with the episodes fetched, by alias.
    private nonisolated static func readPictures(_ url: String, _ responses: [ShowResponse], missing: [String], now: Int64, _ source: ShowsSource) async -> (RadioLineup, [String: String])? {
        let got = await source.fetch(missing)
        var fetched: [String: String] = [:]
        for r in got { fetched[episodeAlias(r.url)] = r.body }
        guard let richer = source.lineup(url, responses + got, now) else { return nil }
        return (richer, fetched)
    }

    /// `work`'s result, or nil once `time` is up: it's cancelled then, and not waited for.
    nonisolated static func within<T>(_ time: Duration, _ work: @escaping @Sendable () async -> T) async -> T? {
        await withCheckedContinuation { (continuation: CheckedContinuation<T?, Never>) in
            let once = Once(continuation)
            let job = Task { await work() }
            let timer = Task {
                try? await Task.sleep(for: time)
                guard !Task.isCancelled else { return }
                job.cancel()
                once.resume(nil)
            }
            Task {
                let value = await job.value
                timer.cancel()
                once.resume(value)
            }
        }
    }

    /// A continuation resumed by whichever comes first.
    private final class Once<T>: @unchecked Sendable {
        private let lock = NSLock()
        private var continuation: CheckedContinuation<T, Never>?

        init(_ continuation: CheckedContinuation<T, Never>) { self.continuation = continuation }

        func resume(_ value: T) {
            lock.lock()
            let continuation = self.continuation
            self.continuation = nil
            lock.unlock()
            continuation?.resume(returning: value)
        }
    }

    /// What an NTS episode's details are known by: the last part of their address.
    private nonisolated static func episodeAlias(_ url: String) -> String {
        URL(string: url)?.lastPathComponent ?? url
    }

    /// The Rust `MAX_BODY_BYTES`: a schedule is far smaller, and anything bigger isn't one.
    private nonisolated static let maxShowsBody = 4 << 20
    /// Schedules' own client: unlike a stream's, each fetch has a deadline for all of it,
    /// not just between reads.
    private nonisolated static let showsClient: URLSession = {
        let config = RadioStream.config
        config.timeoutIntervalForRequest = 10
        config.timeoutIntervalForResource = 15
        return URLSession(configuration: config)
    }()

    /// Each of `urls`, together; those that fail, or are too big for a schedule, are left out.
    private nonisolated static func fetch(_ urls: [String]) async -> [ShowResponse] {
        await withTaskGroup(of: ShowResponse?.self) { group in
            for url in urls {
                group.addTask {
                    guard let address = URL(string: url),
                          let (data, _) = try? await RadioStream.download(address, client: showsClient, limit: maxShowsBody) else { return nil }
                    return ShowResponse(url: url, body: String(decoding: data, as: UTF8.self))
                }
            }
            var out: [ShowResponse] = []
            for await r in group { if let r { out.append(r) } }
            return out
        }
    }

    private nonisolated static func lineup(_ url: String, _ responses: [ShowResponse], _ now: Int64) -> RadioLineup? {
        guard let json = try? JSONEncoder().encode(responses) else { return nil }
        let text = String(decoding: json, as: UTF8.self)
        return url.withCString { u in text.withCString { r in radioJSON(RadioLineup.self, ytm_radio_lineup_json(u, r, now)) } }
    }

    /// The moment being heard: where playback is, or live.
    private var heardAt: Int64 {
        position ?? bufferRange?.upperBound ?? Int64(Date().timeIntervalSince1970 * 1_000)
    }

    /// How long a captured song is taken to go on for: the Mac's `HEARD_FOR_MS`.
    static let heardForMs: Int64 = 4 * 60_000

    /// The song captured (or identified) at what's being heard, the latest: the Mac's.
    public var heardSong: RadioCapture? {
        guard let station = currentStation, let at = position else { return nil }
        return captures
            .filter { $0.station == station.name && (at - Self.heardForMs...at).contains($0.heard_at_ms) }
            .max { $0.heard_at_ms < $1.heard_at_ms }
    }

    /// The show being heard.
    public var heardShow: RadioShow? {
        let at = heardAt
        return lineup.last { $0.isOn(at: at) }
    }

    /// The show after the one being heard (or the next to start, between shows).
    public var nextShow: RadioShow? {
        let at = heardAt
        let from = heardShow?.end_ms ?? at
        return lineup.first { $0.start_ms >= from && $0.start_ms > at }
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
    /// Reading line-ups, with schedules that answer as slowly as they're told to:
    /// - a schedule read in 0.3 s is kept at once, though its pictures trickle in for 10 s
    ///   (not stopping when told to), given 1 s: the read ends at about 1.3 s, the line-up
    ///   kept, without them;
    /// - one show's picture already read and another's slow: the first is there from the
    ///   line-up's first showing to the read's end, and isn't fetched again;
    /// - a read whose station is forgotten (removed) and wanted again, finishing after the
    ///   new read, leaves the new read's line-up alone.
    func showsProbe() async -> Bool {
        let saved = showsSource
        let (slow, cached, gone) = ("probe://slow", "probe://cached", "probe://gone")
        defer {
            showsSource = saved
            [slow, cached, gone].forEach { forgetShows($0); showsReadsEnded[$0] = nil }
            episodes["cached-a"] = nil
        }
        let (calls, refetched) = (ProbeCalls(), ProbeCalls())
        let now = RadioRing.now
        let hour: Int64 = 3_600_000
        @Sendable nonisolated func show(_ title: String, from: Int64, image: Bool) -> RadioShow {
            RadioShow(title: title, hosts: nil, start_ms: from, end_ms: from + hour, about: nil, image: image ? "https://example.com/\(title).jpg" : nil)
        }
        /// A picture trickling in for 10 s, deaf to cancellation.
        @Sendable func trickle() async {
            await withUnsafeContinuation { c in DispatchQueue.global().asyncAfter(deadline: .now() + 10) { c.resume() } }
        }
        showsSource = ShowsSource(
            requests: { url, _ in [url + "/schedule"] },
            fetch: { urls in
                var out: [ShowResponse] = []
                for url in urls {
                    if url.hasSuffix("/picture") || url.hasSuffix("/cached-b") {
                        await trickle()
                    } else if url.hasSuffix("/cached-a") {
                        _ = refetched.next()
                    } else if url.hasPrefix(gone) {
                        // The first read of the station is slow and finds the old schedule.
                        let first = calls.next() == 0
                        try? await Task.sleep(for: .milliseconds(first ? 2_000 : 100))
                        out.append(ShowResponse(url: url, body: first ? "Old" : "New"))
                        continue
                    } else {
                        try? await Task.sleep(for: .milliseconds(300))
                    }
                    out.append(ShowResponse(url: url, body: "detail"))
                }
                return out
            },
            lineup: { url, responses, _ in
                guard let schedule = responses.first(where: { $0.url.hasSuffix("/schedule") }) else { return nil }
                let has = { (suffix: String) in responses.contains { $0.url.hasSuffix(suffix) } }
                let shows: [RadioShow]
                let more: [String]
                if url == cached {
                    // Two shows the listing has bare, each with its episode's details to read.
                    shows = [show("A", from: now - hour, image: has("/cached-a")), show("B", from: now, image: has("/cached-b"))]
                    more = shows.filter { $0.image == nil }.map { "\(url)/episodes/cached-\($0.title.lowercased())" }
                } else {
                    shows = [show(url == gone ? schedule.body : "On", from: now - hour / 2, image: has("/picture"))]
                    more = url == slow && shows[0].image == nil ? [url + "/picture"] : []
                }
                return RadioLineup(shows: shows, refresh_at_ms: RadioRing.now + 600_000, more_requests: more)
            },
            scheduleTime: .seconds(5),
            picturesTime: .seconds(1))

        func waitFor(_ limit: Duration, _ done: () -> Bool) async -> Duration? {
            let clock = ContinuousClock()
            let start = clock.now
            while clock.now - start < limit {
                if done() { return clock.now - start }
                try? await Task.sleep(for: .milliseconds(20))
            }
            return nil
        }
        func fail(_ why: String) -> Bool {
            FileHandle.standardOutput.write(Data("RADIO_PROBE_DETAIL shows: \(why)\n".utf8))
            return false
        }

        // Slow pictures: the line-up kept while they're still coming, and the read over
        // without them, long before they'd have come.
        wantShows([slow])
        guard await waitFor(.seconds(5), { lineups[slow]?.first?.title == "On" }) != nil else { return fail("no line-up") }
        guard showsReads[slow]?.reading == true else { return fail("the read ended before its pictures were given up") }
        guard let ended = await waitFor(.seconds(8), { showsReads[slow]?.reading == false }), ended < .seconds(7) else { return fail("waited for the pictures") }
        guard lineups[slow]?.first?.image == nil, showsReads[slow]?.failures == 0 else { return fail("the read counted as failed") }

        // A's picture read before, B's slow: A's is there whenever the line-up is.
        episodes["cached-a"] = "detail"
        wantShows([cached])
        var shown = false
        var lost = false
        guard await waitFor(.seconds(8), {
            if let shows = lineups[cached] {
                shown = true
                if shows.first(where: { $0.title == "A" })?.image == nil { lost = true }
            }
            return showsReads[cached]?.reading == false
        }) != nil else { return fail("the read with a slow picture never ended") }
        guard shown else { return fail("no line-up with a cached picture") }
        guard !lost else { return fail("a cached picture went missing while another was slow") }
        guard lineups[cached]?.first(where: { $0.title == "B" })?.image == nil, refetched.count == 0 else { return fail("a cached picture was fetched again") }

        // Forgotten while read: the old read finishes after the new one, and is left out.
        wantShows([gone])
        // The old read is under way (its fetch begun) before the station's forgotten.
        guard await waitFor(.seconds(5), { calls.count >= 1 }) != nil else { return fail("the old read never began") }
        forgetShows(gone)
        wantShows([gone])
        guard await waitFor(.seconds(5), { lineups[gone]?.first?.title == "New" }) != nil else { return fail("no new line-up") }
        // Both reads have ended, the old one kept or let go.
        guard await waitFor(.seconds(10), { (showsReadsEnded[gone] ?? 0) >= 2 }) != nil else { return fail("the old read never ended") }
        guard lineups[gone]?.first?.title == "New", showsReads[gone]?.reading == false else { return fail("the old read overwrote the new line-up") }
        return true
    }

    /// Counts calls, from any thread.
    private final class ProbeCalls: @unchecked Sendable {
        private let lock = NSLock()
        private var calls = 0
        var count: Int {
            lock.lock()
            defer { lock.unlock() }
            return calls
        }
        func next() -> Int {
            lock.lock()
            defer { lock.unlock() }
            calls += 1
            return calls - 1
        }
    }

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

    /// The lock screen's station art, with no song or show picture: a logo found for the
    /// station on is drawn there at once; one drawn stays though it leaves memory; and one
    /// whose load failed is tried again later and drawn then, with nothing else changing.
    func lockScreenLogoProbe() async -> Bool {
        let saved = stations
        let retry = lockScreenLogoRetry
        stop()
        let (found, later) = ("https://kiosk.example/lock-logo.png", "https://127.0.0.1:9/lock-logo.png")
        defer {
            stop()
            stations = saved
            lockScreenLogoRetry = retry
            RadioLogos.forget(found)
            RadioLogos.forget(later)
        }
        let logo = UIGraphicsImageRenderer(size: CGSize(width: 256, height: 256)).image { c in
            UIColor.systemTeal.setFill()
            c.fill(CGRect(x: 0, y: 0, width: 256, height: 256))
        }
        func shown() -> MPMediaItemArtwork? {
            MPNowPlayingInfoCenter.default().nowPlayingInfo?[MPMediaItemPropertyArtwork] as? MPMediaItemArtwork
        }
        func until(_ done: () -> Bool) async -> Bool {
            for _ in 0..<100 where !done() { try? await Task.sleep(for: .milliseconds(100)) }
            return done()
        }
        let kept = RadioStation(name: "Kiosk", url: "sample:lock-logo", about: "", added: true)
        stations = saved + [kept]
        tune(kept)
        updateNowPlaying()
        guard PlaybackSession.shared.owner == .radio, stationArtwork?.logo == nil, shown() != nil else { return false }
        // Found while it's on: on the lock screen at once.
        RadioLogos.remember(logo, for: found)
        var withLogo = kept
        withLogo.logo = found
        stationsChanged(saved + [withLogo])
        guard stationArtwork?.logo == found, shown() === stationArtwork?.art else { return false }
        // Gone from memory: what's drawn stays.
        RadioLogos.forget(found)
        updateNowPlaying()
        guard stationArtwork?.logo == found, shown() === stationArtwork?.art else { return false }
        // A logo that can't be had at first: the tile, then the logo once a later try has it.
        lockScreenLogoRetry = .milliseconds(300)
        var failing = kept
        failing.logo = later
        tune(failing)
        updateNowPlaying()
        guard await until({ lockScreenLogoFailures[later] == 1 }), stationArtwork?.logo == nil else { return false }
        RadioLogos.remember(logo, for: later)
        return await until({ stationArtwork?.logo == later && shown() === stationArtwork?.art })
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

    /// The lock screen's, as the Mac's media controls: the song heard (identified or
    /// captured) has the title, artist and picture; else the show on, with the station as
    /// the artist; else what the station says, or its name. The picture falls back the same
    /// way, to the station's own tile.
    private func updateNowPlaying() {
        guard PlaybackSession.shared.owner == .radio, let station = currentStation else { return }
        let song = heardSong
        let show = heardShow
        var info: [String: Any] = [
            MPMediaItemPropertyTitle: song?.title ?? show.map(RadioFormat.title) ?? nowPlaying ?? station.name,
            MPMediaItemPropertyArtist: song?.artist ?? station.name,
            MPNowPlayingInfoPropertyIsLiveStream: isLive,
            MPNowPlayingInfoPropertyPlaybackRate: isPaused || needsRetry ? 0.0 : 1.0
        ]
        info[MPMediaItemPropertyArtwork] = lockScreenArtwork(urls: [song?.song?.art_url, show?.image], station: station)
        MPNowPlayingInfoCenter.default().nowPlayingInfo = info
    }

    /// The first of these pictures that has loaded, starting those that haven't; else the
    /// station's tile, with its logo once that has.
    private func lockScreenArtwork(urls: [String?], station: RadioStation) -> MPMediaItemArtwork? {
        for url in urls.compactMap({ $0.flatMap(URL.init(string:)) }) where !lockScreenArtFailed.contains(url) {
            if let image = ArtworkLoader.shared.cached(url) {
                return MPMediaItemArtwork(boundsSize: image.size) { _ in image }
            }
            loadLockScreenArt(url)
        }
        return stationLockScreenArt(station)
    }

    private func loadLockScreenArt(_ url: URL) {
        guard lockScreenArtLoading.insert(url).inserted else { return }
        Task {
            let image = await ArtworkLoader.shared.image(url)
            lockScreenArtLoading.remove(url)
            if image == nil { lockScreenArtFailed.insert(url) }
            updateNowPlaying()
        }
    }

    /// The station's tile as a picture, drawn as it is on screen: its logo once that has
    /// loaded (it's loaded here if it hasn't), else its name. Once drawn with its logo it
    /// stays so, though the logo has since left memory.
    private func stationLockScreenArt(_ station: RadioStation) -> MPMediaItemArtwork? {
        if let drawn = stationArtwork, drawn.url == station.url, drawn.logo != nil, drawn.logo == station.logo { return drawn.art }
        let loaded = station.logo.flatMap { RadioLogos.cached($0) == nil ? nil : $0 }
        if let logo = station.logo, loaded == nil { loadLockScreenLogo(logo) }
        if let drawn = stationArtwork, drawn.url == station.url, drawn.logo == loaded { return drawn.art }
        let renderer = ImageRenderer(content: StationTile(name: station.name, logo: loaded, on: true, size: 320))
        renderer.scale = 2
        guard let image = renderer.uiImage else { return nil }
        let art = MPMediaItemArtwork(boundsSize: image.size) { _ in image }
        stationArtwork = (station.url, loaded, art)
        return art
    }

    /// Loads a logo for the lock screen, which is drawn again once it's there, while it's
    /// the station on's. A try that fails is made again later, a few times.
    private func loadLockScreenLogo(_ logo: String) {
        guard lockScreenLogoFailures[logo, default: 0] < Self.lockScreenLogoTries,
              lockScreenLogoLoading.insert(logo).inserted else { return }
        Task {
            if await RadioLogos.image(logo) != nil {
                lockScreenLogoFailures[logo] = nil
            } else {
                let failures = lockScreenLogoFailures[logo, default: 0] + 1
                lockScreenLogoFailures[logo] = failures
                if failures < Self.lockScreenLogoTries {
                    try? await Task.sleep(for: lockScreenLogoRetry * (1 << (failures - 1)))
                }
            }
            lockScreenLogoLoading.remove(logo)
            if currentStation?.logo == logo { updateNowPlaying() }
        }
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

    #if DEBUG
    /// For the probes: `image` in memory as the logo at `address`, or none there.
    @MainActor static func remember(_ image: UIImage, for address: String) {
        Memory.shared.images.setObject(image, forKey: address as NSString)
    }

    @MainActor static func forget(_ address: String) {
        let memory = Memory.shared
        memory.images.removeObject(forKey: address as NSString)
        memory.failed[address] = nil
        memory.gone.remove(address)
    }
    #endif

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
