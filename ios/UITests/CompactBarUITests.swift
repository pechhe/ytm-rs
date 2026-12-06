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
        XCTAssertEqual(Set(buttons.keys), ["Home", "Radio", "Library"])
        for (name, frame) in buttons {
            XCTAssert(shown.frame.contains(frame), "\(name) spills out of the tabs")
            XCTAssertGreaterThanOrEqual(frame.width, 44, "\(name) is squeezed")
        }

        // Picking one shows it and closes the tabs, the player back beside them.
        choices.buttons["Library"].tap()
        XCTAssert(choices.waitForNonExistence(timeout: 3), "the tabs stay open after a pick")
        XCTAssertEqual(tabs.label, "Library")
        XCTAssert(app.navigationBars["Library"].waitForExistence(timeout: 3), "Library isn't showing")
        check(player, live, "on Library")
    }

    /// With nothing playing, the tabs stay open beside Search, as the system's tab bar,
    /// across the bar: no circle for them and no gap where the player would be. Picking
    /// one, scrolling or leaving them alone keeps them open; a song started folds them into
    /// their circle beside the player.
    func testNothingPlayingKeepsTheTabsOpen() throws {
        let app = XCUIApplication()
        // Late Night Drives open, nothing queued; left alone, the tabs would close in 1 s.
        app.launchArguments = ["-YtmDemo", "YES", "-YtmDemoPanel", "playlist", "-YtmDemoIdle", "YES",
                               "-YtmShell", "tabs", "-YtmBarIdle", "1"]
        app.launch()
        let window = app.windows.firstMatch.frame
        let choices = app.otherElements["Tab choices"]
        let search = app.buttons["Search"]
        let player = app.otherElements["Player"]
        XCTAssert(choices.waitForExistence(timeout: 15), "the tabs aren't open with nothing playing")
        XCTAssertFalse(app.buttons["Tabs"].exists, "the tabs' circle shows with nothing playing")
        XCTAssertFalse(player.exists, "a player shows with nothing playing")
        let idleSearch = search.frame

        // From the bar's edge to Search, all three whole, in line with Search, and no
        // higher than the room lists keep under the bar (83 pt). The tabs' frame is
        // inside their 4 pt padding.
        let shown = try choices.snapshot()
        let pill = shown.frame.insetBy(dx: -4, dy: -4)
        XCTAssertEqual(pill.minX, 28, accuracy: 0.5, "the tabs don't start at the bar's edge")
        XCTAssertEqual(search.frame.maxX, window.maxX - 28, accuracy: 0.5, "Search isn't at the bar's end")
        XCTAssertEqual(search.frame.minX - pill.maxX, 14, accuracy: 0.5, "a gap between the tabs and Search")
        XCTAssertEqual(pill.midY, search.frame.midY, accuracy: 0.5, "the tabs aren't in line with Search")
        XCTAssertGreaterThanOrEqual(pill.minY, window.maxY - 83 - 0.5, "the tabs reach above the lists' clearance")
        let buttons = Dictionary(buttons(in: shown).map { ($0.label, $0.frame) }, uniquingKeysWith: { a, _ in a })
        XCTAssertEqual(Set(buttons.keys), ["Home", "Radio", "Library"])
        for (name, frame) in buttons {
            XCTAssert(shown.frame.contains(frame), "\(name) spills out of the tabs")
        }

        // Home picked, and Library again: the tabs stay open, the one showing marked.
        choices.buttons["Home"].tap()
        XCTAssert(app.navigationBars["Home"].waitForExistence(timeout: 3), "Home isn't showing")
        XCTAssert(choices.buttons["Home"].isSelected, "Home isn't marked")
        XCTAssert(choices.exists, "the tabs close on a pick with nothing playing")
        choices.buttons["Library"].tap()
        XCTAssert(choices.buttons["Library"].waitForSelection(), "Library isn't marked")

        // Left alone past the idle time, still open.
        let song = app.staticTexts["Latch (feat. Sam Smith)"].firstMatch
        XCTAssert(song.waitForExistence(timeout: 10), "Late Night Drives didn't open")
        XCTAssertFalse(choices.waitForNonExistence(timeout: 3), "the tabs close left alone with nothing playing")
        // Scrolled, still open.
        app.swipeUp()
        app.swipeDown()
        XCTAssert(choices.exists, "the tabs close on a scroll with nothing playing")

        // A song started: the tabs fold into their circle, the player beside it.
        song.tap()
        XCTAssert(player.waitForExistence(timeout: 10), "no player once a song starts")
        XCTAssert(choices.waitForNonExistence(timeout: 3), "the tabs stay open once a song starts")
        let tabs = app.buttons["Tabs"]
        XCTAssert(tabs.waitForExistence(timeout: 3), "no tabs' circle once a song starts")
        XCTAssertEqual(tabs.label, "Library")
        XCTAssertEqual(search.frame, idleSearch, "Search moves as the tabs fold")
        for circle in [tabs, search] {
            XCTAssertEqual(circle.frame.midY, player.frame.midY, accuracy: 0.5, "\(circle.label) isn't in line with the player")
        }
        XCTAssertLessThan(tabs.frame.maxX, player.frame.minX, "the tabs' circle overlaps the player")
        XCTAssertLessThan(player.frame.maxX, search.frame.minX, "the player overlaps Search")
    }

    /// While something plays, the tabs' circle opens them in place of the player; picking
    /// one closes them on it, and so does a scroll.
    func testTabsOpenFromTheirCircleAndCloseOnAPickOrAScroll() throws {
        let app = XCUIApplication()
        app.launchArguments = ["-YtmDemo", "YES", "-YtmDemoPanel", "library", "-YtmShell", "tabs", "-YtmBarIdle", "60"]
        app.launch()
        let tabs = app.buttons["Tabs"]
        let player = app.otherElements["Player"]
        let choices = app.otherElements["Tab choices"]
        XCTAssert(player.waitForExistence(timeout: 15), "no player in the bar")
        XCTAssert(tabs.exists && app.buttons["Search"].exists, "the circles aren't either side of the player")
        XCTAssertFalse(choices.exists, "the tabs are open while something plays")

        tabs.tap()
        XCTAssert(choices.waitForExistence(timeout: 3), "the tabs don't open")
        XCTAssertFalse(player.exists, "the player shows beside the open tabs")
        choices.buttons["Home"].tap()
        XCTAssert(choices.waitForNonExistence(timeout: 3), "the tabs stay open after a pick")
        XCTAssert(player.waitForExistence(timeout: 3), "the player isn't back after a pick")
        XCTAssertEqual(tabs.label, "Home")
        XCTAssert(app.navigationBars["Home"].waitForExistence(timeout: 3), "Home isn't showing")

        tabs.tap()
        XCTAssert(choices.waitForExistence(timeout: 3), "the tabs don't open again")
        app.navigationBars["Home"].swipeUp()
        XCTAssert(choices.waitForNonExistence(timeout: 3), "the tabs stay open after a scroll")
        XCTAssert(player.waitForExistence(timeout: 3), "the player isn't back after a scroll")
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

extension XCUIElement {
    /// Whether it's marked selected within `timeout` seconds.
    func waitForSelection(timeout: TimeInterval = 3) -> Bool {
        let selected = XCTNSPredicateExpectation(predicate: NSPredicate(format: "isSelected == true"), object: self)
        return XCTWaiter.wait(for: [selected], timeout: timeout) == .completed
    }
}
