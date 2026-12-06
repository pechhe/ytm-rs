import XCTest

/// The compact bar, iOS 26.1 or later; see ios/README.md.
final class CompactBarUITests: XCTestCase {
    override func setUp() { continueAfterFailure = false }

    /// At the largest text, on the narrowest iPhone, playing the radio: the player's text
    /// stops at its limit (`BarMetrics.largestText`), so Live stays on one line and the
    /// player keeps its 48 pt; the tabs open from their circle whole, inside the screen,
    /// and close again once one is picked. Run on an iPhone SE (3rd generation) simulator;
    /// elsewhere it skips.
    func testRadioAtAccessibilityXXXLOnSE() throws {
        let app = XCUIApplication()
        // The tabs stay open, left alone, longer than this takes.
        app.launchArguments = ["-YtmDemo", "YES", "-YtmDemoPanel", "radio", "-YtmDemoRadio", "YES",
                               "-YtmShell", "tabs", "-YtmBarIdle", "60",
                               "-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"]
        app.launch()
        let window = app.windows.firstMatch.frame
        try XCTSkipUnless(window.width == 375, "Run on iPhone SE (3rd generation)")

        let player = app.otherElements["Player"]
        XCTAssert(player.waitForExistence(timeout: 15), "no player in the bar")
        let live = player.staticTexts["Live"]
        XCTAssert(live.waitForExistence(timeout: 20), "Live doesn't show in the player")
        check(player, live, "on Radio")

        // The tabs' circle and Search's, either side of the player, the same height.
        let tabs = app.buttons["Tabs"]
        let search = app.buttons["Search"]
        for circle in [tabs, search] {
            XCTAssert(circle.isHittable, "\(circle.label) can't be tapped")
            XCTAssertEqual(circle.frame.height, 48, accuracy: 0.5, "\(circle.label) isn't 48 pt")
            XCTAssertEqual(circle.frame.midY, player.frame.midY, accuracy: 0.5, "\(circle.label) isn't in line with the player")
        }
        XCTAssertLessThan(tabs.frame.maxX, player.frame.minX, "the tabs' circle overlaps the player")
        XCTAssertLessThan(player.frame.maxX, search.frame.minX, "the player overlaps Search")
        XCTAssertEqual(tabs.label, "Radio")

        // Opened, the three tabs, each whole and inside the screen.
        tabs.tap()
        let choices = app.otherElements["Tab choices"]
        XCTAssert(choices.waitForExistence(timeout: 3), "the tabs don't open")
        let shown = try choices.snapshot()
        XCTAssert(window.contains(shown.frame), "the tabs spill off the screen")
        XCTAssertLessThan(shown.frame.maxX, search.frame.minX, "the tabs overlap Search")
        let buttons = Dictionary(buttons(in: shown).map { ($0.label, $0.frame) }, uniquingKeysWith: { a, _ in a })
        XCTAssertEqual(Set(buttons.keys), ["Radio", "Library", "Smart"])
        for (name, frame) in buttons {
            XCTAssert(shown.frame.contains(frame), "\(name) spills out of the tabs")
            XCTAssertGreaterThanOrEqual(frame.width, 44, "\(name) is squeezed")
        }

        // Picking one shows it and closes the tabs, the player back beside them.
        choices.buttons["Smart"].tap()
        XCTAssert(choices.waitForNonExistence(timeout: 3), "the tabs stay open after a pick")
        XCTAssertEqual(tabs.label, "Smart")
        XCTAssert(app.navigationBars["Smart Playlists"].waitForExistence(timeout: 3), "Smart Playlists isn't showing")
        check(player, live, "on Smart Playlists")
    }

    /// The tabs, opened and left alone, close again by themselves, on what was showing.
    func testTabsCloseLeftAlone() throws {
        let app = XCUIApplication()
        app.launchArguments = ["-YtmDemo", "YES", "-YtmDemoPanel", "library", "-YtmShell", "tabs"]
        app.launch()
        let tabs = app.buttons["Tabs"]
        XCTAssert(tabs.waitForExistence(timeout: 15), "no tabs' circle")
        tabs.tap()
        let choices = app.otherElements["Tab choices"]
        XCTAssert(choices.waitForExistence(timeout: 3), "the tabs don't open")
        XCTAssert(choices.waitForNonExistence(timeout: 10), "the tabs stay open, left alone")
        XCTAssertEqual(tabs.label, "Library")
    }

    /// Now Playing opens out of the player, on a tap and on a swipe up, with its Close
    /// button; closed, or dragged down, the player is back in the bar to open it again.
    func testNowPlayingOpensFromThePlayerAndClosesBackIntoIt() throws {
        let app = XCUIApplication()
        app.launchArguments = ["-YtmDemo", "YES", "-YtmDemoPanel", "library", "-YtmShell", "tabs"]
        app.launch()
        let player = app.otherElements["Player"]
        XCTAssert(player.waitForExistence(timeout: 15), "no player in the bar")
        let close = app.buttons["Close"]

        // The titles, not the play button beside them.
        player.coordinate(withNormalizedOffset: CGVector(dx: 0.4, dy: 0.5)).tap()
        XCTAssert(close.waitForExistence(timeout: 5), "a tap on the player doesn't open Now Playing")
        XCTAssert(app.buttons["Song menu"].exists, "Now Playing has no song menu")
        close.tap()
        XCTAssert(close.waitForNonExistence(timeout: 5), "Close doesn't close Now Playing")
        XCTAssert(player.waitForExistence(timeout: 5) && player.isHittable, "the player isn't back in the bar")

        player.coordinate(withNormalizedOffset: CGVector(dx: 0.4, dy: 0.5))
            .press(forDuration: 0.05, thenDragTo: player.coordinate(withNormalizedOffset: CGVector(dx: 0.4, dy: -2)))
        XCTAssert(close.waitForExistence(timeout: 5), "a swipe up on the player doesn't open Now Playing")
        let top = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.2))
        top.press(forDuration: 0.05, thenDragTo: app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.8)))
        XCTAssert(close.waitForNonExistence(timeout: 5), "a drag down doesn't close Now Playing")
        XCTAssert(player.waitForExistence(timeout: 5) && player.isHittable, "the player isn't back in the bar after a drag")
    }

    private func buttons(in snapshot: XCUIElementSnapshot) -> [XCUIElementSnapshot] {
        snapshot.elementType == .button ? [snapshot] : snapshot.children.flatMap { buttons(in: $0) }
    }

    /// The player is 48 pt, and Live is one line of text no taller than the limit's
    /// (about 18 pt; unlimited, it's over twice that).
    private func check(_ player: XCUIElement, _ live: XCUIElement, _ placement: String) {
        XCTAssert(live.waitForExistence(timeout: 5))
        XCTAssertEqual(player.frame.height, 48, accuracy: 0.5, "the player isn't 48 pt \(placement)")
        XCTAssertLessThanOrEqual(live.frame.height, 24, "Live is \(live.frame.height) pt tall \(placement)")
        XCTAssertGreaterThanOrEqual(live.frame.width, 20, "Live is squeezed \(placement)")
        XCTAssert(player.frame.contains(live.frame), "Live spills out of the player \(placement)")
    }
}
