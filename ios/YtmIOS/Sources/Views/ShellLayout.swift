import CoreGraphics
import Foundation

// Kept free of SwiftUI so ios/Tests/ShellLayoutProbe.swift runs it on the host.

/// The shell layouts, picked with `-YtmShell tabs|card` or in Settings > Layout, in every
/// build.
enum ShellStyle: String, CaseIterable, Identifiable {
    /// The compact bar along the bottom: the tabs' button, the player and Search.
    case tabs
    /// Tabs along the bottom, the player a glass card above them that shrinks as a list scrolls.
    case card

    var id: Self { self }
    static let key = "YtmShell"

    /// The layout a stored preference picks, and with none stored (a fresh install), tabs.
    /// The earlier "a", "b" and "bar", and anything unknown, are tabs too; "c" is the card.
    /// The shell and Settings both read it, so they never disagree on what's showing.
    init(stored: String?) {
        self = stored == "c" ? .card : stored.flatMap(ShellStyle.init(rawValue:)) ?? .tabs
    }

    var name: LocalizedStringResource {
        switch self {
        case .tabs: "Compact bar with player"
        case .card: "Tab bar with player card"
        }
    }
}

/// The compact bar along the bottom: a circle for the tabs at one end, Search's at the
/// other, and the player in a capsule between them, where and as large as the system draws
/// its tab bar minimized (measured on iOS 27.2, on iPhone SE and iPhone 17 Pro alike). The
/// player has the art, the title (semibold) over the artist (on the radio, what's on over
/// the station), and play/pause (on the radio, "What's this song?" too). Text taller than
/// two lines' worth would stretch the bar, so the player's text stops growing where two
/// lines still fit.
struct BarMetrics {
    /// The circles' side and the player's height.
    static let height: CGFloat = 48
    /// From the screen's sides and its bottom to the circles, and between the circles and
    /// the player.
    static let edge: CGFloat = 28
    static let spacing: CGFloat = 14
    /// The room lists keep under the bar, from the screen's bottom: the system tab bar's.
    static let clearance: CGFloat = 83
    /// The tabs' row, open in place of the tabs' circle and the player (and, with nothing
    /// playing, always): the system's tab bar's height, on the same middle line, so its top
    /// is `clearance` from the screen's bottom.
    static let chooserHeight: CGFloat = 62
    /// The title (semibold) and the line under it at the default text size, scaling as
    /// subheadline and footnote do. Measured against the design reference's minimized
    /// player at the same scale: its title's capitals are 9.1 pt tall and the line under
    /// it 8.8 pt (x-height 6.8 pt), which SF's 0.705 cap height and 0.53 x-height make
    /// 13 and 12.5 pt. Its art measures 30 pt.
    static let title: CGFloat = 13
    static let subtitle: CGFloat = 12.5
    /// The art's side, and its corners.
    static let art: CGFloat = 30
    static let corner: CGFloat = 6
    /// Inside the player: before the art, after the last button, between the art and
    /// the titles, and between the titles and the buttons.
    static let leading: CGFloat = 10
    static let trailing: CGFloat = 4
    static let gap: CGFloat = 8
    static let buttonsLead: CGFloat = 4
    /// Play/pause's width, and "What's this song?"'s, a circle of its own size.
    static let playWidth: CGFloat = 30
    static let second: CGFloat = 28
    /// How much subheadline and footnote scale at the largest text the player follows
    /// (`largestText`, xLarge: 15 to 17 pt, 13 to 15 pt).
    static let largestTitleScale: CGFloat = 17 / 15
    static let largestSubtitleScale: CGFloat = 15 / 13
    /// About an average title character's width, in ems (0.48 to 0.52 measured in the
    /// simulator; a little over, for capitals and wide letters).
    static let averageCharacter: CGFloat = 0.55
    /// A line's height for a font of size `size` (the system's leading, about 1.2).
    static func lineHeight(_ size: CGFloat) -> CGFloat { (size * 1.2).rounded(.up) }

    /// The player's width on a screen this wide: what the circles and the gaps leave.
    static func playerWidth(screen: CGFloat) -> CGFloat {
        screen - 2 * edge - 2 * height - 2 * spacing
    }

    /// How much the title and the line under it scale, at the text size shown.
    let titleScale: CGFloat
    let subtitleScale: CGFloat

    var titleSize: CGFloat { Self.title * titleScale }
    var subtitleSize: CGFloat { Self.subtitle * subtitleScale }
    /// The two lines' height.
    var titlesHeight: CGFloat { Self.lineHeight(titleSize) + Self.lineHeight(subtitleSize) }

    /// About how many characters of the title show in `room` points.
    func titleCharacters(room: CGFloat) -> Int { Int(room / (titleSize * Self.averageCharacter)) }

    /// How wide the titles can be in a player this wide, with the second button or not.
    static func titlesRoom(width: CGFloat, second: Bool) -> CGFloat {
        width - leading - trailing - art - gap - buttonsLead - playWidth - (second ? Self.second : 0)
    }
}
