import Foundation

/// Where the rewind bars draw the playhead and the ends of what's held, steadied: the Mac's
/// `timeline`. The readings come in steps (the live edge as each chunk or HLS segment
/// arrives, the playhead as each buffer starts), so the bars' ends and knob hopped. Each is
/// drawn from a steady clock instead: it runs a second a second while it moves, eases
/// toward the readings, and never goes back while it moves. Only a seek, a new station, or a
/// reading far from it moves it at once. Live pins the playhead to the live end; paused, it
/// stays where it was drawn.
struct RadioTimeline {
    struct Shown: Equatable {
        /// The oldest moment held, the live end and the playhead, in ms since the epoch.
        let from: Int64
        let live: Int64
        let position: Int64
        /// Live: the playhead is pinned to the live end.
        let pinned: Bool
        /// It moved at once this time (a seek, going live, a new station, or a reading far
        /// off): drawn there without animating the way.
        let jumped: Bool

        /// Where `ms` is along a bar of what's held, from 0 at its oldest to 1 live: the
        /// player card's mapping.
        func ratio(_ ms: Int64) -> Double { RadioTimeline.along(from, live, ms) }

        /// How far before the live end `ms` is: On Air's and the Tape's one mapping, three
        /// hours back from the steadied live end, for the playhead, what's held, the songs and
        /// the clock alike. It only shrinks for the playhead as it plays.
        func ago(_ ms: Int64) -> Int64 { live - ms }
    }

    /// One steadied value.
    struct Steady {
        /// A reading this far off is a real move, not a step.
        static let jumpMs = 10_000.0
        /// How quickly a moving value eases toward its readings, and a still one settles.
        static let easeS = 2.0
        static let settleS = 0.25
        /// A moving reading that hasn't changed for this long isn't taken to have run on
        /// further: longer than an HLS station's segments.
        static let runsOnS = 8.0

        private var last: (value: Double, at: Double)?
        /// The last reading, and when it was first read.
        private var read: (value: Int64, at: Double)?

        /// The value to draw at `now` from `reading`, and whether it was taken at once.
        mutating func follow(_ reading: Int64, now: Double, moving: Bool) -> (Int64, jumped: Bool) {
            var since = 0.0
            if let read, read.value == reading { since = now - read.at } else { read = (reading, now) }
            // Moving, a reading that steps (each chunk, each segment) has run on since it was
            // read: eased toward where it'll be by now, it doesn't sway with each step.
            let reading = Double(reading) + (moving ? min(Self.runsOnS, max(0, since)) * 1_000 : 0)
            var value = reading
            var jumped = true
            if let last {
                let dt = max(0, now - last.at)
                let ahead = moving ? last.value + dt * 1_000 : last.value
                let err = reading - ahead
                if abs(err) <= Self.jumpMs {
                    let eased = ahead + err * (1 - exp(-dt / (moving ? Self.easeS : Self.settleS)))
                    value = moving ? max(eased, last.value) : eased
                    jumped = false
                }
            }
            last = (value, now)
            return (Int64(value.rounded()), jumped)
        }

        /// Where it is now, with no reading to go by: as it was, run on if it moves.
        mutating func coast(now: Double, moving: Bool) -> Int64? {
            guard let last else { return nil }
            let value = moving ? last.value + max(0, now - last.at) * 1_000 : last.value
            self.last = (value, now)
            return Int64(value.rounded())
        }

        mutating func set(_ value: Int64, now: Double) { last = (Double(value), now) }
    }

    /// A seek the output hasn't shown it reached is drawn there until a reading is within
    /// this of it, or this long has passed.
    static let confirmMs: Int64 = 1_500
    static let confirmS = 2.0

    /// Where `ms` is along a bar from `from` at 0 to `live` at 1.
    static func along(_ from: Int64, _ live: Int64, _ ms: Int64) -> Double {
        min(1, max(0, Double(ms - from) / Double(max(1, live - from))))
    }

    private var from = Steady()
    private var live = Steady()
    private var position = Steady()
    /// A seek to there, or (`nil`) live, and since when it's been drawn (`nil` until it is).
    private var seek: (to: Int64?, since: Double?)?
    /// Where the playhead was last time along both kinds of bar, while it played behind
    /// live: what's held (`ratio`) and the last three hours (how far behind live it was). It
    /// doesn't go back from there on either.
    private var knob: (ratio: Double, behind: Int64)?
    private var started = false

