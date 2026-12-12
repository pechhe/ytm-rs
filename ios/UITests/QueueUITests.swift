import XCTest

/// The queue's two parts, as on the Mac: songs queued by hand wait in "Next in queue",
/// ahead of "Next from" the list playing, and a song tapped in a list while they wait
/// asks what it should do. Screenshot runs, signed out, on any simulator.
final class QueueUITests: XCTestCase {
    override func setUp() { continueAfterFailure = false }

    func testNowPlayingNextAndPreviousKeepTransportInPlace() throws {
        let app = XCUIApplication()
        app.launchArguments = ["-YtmDemo", "YES", "-YtmDemoTrack", "1", "-YtmShell", "tabs"]
        app.launch()
        let next = app.buttons["Next"].firstMatch
        let previous = app.buttons["Previous"].firstMatch
        let short = app.staticTexts["Happier Than Ever"].firstMatch
        let long = app.staticTexts["One More Time (Radio Edit)"].firstMatch
        XCTAssertTrue(short.waitForExistence(timeout: 15))
        let titleFrame = short.frame
        let nextFrame = next.frame
        let previousFrame = previous.frame

        func check(_ title: XCUIElement, after action: String) {
            XCTAssertTrue(title.waitForExistence(timeout: 5))
            XCTAssertEqual(title.frame.minX, titleFrame.minX, accuracy: 1)
            XCTAssertEqual(title.frame.midY, titleFrame.midY, accuracy: 1)
            XCTAssertEqual(next.frame.size, nextFrame.size)
            XCTAssertEqual(previous.frame.size, previousFrame.size)
            XCTAssertEqual(next.frame.midX, nextFrame.midX, accuracy: 1)
            XCTAssertEqual(previous.frame.midX, previousFrame.midX, accuracy: 1)
            XCTAssertEqual(next.frame.midY, nextFrame.midY, accuracy: 1)
            XCTAssertEqual(previous.frame.midY, previousFrame.midY, accuracy: 1)
            keep(action)
        }

        next.tap()
        check(long, after: "Next — One More Time")
        previous.tap()
        check(short, after: "Previous — Happier Than Ever")
    }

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

    /// Clear empties "Next in queue" and leaves "Next from" as it was.
    func testClearEmptiesNextInQueueAndKeepsNextFrom() throws {
        let app = XCUIApplication()
        app.launchArguments = ["-YtmDemo", "YES", "-YtmDemoPanel", "playlist", "-YtmDemoQueued", "YES",
                               "-YtmShell", "tabs"]
        app.launch()
        XCTAssert(app.staticTexts["Latch (feat. Sam Smith)"].firstMatch.waitForExistence(timeout: 15), "Late Night Drives didn't open")
        let list = openQueue(app)
        XCTAssert(list.staticTexts["Glue"].firstMatch.exists, "nothing queued to clear")
        let clear = list.buttons["Clear"].firstMatch
        XCTAssert(clear.waitForExistence(timeout: 5), "no Clear on Next in queue")
        keep("Next in queue, with Clear")
        clear.tap()

        // The list now, found by what's left in it.
        XCTAssert(app.staticTexts["Next in queue"].waitForNonExistence(timeout: 5), "Next in queue is still there")
        let after = app.collectionViews.containing(.staticText, identifier: "Next from: Late Night Drives").firstMatch
        XCTAssert(after.waitForExistence(timeout: 5), "Next from went with it")
        // Glue and Blinding Lights are Late Night Drives' too: only those copies, in Next from, are left.
        let nextFrom = after.staticTexts["Next from: Late Night Drives"]
        for title in ["Glue", "Blinding Lights"] {
            let above = after.staticTexts.matching(identifier: title).allElementsBoundByIndex.filter { $0.frame.minY < nextFrom.frame.minY }
            XCTAssert(above.isEmpty, "\(title) is still queued")
        }
        XCTAssert(after.staticTexts["Let It Happen"].exists, "the song playing changed")
        XCTAssert(reveal(after.staticTexts["Latch (feat. Sam Smith)"].firstMatch, in: after), "Next from lost its songs")
        keep("Next in queue cleared, Next from kept")
    }

    /// A question tapped away is forgotten: a song that plays at once afterwards doesn't
    /// bring it back.
    func testQuestionTappedAwayIsForgotten() throws {
        let app = XCUIApplication()
        app.launchArguments = ["-YtmDemo", "YES", "-YtmDemoPanel", "playlist", "-YtmDemoQueued", "YES",
                               "-YtmShell", "tabs"]
        app.launch()
        let latch = app.staticTexts["Latch (feat. Sam Smith)"].firstMatch
        XCTAssert(latch.waitForExistence(timeout: 15), "Late Night Drives didn't open")
        latch.tap()
        let question = app.staticTexts["You have songs queued"]
        XCTAssert(question.waitForExistence(timeout: 5), "no question with songs queued")
        // Tapped away, not answered.
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.12)).tap()
        XCTAssert(question.waitForNonExistence(timeout: 5), "the question didn't go")

        // The song playing, tapped: it plays on, and nothing is asked.
        app.staticTexts["Let It Happen"].firstMatch.tap()
        XCTAssertFalse(question.waitForExistence(timeout: 3), "the question tapped away came back")
        XCTAssert(playing("Let It Happen", in: app), "the song playing changed")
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
