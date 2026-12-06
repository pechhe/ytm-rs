import XCTest

/// The system refuses the audio session, as when a call or another app holds it: the
/// player says so in words, not the system's error code, and play asks again, which
/// clears it. Screenshot runs, signed out, on any simulator.
final class PlaybackProblemUITests: XCTestCase {
    override func setUp() { continueAfterFailure = false }

    func testRefusedAudioSaysWhyAndPlayTriesAgain() throws {
        let app = XCUIApplication()
        app.launchArguments = ["-YtmDemo", "YES", "-YtmDemoPanel", "library", "-YtmDemoAudioBusy", "YES",
                               "-YtmShell", "tabs"]
        app.launch()
        let player = app.otherElements["Player"]
        XCTAssert(player.waitForExistence(timeout: 15), "no player in the bar")
        let why = player.descendants(matching: .any)
            .matching(NSPredicate(format: "label CONTAINS %@", "Another app is using audio")).firstMatch
        XCTAssert(why.waitForExistence(timeout: 10), "the player doesn't say audio is in use")
        let raw = player.descendants(matching: .any)
            .matching(NSPredicate(format: "label CONTAINS %@", "couldn’t be completed")).firstMatch
        XCTAssertFalse(raw.exists, "the player shows the system's error text")

        player.buttons["Play"].tap()
        XCTAssert(why.waitForNonExistence(timeout: 5), "play doesn't try again")
    }
}
