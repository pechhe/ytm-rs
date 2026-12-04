import dnssd
import Foundation
import Network
import os

// The two ways to the Mac: its LAN server, found by Bonjour (`/pair` for pairing, `/link`
// for frames), and the relay. Every frame goes over both; the codec drops the copy that
// arrives second. Never log a relay URL, token, room or pairing message.

/// One WebSocket: binary frames, text pings. A redirect is refused, so the bearer token
/// only ever goes to the URL it was configured for.
final class HandoffSocket: NSObject, URLSessionWebSocketDelegate, @unchecked Sendable {
    var onOpen: (() -> Void)?
    var onBinary: ((Data) -> Void)?
    var onText: ((String) -> Void)?
    var onClose: (() -> Void)?

    private var session: URLSession?
    private var task: URLSessionWebSocketTask?
    private var keepalive: Timer?
    private(set) var isOpen = false
    private let maxBytes: Int

    init(url: URL, bearer: String? = nil, maxBytes: Int) {
        self.maxBytes = maxBytes
        super.init()
        var request = URLRequest(url: url, timeoutInterval: 10)
        if let bearer { request.setValue("Bearer \(bearer)", forHTTPHeaderField: "Authorization") }
        let config = URLSessionConfiguration.ephemeral
        config.waitsForConnectivity = false
        let session = URLSession(configuration: config, delegate: self, delegateQueue: .main)
        let task = session.webSocketTask(with: request)
        task.maximumMessageSize = maxBytes
        self.session = session
        self.task = task
        task.resume()
        receive()
    }

    func send(_ data: Data) {
        guard isOpen else { return }
        task?.send(.data(data)) { [weak self] error in
            if error != nil { DispatchQueue.main.async { self?.close() } }
        }
    }

    func send(text: String) {
        task?.send(.string(text)) { [weak self] error in
            if error != nil { DispatchQueue.main.async { self?.close() } }
        }
    }

    func close() {
        guard session != nil else { return }
        keepalive?.invalidate()
        keepalive = nil
        task?.cancel(with: .goingAway, reason: nil)
        session?.invalidateAndCancel()
        task = nil
        session = nil
        isOpen = false
        let closed = onClose
        onClose = nil
        onOpen = nil
        onBinary = nil
        onText = nil
        closed?()
    }

    private func receive() {
        task?.receive { [weak self] result in
            DispatchQueue.main.async {
                guard let self, self.task != nil else { return }
                switch result {
                case .success(.data(let data)):
                    if data.count <= self.maxBytes { self.onBinary?(data) }
                    self.receive()
                case .success(.string(let text)):
                    if text != "pong" { self.onText?(text) }
                    self.receive()
                case .success:
                    self.receive()
                case .failure:
                    self.close()
                }
            }
        }
    }

    func urlSession(_ session: URLSession, webSocketTask: URLSessionWebSocketTask, didOpenWithProtocol protocol: String?) {
        isOpen = true
        // The relay answers a text ping without waking its room; the Mac answers it too.
        keepalive = Timer.scheduledTimer(withTimeInterval: 25, repeats: true) { [weak self] _ in self?.send(text: "ping") }
        onOpen?()
    }

    func urlSession(_ session: URLSession, webSocketTask: URLSessionWebSocketTask, didCloseWith closeCode: URLSessionWebSocketTask.CloseCode, reason: Data?) {
        close()
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        close()
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) {
        completionHandler(nil)
    }
}

/// A Mac running Peach Music on this network.
struct HandoffService: Identifiable, Equatable {
    let name: String
    /// The Mac's device ID, from its TXT record.
    let deviceID: String?
    let endpoint: NWEndpoint
    var id: String { "\(name)|\(deviceID ?? "")" }
}

/// Peach Music Macs on the local network.
@MainActor
final class HandoffBrowser {
    static let serviceType = "_peach-handoff._tcp"
    var onChange: (([HandoffService]) -> Void)?
    private(set) var services: [HandoffService] = []
    private var browser: NWBrowser?

