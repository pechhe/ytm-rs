// The handoff model against a Mac made of the same core, in memory: no network, Keychain
// or audio. Build the host Rust core with cargo build -p ytm-core --locked, then run:
// mkdir -p /tmp/handoff-probe-scratch
// swiftc -parse-as-library -I crates/ytm-core/include -L "$CARGO_TARGET_DIR/debug" -lytm_core \
//   ios/YtmIOS/Sources/Handoff/{HandoffCore,HandoffLinks,HandoffModel,HandoffVault}.swift \
//   ios/Tests/HandoffProbe.swift -o /tmp/handoff-probe-scratch/probe
// /tmp/handoff-probe-scratch/probe
import Combine
import Foundation

private struct Failed: Error {}

final class MemoryVault: HandoffVault, @unchecked Sendable {
    private let lock = NSLock()
    private var held: HandoffStored
    private var failingSaves = false
    private var failNextSave = false
    private var failingClears = false
    /// Runs inside each save, on the vault's queue.
    private var onSave: (@Sendable () -> Void)?
    /// Saves wait here while held, as a slow Keychain would.
    private var gate: DispatchSemaphore?
    private var waiting = 0

    init(_ held: HandoffStored) { self.held = held }

    var stored: HandoffStored { lock.withLock { held } }
    func failSaves(_ on: Bool) { lock.withLock { failingSaves = on } }
    func failOneSave() { lock.withLock { failNextSave = true } }
    func failClears(_ on: Bool) { lock.withLock { failingClears = on } }
    func duringSave(_ work: (@Sendable () -> Void)?) { lock.withLock { onSave = work } }
    /// Saves from now on wait until `release()`.
    func hold() { lock.withLock { gate = DispatchSemaphore(value: 0) } }
    func release() {
        let held = lock.withLock { () -> (DispatchSemaphore?, Int) in
            defer { gate = nil }
            return (gate, waiting)
        }
        for _ in 0..<max(1, held.1) { held.0?.signal() }
    }
    /// Saves waiting on a hold now.
    var waitingSaves: Int { lock.withLock { waiting } }

    func load() throws -> HandoffStored { stored }

    func save(_ record: HandoffRecord) throws {
        if let gate = lock.withLock({ () -> DispatchSemaphore? in
            if gate != nil { waiting += 1 }
            return gate
        }) {
            gate.wait()
            lock.withLock { waiting -= 1 }
        }
        let (fail, work) = lock.withLock {
            defer { failNextSave = false }
            return (failingSaves || failNextSave, onSave)
        }
        work?()
        if fail { throw Failed() }
        lock.withLock { held = .record(record) }
    }

    func clear() throws {
        try lock.withLock {
            if failingClears { throw Failed() }
            held = .nothing
        }
    }
}

@MainActor
final class MemoryLinks: HandoffLinking {
    var onFrame: ((Data, HandoffTransport) -> Void)?
    var onChange: ((HandoffTransport?) -> Void)?
    var lanUp = true
    var relayUp = false
    var sent: [Data] = []
    func start(peerID: String, relay: HandoffPairingInfo.Relay?, roomID: String?) {}
    func stop() {}
    func send(_ frame: Data) { sent.append(frame) }

    func take() -> [Data] {
        defer { sent.removeAll() }
        return sent
    }
}

@MainActor
final class FakePlayback: HandoffPlayback {
    var state: HandoffState
    var generation: UInt64 = 5
    var applied: [HandoffCommand] = []
    var pauses = 0
    /// What `started` answers for the current start.
    var ready: Bool?
    var abandoned: [UInt64] = []
    private let subject = PassthroughSubject<Void, Never>()

    init(_ state: HandoffState) { self.state = state }

    var changes: AnyPublisher<Void, Never> { subject.eraseToAnyPublisher() }
    func current() -> (state: HandoffState, generation: UInt64) { (state, generation) }
    func apply(_ command: HandoffCommand) { applied.append(command) }

    func start(_ snapshot: HandoffState, positionMs: UInt64) -> UInt64? {
        generation += 1
        state = snapshot
        state.position_ms = positionMs
        return generation
    }

    func started(_ generation: UInt64) -> Bool? { generation == self.generation ? ready : false }

    func abandon(_ generation: UInt64) {
        abandoned.append(generation)
        if generation == self.generation { state.playing = false }
    }

    func pause() {
        pauses += 1
        state.playing = false
    }

    /// Something else plays here now.
    func replace() {
        generation += 1
        subject.send()
    }
}

/// The Mac: the same core's codec and session, with the other side of the pairing.
@MainActor
final class Mac {
    let device = HandoffDevice(id: "probe-mac", name: "Probe Mac", kind: "mac")
    let codec: HandoffCodec
    let session: HandoffSession
    var generation: UInt64 = 1

    init(key: [UInt8], phone: HandoffDevice) {
        let pairing = Probe.pairing(key: key, peer: phone)
        codec = HandoffCodec(local: device, pairing: pairing, checkpoint: Probe.zeroCheckpoint)!
        session = HandoffSession(local: device, pairing: pairing)!
    }

    /// Frames for what the session sends, and its effects.
    func apply(_ event: Data, nowMs: UInt64 = HandoffClock.nowMs()) -> (frames: [Data], effects: [[String: Any]]) {
        guard let update = rawApply(event, nowMs: nowMs) else { return ([], []) }
        let frames = update.outbound.compactMap { codec.seal($0, nowMs: nowMs) }
        return (frames, update.effects)
    }

    /// Every message the iPhone has sent, by type ("command:pause" for commands), and every
    /// effect they had here.
    var seen: [String] = []
    var effects: [[String: Any]] = []

    /// Opens what the iPhone sent since last time and hands it to the session; returns
    /// those messages' types.
    @discardableResult
    func drain(_ links: MemoryLinks, nowMs: UInt64? = nil) -> [String] {
        var types: [String] = []
        for frame in links.take() {
            guard let message = codec.open(frame, nowMs: nowMs ?? HandoffClock.nowMs()),
                  let dict = try? JSONSerialization.jsonObject(with: message) as? [String: Any] else { continue }
            if dict["type"] as? String == "command", let command = dict["data"] as? [String: Any] {
                types.append("command:\(command["type"] as? String ?? "?")")
            } else {
                types.append(dict["type"] as? String ?? "?")
            }
            effects += apply(HandoffEvent.inbound(message, via: .lan), nowMs: nowMs ?? HandoffClock.nowMs()).effects
        }
        seen += types
        return types
    }

    /// The iPhone's last State or Handoff, as the core read it here.
    var peer: HandoffState?

    func saw(_ effect: String) -> Bool { effects.contains { $0["type"] as? String == effect } }

