import XCTest
import UIKit

/// Home, and Library with Smart Playlists in it, from screenshot runs' fixtures (signed out,
/// Home's shelves seeded), on any simulator with iOS 26.1 or later (the compact bar).
final class HomeUITests: XCTestCase {
    override func setUp() { continueAfterFailure = false }

    /// Home, the first tab, its tabs open with nothing playing: chips that select and clear,
    /// Listen again's cards and Quick picks' songs. A song tapped plays, and the tabs fold
    /// into Home's circle beside the player.
    func testHomePlaysAQuickPickAndFoldsTheTabs() throws {
        let app = XCUIApplication()
        app.launchArguments = ["-YtmDemo", "YES", "-YtmDemoPanel", "home", "-YtmDemoIdle", "YES", "-YtmShell", "tabs"]
        app.launch()
        XCTAssert(app.navigationBars["Home"].waitForExistence(timeout: 15), "Home isn't showing")
        let choices = app.otherElements["Tab choices"]
        XCTAssert(choices.waitForExistence(timeout: 5), "the tabs aren't open with nothing playing")
        XCTAssert(choices.buttons["Home"].isSelected, "Home isn't marked")
        let order = ["Home", "Radio", "Library"].map { choices.buttons[$0].frame.minX }
        XCTAssertEqual(order, order.sorted(), "the tabs aren't Home, Radio, Library")

        for shelf in ["Listen again", "Quick picks", "Your playlists"] {
            XCTAssert(app.staticTexts[shelf].waitForExistence(timeout: 5) || reveal(app.staticTexts[shelf], in: app), "no \(shelf)")
        }
        let relax = app.buttons["Relax"]
        XCTAssert(relax.exists, "no chips")
        relax.tap()
        XCTAssert(relax.waitForSelection(), "a chip tapped isn't selected")
        relax.tap()
        XCTAssertFalse(relax.waitForSelection(timeout: 1), "the selected chip tapped again isn't cleared")

        // Happier Than Ever is a Quick pick, not a card.
        let song = app.staticTexts["Happier Than Ever"].firstMatch
        XCTAssert(song.waitForExistence(timeout: 5), "no Quick picks' songs")
        song.tap()
        let player = app.otherElements["Player"]
        XCTAssert(player.waitForExistence(timeout: 10), "no player once a Quick pick plays")
        XCTAssert(player.staticTexts["Happier Than Ever"].waitForExistence(timeout: 5), "the player isn't playing the song tapped")
        XCTAssert(choices.waitForNonExistence(timeout: 3), "the tabs stay open once a song plays")
        XCTAssertEqual(app.buttons["Tabs"].label, "Home")
    }

