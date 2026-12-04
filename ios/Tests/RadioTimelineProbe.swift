// Run on the host with swiftc ios/YtmIOS/Sources/RadioTimeline.swift ios/Tests/RadioTimelineProbe.swift -o /tmp/ytm-radio-timeline-probe && /tmp/ytm-radio-timeline-probe
import Foundation

/// The rewind bars' playhead, as the Mac's `timeline` tests have it: pinned while live, and
/// behind live it never goes back, nor hops, as the readings step.
@main
struct RadioTimelineProbe {
    static let t0: Int64 = 1_700_000_000_000
    static let holds: Int64 = 3 * 3_600_000

    /// The buffer's readings at `t` seconds: the live edge steps as each `chunk` ms arrives,
    /// jittered; the playhead steps each 26 ms buffer, `behind` ms back. Paused at `paused`.
    static func reading(_ t: Double, behind: Int64, chunk: Int64, paused: Double? = nil) -> (ClosedRange<Int64>, Int64) {
        let ms = Int64(t * 1000)
        func jitter(_ n: Int64) -> Int64 { (n * 7919 % 13) * 23 - 150 }
        let live = t0 + 60_000 + (ms / chunk) * chunk + jitter(ms / chunk)
        let heard = paused.map { Int64($0 * 1000) } ?? ms
        let frame = heard / 26 * 26
        return (t0...live, t0 + 60_000 + frame - behind + jitter(frame / chunk) / 2)
    }

    static func run(_ tl: inout RadioTimeline, from start: Double, secs: Double, behind: Int64, chunk: Int64,
                    pinned: Bool, paused: Double? = nil, reading read: ((Double) -> Int64?)? = nil) -> [RadioTimeline.Shown] {
        (0..<Int(secs * 60)).map { i in
            let t = start + Double(i) / 60
            let (range, position) = reading(t, behind: behind, chunk: chunk, paused: paused)
            return tl.show(range: range, position: read.map { $0(t) } ?? position, pinned: pinned && paused == nil,
                           coming: true, moving: paused == nil, holdsMs: holds, now: t)
        }
    }