    /// A seek: the playhead goes to `at` (or live) at once, and is drawn there until the
    /// output shows it got there.
    mutating func jump(to at: Int64?) { seek = (at, nil) }

    /// What to draw at `now` (seconds on a steady clock). `pinned`: live; `coming`: the
    /// stream still comes in; `moving`: playback plays.
    mutating func show(range: ClosedRange<Int64>, position reading: Int64?, pinned live: Bool, coming: Bool, moving: Bool,
                       holdsMs: Int64, now: Double) -> Shown {
        let full = range.upperBound - range.lowerBound >= holdsMs - 2_000
        let liveAt = self.live.follow(range.upperBound, now: now, moving: coming).0
        let fromAt = min(liveAt, from.follow(range.lowerBound, now: now, moving: coming && full).0)
        var jumped = !started
        started = true
        var fresh = false
        if let s = seek, s.since == nil {
            seek = (s.to, now)
            fresh = true
            jumped = true
            position.set(s.to ?? liveAt, now: now)
        }
        // Paused, it isn't live, however near it stopped.
        let liveNow = live && moving
        var at: Int64
        var pinned = false
        if let s = seek {
            // Not there yet: where it was asked to go, run on as it plays, until the output
            // shows it's there (the readings till then are the old playhead's).
            let there: Bool
            if let to = s.to {
                at = position.coast(now: now, moving: moving) ?? to
                there = reading.map { abs($0 - at) <= Self.confirmMs } ?? false
            } else {
                position.set(liveAt, now: now)
                at = liveAt
                pinned = true
                there = liveNow
            }
            if there {
                seek = nil
            } else if now - (s.since ?? now) >= Self.confirmS, let reading {
                // It never got there (refused, or paused before it did): what's read is what's
                // heard, from here on. (Nothing read yet, it waits for a reading.)
                seek = nil
                fresh = true
                jumped = true
                position.set(reading, now: now)
                at = reading
                pinned = false
            }
        } else if liveNow {
            // Followed to the live end, so it eases off it rather than hopping when it unpins.
            position.set(liveAt, now: now)
            at = liveAt
            pinned = true
        } else if !moving {
            // Paused: it stays where it was drawn, neither run on nor eased back to the
            // reading; only a reading far from it (a seek from elsewhere) moves it.
            if let v = position.coast(now: now, moving: false) {
                at = v
                if let reading, Double(abs(reading - v)) > Steady.jumpMs {
                    position.set(reading, now: now)
                    at = reading
                    jumped = true
                }
            } else if let reading {
                position.set(reading, now: now)
                at = reading
            } else {
                at = liveAt
            }
        } else if let reading {
            let (v, far) = position.follow(reading, now: now, moving: true)
            at = v
            jumped = jumped || far
        } else {
            at = position.coast(now: now, moving: false) ?? liveAt
        }
        at = min(liveAt, max(fromAt, at))
        // While it plays behind live, the playhead only goes forward along either kind of
        // bar: along what's held (the player card) and along the last three hours (On Air and
        // the Tape), which is how far behind live it is. The ends easing onto a step can
        // outrun it for a moment, and after a pause it's drawn where it stopped while playback
        // starts from a little before. From a seek on too, while it waits for the output (the
        // readings till then are the old playhead's): only the jump itself goes back. Within
        // a step of the reading; further off is a real change (a stall), drawn as it is.
        if moving && !pinned {
            if !fresh && !jumped, let last = knob {
                var want = fromAt + Int64((last.ratio * Double(liveAt - fromAt)).rounded(.up))
                while want < liveAt && Self.along(fromAt, liveAt, want) < last.ratio { want += 1 }
                want = min(liveAt, max(want, liveAt - last.behind))
                let heard = seek != nil ? at : (reading ?? at)
                if want > at && Double(want - heard) <= Steady.jumpMs {
                    at = want
                    position.set(want, now: now)
                }
            }
            knob = (Self.along(fromAt, liveAt, at), liveAt - at)
        } else {
            knob = nil
        }
        return Shown(from: fromAt, live: liveAt, position: at, pinned: pinned, jumped: jumped)
    }
}
