import Combine
import Foundation

/// What plays here, as the handoff sees it.
@MainActor
protocol HandoffPlayback: AnyObject {
    /// This device's playback (its `device` is filled in by the model) and its generation:
    /// a new number for each new song or station start, the same across seeks and pauses.
    func current() -> (state: HandoffState, generation: UInt64)
    /// Fires on any playback change; the model works out what's worth sending.
    var changes: AnyPublisher<Void, Never> { get }
    /// The same paths as the lock screen's controls.
    func apply(_ command: HandoffCommand)
    /// Starts `snapshot` here at `positionMs`; true once actually playing (or ready, when
    /// the snapshot was paused), false if it can't by `deadline`.
    func start(_ snapshot: HandoffState, positionMs: UInt64, deadline: Date) async -> Bool
    func pause()
}

/// The pairing with the Mac and its playback session. The codec, checkpoint writes,
/// session and pairing changes run one job at a time, in order: every frame sealed or
/// opened is saved before it's sent or acted on, and a failed save drops it. The saves
/// themselves run off the main thread.
@MainActor
final class HandoffModel: ObservableObject {
    enum Status: Equatable { case offline, wifi, internet }
    enum Transfer: Equatable { case toMac, toHere }

    struct PairedMac: Equatable {
        let id: String
        let name: String
    }

    @Published private(set) var paired: PairedMac?
    /// The stored pairing couldn't be used (an old or rolled-back checkpoint): pair again.
    @Published private(set) var needsRepair = false
    @Published private(set) var status: Status = .offline
    /// The Mac's playback, while it's here.
    @Published private(set) var remote: HandoffState?
    @Published private(set) var transfer: Transfer?
    /// A transfer that didn't happen, to show once.
    @Published var problem: String?
    @Published var showPicker = false
    /// Bumped on local changes so views reading `current()` refresh.
    @Published private(set) var localRevision = 0

    let local: HandoffDevice
    private let vault: HandoffVault
    private let links: HandoffLinking
    private var playback: HandoffPlayback?
    private var record: HandoffRecord?
    private var codec: HandoffCodec?
    private var session: HandoffSession?
    private var info: HandoffPairingInfo?
    private var published: (state: HandoffState, generation: UInt64)?
    private var pendingStart: (id: String, task: Task<Void, Never>)?
    private var startedGeneration: UInt64?
    private var transferTimeout: Task<Void, Never>?
    private var ticker: Timer?
    private var watching: AnyCancellable?
    private var running = false
    /// The last job queued; each waits for the one before.
    private var jobs: Task<Void, Never>?
    private let vaultQueue = DispatchQueue(label: "handoff.vault")
    var now: () -> UInt64 = HandoffClock.nowMs

    init(local: HandoffDevice, vault: HandoffVault, links: HandoffLinking) {
        self.local = local
        self.vault = vault
        self.links = links
        links.onFrame = { [weak self] frame, transport in self?.receive(frame, via: transport) }
        links.onChange = { [weak self] opened in
            guard let self else { return }
            if opened != nil { self.dispatch(HandoffEvent.announce) }
            self.refreshStatus()
        }
        if let record = vault.load() { adopt(record) }
    }

    func bind(_ playback: HandoffPlayback) {
        self.playback = playback
        watching = playback.changes
            .debounce(for: .milliseconds(120), scheduler: RunLoop.main)
            .sink { [weak self] in
                self?.localRevision += 1
                self?.publishLocal()
            }
    }

    // MARK: Pairing

    /// Stores a new pairing, with the checkpoint it starts from, and connects.
    func adoptPairing(_ pairing: Data, checkpoint: Data) async -> Bool {
        await withCheckedContinuation { done in
            serially { [self] in
                let record = HandoffRecord(pairing: pairing, checkpoint: checkpoint)
                guard await write(record) else { return done.resume(returning: false) }
                teardown()
                needsRepair = false
                guard adopt(record) else { return done.resume(returning: false) }
                if running { connect() }
                done.resume(returning: true)
            }
        }
    }

    func forget() {
        paired = nil
        serially { [self] in
            await dispatchNow(HandoffEvent.bye)
            teardown()
            await clearVault()
            needsRepair = false
        }
    }

    @discardableResult
    private func adopt(_ record: HandoffRecord) -> Bool {
        guard let info = try? JSONDecoder().decode(HandoffPairingInfo.self, from: record.pairing),
              let codec = HandoffCodec(local: local, pairing: record.pairing, checkpoint: record.checkpoint),
              let session = HandoffSession(local: local, pairing: record.pairing) else {
            // Never zero-fill a checkpoint that won't open: that would reopen replay.
            vaultQueue.async { [vault] in vault.clear() }
            needsRepair = true
            return false
        }
        self.record = record
        self.info = info
        self.codec = codec
        self.session = session
        paired = PairedMac(id: info.peer_device_id, name: info.peer_name)
        return true
    }

