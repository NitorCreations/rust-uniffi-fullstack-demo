import XCTest

/// Smoke tests for the Mac app's menu bar and notebook window.
/// They run against isolated app state, need no backend, and drive the real mouse and keyboard.
@MainActor
final class FieldlogMacUITests: XCTestCase {
    private static let timeout: TimeInterval = 10

    override func setUp() async throws {
        self.continueAfterFailure = false
    }

    /// The guarded command is the only Settings item,
    /// so Settings stays closed while the account is busy or being erased.
    func testTheAppMenuOffersSettingsOnce() {
        let app = self.launch()
        let appMenu = app.menuBars.menuBarItems["Fieldlog"]
        XCTAssertTrue(appMenu.waitForExistence(timeout: Self.timeout))
        appMenu.click()
        let settings = appMenu.menuItems.matching(NSPredicate(
            format: "title BEGINSWITH %@",
            "Settings"
        ))
        XCTAssertTrue(settings.firstMatch.waitForExistence(timeout: Self.timeout))
        XCTAssertEqual(settings.count, 1, appMenu.debugDescription)
        settings.firstMatch.click()
        // The Settings window takes its title from the selected tab, so it is found by identifier.
        XCTAssertTrue(
            app.windows["com_apple_SwiftUI_Settings_window"]
                .waitForExistence(timeout: Self.timeout),
            app.debugDescription
        )
    }

    func testTheFileMenuAddsALocalNote() {
        let app = self.launch()
        let newNote = app.menuBars.menuItems["New Note"]
        app.menuBars.menuBarItems["File"].click()
        XCTAssertTrue(newNote.waitForExistence(timeout: Self.timeout))
        newNote.click()
        let title = app.textFields["entryTitleField"]
        XCTAssertTrue(title.waitForExistence(timeout: Self.timeout), app.debugDescription)
        title.click()
        title.typeText("Mac note")
        app.buttons["toolbarSaveButton"].click()
        let row = app.descendants(matching: .any).matching(NSPredicate(
            format: "label CONTAINS %@ OR value CONTAINS %@", "Mac note", "Mac note"
        )).firstMatch
        XCTAssertTrue(row.waitForExistence(timeout: Self.timeout), app.debugDescription)
    }

    /// Launches in English with notes kept on this Mac, past the welcome screen.
    /// Ignores the saved window state that earlier runs leave behind, so every test starts from a fresh launch.
    /// AppKit reads `-key value` pairs, so the flag without a value comes last
    /// rather than taking the next key as its value and leaving that key's value as a file to open.
    private func launch() -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = [
            "-ApplePersistenceIgnoreState", "YES", "-AppleLanguages", "(en)", "-AppleLocale",
            "en_US",
            "-FieldlogUITesting",
        ]
        app.launchEnvironment["FIELDLOG_UI_TEST_START"] = "local"
        app.launch()
        return app
    }
}
