import XCTest

/// The queue's two parts, as on the Mac: songs queued by hand wait in "Next in queue",
/// ahead of "Next from" the list playing, and a song tapped in a list while they wait
/// asks what it should do. Screenshot runs, signed out, on any simulator.
final class QueueUITests: XCTestCase {
    override func setUp() { continueAfterFailure = false }

    func testSongTappedWhileSongsAreQueuedAsksThenJoinsNextInQueue() throws {
        let app = XCUIApplication()
        // Late Night Drives open, its first song showing, Glue and Blinding Lights queued.
        app.launchArguments = ["-YtmDemo", "YES", "-YtmDemoPanel", "playlist", "-YtmDemoQueued", "YES",
                               "-YtmShell", "tabs"]
        app.launch()
        let latch = app.staticTexts["Latch (feat. Sam Smith)"].firstMatch
        XCTAssert(latch.waitForExistence(timeout: 15), "Late Night Drives didn't open")
        latch.tap()

        XCTAssert(app.staticTexts["You have songs queued"].waitForExistence(timeout: 5), "no question with songs queued")
        keep("Asked, with songs queued")
        // Add to queue is offered first.
        let answers = ["Add to queue", "Play next", "Play now"].map { app.buttons[$0].firstMatch }
        XCTAssert(answers.allSatisfy(\.exists), "an answer is missing")
        XCTAssertLessThan(answers[0].frame.minY, answers[1].frame.minY)
        XCTAssertLessThan(answers[1].frame.minY, answers[2].frame.minY)
        answers[0].tap()

        // Still the song it was: Add to queue doesn't play it.
        XCTAssert(playing("Let It Happen", in: app), "the song playing changed")
        let list = openQueue(app)
        let nextInQueue = list.staticTexts["Next in queue"]
        let nextFrom = list.staticTexts["Next from: Late Night Drives"]
        XCTAssert(reveal(nextFrom, in: list), "no Next from")
        // Glue, Blinding Lights, then Latch, the one just added, all before Next from.
        let queued = ["Glue", "Blinding Lights", "Latch (feat. Sam Smith)"].map { list.staticTexts[$0].firstMatch.frame.minY }
        XCTAssertLessThan(nextInQueue.frame.minY, queued[0])
        XCTAssertEqual(queued, queued.sorted(), "Next in queue isn't in the order queued")
        XCTAssertLessThan(queued[2], nextFrom.frame.minY, "the song added isn't in Next in queue")
        keep("Next in queue, then Next from")
    }

    /// Play now plays the song from its list, and the songs queued by hand still come next.
    func testPlayNowKeepsNextInQueue() throws {
        let app = XCUIApplication()
        app.launchArguments = ["-YtmDemo", "YES", "-YtmDemoPanel", "playlist", "-YtmDemoQueued", "YES",
                               "-YtmShell", "tabs"]
        app.launch()
        let delilah = app.staticTexts["Delilah (pull me out of this)"].firstMatch
        XCTAssert(delilah.waitForExistence(timeout: 15), "Late Night Drives didn't open")
        delilah.tap()
        let now = app.buttons["Play now"].firstMatch
        XCTAssert(now.waitForExistence(timeout: 5), "no question with songs queued")
        now.tap()

        XCTAssert(playing("Delilah", in: app), "Play now didn't play it")
        let list = openQueue(app)
        let nextFrom = list.staticTexts["Next from: Late Night Drives"]
        XCTAssert(reveal(nextFrom, in: list), "no Next from")
        let glue = list.staticTexts["Glue"].firstMatch
        let lights = list.staticTexts["Blinding Lights"].firstMatch
        XCTAssertLessThan(list.staticTexts["Next in queue"].frame.minY, glue.frame.minY, "Next in queue went")
        XCTAssertLessThan(glue.frame.minY, lights.frame.minY)
        XCTAssertLessThan(lights.frame.minY, nextFrom.frame.minY)
        // Next from picks up after it in its list.
        let after = list.staticTexts["10% (feat. Kali Uchis)"].firstMatch
        XCTAssert(reveal(after, in: list) && nextFrom.frame.minY < after.frame.minY, "Next from isn't the rest of the list")
    }

    /// The bar's player shows `title`.
    private func playing(_ title: String, in app: XCUIApplication) -> Bool {
        let player = app.otherElements["Player"]
        guard player.waitForExistence(timeout: 5) else { return false }
        return player.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@", title)).firstMatch
            .waitForExistence(timeout: 5)
    }

    /// `element`, scrolled to in `list` if it's further down.
    private func reveal(_ element: XCUIElement, in list: XCUIElement) -> Bool {
        for _ in 0..<3 where !element.waitForExistence(timeout: 2) {
            list.swipeUp(velocity: .slow)
        }
        return element.exists
    }

    /// Now Playing's queue, opened all the way.
    private func openQueue(_ app: XCUIApplication) -> XCUIElement {
        app.otherElements["Player"].coordinate(withNormalizedOffset: CGVector(dx: 0.4, dy: 0.5)).tap()
        let queue = app.buttons["Queue"]
        XCTAssert(queue.waitForExistence(timeout: 5), "Now Playing didn't open")
        queue.tap()
        let sheet = app.navigationBars["Queue"]
        XCTAssert(sheet.waitForExistence(timeout: 5), "the queue didn't open")
        sheet.swipeUp()
        let list = app.collectionViews.containing(.staticText, identifier: "Next in queue").firstMatch
        XCTAssert(list.waitForExistence(timeout: 5), "no Next in queue")
        return list
    }

    /// A screenshot kept with the test's results.
    private func keep(_ name: String) {
        let shot = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }
}