    private func teardown() {
        links.stop()
        ticker?.invalidate()
        ticker = nil
        pendingStart?.task.cancel()
        pendingStart = nil
        transferTimeout?.cancel()
        transfer = nil
        codec = nil
        session = nil
        record = nil
        info = nil
        published = nil
        paired = nil
        remote = nil
        status = .offline
    }

    // MARK: Lifecycle

    /// Connected while the app is in front; in the background only while audio plays here.
    func setActive(_ active: Bool) {
        if active {
            running = true
            connect()
        } else if running, !(playback?.current().state.playing ?? false) {
            running = false
            dispatch(HandoffEvent.bye)
            ticker?.invalidate()
            ticker = nil
            remote = nil
            // Let the Bye leave before the links close.
            Task { [weak self] in
                try? await Task.sleep(for: .milliseconds(400))
                guard let self, !self.running else { return }
                self.links.stop()
                self.refreshStatus()
            }
        }
    }

    private func connect() {
        guard let info, let record, session != nil else { return }
        links.start(peerID: info.peer_device_id, relay: info.relay, roomID: HandoffSession.roomID(pairing: record.pairing))
        publishLocal()
        if ticker == nil {
            ticker = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak self] _ in
                Task { @MainActor in self?.tick() }
            }
        }
    }

    private func tick() {
        publishLocal()
        dispatch(HandoffEvent.tick)
        refreshStatus()
    }

    private func refreshStatus() {
        let present = session?.peer(nowMs: now())?.present ?? false
        status = links.lanUp ? .wifi : (links.relayUp && present ? .internet : .offline)
    }

    // MARK: Remote controls

    /// Play or pause the Mac, worked out from the last State it sent.
    func remoteTogglePlay() {
        guard let remote else { return }
        send(remote.playing ? .pause : .resume)
        // Show it at once; the Mac's next State settles it.
        var guess = remote
        guess.position_ms = remote.position(at: now())
        guess.sent_at_ms = now()
        guess.playing.toggle()
        self.remote = guess
    }

    func send(_ command: HandoffCommand) {
        dispatch(HandoffEvent.send(command))
        if case .seekTo(let ms) = command, var guess = remote {
            guess.position_ms = ms
            guess.sent_at_ms = now()
            remote = guess
        }
    }

    /// Move what the Mac is playing here.
    func playHere() {
        beginTransfer(.toHere)
        dispatch(HandoffEvent.send(.pullRequest))
    }

    /// Move what's playing here to the Mac; this pauses only when the Mac says it started.
    func playOnMac() {
        beginTransfer(.toMac)
        dispatch(HandoffEvent.push)
    }

    private func beginTransfer(_ kind: Transfer) {
        transfer = kind
        problem = nil
        transferTimeout?.cancel()
        // The session times transfers out at 10 s; this only clears the spinner if a
        // reply never comes back to the effects at all.
        transferTimeout = Task { [weak self] in
            try? await Task.sleep(for: .seconds(12))
            if !Task.isCancelled { self?.transfer = nil }
        }
    }

    private func endTransfer() {
        transferTimeout?.cancel()
        transfer = nil
    }

    // MARK: Frames

    func receive(_ frame: Data, via transport: HandoffTransport) {
        // A local change goes out before anything else is processed.
        publishLocal()
        serially { [self] in
            // NULL from open means drop this frame; the link stays up.
            guard let codec, let message = codec.open(frame, nowMs: now()) else { return }
            guard await persistCheckpoint() else { return }
            await dispatchNow(HandoffEvent.inbound(message, via: transport))
        }
    }

    private func dispatch(_ event: Data) {
        serially { [self] in await dispatchNow(event) }
    }

    /// Queues `work` after every job before it.
    private func serially(_ work: @escaping @MainActor () async -> Void) {
        let previous = jobs
        jobs = Task { @MainActor in
            await previous?.value
            await work()
        }
    }

    private func dispatchNow(_ event: Data) async {
        guard let session, let update = session.apply(event, nowMs: now()) else { return }
        for message in update.outbound { await seal(message) }
        for effect in update.effects { handle(effect) }
    }

    private func seal(_ message: Data) async {
        guard let codec, let frame = codec.seal(message, nowMs: now()) else { return }
        guard await persistCheckpoint() else { return }
        links.send(frame)
    }

    private func persistCheckpoint() async -> Bool {
        guard var record, let checkpoint = codec?.checkpoint else { return false }
        record.checkpoint = checkpoint
        guard await write(record) else { return false }
        self.record = record
        return true
    }

    private func write(_ record: HandoffRecord) async -> Bool {
        await withCheckedContinuation { done in
            vaultQueue.async { [vault] in done.resume(returning: (try? vault.save(record)) != nil) }
        }
    }

    private func clearVault() async {
        await withCheckedContinuation { done in
            vaultQueue.async { [vault] in
                vault.clear()
                done.resume()
            }
        }
    }

    /// Carries out one effect, reading playback as it is now, not as it was when the
    /// effect was produced.
    func handle(_ effect: HandoffEffect) {
        switch effect {
        case .apply(let command):
            playback?.apply(command)
            publishLocal()
        case let .start(snapshot, transferID, deadlineMs):
            start(snapshot, transferID: transferID, deadlineMs: deadlineMs)
        case .pauseLocal(let generation):
            endTransfer()
            if let playback, playback.current().generation == generation {
                playback.pause()
                publishLocal()
            }
        case .peerState(let state):
            remote = state.idle ? nil : state
            refreshStatus()
        case .peerGone:
            remote = nil
            refreshStatus()
        case let .transferFailed(transferID, reason):
            if let pending = pendingStart, pending.id == transferID {
                // The Mac gave up on this start: don't play over it, and send no late ack.
                pending.task.cancel()
                pendingStart = nil
                if let generation = startedGeneration, playback?.current().generation == generation { playback?.pause() }
                startedGeneration = nil
                endTransfer()
            } else if transfer != nil {
                endTransfer()
                if reason != "canceled" { problem = Self.describe(reason) }
            }
        }
    }

    private func start(_ snapshot: HandoffState, transferID: String, deadlineMs: UInt64) {
        guard let playback else {
            dispatch(HandoffEvent.startFailed(transferID, reason: "start_failed"))
            return
        }
        if let track = snapshot.track, track.video_id.isEmpty || track.video_id.hasPrefix("file://") {
            dispatch(HandoffEvent.startFailed(transferID, reason: "unsupported_media"))
            return
        }
        transfer = .toHere
        pendingStart?.task.cancel()
        let deadline = Date(timeIntervalSince1970: Double(deadlineMs) / 1_000)
        let position = snapshot.position(at: now())
        let task = Task { [weak self] in
            let ok = await playback.start(snapshot, positionMs: position, deadline: deadline)
            guard let self, !Task.isCancelled, self.pendingStart?.id == transferID else { return }
            self.pendingStart = nil
            self.endTransfer()
            if ok {
                self.startedGeneration = playback.current().generation
                // The new playback goes out first, so the Mac sees it with the ack.
                self.publishLocal()
                self.dispatch(HandoffEvent.started(transferID))
            } else {
                self.dispatch(HandoffEvent.startFailed(transferID, reason: "start_failed"))
                self.problem = String(localized: "Couldn't play here.")
            }
        }
        pendingStart = (transferID, task)
    }

    private static func describe(_ reason: String) -> String {
        switch reason {
        case "no_media": String(localized: "Nothing to move.")
        case "busy": String(localized: "Another transfer is in progress.")
        case "unsupported_media": String(localized: "This can't play on the other device.")
        case "timeout": String(localized: "The other device didn't answer in time.")
        default: String(localized: "Couldn't move playback.")
        }
    }

    // MARK: Local state

    /// Sends this device's playback when it changed: a different song, station, play state
    /// or generation, or a jump in position (a seek).
    func publishLocal() {
        guard session != nil, let playback else { return }
        var (state, generation) = playback.current()
        state.device = local
        let nowMs = now()
        if let last = published, last.generation == generation, Self.sameApartFromPosition(last.state, state) {
            let expected = last.state.position(at: nowMs)
            let drift = expected > state.position_ms ? expected - state.position_ms : state.position_ms - expected
            if state.radio != nil || drift < 1_500 { return }
        }
        state.sent_at_ms = nowMs
        published = (state, generation)
        dispatch(HandoffEvent.localState(state, generation: generation))
    }

    private static func sameApartFromPosition(_ a: HandoffState, _ b: HandoffState) -> Bool {
        var a = a, b = b
        a.position_ms = 0; b.position_ms = 0
        a.sent_at_ms = 0; b.sent_at_ms = 0
        return a == b
    }

    // MARK: For views

    /// The Mac's position now, extrapolated from its last State.
    func remotePosition(at date: Date = Date()) -> UInt64 {
        remote?.position(at: UInt64(date.timeIntervalSince1970 * 1_000)) ?? 0
    }

    var localState: HandoffState? {
        _ = localRevision
        return playback?.current().state
    }

    /// The Mac drives the mini player and Now Playing: it has something on and this
    /// iPhone has nothing on, or the Mac is playing while this iPhone is paused.
    var remoteIsThePlayer: Bool {
        guard let remote, !remote.idle else { return false }
        guard let here = playback?.current().state else { return true }
        return here.idle || (!here.playing && remote.playing)
    }
}
