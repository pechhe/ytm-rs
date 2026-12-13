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

    func testPlaylistSwipesPlayNextAndAddToQueue() {
        let app = launchQueued("playlist")
        checkSwipes(in: app.scrollViews, app: app, distance: 80,
                    right: "Happier Than Ever", left: "One More Time (Radio Edit)")
    }

    func testSmartPlaylistSwipesPlayNextAndAddToQueue() {
        let app = launchQueued("smart")
        checkSwipes(in: app.collectionViews, app: app, distance: 140,
                    right: "10% (feat. Kali Uchis)", left: "Delilah (pull me out of this)")
    }

    func testSearchPartialSwipesCloseWithoutQueueing() {
        let app = launchQueued("search")
        let title = "Happier Than Ever"
        let song = app.collectionViews.cells.staticTexts[title].firstMatch
        XCTAssertTrue(song.waitForExistence(timeout: 15))
        let restingX = song.frame.minX
        // A quick drag can lose enough travel to miss the old 40–59 pt resting range.
        // Move slowly and hold the endpoint, still short of commit even at full travel.
        for distance: CGFloat in [59, -59] {
            XCTAssertTrue(song.isHittable)
            let start = song.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
            let end = start.withOffset(CGVector(dx: distance, dy: 0))
            start.press(forDuration: 0.05, thenDragTo: end,
                        withVelocity: XCUIGestureVelocity(rawValue: 120), thenHoldForDuration: 0.2)
            let closed = NSPredicate { element, _ in
                guard let title = element as? XCUIElement else { return false }
                return abs(title.frame.minX - restingX) < 1
            }
            let returned = XCTNSPredicateExpectation(predicate: closed, object: song)
            XCTAssertEqual(XCTWaiter.wait(for: [returned], timeout: 3), .completed, "row stayed open")
            XCTAssertFalse(app.buttons["Undo"].exists)
            XCTAssertFalse(app.descendants(matching: .any).matching(NSPredicate(
                format: "label BEGINSWITH 'Playing next' OR label BEGINSWITH 'Added to queue'"
            )).firstMatch.exists)
        }
        checkQueue(["Glue", "Blinding Lights"], in: app)
    }

    func testSearchUndoPlayNextKeepsPreviouslyAppendedCopy() {
        let app = launchQueued("search")
        let title = "Happier Than Ever"
        let song = app.collectionViews.cells.staticTexts[title].firstMatch
        XCTAssertTrue(song.waitForExistence(timeout: 15))
        drag(song, dx: -80)
        checkConfirmation("Added to queue", title: title, in: app)
        drag(song, dx: 80)
        checkConfirmation("Playing next", title: title, in: app)
        undo(in: app)
        checkQueue(["Glue", "Blinding Lights", title], in: app)
    }

    func testUndoAddToQueueKeepsPreviouslyInsertedCopy() {
        let app = launchQueued("playlist")
        let title = "Happier Than Ever"
        let song = app.scrollViews.staticTexts[title].firstMatch
        XCTAssertTrue(song.waitForExistence(timeout: 15))
        drag(song, dx: 80)
        checkConfirmation("Playing next", title: title, in: app)
        drag(song, dx: -80)
        checkConfirmation("Added to queue", title: title, in: app)
        undo(in: app)
        checkQueue([title, "Glue", "Blinding Lights"], in: app)
    }

    func testShortDragAndVerticalScrollLeaveQueueAlone() {
        let app = launchQueued("playlist")
        let song = app.scrollViews.staticTexts["Happier Than Ever"].firstMatch
        XCTAssertTrue(song.waitForExistence(timeout: 15))
        let restingX = song.frame.minX
        drag(song, dx: 26)
        XCTAssertEqual(song.frame.minX, restingX, accuracy: 1, "a short brush left the row open")
        let before = song.frame.midY
        drag(song, dx: -110, dy: -220)
        XCTAssertLessThan(song.frame.midY, before, "the playlist didn't scroll")
        checkQueue(["Glue", "Blinding Lights"], in: app)
    }

    private func launchQueued(_ panel: String) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = ["-YtmDemo", "YES", "-YtmDemoPanel", panel, "-YtmDemoQueued", "YES",
                               "-YtmShell", "tabs"]
        app.launch()
        // On a fresh install the demo writes the songs before the library refreshes,
        // so its first attempt to build the queue can see an empty library.
        if !app.otherElements["Player"].waitForExistence(timeout: 3) {
            app.launch()
        }
        XCTAssertTrue(playing("Let It Happen", in: app), "The demo queue didn't start")
        return app
    }

    private func checkSwipes(in lists: XCUIElementQuery, app: XCUIApplication, distance: CGFloat,
                             right: String, left: String) {
        let list = lists.containing(.staticText, identifier: right).firstMatch
        XCTAssertTrue(list.waitForExistence(timeout: 15))
        drag(list.staticTexts[right].firstMatch, dx: distance)
        checkConfirmation("Playing next", title: right, in: app)
        drag(list.staticTexts[left].firstMatch, dx: -distance)
        checkConfirmation("Added to queue", title: left, in: app)
        checkQueue([right, "Glue", "Blinding Lights", left], in: app)
    }

    private func checkConfirmation(_ message: String, title: String, in app: XCUIApplication) {
        let status = app.descendants(matching: .any)
            .matching(NSPredicate(format: "label BEGINSWITH %@", message)).firstMatch
        XCTAssertTrue(status.waitForExistence(timeout: 4), "Missing \(message)")
        let undo = app.buttons["Undo"].firstMatch
        XCTAssertTrue(undo.wait(for: \.isHittable, toEqual: true, timeout: 3))
        XCTAssertEqual(undo.label, "Undo")
        XCTAssertTrue(app.frame.intersects(status.frame), "\(message) was offscreen")
        // The title may share the status label. Don't mistake the original row for the confirmation.
        if !status.label.contains(title) {
            let banner = status.frame
            XCTAssertTrue(app.staticTexts.matching(identifier: title).allElementsBoundByIndex.contains {
                banner.minY <= $0.frame.midY && $0.frame.midY <= banner.maxY
            }, "\(message) didn't show \(title)")
        }
    }

    private func undo(in app: XCUIApplication) {
        let button = app.buttons["Undo"].firstMatch
        button.tap()
        XCTAssertTrue(button.waitForNonExistence(timeout: 3))
    }

    private func drag(_ title: XCUIElement, dx: CGFloat, dy: CGFloat = 0) {
        XCTAssertTrue(title.isHittable, "Can't drag \(title.label)")
        let start = title.coordinate(withNormalizedOffset: CGVector(dx: dx > 0 ? 0.25 : 0.8, dy: 0.5))
        start.press(forDuration: 0.05, thenDragTo: start.withOffset(CGVector(dx: dx, dy: dy)),
                    withVelocity: XCUIGestureVelocity(rawValue: 350), thenHoldForDuration: 0)
    }

    private func checkQueue(_ titles: [String], in app: XCUIApplication) {
        XCTAssertFalse(app.staticTexts["You have songs queued"].exists, "drag treated as a tap")
        XCTAssertTrue(playing("Let It Happen", in: app))
        showQueue(app)
        let headings = ["History", "Now Playing", "Next in queue", "Next from: Late Night Drives"]
        let list = app.collectionViews.containing(NSPredicate(format: "label IN %@", headings)).firstMatch
        XCTAssertTrue(list.waitForExistence(timeout: 5))
        let nextInQueue = list.staticTexts["Next in queue"]
        let nextFrom = list.staticTexts["Next from: Late Night Drives"]
        // History can push either heading offscreen. Drag without coasting so the sticky
        // Next in queue header never scrolls over the first songs.
        for _ in 0..<8 {
            if nextFrom.exists && nextFrom.isHittable { break }
            let start = list.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.7))
            start.press(forDuration: 0.05, thenDragTo: start.withOffset(CGVector(dx: 0, dy: -100)),
                        withVelocity: .slow, thenHoldForDuration: 0.15)
        }
        XCTAssertTrue(nextInQueue.isHittable && nextFrom.isHittable, "Both queue headings must be visible")
        // The same songs also appear in Next from. Count only rows between the two headings.
        let top = nextInQueue.frame.maxY
        let bottom = nextFrom.frame.minY
        let queued = list.cells.allElementsBoundByIndex.filter { row in
            let y = row.frame.midY
            return top < y && y < bottom
        }
        XCTAssertEqual(queued.count, titles.count)
        for (row, title) in zip(queued, titles) {
            XCTAssertTrue(row.staticTexts[title].exists, "Expected \(title) in \(row)")
        }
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
    private func showQueue(_ app: XCUIApplication) {
        app.otherElements["Player"].coordinate(withNormalizedOffset: CGVector(dx: 0.4, dy: 0.5)).tap()
        let queue = app.buttons["Queue"]
        XCTAssert(queue.waitForExistence(timeout: 5), "Now Playing didn't open")
        queue.tap()
        let sheet = app.navigationBars["Queue"]
        XCTAssert(sheet.waitForExistence(timeout: 5), "the queue didn't open")
        let upperQuarter = app.frame.minY + app.frame.height / 4
        let expanded = NSPredicate { element, _ in
            guard let bar = element as? XCUIElement, bar.exists else { return false }
            return bar.frame.midY < upperQuarter
        }
        for _ in 0..<2 {
            if expanded.evaluate(with: sheet) { return }
            let start = sheet.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
            let end = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.1))
            start.press(forDuration: 0.05, thenDragTo: end, withVelocity: .slow, thenHoldForDuration: 0)
            let fullHeight = XCTNSPredicateExpectation(predicate: expanded, object: sheet)
            if XCTWaiter.wait(for: [fullHeight], timeout: 2) == .completed { return }
        }
        XCTFail("The queue sheet didn't expand to full height")
    }

    private func openQueue(_ app: XCUIApplication) -> XCUIElement {
        showQueue(app)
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