    func start() {
        guard browser == nil else { return }
        let browser = NWBrowser(for: .bonjourWithTXTRecord(type: Self.serviceType, domain: nil), using: .tcp)
        browser.browseResultsChangedHandler = { [weak self] results, _ in
            let found = results.compactMap { result -> HandoffService? in
                guard case let .service(name, _, _, _) = result.endpoint else { return nil }
                var id: String?
                if case let .bonjour(txt) = result.metadata { id = txt["id"] }
                return HandoffService(name: name, deviceID: id, endpoint: result.endpoint)
            }
            Task { @MainActor in
                guard let self else { return }
                self.services = found.sorted { $0.name < $1.name }
                self.onChange?(self.services)
            }
        }
        browser.stateUpdateHandler = { [weak self] state in
            if case .failed = state {
                Task { @MainActor in self?.restart() }
            }
        }
        browser.start(queue: .main)
        self.browser = browser
    }

    func stop() {
        browser?.cancel()
        browser = nil
        services = []
        onChange?([])
    }

    private func restart() {
        stop()
        start()
    }

    /// The service's `ws://host.local:port`, from its SRV record. URLSession then looks the
    /// host up itself: resolving the service to an address through Network.framework fails
    /// outright when the Mac's responder denies an IPv6 address. A Mac that has only just
    /// appeared can miss its first lookup, so this tries twice.
    static func resolve(_ endpoint: NWEndpoint) async -> URL? {
        guard case let .service(name, type, domain, _) = endpoint else { return nil }
        if let url = await ServiceResolver.url(name: name, type: type, domain: domain) { return url }
        try? await Task.sleep(for: .seconds(1))
        return await ServiceResolver.url(name: name, type: type, domain: domain)
    }
}

/// One DNS-SD resolve of a service to its host and port.
private final class ServiceResolver: @unchecked Sendable {
    private var ref: DNSServiceRef?
    private var continuation: CheckedContinuation<URL?, Never>?

    @MainActor
    static func url(name: String, type: String, domain: String) async -> URL? {
        let resolver = ServiceResolver()
        return await withCheckedContinuation { continuation in
            resolver.continuation = continuation
            let context = Unmanaged.passRetained(resolver).toOpaque()
            let status = DNSServiceResolve(&resolver.ref, 0, 0, name, type, domain, { _, _, _, error, _, host, port, _, _, context in
                guard let context else { return }
                let resolver = Unmanaged<ServiceResolver>.fromOpaque(context).takeUnretainedValue()
                var url: URL?
                if error == kDNSServiceErr_NoError, let host {
                    var name = String(cString: host)
                    if name.hasSuffix(".") { name.removeLast() }
                    var components = URLComponents()
                    components.scheme = "ws"
                    components.host = name
                    components.port = Int(UInt16(bigEndian: port))
                    url = components.url
                }
                resolver.finish(url)
            }, context)
            guard status == kDNSServiceErr_NoError, let ref = resolver.ref else {
                Unmanaged<ServiceResolver>.fromOpaque(context).release()
                resolver.ref = nil
                return resolver.finish(nil, released: true)
            }
            DNSServiceSetDispatchQueue(ref, .main)
            DispatchQueue.main.asyncAfter(deadline: .now() + 5) { resolver.finish(nil) }
        }
    }

    /// Runs on the main queue: the resolve's callbacks and its timeout both do.
    private func finish(_ url: URL?, released: Bool = false) {
        guard let continuation else { return }
        self.continuation = nil
        if let ref { DNSServiceRefDeallocate(ref) }
        ref = nil
        if !released { Unmanaged.passUnretained(self).release() }
        continuation.resume(returning: url)
    }
}

