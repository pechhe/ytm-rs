import Foundation

/// The welcome's steps, in order, as on the Mac but for what the iPhone has: no Spotify.
/// Each is skippable; the raw value is what's saved, to open on the same step next launch.
enum WelcomeStep: String, CaseIterable {
    case welcome, youtube, stations, shows, done

    var next: WelcomeStep? { Self.allCases.firstIndex(of: self).flatMap { Self.allCases.indices.contains($0 + 1) ? Self.allCases[$0 + 1] : nil } }
    var back: WelcomeStep? { Self.allCases.firstIndex(of: self).flatMap { $0 > 0 ? Self.allCases[$0 - 1] : nil } }
}

/// How far the welcome has got, as saved: nothing yet (shown from its first step, for a
/// new install and one from before the welcome existed alike), a step left partway, or seen.
enum WelcomeProgress {
    static let key = "YtmWelcomeProgress"
    static let seen = "seen"

    /// The step to show for what's saved, or nil once it's been seen. A step this version
    /// doesn't know (a later one saved it) counts as seen.
    static func step(saved: String?) -> WelcomeStep? {
        guard let saved, !saved.isEmpty else { return .welcome }
        return WelcomeStep(rawValue: saved)
    }

    static func saved(_ step: WelcomeStep?) -> String { step?.rawValue ?? seen }
}

/// The welcome this run: how far it's got, as saved, and whether a followed show's
/// notification has put it away until the next launch (its station is what's seen then;
/// the welcome isn't counted as seen).
struct WelcomeState: Equatable {
    var saved: String?
    var hidden = false

    var step: WelcomeStep? { hidden ? nil : WelcomeProgress.step(saved: saved) }

    mutating func go(_ to: WelcomeStep?) { saved = WelcomeProgress.saved(to) }
    mutating func notificationOpened() { hidden = true }
    /// Settings › Show Welcome Again.
    mutating func restart() {
        hidden = false
        go(.welcome)
    }
}

/// The stations picked in the welcome, by address in the order picked, kept on this device
/// only (not in the library, so not synced). They come first wherever stations are listed.
enum RadioPicks {
    static let key = "YtmRadioPicks"

    /// `items` with those picked first, in the order picked, then the rest as they were.
    /// A pick that's no longer a station is passed over; none picked changes nothing.
    static func pickedFirst<T>(_ items: [T], picks: [String], url: (T) -> String) -> [T] {
        guard !picks.isEmpty else { return items }
        return items.enumerated().sorted { a, b in
            let pa = picks.firstIndex(of: url(a.element)) ?? Int.max
            let pb = picks.firstIndex(of: url(b.element)) ?? Int.max
            return pa != pb ? pa < pb : a.offset < b.offset
        }.map(\.element)
    }

    /// The picks that are still stations, in the order picked: one removed since counts
    /// for nothing.
    static func valid(_ picks: [String], among urls: [String]) -> [String] {
        picks.filter(urls.contains)
    }

    /// Picks `url`, or unpicks it, keeping the order picked.
    static func toggled(_ picks: [String], _ url: String) -> [String] {
        picks.contains(url) ? picks.filter { $0 != url } : picks + [url]
    }
}

/// Each show once (its next airing) from `nowMs` on, at most `most`: a rerun, "(R)", is the
/// same show.
enum WelcomeShows {
    static func upcoming<T>(_ shows: [T], nowMs: Int64, most: Int, title: (T) -> String, endMs: (T) -> Int64) -> [T] {
        var seen = Set<String>()
        var out = [T]()
        for show in shows where endMs(show) > nowMs && out.count < most {
            if seen.insert(key(title(show))).inserted { out.append(show) }
        }
        return out
    }

    /// The stations whose shows the Shows step lists: those picked that list their shows,
    /// in the order picked, or with none of the picks still a station, the built-in ones
    /// that do.
    static func stations<T>(_ all: [T], picks: [String], url: (T) -> String, added: (T) -> Bool, listsShows: (T) -> Bool) -> [T] {
        let listed = all.filter(listsShows)
        let picks = RadioPicks.valid(picks, among: all.map(url))
        if picks.isEmpty { return listed.filter { !added($0) } }
        return RadioPicks.pickedFirst(listed.filter { picks.contains(url($0)) }, picks: picks, url: url)
    }

    /// A title as compared: lower case, without what's in brackets at its end.
    static func key(_ title: String) -> String {
        var t = title.lowercased().trimmingCharacters(in: .whitespaces)
        while t.hasSuffix(")"), let open = t.lastIndex(of: "("), open > t.startIndex {
            t = String(t[..<open]).trimmingCharacters(in: .whitespaces)
        }
        return t
    }
}

/// The splash's timing: up at least `shortest` seconds, then fading for `leaving`; a tap
/// starts the fade at once. With Reduce Motion it's still, and over sooner.
struct SplashTiming {
    let shortest: Double
    let leaving: Double

    static func of(reduceMotion: Bool) -> SplashTiming {
        reduceMotion ? SplashTiming(shortest: 0.35, leaving: 0.15) : SplashTiming(shortest: 1.1, leaving: 0.45)
    }

    /// How far it's gone (0 to 1) `t` seconds after it showed, or nil once it's gone.
    func leaving(at t: Double, tappedAt: Double?) -> Double? {
        let from = min(shortest, tappedAt ?? .infinity)
        return t >= from + leaving ? nil : max(0, (t - from) / leaving)
    }

    /// How the mark turns `t` seconds in, `(about its upright, toward the viewer)` in
    /// radians: one turn slowing into facing front, then a slow sway (as on the Mac).
    static func spin(_ t: Double) -> (Double, Double) {
        let p = min(t / 1.7, 1)
        let settled = 1 - pow(1 - p, 3)
        return (-2 * .pi * (1 - settled) + 0.12 * sin(t * 1.1), 0.4 * (1 - settled) + 0.05 * sin(t * 1.4))
    }
}
