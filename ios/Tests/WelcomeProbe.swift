// Run on the host with swiftc ios/YtmIOS/Sources/Welcome.swift ios/Tests/WelcomeProbe.swift -o /tmp/ytm-welcome-probe && /tmp/ytm-welcome-probe
import Foundation

/// The welcome's steps and progress, the station picks' order, the shows listed and the
/// splash's timing, as the Mac's tests have them.
@main
struct WelcomeProbe {
    static func main() {
        var failures = [String]()
        func check(_ ok: Bool, _ what: String) { if !ok { failures.append(what) } }

        // Never shown (new, or from before the welcome): from the first step. Left partway:
        // the same step. Seen, or a step a later version saved: not shown.
        check(WelcomeProgress.step(saved: nil) == .welcome, "unseen opens on Welcome")
        check(WelcomeProgress.step(saved: "") == .welcome, "empty opens on Welcome")
        for step in WelcomeStep.allCases {
            check(WelcomeProgress.step(saved: WelcomeProgress.saved(step)) == step, "\(step) reopens there")
        }
        check(WelcomeProgress.step(saved: WelcomeProgress.saved(nil)) == nil, "seen isn't shown")
        check(WelcomeProgress.step(saved: "a-later-step") == nil, "an unknown step counts as seen")

        // No Spotify on the iPhone; forward and back in order.
        check(WelcomeStep.allCases == [.welcome, .youtube, .stations, .shows, .done], "steps: \(WelcomeStep.allCases)")
        check(WelcomeStep.welcome.back == nil && WelcomeStep.done.next == nil, "ends")
        check(WelcomeStep.stations.next == .shows && WelcomeStep.shows.back == .stations, "neighbours")

        // Picks first in the order picked, the rest as they were; none picked or a stale pick
        // changes nothing.
        let all = ["rinse", "nts1", "nts2", "bbc6", "wwfm"]
        check(RadioPicks.pickedFirst(all, picks: ["bbc6", "nts1"], url: { $0 }) == ["bbc6", "nts1", "rinse", "nts2", "wwfm"], "picked first")
        check(RadioPicks.pickedFirst(all, picks: [], url: { $0 }) == all, "none picked")
        check(RadioPicks.pickedFirst(all, picks: ["gone"], url: { $0 }) == all, "a stale pick")
        check(RadioPicks.pickedFirst(all, picks: ["gone", "wwfm"], url: { $0 }) == ["wwfm", "rinse", "nts1", "nts2", "bbc6"], "a stale pick among others")
        var picks = [String]()
        for url in ["a", "b", "c", "b"] { picks = RadioPicks.toggled(picks, url) }
        check(picks == ["a", "c"], "picking again unpicks: \(picks)")

        // A notification pressed (launching the app, or with the welcome up) puts it away
        // for the run, not as seen: the next launch opens where it was left.
        var state = WelcomeState(saved: "stations")
        check(state.step == .stations, "left on Stations")
        state.notificationOpened()
        check(state.step == nil, "a notification puts it away")
        check(WelcomeState(saved: state.saved).step == .stations, "back at the next launch")
        var fresh = WelcomeState(saved: nil)
        fresh.notificationOpened()
        check(fresh.step == nil && WelcomeState(saved: fresh.saved).step == .welcome, "never shown: still to be shown")
        fresh.restart()
        check(fresh.step == .welcome, "shown again from Settings")
        state.go(nil)
        check(WelcomeState(saved: state.saved).step == nil, "finished: seen")

        // The Shows step's stations, from the station list as the app has it (presets and
        // the user's own): a station of the user's is there; picks no longer stations
        // count for nothing, and with only those, the built-in stations' shows.
        typealias S = (url: String, added: Bool, shows: Bool)
        let stations: [S] = [("rinse", false, true), ("nts1", false, true), ("nts2", false, true), ("bbc6", false, true), ("wwfm", false, false), ("mine", true, true)]
        let showsOf = { (picks: [String]) in WelcomeShows.stations(stations, picks: picks, url: \.url, added: \.added, listsShows: \.shows).map(\.url) }
        check(showsOf([]) == ["rinse", "nts1", "nts2", "bbc6"], "none picked: \(showsOf([]))")
        check(showsOf(["gone"]) == showsOf([]), "only a stale pick: \(showsOf(["gone"]))")
        check(showsOf(["gone", "bbc6", "mine"]) == ["bbc6", "mine"], "stale among real: \(showsOf(["gone", "bbc6", "mine"]))")
        check(showsOf(["wwfm"]) == [], "picked, but without a schedule")
        check(RadioPicks.valid(["gone", "mine"], among: stations.map(\.url)) == ["mine"], "valid picks")

        // Each show once from now, a rerun the same show.
        let shows: [(String, Int64, Int64)] = [("Early", 0, 10), ("Morning Show", 10, 20), ("Late", 20, 30), ("Morning Show (R)", 30, 40), ("Night", 40, 50)]
        let listed = WelcomeShows.upcoming(shows, nowMs: 15, most: 10, title: { $0.0 }, endMs: { $0.2 }).map(\.0)
        check(listed == ["Morning Show", "Late", "Night"], "upcoming: \(listed)")
        check(WelcomeShows.upcoming(shows, nowMs: 15, most: 2, title: { $0.0 }, endMs: { $0.2 }).count == 2, "at most")

        // The splash: up its shortest, then fading; a tap fades it at once; Reduce Motion short.
        let t = SplashTiming.of(reduceMotion: false)
        check(t.leaving(at: 0.5, tappedAt: nil) == 0, "up")
        check((t.leaving(at: t.shortest + t.leaving / 2, tappedAt: nil) ?? 0) > 0, "fading")
        check(t.leaving(at: t.shortest + t.leaving, tappedAt: nil) == nil, "gone")
        check(t.leaving(at: 0.3 + t.leaving, tappedAt: 0.3) == nil, "a tap skips it")
        let still = SplashTiming.of(reduceMotion: true)
        check(still.shortest + still.leaving <= 0.5, "Reduce Motion is short")
        let (y0, x0) = SplashTiming.spin(0)
        check(abs(y0 + 2 * .pi) < 0.01 && abs(x0 - 0.4) < 0.01, "starts turned")
        let (y1, x1) = SplashTiming.spin(1.7)
        check(abs(y1) <= 0.12 && abs(x1) <= 0.05, "settles facing front")

        if failures.isEmpty {
            print("PASS: welcome steps, progress, picks, shows and splash timing")
        } else {
            print("FAIL:\n" + failures.joined(separator: "\n"))
            exit(1)
        }
    }
}
