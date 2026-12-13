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

    #if targetEnvironment(simulator)
    func testOutputSlideKeepsTransportAvailable() {
        let app = launchQueued("playlist")
        let queue = openNowPlaying(app)
        let output = app.buttons["AudioOutput"].firstMatch
        XCTAssertTrue(output.waitForExistence(timeout: 5))
        XCTAssertFalse((output.value as? String ?? "").isEmpty, "No device name for VoiceOver")
        // Drag across the label as well as the icon. Lifting must not present
        // the route picker or dismiss Now Playing. Never adjust a real device.
        let from = output.coordinate(withNormalizedOffset: CGVector(dx: 0.2, dy: 0.5))
        let to = output.coordinate(withNormalizedOffset: CGVector(dx: 0.8, dy: 0.5))
        from.press(forDuration: 0.12, thenDragTo: to)
        queue.tap()
        XCTAssertTrue(app.collectionViews["NowPlayingQueue"].waitForExistence(timeout: 5))
    }
    #endif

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

    private func launchQueued(_ panel: String, manual: Bool = true, history: Bool = false) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = ["-YtmDemo", "YES", "-YtmDemoPanel", panel, "-YtmDemoQueued", manual ? "YES" : "NO",
                               "-YtmShell", "tabs"]
        if history { app.launchArguments += ["-YtmDemoQueueHistory", "YES"] }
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
        checkManualRows(titles, in: openQueue(app))
    }

    private func handle(_ title: String, in list: XCUIElement) -> XCUIElement {
        list.descendants(matching: .any).matching(identifier: "Reorder \(title)").firstMatch
    }

    /// Count every row between the headings, not copies in History or Next from.
    /// On short screens keep the last checked row in view as the pages overlap.
    private func checkManualRows(_ titles: [String], in list: XCUIElement) {
        let heading = list.staticTexts["Next in queue"]
        let continuation = list.staticTexts["Next from: Late Night Drives"]
        XCTAssertTrue(heading.wait(for: \.isHittable, toEqual: true, timeout: 5))
        var checked = 0
        for _ in 0...titles.count {
            let visibleEnd = continuation.exists && continuation.isHittable
            let bottom = visibleEnd ? continuation.frame.minY : list.frame.maxY
            let top: CGFloat
            if checked == 0 {
                top = heading.frame.maxY
            } else {
                let anchor = handle(titles[checked - 1], in: list)
                XCTAssertTrue(anchor.exists, "Lost the last checked song while scrolling")
                top = anchor.frame.maxY
            }
            let rows = list.cells.allElementsBoundByIndex.filter {
                let y = $0.frame.midY
                return top < y && y < bottom
            }.sorted { $0.frame.midY < $1.frame.midY }
            for row in rows {
                // The first song's mix action occupies its own cell, not a queue slot.
                if checked == 1 && row.buttons["MixNow"].exists { continue }
                guard checked < titles.count else { return XCTFail("Extra queued row: \(row)") }
                let title = titles[checked]
                XCTAssertTrue(row.staticTexts[title].exists, "Expected \(title) in \(row)")
                XCTAssertTrue(handle(title, in: row).exists, "Missing handle for \(title)")
                checked += 1
            }
            if visibleEnd {
                XCTAssertEqual(checked, titles.count)
                return
            }
            XCTAssertGreaterThan(checked, 0)
            scrollForward(in: list)
        }
        XCTFail("Couldn't reach Next from")
    }

    func testShuffleAndRepeatKeepTheManualQueueNext() {
        let app = launchQueued("playlist")
        let queue = openNowPlaying(app)
        for mode in ["Shuffle off", "Shuffle on", "Smart Shuffle on", "Repeat off", "Repeat all", "Repeat one"] {
            let button = app.buttons[mode].firstMatch
            XCTAssertTrue(button.wait(for: \.isHittable, toEqual: true, timeout: 5), mode)
            button.tap()
        }
        XCTAssertTrue(app.buttons["Shuffle off"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["Repeat off"].waitForExistence(timeout: 5))
        queue.tap()
        let list = app.collectionViews["NowPlayingQueue"]
        checkManualRows(["Glue", "Blinding Lights"], in: list)
        queue.tap()
        XCTAssertTrue(list.waitForNonExistence(timeout: 5))
        app.buttons["Next"].firstMatch.tap()
        XCTAssertTrue(app.staticTexts["Glue"].firstMatch.wait(for: \.isHittable, toEqual: true, timeout: 5))
    }

    func testDJTapTurnsOffMixingAndHoldingOpensSettingsWithoutTurningItBackOn() {
        let app = launchQueued("playlist")
        let queue = openNowPlaying(app)
        let dj = app.buttons["DJ mixing"]
        dj.tap()
        XCTAssertEqual(dj.value as? String, "Off")
        queue.tap()
        let list = app.collectionViews["NowPlayingQueue"]
        XCTAssertTrue(list.waitForExistence(timeout: 5))
        XCTAssertFalse(list.buttons["MixNow"].exists)
        dj.tap()
        XCTAssertTrue(list.buttons["MixNow"].waitForExistence(timeout: 5))
        dj.tap()
        XCTAssertTrue(list.buttons["MixNow"].waitForNonExistence(timeout: 5))
        dj.press(forDuration: 0.6)
        XCTAssertTrue(app.staticTexts["Next transition"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["MixNow"].exists)
    }

    func testMixActionAppearsUnderNextSongAndInDJPanelOnly() {
        let app = launchQueued("playlist")
        let queue = openNowPlaying(app)
        let list = app.collectionViews["NowPlayingQueue"]
        let actions = app.buttons.matching(identifier: "MixNow")
        let pill = app.buttons.matching(NSPredicate(format: "label CONTAINS 'Mix into '")).firstMatch
        XCTAssertFalse(list.exists)
        XCTAssertFalse(pill.exists)
        XCTAssertEqual(actions.count, 0)
        keep("Now Playing without the mix pill")

        queue.tap()
        let mix = list.buttons["MixNow"]
        XCTAssertTrue(mix.wait(for: \.isHittable, toEqual: true, timeout: 5))
        XCTAssertEqual(actions.count, 1)
        // History and the playlist can contain both songs. Only manual rows have handles.
        let glue = list.cells.containing(.any, identifier: "Reorder Glue").element.staticTexts["Glue"]
        let lights = list.cells.containing(.any, identifier: "Reorder Blinding Lights").element.staticTexts["Blinding Lights"]
        XCTAssertTrue(glue.waitForExistence(timeout: 5))
        XCTAssertTrue(lights.waitForExistence(timeout: 5))
        XCTAssertLessThan(glue.frame.maxY, mix.frame.midY)
        XCTAssertLessThan(mix.frame.midY, lights.frame.minY)
        keep("Mix action under Glue only")

        queue.tap()
        XCTAssertTrue(list.waitForNonExistence(timeout: 5))
        XCTAssertFalse(pill.exists)
        XCTAssertEqual(actions.count, 0)
        app.buttons["DJ mixing"].press(forDuration: 0.6)
        XCTAssertTrue(app.staticTexts["Next transition"].waitForExistence(timeout: 5))
        XCTAssertTrue(actions.firstMatch.wait(for: \.isHittable, toEqual: true, timeout: 5))
        XCTAssertEqual(actions.count, 1)
        XCTAssertFalse(list.exists)
        keep("Mix action in DJ settings with queue closed")
    }

    func testQueueOpensOnUpcomingAndScrollsBackThroughHistory() {
        let app = launchQueued("playlist", history: true)
        let list = openQueue(app)
        let next = app.buttons["Next"].firstMatch
        let queue = app.buttons["Queue"]
        let history = list.staticTexts["History"]
        let heading = list.staticTexts["Next in queue"]

        func checkStart() {
            XCTAssertTrue(heading.wait(for: \.isHittable, toEqual: true, timeout: 5))
            XCTAssertLessThan(heading.frame.midY - list.frame.minY, 60)
            XCTAssertTrue(handle("Glue", in: list).isHittable)
            XCTAssertFalse(history.exists && history.isHittable)
        }

        checkStart()
        let title = currentTitle("Let It Happen", below: list, in: app)
        let transport = next.frame
        XCTAssertGreaterThan(transport.minY, title.maxY)
        keep("Upcoming above the player")
        for _ in 0..<6 {
            if history.exists && history.isHittable { break }
            list.swipeDown()
            XCTAssertTrue(list.exists, "Scrolling the queue dismissed Now Playing")
        }
        XCTAssertTrue(history.isHittable)
        XCTAssertFalse(heading.exists && heading.isHittable)
        XCTAssertEqual(currentTitle("Let It Happen", below: list, in: app).midY, title.midY, accuracy: 1)
        XCTAssertEqual(next.frame.midY, transport.midY, accuracy: 1)
        XCTAssertTrue(next.isHittable)
        keep("History above the fixed player")

        queue.tap()
        XCTAssertTrue(list.waitForNonExistence(timeout: 5))
        queue.tap()
        checkStart()
        keep("Reopened on upcoming")
    }

    func testDraggingOnlyQueuedSongCannotMoveItIntoNextFrom() {
        let app = launchQueued("playlist", manual: false)
        let title = "One More Time (Radio Edit)"
        let song = app.scrollViews.staticTexts[title].firstMatch
        XCTAssertTrue(song.waitForExistence(timeout: 15))
        drag(song, dx: -80)
        checkConfirmation("Added to queue", title: title, in: app)

        let list = openQueue(app)
        checkManualRows([title], in: list)
        let grip = handle(title, in: list)
        let next = list.cells.staticTexts["Happier Than Ever"].firstMatch
        XCTAssertTrue(grip.wait(for: \.isHittable, toEqual: true, timeout: 5))
        XCTAssertTrue(next.wait(for: \.isHittable, toEqual: true, timeout: 5))
        let start = grip.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
        let end = start.withOffset(CGVector(dx: 0, dy: next.frame.midY - grip.frame.midY))
        start.press(forDuration: 0.6, thenDragTo: end, withVelocity: .slow, thenHoldForDuration: 0.3)

        checkManualRows([title], in: list)
        checkContinuation("Happier Than Ever", in: list)
        _ = currentTitle("Let It Happen", below: list, in: app)
        keep("Only queued song stays above Next from")
    }

    func testDraggingQueueHandleChangesWhatPlaysNext() {
        let app = launchQueued("playlist")
        let list = openQueue(app)
        let glue = handle("Glue", in: list)
        let lights = handle("Blinding Lights", in: list)
        XCTAssertTrue(glue.wait(for: \.isHittable, toEqual: true, timeout: 5))
        XCTAssertTrue(lights.isHittable)
        XCTAssertLessThan(glue.frame.midY, lights.frame.midY)
        let start = glue.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
        let end = lights.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.8))
        start.press(forDuration: 0.6, thenDragTo: end, withVelocity: .slow, thenHoldForDuration: 0.3)
        checkManualRows(["Blinding Lights", "Glue"], in: list)
        keep("Blinding Lights moved ahead of Glue")

        // The playlist contains both songs too. Close the list before reading the active title.
        app.buttons["Queue"].tap()
        XCTAssertTrue(list.waitForNonExistence(timeout: 5))
        for title in ["Blinding Lights", "Glue", "Happier Than Ever"] {
            app.buttons["Next"].firstMatch.tap()
            XCTAssertTrue(app.staticTexts[title].firstMatch.wait(for: \.isHittable, toEqual: true, timeout: 5),
                          "Expected \(title) to play")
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
        checkManualRows(["Glue", "Blinding Lights", "Latch (feat. Sam Smith)"], in: openQueue(app))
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
        checkManualRows(["Glue", "Blinding Lights"], in: list)
        checkContinuation("10% (feat. Kali Uchis)", in: list)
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

        XCTAssertTrue(list.staticTexts["Next in queue"].waitForNonExistence(timeout: 5), "Next in queue is still there")
        let nextFrom = list.staticTexts["Next from: Late Night Drives"]
        XCTAssertTrue(nextFrom.wait(for: \.isHittable, toEqual: true, timeout: 5), "Next from went with it")
        XCTAssertLessThan(nextFrom.frame.midY - list.frame.minY, 60)
        for title in ["Glue", "Blinding Lights"] {
            XCTAssertFalse(handle(title, in: list).exists)
            let above = list.staticTexts.matching(identifier: title).allElementsBoundByIndex.filter {
                $0.frame.minY < nextFrom.frame.minY
            }
            XCTAssertTrue(above.isEmpty, "\(title) is still queued")
        }
        _ = currentTitle("Let It Happen", below: list, in: app)
        checkContinuation("Latch (feat. Sam Smith)", in: list)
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

    private func scrollForward(in list: XCUIElement) {
        let start = list.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.8))
        let distance = min(100, list.frame.height * 0.35)
        start.press(forDuration: 0.05, thenDragTo: start.withOffset(CGVector(dx: 0, dy: -distance)),
                    withVelocity: .slow, thenHoldForDuration: 0.15)
    }

    private func checkContinuation(_ title: String, in list: XCUIElement) {
        let heading = list.staticTexts["Next from: Late Night Drives"]
        for _ in 0..<6 {
            let songs = list.cells.staticTexts.matching(identifier: title).allElementsBoundByIndex
            let top = heading.exists ? heading.frame.maxY : list.frame.minY
            if songs.contains(where: { $0.isHittable && $0.frame.midY > top }) {
                XCTAssertFalse(handle(title, in: list).exists)
                return
            }
            scrollForward(in: list)
        }
        XCTFail("Missing \(title) in Next from")
    }

    private func currentTitle(_ title: String, below list: XCUIElement, in app: XCUIApplication) -> CGRect {
        let matches = app.staticTexts.matching(identifier: title).allElementsBoundByIndex
        guard let active = matches.first(where: { $0.isHittable && $0.frame.midY > list.frame.maxY }) else {
            XCTFail("Missing \(title) below the queue")
            return .zero
        }
        return active.frame
    }

    private func openNowPlaying(_ app: XCUIApplication) -> XCUIElement {
        app.otherElements["Player"].coordinate(withNormalizedOffset: CGVector(dx: 0.4, dy: 0.5)).tap()
        let queue = app.buttons["Queue"]
        XCTAssertTrue(queue.wait(for: \.isHittable, toEqual: true, timeout: 5), "Now Playing didn't open")
        return queue
    }

    private func openQueue(_ app: XCUIApplication) -> XCUIElement {
        openNowPlaying(app).tap()
        let list = app.collectionViews["NowPlayingQueue"]
        XCTAssertTrue(list.waitForExistence(timeout: 5), "The inline queue didn't open")
        XCTAssertTrue(list.staticTexts["Next in queue"].wait(for: \.isHittable, toEqual: true, timeout: 5))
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