    func state(playing: Bool, title: String = "Mac song", artistID: String? = nil, artists: [String] = ["Mac Artist"], firstArtist: String? = nil,
               upcoming: [HandoffTrack] = []) -> Data {
        var state = HandoffState.idle(device)
        state.idle = false
        state.playing = playing
        state.position_ms = 30_000
        state.sent_at_ms = HandoffClock.nowMs()
        state.duration_ms = 200_000
        state.track = HandoffTrack(video_id: "macvideo01", title: title, artists: artists, album: nil, artwork_url: nil, duration_ms: 200_000,
                                   artist_id: artistID, first_artist: firstArtist)
        state.upcoming = upcoming
        return HandoffEvent.localState(state, generation: generation)
    }

    private func rawApply(_ event: Data, nowMs: UInt64) -> (outbound: [Data], effects: [[String: Any]])? {
        // The session's raw effects: the iPhone's HandoffEffect only parses what the iPhone acts on.
        guard let update = session.apply(event, nowMs: nowMs) else { return nil }
        for effect in update.effects {
            if case .peerState(let state) = effect { peer = state }
            if case .start(let snapshot, _, _) = effect { peer = snapshot }
        }
        let effects = update.effects.map { effect -> [String: Any] in
            switch effect {
            case .apply(let command): ["type": "apply_command", "command": command.json]
            case let .start(_, id, _): ["type": "start_from_snapshot", "transfer_id": id]
            case .pauseLocal(let g): ["type": "pause_local", "generation": g]
            case .peerState: ["type": "peer_state_changed"]
            case .peerGone: ["type": "peer_gone"]
            case let .transferFailed(id, reason): ["type": "transfer_failed", "transfer_id": id, "reason": reason]
            }
        }
        return (update.outbound, effects)
    }
}