/// The links a pairing's frames travel over.
@MainActor
protocol HandoffLinking: AnyObject {
    var onFrame: ((Data, HandoffTransport) -> Void)? { get set }
    /// A link came up (announce on it) or went down.
    var onChange: ((HandoffTransport?) -> Void)? { get set }
    var lanUp: Bool { get }
    var relayUp: Bool { get }
    func start(peerID: String, relay: HandoffPairingInfo.Relay?, roomID: String?)
    func stop()
    func send(_ frame: Data)
}

/// The LAN link to the paired Mac, while Bonjour finds it, and the relay, while there's a
/// configuration for it. Each reconnects with backoff while started.
@MainActor
final class HandoffLinks: HandoffLinking {
    var onFrame: ((Data, HandoffTransport) -> Void)?
    var onChange: ((HandoffTransport?) -> Void)?
    private let browser = HandoffBrowser()
    private var lan: HandoffSocket?
    private var relay: HandoffSocket?
    private var peerID: String?
    private var relayURL: URL?
    private var relayToken: String?
    private var lanBackoff = Backoff()
    private var relayBackoff = Backoff()
    private var lanRetry: Task<Void, Never>?
    private var relayRetry: Task<Void, Never>?
    private var resolving = false
    private var running = false
    /// Bumped by `stop`, so a lookup or retry from before it can't touch the new links.
    private var generation = 0

    static let maxFrameBytes = 64 * 1024

    var lanUp: Bool { lan?.isOpen == true }
    var relayUp: Bool { relay?.isOpen == true }

    func start(peerID: String, relay: HandoffPairingInfo.Relay?, roomID: String?) {
        self.peerID = peerID
        if let relay, let roomID, let origin = URL(string: relay.url), origin.scheme == "wss" {
            relayURL = origin.appendingPathComponent("r").appendingPathComponent(roomID)
            relayToken = relay.access_token
        } else {
            relayURL = nil
            relayToken = nil
        }
        guard !running else {
            connectLAN()
            connectRelay()
            return
        }
        running = true
        browser.onChange = { [weak self] _ in self?.connectLAN() }
        browser.start()
        connectRelay()
    }

    func stop() {
        running = false
        generation += 1
        resolving = false
        lanRetry?.cancel()
        relayRetry?.cancel()
        lanRetry = nil
        relayRetry = nil
        lanBackoff.reset()
        relayBackoff.reset()
        browser.onChange = nil
        browser.stop()
        let (l, r) = (lan, relay)
        lan = nil
        relay = nil
        l?.close()
        r?.close()
        onChange?(nil)
    }

    func send(_ frame: Data) {
        lan?.send(frame)
        relay?.send(frame)
    }

    private func connectLAN() {
        guard running, lan == nil, !resolving, lanRetry == nil,
              let service = browser.services.first(where: { $0.deviceID != nil && $0.deviceID == peerID }) else { return }
        resolving = true
        let generation = generation
        Task {
            let base = await HandoffBrowser.resolve(service.endpoint)
            guard generation == self.generation else { return }
            resolving = false
            guard running, lan == nil else { return }
            guard let base else { return scheduleLAN() }
            open(.lan, HandoffSocket(url: base.appendingPathComponent("link"), maxBytes: Self.maxFrameBytes))
        }
    }

    private func connectRelay() {
        guard running, relay == nil, relayRetry == nil, let relayURL, let relayToken else { return }
        open(.relay, HandoffSocket(url: relayURL, bearer: relayToken, maxBytes: Self.maxFrameBytes))
    }

    private func open(_ transport: HandoffTransport, _ socket: HandoffSocket) {
        switch transport {
        case .lan: lan = socket
        case .relay: relay = socket
        }
        socket.onBinary = { [weak self] data in self?.onFrame?(data, transport) }
        socket.onOpen = { [weak self] in
            switch transport {
            case .lan: self?.lanBackoff.reset()
            case .relay: self?.relayBackoff.reset()
            }
            self?.onChange?(transport)
        }
        socket.onClose = { [weak self, weak socket] in
            guard let self else { return }
            switch transport {
            case .lan where self.lan === socket:
                self.lan = nil
                self.scheduleLAN()
            case .relay where self.relay === socket:
                self.relay = nil
                self.scheduleRelay()
            default: return
            }
            self.onChange?(nil)
        }
    }

