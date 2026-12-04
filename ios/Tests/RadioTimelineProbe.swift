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
                    pinned: Bool, paused: Double? = nil) -> [RadioTimeline.Shown] {
        (0..<Int(secs * 60)).map { i in
            let t = start + Double(i) / 60
            let (range, position) = reading(t, behind: behind, chunk: chunk, paused: paused)
            return tl.show(range: range, position: position, pinned: pinned, coming: true, moving: paused == nil,
                           holdsMs: holds, now: t)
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
                check(abs(dx) < 0.5, "\(chunk) ms chunks: the knob hopped \(dx) points")
            }
            let read = reading(29.98, behind: 30_000, chunk: chunk).1
            check(abs(shown.last!.position - read) < 1_000, "\(chunk) ms chunks: keeps up with where it's heard")
        }

        var paused = RadioTimeline()
        _ = run(&paused, from: 0, secs: 5, behind: 30_000, chunk: 900, pinned: false)
        let still = run(&paused, from: 5, secs: 5, behind: 30_000, chunk: 900, pinned: false, paused: 5)
        let held = reading(5, behind: 30_000, chunk: 900, paused: 5).1
        check(still.dropFirst(60).allSatisfy { abs($0.position - held) <= 10 }, "paused, the playhead settles and stays put")
        paused.jump(to: held - 30_000)
        let (range, _) = reading(10, behind: 30_000, chunk: 900, paused: 5)
        let seeking = paused.show(range: range, position: nil, pinned: false, coming: true, moving: true, holdsMs: holds, now: 10)
        check(seeking.position == held - 30_000, "a seek goes there at once")

        if failures.isEmpty {
            print("PASS: the rewind bars' playhead is pinned while live, and behind it never goes back or hops")
        } else {
            print(failures.prefix(10).joined(separator: "\n"))
            exit(1)
        }
    }
}
