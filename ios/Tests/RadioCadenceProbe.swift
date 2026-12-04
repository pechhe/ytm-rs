// Run on the host with swiftc ios/YtmIOS/Sources/RadioCadence.swift ios/Tests/RadioCadenceProbe.swift -o /tmp/ytm-radio-cadence-probe && /tmp/ytm-radio-cadence-probe
import Foundation

/// "What's this song?" switched on, as the Mac's cadence tests have it: at once, every 30 s
/// while songs are named, backing off after misses, waiting while paused, as long as Shazam
/// says, and afresh after a seek.
@main
struct RadioCadenceProbe {
    /// When it asks over `secs` from switching on, one tick a second.
    static func asks(_ secs: Int, named: (Int) -> RadioCadence.Asked, playing: (Int) -> Bool = { _ in true }) -> [Int] {
        var cadence = RadioCadence(now: 0)
        var at = [Int]()
        for s in 0..<secs where cadence.ready(now: Double(s), playing: playing(s)) {
            cadence.asked(now: Double(s), named(at.count))
            at.append(s)
        }
        return at
    }

    static func main() {
        var failures = [String]()
        func check(_ ok: Bool, _ what: String) { if !ok { failures.append(what) } }

        let named = asks(100, named: { _ in .named })
        check(named == [0, 30, 60, 90], "every 30 s while songs are named: \(named)")

        let backOff = asks(500, named: { $0 < 4 ? .nothing : .named })
        check(backOff == [0, 30, 90, 210, 330, 360, 390, 420, 450, 480], "backs off to 2 min, back to 30 s on a song: \(backOff)")

        let paused = asks(120, named: { _ in .named }, playing: { !(20..<75).contains($0) })
        check(paused == [0, 75, 105], "waits while paused, asks on playing again: \(paused)")

        var c = RadioCadence(now: 0)
        c.asked(now: 0, .busy(until: 300))
        check(!c.ready(now: 299, playing: true) && c.ready(now: 300, playing: true), "waits as long as Shazam says")
        c.asked(now: 300, .nothing)
        c.asked(now: 330, .nothing)
        check(!c.ready(now: 389, playing: true), "backed off to a minute")
        c.moved(now: 340)
        check(!c.ready(now: 341, playing: true) && c.ready(now: 342, playing: true), "a seek asks soon")
        c.asked(now: 342, .nothing)
        check(c.ready(now: 372, playing: true), "one miss after the seek: still 30 s")

        // A seek doesn't skip Shazam's wait, nor does switching on again while it lasts.
        var busy = RadioCadence(now: 0)
        busy.asked(now: 0, .busy(until: 300))
        busy.moved(now: 1)
        check(!busy.ready(now: 3, playing: true) && busy.ready(now: 300, playing: true), "a seek waits out Shazam's 300 s")
        let again = RadioCadence(now: 10, busy: busy.busy)
        check(!again.ready(now: 10, playing: true) && again.ready(now: 300, playing: true), "switched on again, it still waits")
        check(RadioCadence(now: 400, busy: busy.busy).ready(now: 400, playing: true), "once the wait's over, it asks at once")

        // Off, then on: the first ask's ending doesn't touch the second's.
        var tickets = RadioCaptureTickets()
        let first = tickets.take()
        tickets.void()
        let second = tickets.take()
        check(!tickets.owns(first) && tickets.owns(second), "switched off and on, only the new ask is capture's own")
        // A seek while an ask is out: its answer doesn't set when the next ask is.
        tickets.void()
        check(!tickets.owns(second), "after a seek, the ask under way is stale")

        if failures.isEmpty {
            print("PASS: song capture asks at once, every 30 s while it names songs, backs off, waits while paused and as long as Shazam says, and only its own ask counts")
        } else {
            print(failures.joined(separator: "\n"))
            exit(1)
        }
    }
}
