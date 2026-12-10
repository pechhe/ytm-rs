import Foundation
import YtmCoreC

// Swift faces of the handoff core (crates/ytm-core/src/handoff/README.md). Pairing and
// checkpoint JSON stay opaque bytes here: they are stored and passed back whole, so a
// change to their shape never needs a change in the app. Never log either: the pairing
// holds the key and relay token.

struct HandoffDevice: Codable, Equatable {
    let id: String
    let name: String
    let kind: String
}

struct HandoffTrack: Codable, Equatable {
    let video_id: String
    let title: String
    let artists: [String]
    let album: String?
    let artwork_url: String?
    let duration_ms: UInt64
    /// The first credited artist's page (`UC…`), if the sender knows it. Optional on the
    /// wire: an older peer neither sends nor reads it, and the core drops one that isn't an id.
    var artist_id: String? = nil
    /// The first credited artist's name, if the sender knows it: `artists` is the credit as
    /// shown, which can name several in one ("Diplo & DJ Fresh"). Optional on the wire, as
    /// `artist_id`.
    var first_artist: String? = nil

    /// `artist_id`, if it's an id: as the core's, 1–64 letters, digits, `_` and `-`.
    var artistID: String? {
        artist_id.flatMap { id in (1...64).contains(id.utf8.count) && id.utf8.allSatisfy { b in
            (b >= 0x30 && b <= 0x39) || (b >= 0x41 && b <= 0x5A) || (b >= 0x61 && b <= 0x7A) || b == 0x5F || b == 0x2D } ? id : nil }
    }
}

extension HandoffTrack {
    private enum CodingKeys: String, CodingKey {
        case video_id, title, artists, album, artwork_url, duration_ms, artist_id, first_artist
    }

    /// As synthesized, but an `artist_id` or `first_artist` that isn't a string (a number,
    /// say) reads as none rather than losing the State, as the core reads it, as does an
    /// empty name.
    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.init(video_id: try c.decode(String.self, forKey: .video_id), title: try c.decode(String.self, forKey: .title),
                  artists: try c.decode([String].self, forKey: .artists), album: try c.decodeIfPresent(String.self, forKey: .album),
                  artwork_url: try c.decodeIfPresent(String.self, forKey: .artwork_url), duration_ms: try c.decode(UInt64.self, forKey: .duration_ms),
                  artist_id: (try? c.decodeIfPresent(String.self, forKey: .artist_id)) ?? nil,
                  first_artist: ((try? c.decodeIfPresent(String.self, forKey: .first_artist)) ?? nil)
                      .flatMap { $0.trimmingCharacters(in: .whitespaces).isEmpty ? nil : $0 })
    }
}

struct HandoffRadio: Codable, Equatable {
    let station_id: String
    let station_name: String
    let live: Bool
    /// The station's logo's address, if the sender has one. Optional on the wire: an older
    /// peer neither sends nor reads it.
    var logo: String? = nil
    /// How far behind live the sender plays, in ms as of the State's `sent_at_ms`, while it
    /// isn't live and knows. Optional on the wire, as `logo`. Read it through `behindLive`.
    var behind_ms: UInt64? = nil

    /// `logo`, if it's one to fetch.
    var logoURL: String? { Self.fetchable(logo) }

    /// How far behind live, if it isn't live and the sender said: as the core's
    /// `Radio::behind_live`, never with `live`, and never nothing at all.
    var behindLive: UInt64? { live ? nil : behind_ms.flatMap { $0 > 0 ? $0 : nil } }

    /// A logo's address, if it's one to fetch and send: a web address of at most 2048
    /// bytes, as the core's `handoff::logo_url`. The core leaves any other out of what it
    /// seals too, so a huge one never costs the whole State.
    static func fetchable(_ logo: String?) -> String? {
        logo.flatMap { l in l.utf8.count <= 2048 && (l.hasPrefix("https://") || l.hasPrefix("http://")) ? l : nil }
    }
}

struct HandoffState: Codable, Equatable {
    var device: HandoffDevice
    var playing: Bool
    var position_ms: UInt64
    var sent_at_ms: UInt64
    var duration_ms: UInt64
    var track: HandoffTrack?
    var upcoming: [HandoffTrack]
    var current_index: UInt32?
    var context_name: String?
    var `repeat`: String
    var shuffle: Bool
    var dj_mode: Bool
    var radio: HandoffRadio?
    var idle: Bool

