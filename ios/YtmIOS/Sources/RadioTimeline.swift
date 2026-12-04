import Foundation

/// Where the rewind bars draw the playhead and the ends of what's held, steadied: the Mac's
/// `timeline`. The readings come in steps (the live edge as each chunk or HLS segment
/// arrives, the playhead as each buffer starts), so the bars' ends and knob hopped. Each is
/// drawn from a steady clock instead: it runs a second a second while it moves, eases
/// toward the readings, and never goes back while it moves. Only a seek, a new station, or a
/// reading far from it moves it at once. Live pins the playhead to the live end.
struct RadioTimeline {
    struct Shown: Equatable {
        /// The oldest moment held, the live end and the playhead, in ms since the epoch.
        let from: Int64
        let live: Int64
        let position: Int64
        /// Live: the playhead is pinned to the live end.
        let pinned: Bool

        /// Where `ms` is along a bar of what's held, from 0 at its oldest to 1 live.
        func ratio(_ ms: Int64) -> Double {
            min(1, max(0, Double(ms - from) / Double(max(1, live - from))))
        }
    }

    /// One steadied value.
    struct Steady {
        /// A reading this far off is a real move, not a step.
        static let jumpMs = 10_000.0
        /// How quickly a moving value eases toward its readings, and a still one settles.
        static let easeS = 2.0
        static let settleS = 0.25

        private var last: (value: Double, at: Double)?

        mutating func follow(_ reading: Int64, now: Double, moving: Bool) -> Int64 {
            let reading = Double(reading)
            var value = reading
            if let last {
                let dt = max(0, now - last.at)
                let ahead = moving ? last.value + dt * 1_000 : last.value
                let err = reading - ahead
                if abs(err) <= Self.jumpMs {
                    let eased = ahead + err * (1 - exp(-dt / (moving ? Self.easeS : Self.settleS)))
                    value = moving ? max(eased, last.value) : eased
                }
            }
            last = (value, now)
            return Int64(value.rounded())
        }

        mutating func set(_ value: Int64, now: Double) { last = (Double(value), now) }
        var value: Int64? { last.map { Int64($0.value.rounded()) } }
    }

    private var from = Steady()
    private var live = Steady()
    private var position = Steady()
    /// A seek since the last reading: to there, or (`nil`) live.
    private var jumped: Int64??

    /// A seek: the playhead goes to `at` at once (or, for live, to the next reading).
    mutating func jump(to at: Int64?) { jumped = .some(at) }

    /// What to draw at `now` (seconds on a steady clock). `coming`: the stream still comes
    /// in; `moving`: playback plays.
    mutating func show(range: ClosedRange<Int64>, position reading: Int64?, pinned: Bool, coming: Bool, moving: Bool,
                       holdsMs: Int64, now: Double) -> Shown {
        let full = range.upperBound - range.lowerBound >= holdsMs - 2_000
        let liveAt = live.follow(range.upperBound, now: now, moving: coming)
        let fromAt = min(liveAt, from.follow(range.lowerBound, now: now, moving: coming && full))
        switch jumped {
        case .some(.some(let at)): position.set(at, now: now)
        case .some(.none): position = Steady()
        case .none: break
        }
        jumped = nil
        let at: Int64
        if pinned {
            // Followed to the live end, so it eases off it rather than hopping when it unpins.
            position.set(liveAt, now: now)
            at = liveAt
        } else if let reading {
            at = min(liveAt, max(fromAt, position.follow(reading, now: now, moving: moving)))
        } else {
            at = min(liveAt, max(fromAt, position.value ?? liveAt))
        }
        return Shown(from: fromAt, live: liveAt, position: at, pinned: pinned)
    }
}
