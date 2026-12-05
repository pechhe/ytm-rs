import XCTest

/// An NTS mixtape's long-press menu is a station's: Save station while it isn't one of
/// Your stations, Remove once it is (as under Stations). Screenshot runs, signed out.
final class NtsMixtapeMenuUITests: XCTestCase {
    override func setUp() { continueAfterFailure = false }

    func testMixtapeMenuSavesThenRemoves() throws {
        let app = XCUIApplication()
        app.launchArguments = ["-YtmDemo", "YES", "-YtmDemoPanel", "radio", "-YtmDemoRadioPage", "nts"]
        app.launch()
        let mixtape = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Slow Focus'")).firstMatch
        XCTAssert(mixtape.waitForExistence(timeout: 20), "no Slow Focus mixtape")

        // Left saved by an earlier run: removed first.
        mixtape.press(forDuration: 1)
        if app.buttons["Remove"].waitForExistence(timeout: 3) {
            app.buttons["Remove"].tap()
            mixtape.press(forDuration: 1)
        }
        let save = app.buttons["Save station"]
        XCTAssert(save.waitForExistence(timeout: 5), "an unsaved mixtape offers Save station")
        shot("NTS mixtape menu, unsaved")
        save.tap()

        mixtape.press(forDuration: 1)
        let remove = app.buttons["Remove"]
        XCTAssert(remove.waitForExistence(timeout: 5), "a saved mixtape offers Remove")
        XCTAssertFalse(save.exists, "a saved mixtape isn't offered Save station")
        shot("NTS mixtape menu, saved")
        remove.tap()

        mixtape.press(forDuration: 1)
        XCTAssert(save.waitForExistence(timeout: 5), "removed, it's offered Save station again")
        app.tap()
    }

    private func shot(_ name: String) {
        let shot = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }
}