    static func idle(_ device: HandoffDevice) -> HandoffState {
        HandoffState(device: device, playing: false, position_ms: 0, sent_at_ms: 0, duration_ms: 0, track: nil,
                     upcoming: [], current_index: nil, context_name: nil, repeat: "off", shuffle: false,
                     dj_mode: false, radio: nil, idle: true)
    }

    /// The core's own extrapolation: a playing song moves on, radio (which has no position)
    /// and paused media don't.
    func position(at nowMs: UInt64) -> UInt64 {
        let moving = playing && !idle && radio == nil
        let position = position_ms + (moving ? nowMs.subtractingClamped(sent_at_ms) : 0)
        return duration_ms == 0 ? position : min(position, duration_ms)
    }

    /// How far behind live the station is at `nowMs`, as the core's `State::behind_at`:
    /// playing, it keeps its distance; paused, live moves on without it.
    func behind(at nowMs: UInt64) -> UInt64? {
        guard let behind = radio?.behindLive else { return nil }
        return playing ? behind : behind + nowMs.subtractingClamped(sent_at_ms)
    }
}

extension HandoffState {
    /// The core's JSON one State may take. A frame is at most 64 KiB, sealed with its
    /// header, tag and envelope, and a State also travels inside a Handoff; this leaves
    /// over 5 KiB for those (they take under 400 bytes).
    static let maxJSONBytes = 60_000

    /// The size of the JSON the core seals for this State. Not Swift's: the core writes
    /// absent fields as null, so a queue of songs without albums is bigger there.
    var coreJSONSize: Int {
        guard let json = try? JSONEncoder().encode(self) else { return .max }
        let size = withCJSON(json, ytm_core_handoff_state_size_json)
        return size < 0 ? .max : Int(size)
    }

    /// This State within `budget` bytes of the core's JSON: songs dropped from the end of
    /// `upcoming` first, then, if the current song alone is too big, its text clipped.
    func fitted(budget: Int = maxJSONBytes) -> HandoffState {
        var out = self
        out.upcoming = []
        if out.coreJSONSize > budget, var track = out.track {
            track = HandoffTrack(video_id: track.video_id, title: Self.clip(track.title), artists: track.artists.prefix(3).map { Self.clip($0) },
                                 album: track.album.map { Self.clip($0) }, artwork_url: track.artwork_url.flatMap { $0.utf8.count <= 1_024 ? $0 : nil },
                                 duration_ms: track.duration_ms, artist_id: track.artistID)
            out.track = track
            out.context_name = out.context_name.map { Self.clip($0) }
        }
        // The most songs from the front of the queue that fit, measured whole each time.
        let queue = Array(upcoming.prefix(200))
        var fits = 0, over = queue.count + 1
        while over - fits > 1 {
            let middle = (fits + over) / 2
            out.upcoming = Array(queue.prefix(middle))
            if out.coreJSONSize <= budget { fits = middle } else { over = middle }
        }
        out.upcoming = Array(queue.prefix(fits))
        return out
    }

    private static func clip(_ text: String, bytes: Int = 512) -> String {
        var out = ""
        var used = 0
        for c in text {
            used += c.utf8.count
            if used > bytes { break }
            out.append(c)
        }
        return out
    }
}

private extension UInt64 {
    func subtractingClamped(_ other: UInt64) -> UInt64 { self > other ? self - other : 0 }
}

/// Remote controls. There is no toggle on the wire: the sender works out Pause or Resume
/// from the State it knows.
enum HandoffCommand: Equatable {
    case pause, resume, next, prev
    case seekTo(UInt64)
    case pullRequest
    case playTrack(HandoffTrack)
    case queueNext(HandoffTrack)
    case queueLast(HandoffTrack)

    var json: String {
        switch self {
        case .pause: #"{"type":"pause"}"#
        case .resume: #"{"type":"resume"}"#
        case .next: #"{"type":"next"}"#
        case .prev: #"{"type":"prev"}"#
        case .seekTo(let ms): #"{"type":"seek_to","data":\#(ms)}"#
        case .pullRequest: #"{"type":"pull_request"}"#
        case .playTrack(let t): Self.trackCommandJSON("play_track", t)
        case .queueNext(let t): Self.trackCommandJSON("queue_next", t)
        case .queueLast(let t): Self.trackCommandJSON("queue_last", t)
        }
    }

