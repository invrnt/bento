import XCTest

/// Launches the app in the simulator, waits for the embedded engine to start and the app shell to replace the boot
/// screen (through "Probar sin cuenta" on a fresh install), then visits the three tabs. Keeps a screenshot of each as a test attachment (the CI uploads the result
/// bundle).
final class BootUITests: XCTestCase {
    @MainActor
    func testTheAppStartsTheEngineAndShowsTheShell() throws {
        let app = XCUIApplication()
        app.launchArguments += ["-AppleLanguages", "(es)", "-AppleLocale", "es_CO"]
        app.launch()
        let tabBar = app.descendants(matching: .any)["bento-tab-bar"].firstMatch
        let degraded = app.descendants(matching: .any)["engine-degraded"].firstMatch
        // A fresh install opens on the welcome: "Probar sin cuenta" goes straight to the library.
        let tryWithoutAccount = app.buttons["welcome-try"].firstMatch
        let deadline = Date().addingTimeInterval(90)
        while Date() < deadline, !tabBar.exists, !degraded.exists {
            if tryWithoutAccount.exists {
                attach(app, name: "welcome")
                tryWithoutAccount.tap()
            }
            _ = tabBar.waitForExistence(timeout: 1)
        }
        XCTAssertFalse(degraded.exists, "the engine failed: \(degraded.label)")
        XCTAssertTrue(tabBar.exists, "the engine did not become ready")
        attach(app, name: "shell-photos")

        for (identifier, name) in [("tab-files", "shell-files"), ("tab-collections", "shell-collections")] {
            let tab = app.buttons[identifier].firstMatch
            XCTAssertTrue(tab.waitForExistence(timeout: 5), "missing tab \(identifier)")
            tab.tap()
            let selected = NSPredicate(format: "isSelected == true")
            expectation(for: selected, evaluatedWith: tab)
            waitForExpectations(timeout: 5)
            attach(app, name: name)
        }

        let avatar = app.buttons["account-avatar"].firstMatch
        XCTAssertTrue(avatar.waitForExistence(timeout: 5))
        avatar.tap()
        XCTAssertTrue(app.buttons["account-settings"].firstMatch.waitForExistence(timeout: 5), "the account sheet did not open")
        attach(app, name: "account-sheet")
    }

    @MainActor
    private func attach(_ app: XCUIApplication, name: String) {
        let attachment = XCTAttachment(screenshot: app.screenshot())
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }
}