    /// A chip whose Home doesn't load leaves the shelves showing, with why and Try Again,
    /// which asks for that chip again (not more shelves); a chip with nothing says so,
    /// with Clear Filter; and of two chips tapped in a row, the first one's answer, come
    /// first, neither ends the second's loading nor is shown. The demo's pages: Party
    /// fails once, Focus is empty, Relax is quick and Energize slow.
    func testChipsFailEmptyAndRace() throws {
        let app = launchHome()
        let chips = app.descendants(matching: .any)["Home chips"]
        XCTAssert(app.staticTexts["Listen again"].waitForExistence(timeout: 10), "no shelves")

        // Party fails: the shelves stay, the banner says why, and Try Again brings Party.
        let party = app.buttons["Party"]
        party.tap()
        let banner = app.otherElements["Home error"]
        XCTAssert(banner.waitForExistence(timeout: 5), "no banner when a chip's Home fails")
        XCTAssert(app.staticTexts["Listen again"].exists, "the shelves went when a chip's Home failed")
        XCTAssertFalse(party.isSelected, "a chip whose Home failed is selected")
        banner.buttons["Try Again"].tap()
        XCTAssert(party.waitForSelection(timeout: 5), "Try Again didn't bring the chip's Home")
        XCTAssert(banner.waitForNonExistence(timeout: 3), "the banner stays once Home loads")

        // Focus has nothing: it says so, and Clear Filter brings Home back.
        app.buttons["Focus"].tap()
        XCTAssert(app.staticTexts["Nothing Here Yet"].waitForExistence(timeout: 5), "no empty state for a chip with nothing")
        XCTAssertFalse(app.staticTexts["Loading Home"].exists, "an empty Home reads as loading")
        app.buttons["Clear Filter"].tap()
        XCTAssert(app.staticTexts["Listen again"].waitForExistence(timeout: 5), "Clear Filter didn't bring Home back")
        XCTAssertFalse(app.buttons["Focus"].isSelected, "Clear Filter left the chip selected")

        // Relax, then at once Energize: Relax's answer comes first and is dropped, and
        // Home stays loading until Energize's.
        app.buttons["Relax"].tap()
        app.buttons["Energize"].tap()
        XCTAssertEqual(chips.value as? String, "Loading", "no loading once a chip is tapped")
        let loaded = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value != 'Loading'"), object: chips)
        XCTAssertEqual(XCTWaiter.wait(for: [loaded], timeout: 2), .timedOut, "the first chip's answer ended the second's loading")
        XCTAssert(app.buttons["Energize"].waitForSelection(timeout: 6), "the chip tapped last isn't the one selected")
        XCTAssertFalse(app.buttons["Relax"].isSelected, "the chip tapped first is selected")
        let done = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value != 'Loading'"), object: chips)
        XCTAssertEqual(XCTWaiter.wait(for: [done], timeout: 3), .completed, "still loading once the last chip's Home came")
    }

    /// Home's next shelves load at its end; a Home card opens what it is (here a playlist
    /// in the library); and Settings, from Home's account button, keeps the sync snapshot
    /// under Mac Sync.
    func testMoreShelvesCardOpensAndSettingsHasMacSync() throws {
        let app = launchHome()
        XCTAssert(reveal(app.staticTexts["Mixed for you"], in: app), "Home's next shelves don't load at its end")
        let warmUp = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Warm-up'")).firstMatch
        XCTAssert(warmUp.waitForExistence(timeout: 10), "no Warm-up card")
        XCTAssert(reveal(warmUp, in: app), "the Warm-up card isn't reachable")
        warmUp.tap()
        XCTAssert(app.navigationBars.staticTexts["Warm-up"].waitForExistence(timeout: 5), "the card doesn't open its playlist")
        app.navigationBars.buttons["Home"].tap()
        XCTAssert(app.navigationBars["Home"].waitForExistence(timeout: 5), "no way back to Home")

        app.buttons["Account and Settings"].tap()
        XCTAssert(app.navigationBars["Settings"].waitForExistence(timeout: 5), "Settings doesn't open")
        let export = app.buttons["Export Sync Snapshot"]
        XCTAssert(reveal(export, in: app), "no Export Sync Snapshot")
        XCTAssert(reveal(app.buttons["Import Mac Sync Snapshot"], in: app), "no Import Mac Sync Snapshot")
    }

    @MainActor
    func testDownloadQualityPersistsAcrossLaunches() throws {
        try XCTSkipUnless(UIDevice.current.userInterfaceIdiom == .phone, "Download Quality is an iPhone setting")
        func openSettings() -> XCUIApplication {
            let app = launchHome()
            app.buttons["Account and Settings"].tap()
            XCTAssert(app.navigationBars["Settings"].waitForExistence(timeout: 5))
            XCTAssert(app.buttons["Best available"].waitForExistence(timeout: 5))
            return app
        }
        var app = openSettings()
        XCTAssert(app.buttons["Best available"].isSelected)
        for name in ["Data saver (~48 kbps)", "Standard (~128 kbps)", "High (~256 kbps)", "Best available"] {
            XCTAssert(app.buttons[name].isHittable, name)
        }
        let screenshot = XCTAttachment(screenshot: app.screenshot())
        screenshot.name = "Download Quality"
        screenshot.lifetime = .keepAlways
        add(screenshot)

        app.buttons["Data saver (~48 kbps)"].tap()
        XCTAssert(app.buttons["Data saver (~48 kbps)"].isSelected)
        app.terminate()
        app = openSettings()
        XCTAssert(app.buttons["Data saver (~48 kbps)"].isSelected)
        app.buttons["Best available"].tap()
        XCTAssert(app.buttons["Best available"].isSelected)
    }

