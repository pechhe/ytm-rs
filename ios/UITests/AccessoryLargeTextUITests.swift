import XCTest

/// The radio in the tab bar's accessory at the largest text, on the narrowest iPhone: the
/// accessory's text stops at its limit (`AccessoryMetrics.largestText`), so Live stays on
/// one line and the accessory keeps the system's 48 pt, above the tabs and beside them
/// once they've minimized. Run on an iPhone SE (3rd generation) simulator, iOS 26.1 or
/// later; see ios/README.md.
final class AccessoryLargeTextUITests: XCTestCase {
    override func setUp() { continueAfterFailure = false }

    func testRadioAtAccessibilityXXXLOnSE() throws {
        let app = XCUIApplication()
        app.launchArguments = ["-YtmDemo", "YES", "-YtmDemoPanel", "radio", "-YtmDemoRadio", "YES",
                               "-YtmShell", "tabs",
                               "-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"]
        app.launch()
        try XCTSkipUnless(app.windows.firstMatch.frame.width == 375, "Run on iPhone SE (3rd generation)")

        let player = app.otherElements["Player"]
        XCTAssert(player.waitForExistence(timeout: 15), "no player in the accessory")
        let live = player.staticTexts["Live"]
        XCTAssert(live.waitForExistence(timeout: 20), "Live doesn't show in the accessory")
        check(player, live, "above the tabs")

        // Scroll On air down until the tabs minimize to one button beside the player.
        let other = app.tabBars.buttons["Smart"]
        for _ in 0..<4 where other.exists && other.isHittable {
            app.coordinate(withNormalizedOffset: CGVector(dx: 0.3, dy: 0.72))
                .press(forDuration: 0.05, thenDragTo: app.coordinate(withNormalizedOffset: CGVector(dx: 0.3, dy: 0.4)),
                       withVelocity: .slow, thenHoldForDuration: 0.1)
            _ = other.waitForNonExistence(timeout: 1)
        }
        XCTAssertFalse(other.exists && other.isHittable, "the tabs didn't minimize")
        XCTAssert(live.waitForExistence(timeout: 5))
        check(player, live, "beside the minimized tabs")
    }

    /// The accessory is 48 pt, and Live is one line of text no taller than the limit's
    /// (about 18 pt; unlimited, it's over twice that).
    private func check(_ player: XCUIElement, _ live: XCUIElement, _ placement: String) {
        XCTAssertEqual(player.frame.height, 48, accuracy: 0.5, "the accessory isn't 48 pt \(placement)")
        XCTAssertLessThanOrEqual(live.frame.height, 24, "Live is \(live.frame.height) pt tall \(placement)")
        XCTAssertGreaterThanOrEqual(live.frame.width, 20, "Live is squeezed \(placement)")
        XCTAssert(player.frame.contains(live.frame), "Live spills out of the accessory \(placement)")
    }
}