    private static func trackCommandJSON(_ type: String, _ track: HandoffTrack) -> String {
        guard let trackData = try? JSONEncoder().encode(track),
              let trackStr = String(data: trackData, encoding: .utf8)
        else { return #"{"type":"pause"}"# }
        return "{\"type\":\"\(type)\",\"data\":{\"track\":\(trackStr)}}"
    }

    init?(json: [String: Any]) {
        func decodeTrack(_ data: Any?) -> HandoffTrack? {
            guard let dict = data as? [String: Any],
                  let raw = dict["track"],
                  let bytes = try? JSONSerialization.data(withJSONObject: raw)
            else { return nil }
            return try? JSONDecoder().decode(HandoffTrack.self, from: bytes)
        }
        switch json["type"] as? String {
        case "pause": self = .pause
        case "resume": self = .resume
        case "next": self = .next
        case "prev": self = .prev
        case "seek_to":
            guard let ms = (json["data"] as? NSNumber)?.uint64Value else { return nil }
            self = .seekTo(ms)
        case "play_track":
            guard let t = decodeTrack(json["data"]) else { return nil }
            self = .playTrack(t)
        case "queue_next":
            guard let t = decodeTrack(json["data"]) else { return nil }
            self = .queueNext(t)
        case "queue_last":
            guard let t = decodeTrack(json["data"]) else { return nil }
            self = .queueLast(t)
        default: return nil
        }
    }
}

extension HandoffTrack {
    init(from dto: TrackRecordDTO) {
        self.init(
            video_id: String(dto.video_id.prefix(64)),
            title: String(dto.title.prefix(256)),
            artists: dto.artist.isEmpty ? [] : [String(dto.artist.prefix(128))],
            album: dto.album.map { String($0.prefix(128)) },
            artwork_url: dto.art_url.flatMap { $0.count <= 512 ? $0 : nil },
            duration_ms: UInt64(max(0, dto.duration_secs ?? 0)) * 1000,
            artist_id: dto.artist_id,
            first_artist: dto.first_artist
        )
    }

    func toTrackRecord() -> TrackRecordDTO {
        HandoffQueue.record(self)
    }
}

enum HandoffEffect {
    case apply(HandoffCommand)
    case start(snapshot: HandoffState, transferID: String, deadlineMs: UInt64)
    case pauseLocal(generation: UInt64)
    case peerState(HandoffState)
    case peerGone
    case applyLibraryDelta(String)
    case transferFailed(transferID: String, reason: String)