    func testLibraryDownloadFilterIsSeparateFromCategories() {
        let app = XCUIApplication()
        app.launchArguments = ["-YtmDemo", "YES", "-YtmDemoPanel", "library", "-YtmDemoIdle", "YES"]
        app.launch()
        let offline = app.buttons["Downloaded only"]
        XCTAssertTrue(offline.waitForExistence(timeout: 15))
        for name in ["Playlists", "Albums", "Artists", "Labels"] {
            let category = app.buttons[name].firstMatch
            XCTAssertTrue(category.isHittable)
            XCTAssertTrue(app.frame.contains(category.frame))
            XCTAssertLessThan(category.frame.maxY, offline.frame.minY)
        }
        offline.tap()
        let labels = app.buttons["Labels"].firstMatch
        labels.tap()
        XCTAssertTrue(labels.isSelected)
        XCTAssertTrue(offline.isSelected)
        offline.tap()
        XCTAssertFalse(offline.isSelected)
        XCTAssertTrue(labels.isSelected)
    }

    private func launchHome() -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = ["-YtmDemo", "YES", "-YtmDemoPanel", "home", "-YtmDemoIdle", "YES", "-YtmShell", "tabs"]
        app.launch()
        XCTAssert(app.navigationBars["Home"].waitForExistence(timeout: 15), "Home isn't showing")
        return app
    }

    /// Library lists Smart Playlists between Playlists and Albums, each opening its songs.
    func testLibraryHasSmartPlaylistsBetweenPlaylistsAndAlbums() throws {
        let app = XCUIApplication()
        app.launchArguments = ["-YtmDemo", "YES", "-YtmDemoPanel", "library", "-YtmShell", "tabs"]
        app.launch()
        XCTAssert(app.navigationBars["Library"].waitForExistence(timeout: 15), "Library isn't showing")
        let playlists = app.staticTexts["Playlists"].firstMatch, smart = app.staticTexts["Smart Playlists"].firstMatch
        XCTAssert(playlists.waitForExistence(timeout: 5), "no Playlists")
        XCTAssert(smart.waitForExistence(timeout: 5), "no Smart Playlists")
        XCTAssertLessThan(playlists.frame.minY, smart.frame.minY, "Smart Playlists is above Playlists")
        XCTAssert(app.buttons["New Smart Playlist"].exists, "no New Smart Playlist on the heading")

        // Albums comes after: further down, below Smart Playlists' heading (held at the top
        // once it gets there, as a list's headings are).
        let albums = app.staticTexts["Albums"].firstMatch
        XCTAssert(reveal(albums, in: app), "no Albums")
        XCTAssertLessThan(smart.frame.minY, albums.frame.minY, "Albums is above Smart Playlists")

        let loved = app.staticTexts["Loved Lately"].firstMatch
        if !loved.isHittable { app.swipeDown() }
        XCTAssert(loved.isHittable, "no smart playlist")
        // Its count, worked out off the main thread, comes.
        XCTAssert(app.staticTexts["8 songs"].waitForExistence(timeout: 5), "no count for the smart playlist")
        loved.tap()
        XCTAssert(app.navigationBars["Loved Lately"].waitForExistence(timeout: 5), "the smart playlist doesn't open")
    }

    /// Scrolls up until `element` is on screen.
    private func reveal(_ element: XCUIElement, in app: XCUIApplication) -> Bool {
        for _ in 0..<4 where !(element.exists && element.isHittable) {
            app.swipeUp()
        }
        return element.exists && element.isHittable
    }
}