    static func main() {
        var failures = [String]()
        func check(_ ok: Bool, _ what: String) { if !ok { failures.append(what) } }

        var live = RadioTimeline()
        for s in run(&live, from: 0, secs: 10, behind: 2_500, chunk: 900, pinned: true) {
            check(s.position == s.live && s.ratio(s.position) == 1, "live pins the knob to the live end: \(s)")
        }

        for chunk: Int64 in [400, 900, 6_000] {
            var tl = RadioTimeline()
            let shown = run(&tl, from: 0, secs: 30, behind: 30_000, chunk: chunk, pinned: false)
            for (a, b) in zip(shown.dropFirst(60), shown.dropFirst(61)) {
                check(b.position >= a.position, "\(chunk) ms chunks: the playhead went back (\(a) → \(b))")
                check(b.live >= a.live, "\(chunk) ms chunks: the live end went back (\(a) → \(b))")
                let dx = (b.ratio(b.position) - a.ratio(a.position)) * 500
                check(dx >= 0, "\(chunk) ms chunks: the knob went back \(dx) points")
                check(dx < 0.5, "\(chunk) ms chunks: the knob hopped \(dx) points")
                check(!b.jumped, "\(chunk) ms chunks: playing on is no jump")
                // On Air's and the Tape's three hours: never further behind live, so never back.
                check(b.ago(b.position) <= a.ago(a.position), "\(chunk) ms chunks: the three-hour playhead went back (\(a) → \(b))")
            }
            for (i, s) in shown.enumerated().dropFirst(60) {
                let heard = reading(Double(i) / 60, behind: 30_000, chunk: chunk).1
                check(abs(s.position - heard) < 400, "\(chunk) ms chunks: drawn \(s.position - heard) ms from where it's heard")
            }
        }

        // Paused behind live: where it was drawn, every frame.
        var paused = RadioTimeline()
        let played = run(&paused, from: 0, secs: 5, behind: 30_000, chunk: 900, pinned: false)
        let still = run(&paused, from: 5, secs: 5, behind: 30_000, chunk: 900, pinned: false, paused: 5)
        check(still.allSatisfy { $0.position == played.last!.position && !$0.pinned }, "paused, the playhead stays put")

        // Paused near live: not pinned, not run on.
        var near = RadioTimeline()
        let wasLive = run(&near, from: 0, secs: 5, behind: 2_500, chunk: 900, pinned: true)
        let nearPaused = run(&near, from: 5, secs: 5, behind: 2_500, chunk: 900, pinned: true, paused: 5)
        check(nearPaused.allSatisfy { !$0.pinned && $0.position == wasLive.last!.position },
              "paused near live, it's neither pinned nor run on")
        // Played again 7.5 s behind: within the live distance, so live again, as the model says.
        let again = run(&near, from: 10, secs: 5, behind: 7_500, chunk: 900, pinned: true)
        for (a, b) in zip([nearPaused.last!] + again, again) {
            check(b.position >= a.position, "played again after a pause, it went back (\(a) → \(b))")
        }

        // Back 30 s while live: drawn there at once, with no animation, though the output
        // still says live (and the model still says Live) for a few polls.
        var seek = RadioTimeline()
        _ = run(&seek, from: 0, secs: 5, behind: 2_500, chunk: 900, pinned: true)
        let to = reading(5, behind: 32_500, chunk: 900).1
        seek.jump(to: to)
        let old = run(&seek, from: 5, secs: 0.4, behind: 2_500, chunk: 900, pinned: true)
        let after = run(&seek, from: 5.4, secs: 3, behind: 32_500, chunk: 900, pinned: false)
        check(old.first!.position == to && old.first!.jumped, "a seek goes there at once, unanimated")
        check(old.allSatisfy { !$0.pinned && abs($0.position - to) < 1_000 }, "the old Live doesn't take the seek back")
        let all = old + after
        for (a, b) in zip(all, all.dropFirst()) {
            check(b.position >= a.position, "after the seek it went back (\(a) → \(b))")
            check(!b.jumped, "after the seek, it plays on unanimated only once")
        }
        // Go live: at once, unanimated, pinned.
        seek.jump(to: nil)
        let golive = run(&seek, from: 8.4, secs: 0.2, behind: 32_500, chunk: 900, pinned: false)
        check(golive.first!.jumped && golive.allSatisfy { $0.pinned && $0.position == $0.live }, "going live pins at once")

        // 6 s forward, then paused before the output got there: the readings stay at the old
        // playhead. Within 2 s it's drawn where it's heard again, and stays so.
        var stranded = RadioTimeline()
        _ = run(&stranded, from: 0, secs: 5, behind: 30_000, chunk: 900, pinned: false)
        let heard = reading(5, behind: 30_000, chunk: 900, paused: 5).1
        stranded.jump(to: heard + 6_000)
        let waited = run(&stranded, from: 5, secs: 20, behind: 30_000, chunk: 900, pinned: false, paused: 5)
        check(waited.first!.position == heard + 6_000, "a seek is drawn where it went at once")
        check(waited.dropFirst(Int(RadioTimeline.confirmS * 60) + 1).allSatisfy { $0.position == heard },
              "a seek the output never reached gives way to what's read: \(waited.last!)")

        // From a seek on, it never goes back while it waits for the output: 5 s forward, the
        // output landing 4 s past it (a segment's start) a second later, then drawn as heard.
        for chunk: Int64 in [900, 6_000] {
            var ahead = RadioTimeline()
            _ = run(&ahead, from: 0, secs: 20, behind: 30_000, chunk: chunk, pinned: false)
            let was = reading(20, behind: 30_000, chunk: chunk).1
            ahead.jump(to: was + 5_000)
            let held = run(&ahead, from: 20, secs: 1, behind: 30_000, chunk: chunk, pinned: false)
            let landed = run(&ahead, from: 21, secs: 5, behind: 21_000, chunk: chunk, pinned: false)
            check(held.first!.position == was + 5_000, "\(chunk) ms chunks: a seek is drawn where it went at once")
            let all = held + landed
            for (a, b) in zip(all, all.dropFirst()) {
                check(b.ago(b.position) <= a.ago(a.position) && b.ratio(b.position) >= a.ratio(a.position),
                      "\(chunk) ms chunks: waiting on a seek, it went back (\(a) → \(b))")
            }
            check(abs(all.last!.position - reading(25.98, behind: 21_000, chunk: chunk).1) < 1_000, "\(chunk) ms chunks: then drawn where it's heard")
        }

        // The output stalls for 6 s at 10 s (its reading stops) while the stream comes in,
        // then plays on from where it stopped: the playhead stops with it, and from 3 s after
        // it plays again it's drawn where it's heard, for 20 minutes, never going back.
        var stall = RadioTimeline()
        func stallHeard(_ t: Double) -> Int64 {
            reading(t < 10 ? t : t < 16 ? 10 : t - 6, behind: 30_000, chunk: 900).1
        }
        let times = (0..<3_600).map { Double($0) / 60 } + (0..<11_400).map { 60 + Double($0) / 10 }
        let stalled = times.map { t in
            stall.show(range: reading(t, behind: 30_000, chunk: 900).0, position: stallHeard(t), pinned: false,
                       coming: true, moving: true, holdsMs: holds, now: t)
        }
        for i in 61..<times.count {
            let (a, b, t) = (stalled[i - 1], stalled[i], times[i])
            check(b.position >= a.position, "stalled at \(t): the playhead went back (\(a) → \(b))")
            if !(10..<16.5).contains(t) {
                check(b.ratio(b.position) >= a.ratio(a.position) && b.ago(b.position) <= a.ago(a.position),
                      "stalled at \(t): the knob went back (\(a) → \(b))")
            }
            if (10.5..<16).contains(t) { check(b.position == a.position, "stalled at \(t): it ran on") }
            if t >= 19 { check(abs(b.position - stallHeard(t)) < 400, "stalled at \(t): drawn \(b.position - stallHeard(t)) ms from where it's heard") }
        }

        // Go live, then paused before the output gets there (nothing heard yet): the playhead
        // stays put, unpinned, while the live end runs on.
        var goPause = RadioTimeline()
        _ = run(&goPause, from: 0, secs: 5, behind: 30_000, chunk: 900, pinned: false)
        goPause.jump(to: nil)
        let going = (0..<180).map { i -> RadioTimeline.Shown in
            let t = 5 + Double(i) / 60
            return goPause.show(range: reading(t, behind: 30_000, chunk: 900).0, position: nil, pinned: false,
                                coming: true, moving: t < 5.2, holdsMs: holds, now: t)
        }
        check(going.first!.pinned && going.first!.position == going.first!.live, "going live is drawn live at once")
        let pausedGoing = going.dropFirst(13)
        check(pausedGoing.allSatisfy { !$0.pinned && $0.position == pausedGoing.first!.position },
              "going live then paused, the playhead stays put: \(pausedGoing.last!)")
        check(pausedGoing.last!.live > pausedGoing.first!.position + 2_000, "the live end ran on")

        if failures.isEmpty {
            print("PASS: the rewind bars' playhead is pinned while live, stays put paused (going live too), goes to a seek at once, stops with a stalled output and is drawn where it's heard again, and otherwise never goes back or hops")
        } else {
            print(failures.prefix(10).joined(separator: "\n")); print("(\(failures.count) failures; last: \(failures.last!))")
            exit(1)
        }
    }
}
