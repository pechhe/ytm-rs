// Run on the host with swiftc ios/YtmIOS/Sources/Views/ShellLayout.swift ios/Tests/ShellLayoutProbe.swift -o /tmp/ytm-shell-layout-probe && /tmp/ytm-shell-layout-probe
import CoreGraphics
import Foundation

/// The shell: which layout a fresh install or an older preference opens on (the shell and
/// Settings read the same), and that the player in the compact bar keeps its two lines
/// inside it, with room for the titles, on the narrowest iPhone at the largest text.
@main
struct ShellLayoutProbe {
    /// iPhone SE (3rd generation) and iPhone 17 Pro.
    static let se: CGFloat = 375
    static let pro: CGFloat = 402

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

        let normal = BarMetrics(titleScale: 1, subtitleScale: 1)
        let largest = BarMetrics(titleScale: BarMetrics.largestTitleScale,
                                 subtitleScale: BarMetrics.largestSubtitleScale)
        check(normal.titleSize == 13 && normal.subtitleSize == 12.5, "13 pt title, 12.5 pt line under it")
        for (name, metrics) in [("default", normal), ("largest", largest)] {
            check(metrics.titlesHeight <= BarMetrics.height - 8,
                  "\(name) text: two lines (\(metrics.titlesHeight) pt) fit \(BarMetrics.height) pt with 4 pt to spare")
        }
        check(BarMetrics.art <= BarMetrics.height - 16, "the art keeps 8 pt above and below it")

        // iPhone SE, radio: play/pause and "What's this song?" beside the titles, which keep
        // room for about ten characters at the default text and eight at the largest.
        let seRadio = BarMetrics.titlesRoom(width: BarMetrics.playerWidth(screen: se), second: true)
        check(normal.titleCharacters(room: seRadio) >= 10 && largest.titleCharacters(room: seRadio) >= 8,
              "SE radio: the titles keep \(seRadio) pt")
        print("SE radio: \(seRadio) pt for the titles, about \(normal.titleCharacters(room: seRadio)) characters "
              + "at the default text (\(normal.titleSize) pt), \(largest.titleCharacters(room: seRadio)) at the largest "
              + "(\(largest.titleSize) pt)")
        let seSong = BarMetrics.titlesRoom(width: BarMetrics.playerWidth(screen: se), second: false)
        check(seSong >= 100, "SE song: the titles keep \(seSong) pt")
        let proRadio = BarMetrics.titlesRoom(width: BarMetrics.playerWidth(screen: pro), second: true)
        check(proRadio >= 100, "Pro radio: the titles keep \(proRadio) pt")

        if failures.isEmpty {
            print("ShellLayoutProbe: all checks passed")
        } else {
            failures.forEach { print("FAIL: \($0)") }
            exit(1)
        }
    }
}
