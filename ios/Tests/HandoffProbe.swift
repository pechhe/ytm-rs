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
    private var failingClears = false
    /// Runs inside each save, on the vault's queue.
    private var onSave: (@Sendable () -> Void)?

    init(_ held: HandoffStored) { self.held = held }

    var stored: HandoffStored { lock.withLock { held } }
    func failSaves(_ on: Bool) { lock.withLock { failingSaves = on } }
    func failClears(_ on: Bool) { lock.withLock { failingClears = on } }
    func duringSave(_ work: (@Sendable () -> Void)?) { lock.withLock { onSave = work } }

    func load() throws -> HandoffStored { stored }

    func save(_ record: HandoffRecord) throws {
        let (fail, work) = lock.withLock { (failingSaves, onSave) }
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
    func apply(_ event: Data) -> (frames: [Data], effects: [[String: Any]]) {
        guard let update = rawApply(event) else { return ([], []) }
        let frames = update.outbound.compactMap { codec.seal($0, nowMs: HandoffClock.nowMs()) }
        return (frames, update.effects)
    }

    /// Every message the iPhone has sent, by type ("command:pause" for commands), and every
    /// effect they had here.
    var seen: [String] = []
    var effects: [[String: Any]] = []

    /// Opens what the iPhone sent since last time and hands it to the session; returns
    /// those messages' types.
    @discardableResult
    func drain(_ links: MemoryLinks) -> [String] {
        var types: [String] = []
        for frame in links.take() {
            guard let message = codec.open(frame, nowMs: HandoffClock.nowMs()),
                  let dict = try? JSONSerialization.jsonObject(with: message) as? [String: Any] else { continue }
            if dict["type"] as? String == "command", let command = dict["data"] as? [String: Any] {
                types.append("command:\(command["type"] as? String ?? "?")")
            } else {
                types.append(dict["type"] as? String ?? "?")
            }
            effects += apply(HandoffEvent.inbound(message, via: .lan)).effects
        }
        seen += types
        return types
    }

    func saw(_ effect: String) -> Bool { effects.contains { $0["type"] as? String == effect } }

    func state(playing: Bool, title: String = "Mac song") -> Data {
        var state = HandoffState.idle(device)
        state.idle = false
        state.playing = playing
        state.position_ms = 30_000
        state.sent_at_ms = HandoffClock.nowMs()
        state.duration_ms = 200_000
        state.track = HandoffTrack(video_id: "macvideo01", title: title, artists: ["Mac Artist"], album: nil, artwork_url: nil, duration_ms: 200_000)
        return HandoffEvent.localState(state, generation: generation)
    }

    private func rawApply(_ event: Data) -> (outbound: [Data], effects: [[String: Any]])? {
        // The session's raw effects: the iPhone's HandoffEffect only parses what the iPhone acts on.
        guard let update = session.apply(event, nowMs: HandoffClock.nowMs()) else { return nil }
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

    /// Lets queued jobs (and their vault writes) finish.
    static func settle() async { try? await Task.sleep(for: .milliseconds(300)) }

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
        await settle()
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
        await settle()
        check(links.sent.isEmpty, "write: nothing is sent when its checkpoint can't be saved")
        check(playback.applied.isEmpty, "write: nothing received is acted on when its checkpoint can't be saved")

        vault.failSaves(false)
        model.send(.next)
        let resume = mac.apply(HandoffEvent.send(.resume)).frames
        for frame in resume { model.receive(frame, via: .lan) }
        await settle()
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
            await settle()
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
                await settle()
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
        await settle()
        check(model.remote?.playing == false, "toggle: a State from before the Pause doesn't undo it")
        model.remoteTogglePlay()
        model.remoteTogglePlay()
        await settle()
        let sent = mac.drain(links).filter { $0.hasPrefix("command:") }
        check(sent == ["command:pause", "command:resume", "command:pause"], "toggle: three taps send Pause, Resume, Pause (sent \(sent))")
        check(model.remote?.playing == false, "toggle: shows the last tap's choice")

        for frame in mac.apply(mac.state(playing: false)).frames { model.receive(frame, via: .lan) }
        await settle()
        check(model.remote?.playing == false, "toggle: the Mac's paused State confirms it")
        model.remoteTogglePlay()
        await settle()
        check(mac.drain(links).filter { $0.hasPrefix("command:") } == ["command:resume"], "toggle: after confirmation, a tap resumes")
        // The Mac paused by itself instead, after the ask was long enough ago to have arrived.
        model.now = { HandoffClock.nowMs() + HandoffModel.intentGrace + 1 }
        for frame in mac.apply(mac.state(playing: false)).frames { model.receive(frame, via: .lan) }
        await settle()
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
        let size = (try? JSONEncoder().encode(fitted).count) ?? .max
        check(size <= HandoffState.maxJSONBytes, "fit: trimmed to \(size) bytes, \(fitted.upcoming.count) of 200 songs")
        check(fitted.upcoming == Array(upcoming.prefix(fitted.upcoming.count)) && fitted.upcoming.count > 10,
              "fit: the queue's tail goes, in order")

        let playback = FakePlayback(state)
        let key = (0..<32).map { _ in UInt8.random(in: 0...255) }
        let mac = Mac(key: key, phone: phone)
        let links = MemoryLinks()
        let model = HandoffModel(local: phone, vault: MemoryVault(.record(HandoffRecord(pairing: pairing(key: key, peer: mac.device), checkpoint: zeroCheckpoint))), links: links)
        model.bind(playback)
        model.setActive(true)
        await settle()
        model.playOnMac()
        await settle()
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
        await settle()
        check(model.paired != nil && model.forgetFailed, "forget: a failed delete leaves it paired, and says so")
        if case .record = vault.stored { check(true, "forget: the pairing is still stored") } else { check(false, "forget: the pairing is still stored") }
        vault.failClears(false)
        model.forget()
        await settle()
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
            await settle()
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
            await settle()
            let started = playback.generation
            playback.replace()
            playback.ready = true
            check(await until { playback.abandoned == [started] }, "start: replaced before it got there, it's given up")
            await settle()
            mac.drain(links)
            check(!mac.seen.contains("handoff_started") && mac.seen.contains("handoff_failed"), "start: and reported failed, not started")
        }
        // Never gets there: undone at the deadline, with no ack, even if it gets there later.
        do {
            let playback = FakePlayback(HandoffState.idle(phone))
            let (model, links, _, mac) = await pair(playback)
            for frame in mac.apply(mac.state(playing: true)).frames + mac.apply(HandoffEvent.push).frames { model.receive(frame, via: .lan) }
            await settle()
            let started = playback.generation
            check(await until(12) { playback.abandoned.contains(started) }, "start: undone when the deadline passes")
            playback.ready = true
            await settle()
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
        await settle()
        check(model.remoteIsThePlayer && model.remote?.playing == false, "paused Mac: paused, it stays the player")
        model.remoteTogglePlay()
        await settle()
        check(model.remote?.playing == true, "paused Mac: and resumes from here")
    }
}
