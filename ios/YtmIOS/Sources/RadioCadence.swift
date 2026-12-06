import Foundation

/// When "What's this song?", switched on, asks Shazam next: the Mac's `Cadence`. At once
/// when switched on (or on a new station), every 30 s while songs keep being named, backing
/// off to 60 s and then 2 min after nothing is named twice running (talk, a mix, music it
/// doesn't know), and only while the station plays. Never before Shazam said it may be
/// asked again, whatever else moves the next ask. Times are seconds on a steady clock.
struct RadioCadence {
    enum Asked: Equatable {
        /// A song, new or already heard.
        case named
        /// Nothing named: no match, silence, or no answer.
        case nothing
        /// Shazam asked to be left alone until then.
        case busy(until: Double)
    }

    /// Often enough to catch each new song, and well inside what Shazam's endpoint allows
    /// (it says when it's asked too often, and is then left alone as long as it says).
    static let every = 30.0
    static let most = 120.0
    /// After a seek, a moment for it to settle (a drag seeks many times) before asking.
    static let afterSeek = 2.0

    private(set) var due: Double
    /// Asks running that named nothing.
    private var misses = 0
    /// Shazam asked to be left alone until then; kept across switching on and stations.
    private(set) var busy: Double?

    /// Switched on (or a new station) at `now`, with Shazam's wait, if it set one.
    init(now: Double, busy: Double? = nil) {
        due = now
        self.busy = busy.flatMap { $0 > now ? $0 : nil }
    }

    /// When it asks next: when due, and not before Shazam's wait is over.
    var next: Double { max(due, busy ?? due) }

    /// Whether to ask now: due, and the station is to be heard (not paused or stopped).
    func ready(now: Double, playing: Bool) -> Bool { playing && now >= next }

    /// Shazam asked to be left alone until `until` (this ask's answer, or a stale one's).
    mutating func wait(until: Double) { busy = max(busy ?? until, until) }

    /// The playhead moved somewhere else: what's there is asked about soon, from the
    /// shortest wait.
    mutating func moved(now: Double) {
        misses = 0
        due = now + Self.afterSeek
    }

    mutating func asked(now: Double, _ outcome: Asked) {
        misses = outcome == .nothing ? misses + 1 : 0
        // One miss is often only the DJ talking: it backs off from the second.
        due = now + min(Self.most, Self.every * Double(1 << min(2, max(0, misses - 1))))
        if case .busy(let until) = outcome { wait(until: until) }
    }
}

/// Which ask is song capture's own: each takes a ticket, and a seek, a pause, a stop, a new
/// station or switching off makes every ticket out stale. Only the ticket's own ask may say
/// what it found, save it, end the capture under way, or set when it asks next.
struct RadioCaptureTickets {
    private var current: UInt64 = 0

    /// An ask begins: its ticket.
    mutating func take() -> UInt64 {
        current &+= 1
        return current
    }

    /// Whatever ask is out no longer counts.
    mutating func void() { current &+= 1 }

    func owns(_ ticket: UInt64) -> Bool { ticket == current }
}