@main
@MainActor
enum Probe {
    static var failures = 0
    static let phone = HandoffDevice(id: "probe-iphone", name: "Probe iPhone", kind: "iphone")
    static let zeroCheckpoint = Data(#"{"sent":0,"sent_transient":0,"received_state":0,"received_transient":0,"received_window":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0],"received_latest":0,"received_seek":0,"received_play_state":0,"received_bye":0}"#.utf8)

    static func pairing(key: [UInt8], peer: HandoffDevice) -> Data {
        Data(#"{"key":\#(key),"peer_device_id":"\#(peer.id)","peer_name":"\#(peer.name)","peer_kind":"\#(peer.kind)","relay":null}"#.utf8)
    }

    static func check(_ ok: Bool, _ what: String) {
        print(ok ? "PASS" : "FAIL", what)
        if !ok { failures += 1 }
    }

    static func until(_ seconds: Double = 3, _ condition: () -> Bool) async -> Bool {
        let deadline = Date().addingTimeInterval(seconds)
        while Date() < deadline {
            if condition() { return true }
            try? await Task.sleep(for: .milliseconds(20))
        }
        return condition()
    }

    /// Waits until the model's queued jobs (and their vault writes) have finished.
    static func settle(_ model: HandoffModel) async { await model.drained() }

    static func song(_ title: String = "Phone song", playing: Bool = true, upcoming: [HandoffTrack] = []) -> HandoffState {
        var state = HandoffState.idle(HandoffDevice(id: "", name: "", kind: "iphone"))
        state.idle = false
        state.playing = playing
        state.position_ms = 12_000
        state.duration_ms = 180_000
        state.track = HandoffTrack(video_id: "phonevideo1", title: title, artists: ["Phone Artist"], album: "Album", artwork_url: nil, duration_ms: 180_000)
        state.upcoming = upcoming
        return state
    }

    /// A paired model and the Mac it's paired with, each having seen the other.
    static func pair(_ playback: FakePlayback, vault: MemoryVault? = nil) async -> (HandoffModel, MemoryLinks, MemoryVault, Mac) {
        let key = (0..<32).map { _ in UInt8.random(in: 0...255) }
        let mac = Mac(key: key, phone: phone)
        let vault = vault ?? MemoryVault(.record(HandoffRecord(pairing: pairing(key: key, peer: mac.device), checkpoint: zeroCheckpoint)))
        let links = MemoryLinks()
        let model = HandoffModel(local: phone, vault: vault, links: links)
        model.bind(playback)
        model.setActive(true)
        await settle(model)
        mac.drain(links)
        return (model, links, vault, mac)
    }

    static func main() async {
        await failedWritesHoldBack()
        await pauseLocalChecksTheGenerationWhenItRuns()
        await togglesAlternateUntilStateConfirms()
        await queueFitsInAFrame()
        await unusableRecordAsksToPairAgain()
        await forgetSurfacesDeleteErrors()
        await startsAckOnlyWhenThere()
        await pausedMacStaysThePlayer()
        await ackAndDeadlineAreOneDecision()
        await ackSaveFailuresNeverPauseTheMac()
        await ownershipOnlyChangesOnConfirmedPlayback()
        await takeoverHoldsForSourcePause()
        await pausedTakeoverHoldsForSourcePause()
        await onlyChangesAnswerTaps()
        await queueWithNullsFitsInAFrame()
        await artistIDsGoBothWays()
        await firstArtistsGoBothWays()
        oldSongsWithoutArtistIDsRead()
        await distanceFromLiveGoesBothWays()
        print(failures == 0 ? "ALL PASS" : "\(failures) FAILED")
        exit(failures == 0 ? 0 : 1)
    }

    /// README: a failed checkpoint write prevents sending or dispatching.
    static func failedWritesHoldBack() async {
        let playback = FakePlayback(song())
        let (model, links, vault, mac) = await pair(playback)
        let state = mac.apply(mac.state(playing: true)).frames
        for frame in state { model.receive(frame, via: .lan) }
        check(await until { model.remote?.playing == true }, "write: the Mac's State arrives while writes work")
        mac.drain(links)

        vault.failSaves(true)
        model.send(.next)
        let pause = mac.apply(HandoffEvent.send(.pause)).frames
        for frame in pause { model.receive(frame, via: .lan) }
        await settle(model)
        check(links.sent.isEmpty, "write: nothing is sent when its checkpoint can't be saved")
        check(playback.applied.isEmpty, "write: nothing received is acted on when its checkpoint can't be saved")

        vault.failSaves(false)
        model.send(.next)
        let resume = mac.apply(HandoffEvent.send(.resume)).frames
        for frame in resume { model.receive(frame, via: .lan) }
        await settle(model)
        check(mac.drain(links).contains("command:next"), "write: sends again once saves work")
        check(playback.applied == [.resume], "write: acts again once saves work")
    }

    /// README: the playback owner checks the generation when it carries out PauseLocal, not
    /// when the core produced it.
    static func pauseLocalChecksTheGenerationWhenItRuns() async {
        for change in [false, true] {
            let playback = FakePlayback(song())
            let (model, links, vault, mac) = await pair(playback)
            model.playOnMac()
            await settle(model)
            mac.drain(links)
            guard let id = mac.effects.first(where: { $0["type"] as? String == "start_from_snapshot" })?["transfer_id"] as? String else {
                check(false, "generation: the Mac gets the snapshot")
                continue
            }
            let ack = mac.apply(HandoffEvent.started(id)).frames
            if change {
                // Another song starts here after the core last heard (its LocalState went
                // out before this frame was opened), while the ack's checkpoint is saved.
                let g = playback.generation
                vault.duringSave { DispatchQueue.main.async { if playback.generation == g { playback.generation += 1 } } }
                // The bump lands on the main queue before the save's completion resumes the job.
                for frame in ack { model.receive(frame, via: .lan) }
                await settle(model)
                vault.duringSave(nil)
                check(playback.pauses == 0, "generation: an ack for an older generation doesn't pause what plays now")
            } else {
                for frame in ack { model.receive(frame, via: .lan) }
                check(await until { playback.pauses == 1 }, "generation: an ack for the current generation pauses it")
            }
        }
        // The executor alone: the effect is produced, then the generation moves on.
        let playback = FakePlayback(song())
        let (model, _, _, _) = await pair(playback)
        let effect = HandoffEffect.pauseLocal(generation: playback.generation)
        playback.generation += 1
        model.handle(effect)
        check(playback.pauses == 0, "generation: PauseLocal for a generation that has since changed does nothing")
        model.handle(.pauseLocal(generation: playback.generation))
        check(playback.pauses == 1, "generation: PauseLocal for the current generation pauses")
    }

    /// Taps before the Mac's State arrives alternate, and only the State settles them.
    static func togglesAlternateUntilStateConfirms() async {
        let playback = FakePlayback(HandoffState.idle(phone))
        let (model, links, _, mac) = await pair(playback)
        for frame in mac.apply(mac.state(playing: true)).frames { model.receive(frame, via: .lan) }
        check(await until { model.remote?.playing == true }, "toggle: the Mac shows playing")
        mac.drain(links)

        model.remoteTogglePlay()
        check(model.remote?.playing == false, "toggle: shows paused at once")
        // A State the Mac sent before it got the Pause.
        for frame in mac.apply(mac.state(playing: true, title: "Mac song (stale)")).frames { model.receive(frame, via: .lan) }
        await settle(model)
        check(model.remote?.playing == false, "toggle: a State from before the Pause doesn't undo it")
        model.remoteTogglePlay()
        model.remoteTogglePlay()
        await settle(model)
        let sent = mac.drain(links).filter { $0.hasPrefix("command:") }
        check(sent == ["command:pause", "command:resume", "command:pause"], "toggle: three taps send Pause, Resume, Pause (sent \(sent))")
        check(model.remote?.playing == false, "toggle: shows the last tap's choice")

        for frame in mac.apply(mac.state(playing: false)).frames { model.receive(frame, via: .lan) }
        await settle(model)
        check(model.remote?.playing == false, "toggle: the Mac's paused State confirms it")
        model.remoteTogglePlay()
        await settle(model)
        check(mac.drain(links).filter { $0.hasPrefix("command:") } == ["command:resume"], "toggle: after confirmation, a tap resumes")
        // The Mac paused by itself instead, after the ask was long enough ago to have arrived.
        model.now = { HandoffClock.nowMs() + HandoffModel.intentGrace + 1 }
        for frame in mac.apply(mac.state(playing: false)).frames { model.receive(frame, via: .lan) }
        await settle(model)
        model.now = HandoffClock.nowMs
        check(model.remote?.playing == false, "toggle: an unanswered ask gives way to the Mac's State")
    }

    /// 200 long songs fit in a State and a Handoff frame.
    static func queueFitsInAFrame() async {
        let long = String(repeating: "Ünïcode title with \"quotes\" / slashes ", count: 8)
        let upcoming = (0..<200).map { i in
            HandoffTrack(video_id: "video\(i)", title: "\(i) \(long)", artists: ["Artist \(long)"], album: "Album \(long)",
                         artwork_url: "https://lh3.googleusercontent.com/\(String(repeating: "a", count: 200))=w544-h544", duration_ms: 200_000)
        }
        let state = song(long, upcoming: upcoming)
        let whole = (try? JSONEncoder().encode(state).count) ?? 0
        check(whole > 64 * 1024, "fit: the whole queue (\(whole) bytes) is over a frame")
        let fitted = state.fitted()
        let size = fitted.coreJSONSize
        check(size <= HandoffState.maxJSONBytes, "fit: trimmed to \(size) core bytes, \(fitted.upcoming.count) of 200 songs")
        check(fitted.upcoming == Array(upcoming.prefix(fitted.upcoming.count)) && fitted.upcoming.count > 10,
              "fit: the queue's tail goes, in order")

        let playback = FakePlayback(state)
        let key = (0..<32).map { _ in UInt8.random(in: 0...255) }
        let mac = Mac(key: key, phone: phone)
        let links = MemoryLinks()
        let model = HandoffModel(local: phone, vault: MemoryVault(.record(HandoffRecord(pairing: pairing(key: key, peer: mac.device), checkpoint: zeroCheckpoint))), links: links)
        model.bind(playback)
        model.setActive(true)
        await settle(model)
        model.playOnMac()
        await settle(model)
        let biggest = links.sent.map(\.count).max() ?? 0
        check(biggest <= 64 * 1024, "fit: the biggest frame is \(biggest) bytes")
        mac.drain(links)
        check(mac.saw("peer_state_changed"), "fit: the Mac opens the State")
        check(mac.saw("start_from_snapshot"), "fit: the Mac opens the Handoff")
    }

    static func unusableRecordAsksToPairAgain() async {
        let vault = MemoryVault(.unusable)
        let model = HandoffModel(local: phone, vault: vault, links: MemoryLinks())
        check(model.paired == nil && model.needsRepair, "vault: a record without its checkpoint asks to pair again")
        check(await until { vault.stored == .nothing }, "vault: and it's cleared")
    }

    static func forgetSurfacesDeleteErrors() async {
        let (model, _, vault, _) = await pair(FakePlayback(song()))
        vault.failClears(true)
        model.forget()
        await settle(model)
        check(model.paired != nil && model.forgetFailed, "forget: a failed delete leaves it paired, and says so")
        if case .record = vault.stored { check(true, "forget: the pairing is still stored") } else { check(false, "forget: the pairing is still stored") }
        vault.failClears(false)
        model.forget()
        await settle(model)
        check(model.paired == nil && !model.forgetFailed && vault.stored == .nothing, "forget: then it's forgotten")
    }

    /// A start moved here is acknowledged only once it's there, and undone if it isn't.
    static func startsAckOnlyWhenThere() async {
        // Gets there: acknowledged, and the Mac pauses.
        do {
            let playback = FakePlayback(HandoffState.idle(phone))
            let (model, links, _, mac) = await pair(playback)
            let push = mac.apply(mac.state(playing: true)).frames + mac.apply(HandoffEvent.push).frames
            for frame in push { model.receive(frame, via: .lan) }
            await settle(model)
            mac.drain(links)
            check(!mac.seen.contains("handoff_started"), "start: no ack while it's on its way")
            playback.ready = true
            check(await until { mac.drain(links); return mac.seen.contains("handoff_started") }, "start: acknowledged once there")
            check(mac.saw("pause_local"), "start: the Mac pauses on the ack")
            check(playback.abandoned.isEmpty, "start: nothing undone")
        }
        // Something else starts here meanwhile, and gets there: not this transfer's ack.
        do {
            let playback = FakePlayback(HandoffState.idle(phone))
            let (model, links, _, mac) = await pair(playback)
            for frame in mac.apply(mac.state(playing: true)).frames + mac.apply(HandoffEvent.push).frames { model.receive(frame, via: .lan) }
            await settle(model)
            let started = playback.generation
            playback.replace()
            playback.ready = true
            check(await until { playback.abandoned == [started] }, "start: replaced before it got there, it's given up")
            await settle(model)
            mac.drain(links)
            check(!mac.seen.contains("handoff_started") && mac.seen.contains("handoff_failed"), "start: and reported failed, not started")
        }
        // Never gets there: undone at the deadline, with no ack, even if it gets there later.
        do {
            let playback = FakePlayback(HandoffState.idle(phone))
            let (model, links, _, mac) = await pair(playback)
            for frame in mac.apply(mac.state(playing: true)).frames + mac.apply(HandoffEvent.push).frames { model.receive(frame, via: .lan) }
            await settle(model)
            let started = playback.generation
            check(await until(12) { playback.abandoned.contains(started) }, "start: undone when the deadline passes")
            playback.ready = true
            await settle(model)
            mac.drain(links)
            check(!mac.seen.contains("handoff_started"), "start: no late ack")
            check(playback.state.playing == false, "start: not left playing")
        }
    }

    /// The Mac paused with a song, while a song here is paused too, stays the player.
    static func pausedMacStaysThePlayer() async {
        let playback = FakePlayback(song(playing: false))
        let (model, _, _, mac) = await pair(playback)
        for frame in mac.apply(mac.state(playing: true)).frames { model.receive(frame, via: .lan) }
        check(await until { model.remoteIsThePlayer }, "paused Mac: the playing Mac is the player over a paused song here")
        for frame in mac.apply(mac.state(playing: false)).frames { model.receive(frame, via: .lan) }
        await settle(model)
        check(model.remoteIsThePlayer && model.remote?.playing == false, "paused Mac: paused, it stays the player")
        model.remoteTogglePlay()
        await settle(model)
        check(model.remote?.playing == true, "paused Mac: and resumes from here")

        // A paused song moved here makes this iPhone the player, though the Mac is paused too.
        do {
            let playback = FakePlayback(HandoffState.idle(phone))
            let (model, links, _, mac) = await pair(playback)
            for frame in mac.apply(mac.state(playing: false)).frames + mac.apply(HandoffEvent.push).frames { model.receive(frame, via: .lan) }
            await settle(model)
            mac.drain(links)
            check(model.remoteIsThePlayer, "paused move here: the Mac is the player until it's moved")
            playback.ready = true
            check(await until { mac.drain(links); return mac.saw("pause_local") }, "paused move here: acknowledged")
            await settle(model)
            check(!model.remoteIsThePlayer, "paused move here: both paused, this iPhone is the player")
            // And back: the Mac starts it paused, and pauses it here.
            model.playOnMac()
            await settle(model)
            mac.drain(links)
            check(!model.remoteIsThePlayer, "paused move to the Mac: this iPhone is the player until it's moved")
            let id = mac.effects.last { $0["type"] as? String == "start_from_snapshot" }?["transfer_id"] as? String ?? ""
            await deliver(mac, model, playing: true, title: "Mac starts before ack")
            check(!model.remoteIsThePlayer, "move to the Mac: target State doesn't take ownership before ack")
            for frame in mac.apply(mac.state(playing: false, title: "Moved song")).frames + mac.apply(HandoffEvent.started(id)).frames {
                model.receive(frame, via: .lan)
            }
            await settle(model)
            check(model.remoteIsThePlayer && model.remote?.playing == false, "paused move to the Mac: both paused, the Mac is the player")
        }
    }

    /// The Mac pushes to an idle phone; returns once the start is under way here.
    static func pushedHere(at nowMs: UInt64 = HandoffClock.nowMs()) async -> (HandoffModel, MemoryLinks, MemoryVault, Mac, FakePlayback) {
        let playback = FakePlayback(HandoffState.idle(phone))
        let (model, links, vault, mac) = await pair(playback)
        for frame in mac.apply(mac.state(playing: true)).frames + mac.apply(HandoffEvent.push, nowMs: nowMs).frames {
            model.receive(frame, via: .lan)
        }
        await settle(model)
        mac.drain(links)
        return (model, links, vault, mac, playback)
    }

    /// With checkpoint writes held across the deadline, the ack either goes out in time or
    /// the start is undone: never neither.
    static func ackAndDeadlineAreOneDecision() async {
        // Ready while another job's write is held: the ack queues behind it, and the
        // send margin passes before its turn, but the Mac still has time to get a failure.
        do {
            let pushedAt = HandoffClock.nowMs()
            let (model, links, vault, mac, playback) = await pushedHere(at: pushedAt)
            let started = playback.generation
            vault.hold()
            model.send(.next)
            check(await until { vault.waitingSaves == 1 }, "deadline: a write is held")
            playback.ready = true
            check(await until { model.hasQueuedStartAcknowledgment }, "deadline: the ack is queued behind the held write")
            let atMargin = pushedAt + 9_550
            model.now = { atMargin }
            check(await until { playback.abandoned.contains(started) }, "deadline: the start is undone while the write is still held")
            vault.release()
            await settle(model)
            model.now = HandoffClock.nowMs
            mac.drain(links, nowMs: atMargin)
            check(mac.seen.contains("handoff_failed") && mac.saw("transfer_failed") && !mac.seen.contains("handoff_started") && !mac.saw("pause_local"), "deadline: missed the margin, so sends failure instead of ack")
            check(playback.state.playing == false && model.problem != nil && model.transfer == nil, "deadline: not left playing, and it says so")
        }
        // The ack's own write is held past the margin, with and without time left for failure.
        for actuallyExpired in [false, true] {
            let pushedAt = HandoffClock.nowMs()
            let (model, links, vault, mac, playback) = await pushedHere(at: pushedAt)
            let started = playback.generation
            guard await holdAck(model, vault, playback) else { return check(false, "deadline: the ack's job is saving") }
            let advanced = pushedAt + (actuallyExpired ? 11_000 : 9_550)
            model.now = { advanced }
            check(await until { playback.abandoned.contains(started) }, "deadline: undone while the ack's write is held")
            vault.release()
            await settle(model)
            model.now = HandoffClock.nowMs
            if actuallyExpired {
                let expired = mac.apply(HandoffEvent.tick, nowMs: advanced)
                check(expired.effects.contains { $0["reason"] as? String == "timeout" }, "deadline: after expiry, the Mac's own timeout settles it")
            }
            mac.drain(links, nowMs: advanced)
            if !actuallyExpired {
                check(mac.seen.contains("handoff_failed") && mac.saw("transfer_failed"), "deadline: held ack save missed the margin, reports failure")
            }
            check(!mac.seen.contains("handoff_started") && !mac.saw("pause_local"), "deadline: the saved ack is never sent")
            check(playback.state.playing == false, "deadline: not left playing")
        }
        // Held, but released in time: acknowledged, and the Mac pauses.
        do {
            let (model, links, vault, mac, playback) = await pushedHere()
            vault.hold()
            playback.ready = true
            check(await until { vault.waitingSaves == 1 }, "deadline: a write is held before the deadline")
            vault.release()
            check(await until { mac.drain(links); return mac.saw("pause_local") }, "deadline: released in time, the ack goes out and the Mac pauses")
            check(playback.abandoned.isEmpty && model.transfer == nil, "deadline: nothing undone")
        }
    }

    /// Hold the ack's save specifically, not the State that precedes it.
    static func holdAck(_ model: HandoffModel, _ vault: MemoryVault, _ playback: FakePlayback) async -> Bool {
        model.publishLocal()
        await settle(model)
        vault.hold()
        playback.ready = true
        let waiting = await until { vault.waitingSaves == 1 }
        if waiting { return true }
        vault.release()
        return false
    }

    static func ackSaveFailuresNeverPauseTheMac() async {
        for replace in [true, false] {
            let (model, links, vault, mac, playback) = await pushedHere()
            guard await holdAck(model, vault, playback) else { return check(false, "ack save: write held") }
            if replace {
                playback.state = song("Replacement")
                playback.replace()
            } else {
                vault.failOneSave()
            }
            vault.release()
            await settle(model)
            mac.drain(links)
            let reason = replace ? "generation replaced" : "save failed"
            check(mac.seen.contains("handoff_failed") && mac.saw("transfer_failed"), "ack save: \(reason), Mac gets failure")
            check(!mac.seen.contains("handoff_started") && !mac.saw("pause_local"), "ack save: \(reason), Mac doesn't pause")
            check(model.transfer == nil && model.problem != nil && playback.state.playing == replace,
                  "ack save: \(reason), undo leaves any replacement alone")
        }
    }

    static func ownershipOnlyChangesOnConfirmedPlayback() async {
        do {
            let playback = FakePlayback(HandoffState.idle(phone))
            let (model, links, _, mac) = await pair(playback)
            await deliver(mac, model, playing: false)
            check(model.remoteIsThePlayer, "ownership: paused Mac is the only player")
            for frame in mac.apply(HandoffEvent.push).frames { model.receive(frame, via: .lan) }
            await settle(model)
            let started = playback.generation
            await deliver(mac, model, playing: false, title: "Mac heartbeat while loading")
            check(model.remoteIsThePlayer && model.transfer == .toHere, "ownership: loading phone doesn't steal a paused Mac's Now Playing")
            playback.ready = false
            check(await until { playback.abandoned.contains(started) }, "ownership: failed transfer undone")
            await settle(model)
            mac.drain(links)
            check(model.remoteIsThePlayer && mac.seen.contains("handoff_failed"), "ownership: failed transfer leaves the Mac selected")
        }
        do {
            let (model, _, _, mac) = await pair(FakePlayback(song(playing: false)))
            await deliver(mac, model, playing: false)
            check(!model.remoteIsThePlayer, "ownership: iPhone owns Now Playing when both start paused")
            model.remoteTogglePlay()
            check(model.remote?.playing == true && !model.remoteIsThePlayer, "ownership: Resume shows without taking over before confirmation")
            model.now = { HandoffClock.nowMs() + HandoffModel.intentGrace + 1 }
            check(await until { model.remote?.playing == false }, "ownership: unconfirmed Resume expires")
            check(!model.remoteIsThePlayer, "ownership: expired Resume leaves the iPhone selected")
            model.now = HandoffClock.nowMs
            model.remoteTogglePlay()
            await deliver(mac, model, playing: true)
            check(model.remoteIsThePlayer, "ownership: confirmed Mac playback changes the player")
        }
    }

    static func takeoverHoldsForSourcePause() async {
        for release in ["pause", "peer loss", "expiry"] {
            let (model, links, vault, mac, playback) = await pushedHere()
            guard await holdAck(model, vault, playback) else { return check(false, "takeover: ack saving") }
            let ackAt = HandoffClock.nowMs()
            model.now = { ackAt }
            let heartbeat = mac.apply(mac.state(playing: true, title: "Mac heartbeat before ack")).frames
            // The audio rendered before the save, but is paused by the time it finishes.
            playback.state.playing = false
            vault.release()
            await settle(model)
            check(model.transfer == nil && !model.remoteIsThePlayer, "takeover: a paused iPhone owns Now Playing once the ack leaves")
            if release != "expiry" { mac.drain(links) }
            for frame in heartbeat { model.receive(frame, via: .lan) }
            await settle(model)
            check(!model.remoteIsThePlayer, "takeover: a stale playing State doesn't take ownership back")
            switch release {
            case "pause":
                await deliver(mac, model, playing: false)
                check(!model.remoteIsThePlayer, "takeover: both paused, iPhone still owns Now Playing")
                await deliver(mac, model, playing: true)
                check(model.remoteIsThePlayer, "takeover: a fresh Mac play edge can own Now Playing")
            case "peer loss":
                for frame in mac.apply(HandoffEvent.bye).frames { model.receive(frame, via: .lan) }
                await settle(model)
                check(model.remote == nil, "takeover: the Mac went away")
                await deliver(mac, model, playing: true)
                check(model.remoteIsThePlayer, "takeover: after peer loss, confirmed Mac playback can own Now Playing")
            default:
                model.now = { ackAt + 3_001 }
                check(await until { model.remoteIsThePlayer }, "takeover: if no pause arrives, confirmed playback wins after three seconds")
            }
        }
    }

    static func pausedTakeoverHoldsForSourcePause() async {
        for queuePauseDuringSave in [false, true] {
            let playback = FakePlayback(HandoffState.idle(phone))
            let (model, links, vault, mac) = await pair(playback)
            await deliver(mac, model, playing: false)
            check(model.remote?.playing == false && model.remoteIsThePlayer, "paused takeover: Mac is confirmed paused and selected")
            for frame in mac.apply(HandoffEvent.push).frames { model.receive(frame, via: .lan) }
            await settle(model)
            guard await holdAck(model, vault, playback) else { return check(false, "paused takeover: ack saving") }
            let ackAt = HandoffClock.nowMs()
            model.now = { ackAt }
            if queuePauseDuringSave {
                for frame in mac.apply(mac.state(playing: false, title: "Paused before ack"), nowMs: ackAt).frames {
                    model.receive(frame, via: .lan)
                }
            }
            // The Mac resumed during the save, but that State won't arrive until after the ack.
            let delayedPlay = mac.apply(mac.state(playing: true), nowMs: ackAt).frames
            vault.release()
            await settle(model)
            mac.drain(links, nowMs: ackAt)
            check(mac.saw("pause_local") && model.transfer == nil && !playback.state.playing && !model.remoteIsThePlayer,
                  "paused takeover: Mac got the ack and the paused iPhone is selected")
            if queuePauseDuringSave {
                check(model.remote?.track?.title == "Paused before ack", "paused takeover: queued pause was processed after ack")
            }
            for frame in delayedPlay { model.receive(frame, via: .lan) }
            await settle(model)
            check(model.remote?.playing == true && !model.remoteIsThePlayer,
                  "paused takeover: delayed pre-ack playing State updates the Mac but doesn't steal Now Playing")
            await deliver(mac, model, playing: false)
            check(model.remote?.playing == false && !model.remoteIsThePlayer,
                  "paused takeover: ack-driven Mac pause leaves Now Playing on iPhone")
            await deliver(mac, model, playing: true)
            check(model.remoteIsThePlayer, "paused takeover: fresh Mac play edge can own Now Playing")
        }
    }

    /// A paused Mac's State, sent like the Mac's own.
    static func deliver(_ mac: Mac, _ model: HandoffModel, playing: Bool, title: String = "Mac song") async {
        for frame in mac.apply(mac.state(playing: playing, title: title)).frames { model.receive(frame, via: .lan) }
        await settle(model)
    }

    static func commands(_ mac: Mac, _ links: MemoryLinks) -> [String] {
        mac.drain(links).filter { $0.hasPrefix("command:") }.map { String($0.dropFirst("command:".count)) }
    }

    /// Only a change in the Mac's play state answers a Pause or Resume; a State that repeats
    /// the value from before the taps settles nothing.
    static func onlyChangesAnswerTaps() async {
        // The review's sequence: Pause, Resume, a stale playing State, the paused State
        // answering the Pause, then a third tap.
        do {
            let (model, links, _, mac) = await pair(FakePlayback(HandoffState.idle(phone)))
            await deliver(mac, model, playing: true)
            mac.drain(links)
            model.remoteTogglePlay()
            model.remoteTogglePlay()
            await deliver(mac, model, playing: true, title: "Mac song (stale)")
            check(model.remote?.playing == true, "intent: a stale playing State shows what was asked")
            await deliver(mac, model, playing: false)
            check(model.remote?.playing == true, "intent: the Pause's answer doesn't settle the Resume after it")
            model.remoteTogglePlay()
            await settle(model)
            let sent = commands(mac, links)
            check(sent == ["pause", "resume", "pause"], "intent: the third tap sends Pause (sent \(sent))")
            await deliver(mac, model, playing: true)
            await deliver(mac, model, playing: false)
            check(model.remote?.playing == false, "intent: settled once every tap is answered")
            model.remoteTogglePlay()
            await settle(model)
            check(commands(mac, links) == ["resume"], "intent: then a tap goes by the Mac's State")
        }
        // The Mac sends only its final State: the intent lingers, then gives way at the grace.
        do {
            let (model, links, _, mac) = await pair(FakePlayback(HandoffState.idle(phone)))
            await deliver(mac, model, playing: true)
            mac.drain(links)
            model.remoteTogglePlay()
            model.remoteTogglePlay()
            model.remoteTogglePlay()
            await deliver(mac, model, playing: false)
            check(model.remote?.playing == false, "coalesced: the final State matches what was asked")
            // The Mac resumes by itself; two taps are still unanswered, so what was asked shows.
            await deliver(mac, model, playing: true, title: "Mac resumed")
            check(model.remote?.playing == false, "coalesced: the intent lingers while taps are unanswered")
            model.now = { HandoffClock.nowMs() + HandoffModel.intentGrace + 1 }
            check(await until { model.remote?.playing == true }, "coalesced: at the grace, the Mac's State shows")
            model.now = HandoffClock.nowMs
            check(model.remote?.track?.title == "Mac resumed", "coalesced: its own State, not a guess")
            await settle(model)
            check(commands(mac, links) == ["pause", "resume", "pause"], "coalesced: no command beyond the taps")
        }
        // A pause on the Mac itself, mid-intent, settles it to the Mac's State.
        do {
            let (model, links, _, mac) = await pair(FakePlayback(HandoffState.idle(phone)))
            await deliver(mac, model, playing: true)
            mac.drain(links)
            model.remoteTogglePlay()
            check(model.remote?.playing == false, "local edge: shows Pause asked")
            await deliver(mac, model, playing: true, title: "Mac next song")
            check(model.remote?.playing == false, "local edge: a playing State like the one before isn't an answer")
            await deliver(mac, model, playing: false, title: "Mac paused itself")
            check(model.remote?.playing == false && model.remote?.track?.title == "Mac paused itself", "local edge: the Mac's own pause shows")
            await deliver(mac, model, playing: true, title: "Mac resumed itself")
            check(model.remote?.playing == true, "local edge: it settled the intent, so the Mac's next State shows as it is")
            model.remoteTogglePlay()
            await settle(model)
            check(commands(mac, links) == ["pause", "pause"], "local edge: and a tap pauses it")
        }
        // Unanswered by the grace: the Mac's State shows, and taps go by it.
        do {
            let (model, links, _, mac) = await pair(FakePlayback(HandoffState.idle(phone)))
            await deliver(mac, model, playing: true)
            mac.drain(links)
            model.remoteTogglePlay()
            check(model.remote?.playing == false, "grace: shows Pause asked")
            model.now = { HandoffClock.nowMs() + HandoffModel.intentGrace + 1 }
            check(await until { model.remote?.playing == true }, "grace: unanswered, the Mac's State shows again")
            model.now = HandoffClock.nowMs
            model.remoteTogglePlay()
            await settle(model)
            check(commands(mac, links) == ["pause", "pause"], "grace: and the next tap pauses")
        }
    }

    /// 200 songs without albums or artwork: the core writes those as null, so the trim
    /// measures the core's JSON, not Swift's.
    /// The first artist's id goes with the song and the queue, iPhone to Mac and back,
    /// through the core at both ends.
    static func artistIDsGoBothWays() async {
        let next = HandoffTrack(video_id: "phonevideo2", title: "Next", artists: ["Diplo"], album: nil, artwork_url: nil, duration_ms: 1_000,
                                artist_id: "UCdiplo")
        var state = song(upcoming: [next])
        state.track?.artist_id = "UCwgX_dLqGYna_7Fm8ecf4Ng"
        let playback = FakePlayback(state)
        let (model, links, _, mac) = await pair(playback)
        mac.drain(links)
        check(mac.peer?.track?.artist_id == "UCwgX_dLqGYna_7Fm8ecf4Ng" && mac.peer?.upcoming.first?.artist_id == "UCdiplo",
              "artist ids: the Mac reads the iPhone's song's and queue's (\(String(describing: mac.peer?.track?.artist_id)))")
        for frame in mac.apply(mac.state(playing: true, artistID: "UCmac", upcoming: [next])).frames { model.receive(frame, via: .lan) }
        await settle(model)
        check(model.remote?.track?.artist_id == "UCmac" && model.remote?.upcoming.first?.artist_id == "UCdiplo",
              "artist ids: the iPhone reads the Mac's song's and queue's")
        for frame in mac.apply(mac.state(playing: true, artistID: "../not an id")).frames { model.receive(frame, via: .lan) }
        await settle(model)
        check(model.remote?.track != nil && model.remote?.track?.artist_id == nil, "artist ids: one that isn't an id isn't read")
    }

    /// A song's credit goes across as shown, both ways, and its first artist's name beside
    /// it; one without the name reads without it.
    static func firstArtistsGoBothWays() async {
        let credits = ["Diplo & DJ Fresh", "Simon & Garfunkel feat. Straße"]
        let next = HandoffTrack(video_id: "phonevideo2", title: "Next", artists: [credits[1]], album: nil, artwork_url: nil, duration_ms: 1_000)
        var state = song(upcoming: [next])
        state.track = HandoffTrack(video_id: "phonevideo1", title: "Phone song", artists: [credits[0]], album: nil, artwork_url: nil, duration_ms: 180_000,
                                   first_artist: "Diplo")
        let playback = FakePlayback(state)
        let (model, links, _, mac) = await pair(playback)
        mac.drain(links)
        check(mac.peer?.track?.artists == [credits[0]] && mac.peer?.track?.first_artist == "Diplo"
              && mac.peer?.upcoming.first?.artists == [credits[1]] && mac.peer?.upcoming.first?.first_artist == nil,
              "first artists: the Mac reads the iPhone's credits as shown, and the name sent (\(String(describing: mac.peer?.track)))")
        for frame in mac.apply(mac.state(playing: true, artists: ["Diplo & DJ Fresh"], firstArtist: "Diplo", upcoming: [next])).frames { model.receive(frame, via: .lan) }
        await settle(model)
        check(model.remote?.track?.artists == ["Diplo & DJ Fresh"] && model.remote?.track?.first_artist == "Diplo" && model.remote?.upcoming.first?.first_artist == nil,
              "first artists: the iPhone reads the Mac's")
    }

    /// A song from a peer from before artist ids, without the field, reads as one without
    /// an id, in Swift and in the core; one sent with it reads in a Track without the field.
    static func oldSongsWithoutArtistIDsRead() {
        let old = Data(#"{"video_id":"v1","title":"T","artists":["A"],"album":null,"artwork_url":null,"duration_ms":0}"#.utf8)
        let track = try? JSONDecoder().decode(HandoffTrack.self, from: old)
        check(track != nil && track?.artist_id == nil && track?.artistID == nil, "old song: reads without an artist id")
        var state = song()
        state.track = track
        check(state.coreJSONSize < .max, "old song: the core reads its State")
        struct OldTrack: Decodable { let video_id: String; let title: String; let artists: [String]; let album: String?; let artwork_url: String?; let duration_ms: UInt64 }
        let sent = try? JSONEncoder().encode(HandoffTrack(video_id: "v1", title: "T", artists: [], album: nil, artwork_url: nil, duration_ms: 0, artist_id: "UCx"))
        check(sent.flatMap { try? JSONDecoder().decode(OldTrack.self, from: $0) } != nil, "old song: an older peer reads a song with an id")
        let none = try? JSONEncoder().encode(HandoffTrack(video_id: "v1", title: "T", artists: [], album: nil, artwork_url: nil, duration_ms: 0))
        check(none.map { !String(decoding: $0, as: UTF8.self).contains("artist_id") } == true, "old song: no id, no field")
        // An id that isn't a string is ignored, not the song or its State lost.
        for odd in ["42", "{\"id\":\"UCx\"}", "[\"UCx\"]", "true", "null"] {
            let json = Data((#"{"video_id":"v1","title":"T","artists":["A"],"album":null,"artwork_url":null,"duration_ms":0,"artist_id":"# + odd + "}").utf8)
            let read = try? JSONDecoder().decode(HandoffTrack.self, from: json)
            check(read?.video_id == "v1" && read?.artist_id == nil, "odd id \(odd): the song reads, without an id")
        }
        var sentState = try! JSONSerialization.jsonObject(with: JSONEncoder().encode(song(upcoming: [song().track!]))) as! [String: Any]
        var current = sentState["track"] as! [String: Any], next = (sentState["upcoming"] as! [[String: Any]])[0]
        current["artist_id"] = 42
        next["artist_id"] = ["UCx"]
        sentState["track"] = current
        sentState["upcoming"] = [next]
        let readState = try? JSONDecoder().decode(HandoffState.self, from: JSONSerialization.data(withJSONObject: sentState))
        check(readState?.track?.video_id == "phonevideo1" && readState?.track?.artist_id == nil && readState?.upcoming.count == 1
              && readState?.upcoming.first?.artist_id == nil, "odd id: the State reads, its songs without ids")
        let good = Data(#"{"video_id":"v1","title":"T","artists":["A"],"album":null,"artwork_url":null,"duration_ms":0,"artist_id":"UCx"}"#.utf8)
        check((try? JSONDecoder().decode(HandoffTrack.self, from: good))?.artistID == "UCx", "an id still reads")
        // A first artist's name the same: read if it's a string with something in it, and
        // sent only when there is one, which an older peer ignores.
        for odd in ["42", "{\"name\":\"A\"}", "[\"A\"]", "true", "null", "\"\"", "\"  \""] {
            let json = Data((#"{"video_id":"v1","title":"T","artists":["A & B"],"album":null,"artwork_url":null,"duration_ms":0,"first_artist":"# + odd + "}").utf8)
            let read = try? JSONDecoder().decode(HandoffTrack.self, from: json)
            check(read?.video_id == "v1" && read?.first_artist == nil, "odd first artist \(odd): the song reads, without one")
        }
        let named = Data(#"{"video_id":"v1","title":"T","artists":["A & B"],"album":null,"artwork_url":null,"duration_ms":0,"first_artist":"A"}"#.utf8)
        check((try? JSONDecoder().decode(HandoffTrack.self, from: named))?.first_artist == "A", "a first artist reads")
        let withName = try? JSONEncoder().encode(HandoffTrack(video_id: "v1", title: "T", artists: ["A & B"], album: nil, artwork_url: nil, duration_ms: 0, first_artist: "A"))
        check(withName.flatMap { try? JSONDecoder().decode(OldTrack.self, from: $0) }?.artists == ["A & B"], "an older peer reads a song with a first artist, its credit as is")
        check(none.map { !String(decoding: $0, as: UTF8.self).contains("first_artist") } == true, "no first artist, no field")
    }

    static func station(live: Bool, behindMs: UInt64?, playing: Bool = true) -> HandoffState {
        var state = HandoffState.idle(HandoffDevice(id: "", name: "", kind: "iphone"))
        state.idle = false
        state.playing = playing
        state.radio = HandoffRadio(station_id: "https://stream.example/live", station_name: "Kiosk", live: live, behind_ms: behindMs)
        return state
    }

    /// How far behind live a station plays goes across both ways, and only a jump in it is
    /// sent again: not the wobble as its audio comes in. One from an older peer, without
    /// it, reads as plain radio.
    static func distanceFromLiveGoesBothWays() async {
        let playback = FakePlayback(station(live: false, behindMs: 95_000))
        let (model, links, _, mac) = await pair(playback)
        mac.drain(links)
        check(mac.peer?.radio?.live == false && mac.peer?.radio?.behind_ms == 95_000,
              "behind live: the Mac reads how far (\(String(describing: mac.peer?.radio)))")
        playback.state = station(live: false, behindMs: 96_200)
        model.publishLocal()
        await settle(model)
        check(!mac.drain(links).contains("state"), "behind live: a wobble isn't sent again")
        playback.state = station(live: false, behindMs: 30_000)
        model.publishLocal()
        await settle(model)
        mac.drain(links)
        check(mac.peer?.radio?.behind_ms == 30_000, "behind live: a rewind is")
        playback.state = station(live: true, behindMs: 4_000)
        model.publishLocal()
        await settle(model)
        mac.drain(links)
        check(mac.peer?.radio?.live == true && mac.peer?.radio?.behind_ms == nil, "behind live: live goes as live, without a distance")

        var macStation = station(live: false, behindMs: 125_000)
        macStation.device = mac.device
        macStation.sent_at_ms = HandoffClock.nowMs()
        for frame in mac.apply(HandoffEvent.localState(macStation, generation: mac.generation)).frames { model.receive(frame, via: .lan) }
        await settle(model)
        check(model.remote?.radio?.behindLive == 125_000, "behind live: the iPhone reads the Mac's")
        var paused = macStation
        paused.playing = false
        paused.sent_at_ms = 1_000
        check(macStation.behind(at: macStation.sent_at_ms + 60_000) == 125_000 && paused.behind(at: 61_000) == 185_000,
              "behind live: playing keeps its distance, paused falls further behind")

        let old = Data(#"{"station_id":"https://stream.example/live","station_name":"Kiosk","live":false}"#.utf8)
        let read = try? JSONDecoder().decode(HandoffRadio.self, from: old)
        check(read != nil && read?.behind_ms == nil && read?.behindLive == nil, "behind live: an older peer's station reads without it")
        let none = try? JSONEncoder().encode(HandoffRadio(station_id: "s", station_name: "K", live: true))
        check(none.map { !String(decoding: $0, as: UTF8.self).contains("behind_ms") } == true, "behind live: none, no field")
        check(HandoffRadio(station_id: "s", station_name: "K", live: true, behind_ms: 5_000).behindLive == nil,
              "behind live: live says nothing of a distance")
    }

    static func queueWithNullsFitsInAFrame() async {
        let title = String(repeating: "Song title that runs long ", count: 9)
        let upcoming = (0..<200).map { i in
            HandoffTrack(video_id: "video\(i)", title: "\(i) \(title)", artists: ["Artist"], album: nil, artwork_url: nil, duration_ms: 200_000)
        }
        let state = song(upcoming: upcoming)
        let swift = (try? JSONEncoder().encode(state).count) ?? 0
        check(state.coreJSONSize > swift, "nulls: the core's JSON (\(state.coreJSONSize)) is bigger than Swift's (\(swift))")
        let fitted = state.fitted()
        check(fitted.coreJSONSize <= HandoffState.maxJSONBytes && fitted.upcoming.count < 200 && fitted.upcoming.count > 100,
              "nulls: trimmed to \(fitted.coreJSONSize) core bytes, \(fitted.upcoming.count) of 200 songs")
        var one = fitted
        one.upcoming.append(upcoming[fitted.upcoming.count])
        check(one.coreJSONSize > HandoffState.maxJSONBytes, "nulls: one more song wouldn't fit")

        let playback = FakePlayback(state)
        let (model, links, _, mac) = await pair(playback)
        // This tests frame size, not a transfer timing out while the host is busy.
        let at = HandoffClock.nowMs()
        model.now = { at }
        model.playOnMac()
        await settle(model)
        let biggest = links.sent.map(\.count).max() ?? 0
        check(biggest <= 64 * 1024 && biggest > 50_000, "nulls: the Handoff seals, \(biggest) bytes")
        mac.drain(links, nowMs: at)
        check(mac.saw("start_from_snapshot"), "nulls: the Mac opens the Handoff")
    }
}
