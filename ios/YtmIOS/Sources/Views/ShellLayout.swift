import CoreGraphics
import Foundation

// Kept free of SwiftUI so ios/Tests/ShellLayoutProbe.swift runs it on the host.

/// The shell layouts, picked with `-YtmShell tabs|card` or in Settings > Layout, in every
/// build.
enum ShellStyle: String, CaseIterable, Identifiable {
    /// Tabs along the bottom, the player as the tab bar's accessory; scrolling down shrinks
    /// the tabs to one button beside the player.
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
        case .tabs: "Tab bar with player accessory"
        case .card: "Tab bar with player card"
        }
    }
}

/// The player in the tab bar's accessory: above the tabs (expanded), or beside the one
/// button they shrink to (inline). Art, title over artist (on the radio, what's on over
/// the station), and the buttons. Text taller than two lines' worth stretches the
/// accessory past the tab bar's 48 pt, so the text stops growing where two lines still fit.
struct AccessoryMetrics {
    /// The title (semibold) and the line under it at the default text size, scaling as
    /// subheadline and footnote do. Measured against the design reference's minimized
    /// player at the same scale: its title's capitals are 9.1 pt tall and the line under
    /// it 8.8 pt (x-height 6.8 pt), which SF's 0.705 cap height and 0.53 x-height make
    /// 13 and 12.5 pt. Its art measures 30 pt, as `inlineArt`.
    static let title: CGFloat = 13
    static let subtitle: CGFloat = 12.5
    /// The art's side, inline and expanded, and its corners.
    static let inlineArt: CGFloat = 30
    static let expandedArt: CGFloat = 32
    static let corner: CGFloat = 6
    /// Inside the accessory: before the art, after the last button, between the art and
    /// the titles, and between the titles and the buttons.
    static let leading: CGFloat = 10
    static let trailing: CGFloat = 4
    static let gap: CGFloat = 8
    static let buttonsLead: CGFloat = 4
    /// Play/pause's width, and next's or "What's this song?"'s, a circle of its own size.
    static let playWidth: CGFloat = 30
    static let second: CGFloat = 28
    /// The accessory's height as the system draws it, inline and expanded, while its
    /// content fits (measured on iOS 26.1; ios/UITests checks it at the largest text).
    static let inlineHeight: CGFloat = 48
    static let expandedHeight: CGFloat = 48
    /// How much subheadline and footnote scale at the largest text the accessory follows
    /// (`largestText`, xLarge: 15 to 17 pt, 13 to 15 pt).
    static let largestTitleScale: CGFloat = 17 / 15
    static let largestSubtitleScale: CGFloat = 15 / 13
    /// About an average title character's width, in ems (0.48 to 0.52 measured in the
    /// simulator; a little over, for capitals and wide letters).
    static let averageCharacter: CGFloat = 0.55
    /// A line's height for a font of size `size` (the system's leading, about 1.2).
    static func lineHeight(_ size: CGFloat) -> CGFloat { (size * 1.2).rounded(.up) }

    /// How much the title and the line under it scale, at the text size shown.
    let titleScale: CGFloat
    let subtitleScale: CGFloat

    var titleSize: CGFloat { Self.title * titleScale }
    var subtitleSize: CGFloat { Self.subtitle * subtitleScale }
    /// The two lines' height.
    var titlesHeight: CGFloat { Self.lineHeight(titleSize) + Self.lineHeight(subtitleSize) }

    /// About how many characters of the title show in `room` points.
    func titleCharacters(room: CGFloat) -> Int { Int(room / (titleSize * Self.averageCharacter)) }

    /// How wide the titles can be in an accessory this wide, with the second button or not.
    static func titlesRoom(width: CGFloat, inline: Bool, second: Bool) -> CGFloat {
        width - leading - trailing - (inline ? inlineArt : expandedArt) - gap - buttonsLead - playWidth
            - (second ? Self.second : 0)
    }
}
