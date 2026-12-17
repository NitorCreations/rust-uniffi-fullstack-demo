import XCTest

/// Smoke tests that run against isolated app state and need no backend.
@MainActor
final class FieldlogUITests: XCTestCase {
    /// Nothing listens on the discard port, so requests fail quickly and saves stay queued.
    private static let unreachableBackend = "http://127.0.0.1:9"
    private static let timeout: TimeInterval = 10

    override func setUp() async throws {
        self.continueAfterFailure = false
    }

    func testFirstLaunchCanKeepNotesOnTheDevice() {
        let app = self.launch(start: nil)
        XCTAssertTrue(app.buttons["continueWithoutAccountButton"]
            .waitForExistence(timeout: Self.timeout))
        XCTAssertFalse(app.buttons["welcomeCreateAccountButton"].exists)
        XCTAssertFalse(app.buttons["welcomeSignInButton"].exists)
        self.tap(app.buttons["continueWithoutAccountButton"])

        XCTAssertTrue(app.buttons["newEntryButton"].waitForExistence(timeout: Self.timeout))
        XCTAssertFalse(app.buttons["bannerSignInButton"].exists)
        self.tap(app.buttons["newEntryButton"])
        let title = app.textFields["entryTitleField"]
        self.tap(title)
        title.typeText("Local note")
        self.tap(app.buttons["toolbarSaveButton"])
        XCTAssertTrue(app.staticTexts["Local note"].waitForExistence(timeout: Self.timeout))
    }

    func testNotebookLanguageAndEnglishFallback() {
        for (language, region, welcome, newEntry) in [
            ("en", "US", "Continue Without an Account", "New Note"),
            ("fi", "FI", "Jatka ilman tiliä", "Uusi merkintä"),
            ("de", "DE", "Continue Without an Account", "New Note"),
        ] {
            let app = self.launch(start: nil, language: language, region: region)
            let local = app.buttons["continueWithoutAccountButton"]
            XCTAssertTrue(local.waitForExistence(timeout: Self.timeout))
            XCTAssertEqual(local.label, welcome)
            self.tap(local)
            let add = app.buttons["newEntryButton"]
            XCTAssertTrue(add.waitForExistence(timeout: Self.timeout))
            XCTAssertEqual(add.label, newEntry)
            self.tap(add)
            let title = app.textFields["entryTitleField"]
            self.tap(title)
            title.typeText("Note 123")
            self.tap(app.buttons["toolbarSaveButton"])
            XCTAssertTrue(app.staticTexts["Note 123"].waitForExistence(timeout: Self.timeout))
            app.terminate()
        }
    }

    func testLocatedDetailWithIndependentLanguageAndRegion() {
        for (language, region, latitude, longitude) in [
            ("en", "FI", "Latitude, 60,12346", "Longitude, 24,98765"),
            ("fi", "US", "Leveysaste, 60.12346", "Pituusaste, 24.98765"),
        ] {
            let app = self.launch(
                start: "local",
                language: language,
                region: region,
                locatedNote: true
            )
            let row = app.buttons.containing(NSPredicate(
                format: "label CONTAINS %@",
                "Havainto / Observation"
            ))
            self.tap(row.firstMatch)
            XCTAssertTrue(app.staticTexts["Literal 60.123456"].exists)
            let locale = Locale(identifier: "\(language)_\(region)")
            let expected = Date(timeIntervalSince1970: 1_753_376_880).formatted(
                Date.FormatStyle(locale: locale, timeZone: .gmt).year().month(.wide).day().hour()
                    .minute()
            )
            XCTAssertTrue(app.staticTexts[expected].exists, app.debugDescription)
            XCTAssertTrue(app.staticTexts[latitude].exists, app.debugDescription)
            XCTAssertTrue(app.staticTexts[longitude].exists, app.debugDescription)
            app.terminate()
        }
    }

    func testPendingCountWithIndependentLanguageAndRegion() {
        for (language, region, counts) in [
            ("en", "FI", ["1 save pending", "2 saves pending"]),
            ("fi", "US", ["1 tallennus odottaa", "2 tallennusta odottaa"]),
        ] {
            let app = self.launch(
                backend: Self.unreachableBackend,
                language: language,
                region: region
            )
            for count in counts {
                self.tap(app.buttons["newEntryButton"])
                let field = app.textFields["entryTitleField"]
                self.tap(field)
                field.typeText("Offline")
                self.tap(app.buttons["toolbarSaveButton"])
                XCTAssertTrue(app.staticTexts.matching(identifier: "pendingSaveCount")
                    .matching(NSPredicate(format: "label ==[c] %@", count)).firstMatch
                    .waitForExistence(timeout: Self.timeout))
            }
            app.terminate()
        }
    }