    init?(json: [String: Any]) {
        let data = json["data"]
        func decode<T: Decodable>(_ type: T.Type, _ value: Any?) -> T? {
            guard let value, let bytes = try? JSONSerialization.data(withJSONObject: value) else { return nil }
            return try? JSONDecoder().decode(type, from: bytes)
        }
        switch json["type"] as? String {
        case "apply_command":
            // Includes commands this build doesn't know (an older or newer peer): ignored.
            guard let command = (data as? [String: Any]).flatMap(HandoffCommand.init(json:)) else { return nil }
            self = .apply(command)
        case "start_from_snapshot":
            guard let d = data as? [String: Any], let snapshot = decode(HandoffState.self, d["snapshot"]),
                  let id = d["transfer_id"] as? String, let deadline = (d["deadline_ms"] as? NSNumber)?.uint64Value else { return nil }
            self = .start(snapshot: snapshot, transferID: id, deadlineMs: deadline)
        case "pause_local":
            guard let g = ((data as? [String: Any])?["playback_generation"] as? NSNumber)?.uint64Value else { return nil }
            self = .pauseLocal(generation: g)
        case "peer_state_changed":
            guard let state = decode(HandoffState.self, data) else { return nil }
            self = .peerState(state)
        case "peer_gone": self = .peerGone
        case "apply_library_delta":
            guard let json = data as? String else { return nil }
            self = .applyLibraryDelta(json)
        case "transfer_failed":
            guard let d = data as? [String: Any], let id = d["transfer_id"] as? String else { return nil }
            self = .transferFailed(transferID: id, reason: d["reason"] as? String ?? "")
        default: return nil
        }
    }
}

enum HandoffTransport: String {
    case lan, relay
}

/// What the stored pairing says about the Mac; the key stays in the opaque JSON.
struct HandoffPairingInfo: Decodable {
    struct Relay: Decodable {
        let url: String
        let access_token: String
    }
    let peer_device_id: String
    let peer_name: String
    let relay: Relay?
}

private func takeJSON(_ pointer: UnsafeMutablePointer<CChar>?) -> Data? {
    guard let pointer else { return nil }
    defer { ytm_core_free_string(pointer) }
    return Data(bytes: pointer, count: strlen(pointer))
}

private func withCJSON<T>(_ data: Data, _ body: (UnsafePointer<CChar>) -> T) -> T {
    var bytes = [CChar](repeating: 0, count: data.count + 1)
    data.withUnsafeBytes { raw in
        for (i, b) in raw.enumerated() { bytes[i] = CChar(bitPattern: b) }
    }
    defer { for i in bytes.indices { bytes[i] = 0 } }
    return bytes.withUnsafeBufferPointer { body($0.baseAddress!) }
}

private func object(_ parts: [(String, Data)]) -> Data {
    var out = Data("{".utf8)
    for (i, (key, value)) in parts.enumerated() {
        if i > 0 { out.append(contentsOf: Array(",".utf8)) }
        out.append(contentsOf: Array("\"\(key)\":".utf8))
        out.append(value)
    }
    out.append(contentsOf: Array("}".utf8))
    return out
}

private func encoded<T: Encodable>(_ value: T) -> Data {
    (try? JSONEncoder().encode(value)) ?? Data("null".utf8)
}

/// The iPhone's half of a LAN pairing: it sends Join first, then answers each Mac message.
final class HandoffJoiner {
    struct Update {
        let outbound: Data?
        let pairing: Data?
        /// Stored with the pairing, atomically, and the only checkpoint a new pairing starts from.
        let checkpoint: Data?
        let error: String?
    }

    private let raw: OpaquePointer
    let join: Data

    init?(local: HandoffDevice, code: String, nowMs: UInt64) {
        var out: UnsafeMutablePointer<CChar>?
        let input = object([("local", encoded(local)), ("code", encoded(code))])
        guard let raw = withCJSON(input, { ytm_core_handoff_join_json($0, nowMs, &out) }),
              let join = takeJSON(out) else { return nil }
        self.raw = raw
        self.join = join
    }

    deinit { ytm_core_handoff_joiner_free(raw) }

    /// The result holds plaintext secrets: keep `pairing` for the vault and send only `outbound`.
    func receive(_ message: Data, nowMs: UInt64) -> Update? {
        guard let json = takeJSON(withCJSON(message, { ytm_core_handoff_pairing_receive_json(raw, $0, nowMs) })),
              let dict = try? JSONSerialization.jsonObject(with: json) as? [String: Any] else { return nil }
        func field(_ key: String) -> Data? {
            guard let value = dict[key], !(value is NSNull) else { return nil }
            return try? JSONSerialization.data(withJSONObject: value)
        }
        return Update(outbound: field("outbound"), pairing: field("pairing"), checkpoint: field("initial_checkpoint"),
                      error: dict["error"] as? String)
    }
}

/// Seals and opens frames for one pairing, over both links. Its checkpoint must be saved
/// after every seal or open, before the bytes go out or the message is acted on.
final class HandoffCodec {
    private let raw: OpaquePointer

    init?(local: HandoffDevice, pairing: Data, checkpoint: Data) {
        let input = object([("local", encoded(local)), ("pairing", pairing), ("checkpoint", checkpoint)])
        guard let raw = withCJSON(input, ytm_core_handoff_codec_new_json) else { return nil }
        self.raw = raw
    }

    deinit { ytm_core_handoff_codec_free(raw) }

    /// A binary frame for the links.
    func seal(_ message: Data, nowMs: UInt64) -> Data? {
        guard let json = takeJSON(withCJSON(message, { ytm_core_handoff_seal_json(raw, $0, nowMs) })),
              let base64 = try? JSONDecoder().decode(String.self, from: json) else { return nil }
        return Data(base64Encoded: base64)
    }

    /// The message, or nil to drop the frame (stale, replayed, superseded, another room's).
    func open(_ frame: Data, nowMs: UInt64) -> Data? {
        takeJSON(withCJSON(encoded(frame.base64EncodedString()), { ytm_core_handoff_open_json(raw, $0, nowMs) }))
    }

