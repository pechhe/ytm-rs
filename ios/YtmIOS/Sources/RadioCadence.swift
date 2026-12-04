import Foundation

/// When "What's this song?", switched on, asks Shazam next: the Mac's `Cadence`. At once
/// when switched on (or on a new station), every 30 s while songs keep being named, backing
/// off to 60 s and then 2 min after nothing is named twice running (talk, a mix, music it
/// doesn't know), and only while the station plays. Times are seconds on a steady clock.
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

    init(now: Double) { due = now }

    /// Whether to ask now: due, and the station is to be heard (not paused or stopped).
    func ready(now: Double, playing: Bool) -> Bool { playing && now >= due }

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
        if case .busy(let until) = outcome { due = max(due, until) }
    }
}