    private func scheduleLAN() {
        guard running else { return }
        let delay = lanBackoff.next()
        lanRetry = Task { [weak self] in
            try? await Task.sleep(for: delay)
            guard !Task.isCancelled else { return }
            self?.lanRetry = nil
            self?.connectLAN()
        }
    }

    private func scheduleRelay() {
        guard running else { return }
        let delay = relayBackoff.next()
        relayRetry = Task { [weak self] in
            try? await Task.sleep(for: delay)
            guard !Task.isCancelled else { return }
            self?.relayRetry = nil
            self?.connectRelay()
        }
    }
}

/// 1 s doubling to a minute, with jitter so the Mac and phone don't retry in step.
struct Backoff {
    private var attempt = 0
    mutating func reset() { attempt = 0 }
    mutating func next() -> Duration {
        let base = min(60.0, pow(2.0, Double(attempt)))
        attempt = min(attempt + 1, 6)
        return .milliseconds(Int(base * 1_000 * Double.random(in: 0.8...1.2)))
    }
}

/// Pairing over the Mac's `/pair`: Join, Offer, Proof, then Accepted or Rejected.
enum HandoffPairing {
    enum Outcome {
        case paired(pairing: Data, checkpoint: Data)
        case wrongCode
        case failed
    }

    /// Where an attempt got to, for the log: never a message, PIN or key.
    private static let log = Logger(subsystem: "com.henrypetch.ytmrs", category: "handoff")

    @MainActor
    static func run(service: HandoffService, local: HandoffDevice, code: String) async -> Outcome {
        guard let base = await HandoffBrowser.resolve(service.endpoint) else {
            log.notice("pair: the Mac's address didn't resolve")
            return .failed
        }
        guard let joiner = HandoffJoiner(local: local, code: code, nowMs: HandoffClock.nowMs()) else { return .failed }
        let socket = HandoffSocket(url: base.appendingPathComponent("pair"), maxBytes: 4096)
        defer { socket.close() }
        return await withCheckedContinuation { continuation in
            var finished = false
            var step = "before the connection opened"
            func finish(_ outcome: Outcome, _ why: String) {
                guard !finished else { return }
                finished = true
                log.notice("pair: \(why, privacy: .public)")
                continuation.resume(returning: outcome)
            }
            socket.onOpen = {
                step = "after Join, before Offer"
                socket.send(text: String(decoding: joiner.join, as: UTF8.self))
            }
            socket.onText = { text in
                guard let update = joiner.receive(Data(text.utf8), nowMs: HandoffClock.nowMs()) else {
                    return finish(.failed, "the Mac's reply didn't verify (\(step))")
                }
                if let outbound = update.outbound {
                    step = "after Proof, before Accepted"
                    socket.send(text: String(decoding: outbound, as: UTF8.self))
                }
                if let pairing = update.pairing {
                    // A pairing always comes with the checkpoint it starts from; without one it can't be used.
                    if let checkpoint = update.checkpoint {
                        finish(.paired(pairing: pairing, checkpoint: checkpoint), "paired")
                    } else {
                        finish(.failed, "paired without a checkpoint")
                    }
                } else if update.error == "wrong_code" {
                    finish(.wrongCode, "the code didn't match")
                } else if let error = update.error {
                    finish(.failed, "the Mac refused (\(error))")
                }
            }
            socket.onClose = { finish(.failed, "the Mac closed the connection \(step)") }
            DispatchQueue.main.asyncAfter(deadline: .now() + 30) { finish(.failed, "timed out \(step)") }
        }
    }
}

enum HandoffClock {
    static func nowMs() -> UInt64 { UInt64(max(0, Date().timeIntervalSince1970 * 1_000)) }
}