    func testConfiguredPublicPagesInSettings() throws {
        #if DEBUG
            throw XCTSkip("Run against a Release app on a disposable simulator.")
        #else
            let app = XCUIApplication()
            app.launch()
            if app.buttons["continueWithoutAccountButton"].exists {
                self.tap(app.buttons["continueWithoutAccountButton"])
            }
            self.openSettings(app)
            for title in [
                "Terms",
                "Privacy Policy",
                "Support",
                "Account Deletion on the Web",
            ] {
                // SwiftUI exposes a Form link as a button on some supported iOS versions.
                let control = app.descendants(matching: .any).matching(NSPredicate(
                    format: "label == %@ AND (elementType == %d OR elementType == %d)", title,
                    XCUIElement.ElementType.link.rawValue, XCUIElement.ElementType.button.rawValue
                )).firstMatch
                XCTAssertTrue(control.waitForExistence(timeout: Self.timeout), title)
            }
        #endif
    }

    func testUnconfiguredIssuerHidesAuthorizationActions() {
        let app = self.launch(backend: "https://localhost:9", start: nil,
                              issuer: "https://localhost:9/unconfigured")
        XCTAssertTrue(app.buttons["continueWithoutAccountButton"]
            .waitForExistence(timeout: Self.timeout))
        XCTAssertFalse(app.buttons["welcomeCreateAccountButton"].exists)
        XCTAssertFalse(app.buttons["welcomeSignInButton"].exists)
    }

    func testFreshLaunchAsksForABackend() {
        let app = self.launch()
        XCTAssertTrue(app.staticTexts["Backend Not Configured"]
            .waitForExistence(timeout: Self.timeout))
        XCTAssertTrue(app.staticTexts["Set a backend URL in Settings."].exists)
        XCTAssertFalse(app.buttons["newEntryButton"].isEnabled)
    }

    func testSettingsRejectsAnInvalidBackendURL() {
        let app = self.launch()
        self.openSettings(app)
        let field = app.textFields["backendURLField"]
        self.tap(field)
        field.typeText("ftp://example.com")
        self.tap(app.buttons["settingsSaveButton"])

        let error = app.staticTexts["settingsError"]
        XCTAssertTrue(error.waitForExistence(timeout: Self.timeout))
        XCTAssertTrue(error.label.contains("Enter a valid HTTP or HTTPS backend URL"))
        XCTAssertTrue(app.navigationBars["Settings"].exists)
    }

    func testEditorDisablesSaveForABlankTitle() {
        let app = self.launch(backend: Self.unreachableBackend)
        self.tap(app.buttons["newEntryButton"])
        let save = app.buttons["toolbarSaveButton"]
        XCTAssertTrue(save.waitForExistence(timeout: Self.timeout))
        XCTAssertFalse(save.isEnabled)

        let title = app.textFields["entryTitleField"]
        self.tap(title)
        title.typeText("   ")
        XCTAssertTrue(app.staticTexts["Enter a title that is not blank."]
            .waitForExistence(timeout: Self.timeout))
        XCTAssertFalse(save.isEnabled)
    }

    func testSavingWhileTheBackendIsUnreachableQueuesTheEntry() {
        let app = self.launch(backend: Self.unreachableBackend)
        XCTAssertTrue(app.staticTexts["Could Not Load Notes"]
            .waitForExistence(timeout: Self.timeout))
        self.tap(app.buttons["newEntryButton"])
        let title = app.textFields["entryTitleField"]
        self.tap(title)
        title.typeText("Offline note")
        let save = app.buttons["toolbarSaveButton"]
        XCTAssertTrue(save.isEnabled)
        save.tap()

        let pending = app.staticTexts["pendingSaveCount"]
        XCTAssertTrue(pending.waitForExistence(timeout: Self.timeout))
        XCTAssertEqual(pending.label, "1 save pending")
        XCTAssertFalse(title.exists)
        XCTAssertTrue(app.buttons["Retry Sync"].exists)

        app.terminate()
        app.launchEnvironment["FIELDLOG_UI_TEST_KEEP_STATE"] = "1"
        app.launch()
        // The row's label goes on with the save's kind and queue time.
        self.tap(app.buttons.matching(NSPredicate(
            format: "label BEGINSWITH %@", "Review pending save: Offline note, New note"
        )).firstMatch)
        XCTAssertTrue(app.staticTexts["Offline note"].waitForExistence(timeout: Self.timeout))
        XCTAssertFalse(app.buttons["Save Queued Submission as a Copy"].exists)
        XCTAssertFalse(app.buttons["Revise Against This Version"].exists)
    }