    var checkpoint: Data? { takeJSON(ytm_core_handoff_checkpoint_json(raw)) }
}

/// The playback rules for the pairing. Messages pass through as opaque JSON.
final class HandoffSession {
    struct Update {
        var outbound: [Data] = []
        var effects: [HandoffEffect] = []
    }

    struct Peer {
        let present: Bool
        let state: HandoffState?
        let positionMs: UInt64?
        let transport: HandoffTransport?
    }

    private let raw: OpaquePointer

    init?(local: HandoffDevice, pairing: Data) {
        let input = object([("local", encoded(local)), ("pairing", pairing)])
        guard let raw = withCJSON(input, ytm_core_handoff_session_new_json) else { return nil }
        self.raw = raw
    }

    deinit { ytm_core_handoff_session_free(raw) }

    func apply(_ event: Data, nowMs: UInt64) -> Update? {
        guard let json = takeJSON(withCJSON(event, { ytm_core_handoff_session_apply_json(raw, $0, nowMs) })),
              let dict = try? JSONSerialization.jsonObject(with: json) as? [String: Any] else { return nil }
        var update = Update()
        for message in dict["outbound"] as? [Any] ?? [] {
            if let data = try? JSONSerialization.data(withJSONObject: message) { update.outbound.append(data) }
        }
        update.effects = (dict["effects"] as? [[String: Any]] ?? []).compactMap(HandoffEffect.init(json:))
        return update
    }

    func peer(nowMs: UInt64) -> Peer? {
        guard let json = takeJSON(ytm_core_handoff_peer_json(raw, nowMs)),
              let dict = try? JSONSerialization.jsonObject(with: json) as? [String: Any] else { return nil }
        let state = (dict["state"]).flatMap { value -> HandoffState? in
            guard !(value is NSNull), let bytes = try? JSONSerialization.data(withJSONObject: value) else { return nil }
            return try? JSONDecoder().decode(HandoffState.self, from: bytes)
        }
        return Peer(present: dict["present"] as? Bool ?? false, state: state,
                    positionMs: (dict["position_ms"] as? NSNumber)?.uint64Value,
                    transport: (dict["last_transport"] as? String).flatMap(HandoffTransport.init(rawValue:)))
    }

    static func roomID(pairing: Data) -> String? {
        guard let json = takeJSON(withCJSON(pairing, ytm_core_handoff_room_id_json)) else { return nil }
        return try? JSONDecoder().decode(String.self, from: json)
    }
}

/// Session inputs, built as JSON around opaque messages.
enum HandoffEvent {
    static let announce = Data(#"{"type":"announce"}"#.utf8)
    static let tick = Data(#"{"type":"tick"}"#.utf8)
    static let bye = Data(#"{"type":"bye"}"#.utf8)
    static let push = Data(#"{"type":"push"}"#.utf8)

    static func localState(_ state: HandoffState, generation: UInt64) -> Data {
        object([("type", encoded("local_state")),
                ("data", object([("state", encoded(state)), ("playback_generation", Data(String(generation).utf8))]))])
    }

    static func inbound(_ message: Data, via transport: HandoffTransport) -> Data {
        object([("type", encoded("inbound")), ("data", object([("message", message), ("transport", encoded(transport.rawValue))]))])
    }

    static func send(_ command: HandoffCommand) -> Data {
        object([("type", encoded("send_command")), ("data", Data(command.json.utf8))])
    }

    static func sendLibraryDelta(_ json: String) -> Data {
        object([("type", encoded("send_library_delta")), ("data", encoded(json))])
    }

    static func started(_ transferID: String) -> Data {
        object([("type", encoded("started")), ("data", transfer(transferID))])
    }

    /// The frame payload for Started, staged before committing the event to the session.
    static func stagedStarted(_ transferID: String) -> Data {
        object([("type", encoded("handoff_started")), ("data", transfer(transferID))])
    }

    private static func transfer(_ id: String) -> Data {
        object([("transfer_id", encoded(id))])
    }

    static func startFailed(_ transferID: String, reason: String) -> Data {
        object([("type", encoded("start_failed")), ("data", object([("transfer_id", encoded(transferID)), ("reason", encoded(reason))]))])
    }
}
