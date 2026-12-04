// Run on the host with swiftc ios/YtmIOS/Sources/Views/ShellLayout.swift ios/Tests/ShellLayoutProbe.swift -o /tmp/ytm-shell-layout-probe && /tmp/ytm-shell-layout-probe
import CoreGraphics
import Foundation

/// The shell: which layout a fresh install or an older preference opens on (the shell and
/// Settings read the same), and that the player in the tab bar's accessory keeps its two
/// lines inside it, with room for the titles, on the narrowest iPhone at the largest text.
@main
struct ShellLayoutProbe {
    /// The accessory's width as the system draws it on iOS 26.1, inline and expanded:
    /// iPhone SE (3rd generation) and iPhone 17 Pro, measured in the simulator.
    static let seInline: CGFloat = 195
    static let seExpanded: CGFloat = 333
    static let proInline: CGFloat = 222

    static func main() {
        var failures = [String]()
        func check(_ ok: Bool, _ what: String) { if !ok { failures.append(what) } }

        check(ShellStyle(stored: nil) == .tabs, "a fresh install opens on tabs")
        for old in ["a", "b", "bar"] {
            check(ShellStyle(stored: old) == .tabs, "the earlier \"\(old)\" opens on tabs")
        }
        check(ShellStyle(stored: "c") == .card, "the card stays the card")
        check(ShellStyle(stored: "zz") == .tabs, "anything unknown is tabs")
        check(ShellStyle.allCases.map(\.rawValue) == ["tabs", "card"], "Settings offers tabs and card")
        for style in ShellStyle.allCases {
            check(ShellStyle(stored: style.rawValue) == style, "\(style) round-trips")
        }

        let normal = AccessoryMetrics(titleScale: 1, subtitleScale: 1)
        let largest = AccessoryMetrics(titleScale: AccessoryMetrics.largestTitleScale,
                                       subtitleScale: AccessoryMetrics.largestSubtitleScale)
        check(normal.titleSize == 13 && normal.subtitleSize == 12.5, "13 pt title, 12.5 pt line under it")
        for (name, metrics) in [("default", normal), ("largest", largest)] {
            for height in [AccessoryMetrics.inlineHeight, AccessoryMetrics.expandedHeight] {
                check(metrics.titlesHeight <= height - 8,
                      "\(name) text: two lines (\(metrics.titlesHeight) pt) fit \(height) pt with 4 pt to spare")
            }
        }
        check(AccessoryMetrics.expandedArt <= AccessoryMetrics.expandedHeight - 16
                && AccessoryMetrics.inlineArt <= AccessoryMetrics.inlineHeight - 16,
              "the art keeps 8 pt above and below it")

        // iPhone SE, radio, minimized: play/pause and "What's this song?" beside the titles,
        // which keep room for about ten characters at the default text and eight at the largest.
        let seRadio = AccessoryMetrics.titlesRoom(width: seInline, inline: true, second: true)
        check(normal.titleCharacters(room: seRadio) >= 10 && largest.titleCharacters(room: seRadio) >= 8,
              "SE radio inline: the titles keep \(seRadio) pt")
        print("SE radio inline: \(seRadio) pt for the titles, about \(normal.titleCharacters(room: seRadio)) characters "
              + "at the default text (\(normal.titleSize) pt), \(largest.titleCharacters(room: seRadio)) at the largest "
              + "(\(largest.titleSize) pt)")
        let seSong = AccessoryMetrics.titlesRoom(width: seInline, inline: true, second: false)
        check(seSong >= 100, "SE song inline: the titles keep \(seSong) pt")
        let seExpandedRadio = AccessoryMetrics.titlesRoom(width: seExpanded, inline: false, second: true)
        check(seExpandedRadio >= 200, "SE radio expanded: the titles keep \(seExpandedRadio) pt")
        let proRadio = AccessoryMetrics.titlesRoom(width: proInline, inline: true, second: true)
        check(proRadio >= 100, "Pro radio inline: the titles keep \(proRadio) pt")

        if failures.isEmpty {
            print("ShellLayoutProbe: all checks passed")
        } else {
            failures.forEach { print("FAIL: \($0)") }
            exit(1)
        }
    }
}