    /// Command-1 and Command-2 switch between the Notes and Map tabs with a hardware keyboard.
    func testCommandNumberKeysSwitchTabs() {
        let app = self.launch(start: "local")
        XCTAssertTrue(app.buttons["newEntryButton"].waitForExistence(timeout: Self.timeout))
        // The iPad simulator drops the first key press while it attaches the hardware keyboard,
        // so the test starts with Command-1 on the Notes tab, which is already selected.
        app.typeKey("1", modifierFlags: .command)
        XCTAssertTrue(app.staticTexts["No Notes Yet"].waitForExistence(timeout: Self.timeout))
        app.typeKey("2", modifierFlags: .command)
        XCTAssertTrue(app.staticTexts["No Located Notes"].waitForExistence(timeout: Self.timeout))
        app.typeKey("1", modifierFlags: .command)
        XCTAssertTrue(app.staticTexts["No Notes Yet"].waitForExistence(timeout: Self.timeout))
    }

    /// On regular width, notes open beside the list and the map instead of replacing them.
    func testRegularWidthShowsNotesBesideTheListAndMap() throws {
        guard UIDevice.current.userInterfaceIdiom == .pad else {
            throw XCTSkip("Needs a regular-width iPad simulator.")
        }
        let app = self.launch(start: "local", locatedNote: true)
        XCTAssertTrue(app.staticTexts["Select a Note"].waitForExistence(timeout: Self.timeout))
        let row = app.descendants(matching: .any).matching(NSPredicate(
            format: "label CONTAINS %@", "Havainto / Observation"
        )).firstMatch
        self.tap(row)
        XCTAssertTrue(app.staticTexts["Literal 60.123456"].waitForExistence(timeout: Self.timeout))
        XCTAssertTrue(row.exists, "The list stays visible beside the detail.")

        self.tap(app.buttons["Edit"])
        let title = app.textFields["entryTitleField"]
        XCTAssertTrue(title.waitForExistence(timeout: Self.timeout))
        title.coordinate(withNormalizedOffset: CGVector(dx: 0.95, dy: 0.5)).tap()
        title.typeText(" edited")
        self.tap(app.buttons["toolbarSaveButton"])
        XCTAssertTrue(app.staticTexts["Havainto / Observation edited"]
            .waitForExistence(timeout: Self.timeout))

        // The adaptive tab view exposes both a tab bar and a sidebar item, only one of them on screen.
        let mapTabs = app.buttons.matching(identifier: "Map").allElementsBoundByIndex
        let mapTab = try XCTUnwrap(mapTabs.first(where: \.isHittable))
        mapTab.tap()
        // Maps load by default, so the toolbar switches to the list of located notes.
        self.tap(app.buttons["Show Located Notes"])
        let located = app.descendants(matching: .any).matching(NSPredicate(
            format: "label CONTAINS %@ AND label CONTAINS %@", "edited", "Latitude"
        )).firstMatch
        self.tap(located)
        XCTAssertTrue(app.staticTexts["Literal 60.123456"].waitForExistence(timeout: Self.timeout))
        XCTAssertTrue(located.exists, "The located list stays visible beside the inspector.")
    }

    /// Launches with `start` as the welcome-screen choice, or on the welcome screen when it is `nil`.
    private func launch(backend: String? = nil, start: String? = "account",
                        issuer: String? = nil, language: String = "en",
                        region: String = "US", locatedNote: Bool = false) -> XCUIApplication
    {
        let app = XCUIApplication()
        app.launchArguments = [
            "-FieldlogUITesting", "-AppleLanguages", "(\(language))", "-AppleLocale",
            "\(language)_\(region)",
        ]
        if locatedNote {
            app.launchEnvironment["TZ"] = "UTC"
            app.launchEnvironment["FIELDLOG_UI_TEST_LOCATED_NOTE"] = "1"
        }
        if let start {
            app.launchEnvironment["FIELDLOG_UI_TEST_START"] = start
        }
        if let backend {
            app.launchEnvironment["FIELDLOG_UI_TEST_BACKEND_URL"] = backend
        }
        app.launchEnvironment["FIELDLOG_UI_TEST_ISSUER"] = issuer
        app.launch()
        return app
    }

    /// Opens Settings from the toolbar on iPhone or from the More menu beside the iPad notes list.
    private func openSettings(_ app: XCUIApplication) {
        let more = app.buttons["moreMenu"]
        if more.waitForExistence(timeout: 2) {
            more.tap()
            self.tap(app.buttons["Settings"])
        } else {
            self.tap(app.buttons["settingsButton"])
        }
    }

    private func tap(_ element: XCUIElement) {
        XCTAssertTrue(element.waitForExistence(timeout: Self.timeout), "\(element) is missing")
        element.tap()
    }
}
