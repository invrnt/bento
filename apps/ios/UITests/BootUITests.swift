import XCTest

/// Launches the app in the simulator and waits for the embedded engine to report ready; keeps a screenshot of the
/// boot screen as a test attachment (the CI uploads the result bundle).
final class BootUITests: XCTestCase {
    @MainActor
    func testTheAppStartsTheEngine() throws {
        let app = XCUIApplication()
        app.launchArguments += ["-AppleLanguages", "(es)", "-AppleLocale", "es_CO"]
        app.launch()
        let ready = app.descendants(matching: .any)["engine-ready"]
        let degraded = app.descendants(matching: .any)["engine-degraded"]
        let deadline = Date().addingTimeInterval(90)
        while Date() < deadline, !ready.exists, !degraded.exists { _ = ready.waitForExistence(timeout: 1) }
        XCTAssertFalse(degraded.exists, "the engine failed: \(degraded.label)")
        XCTAssertTrue(ready.exists, "the engine did not become ready")
        let attachment = XCTAttachment(screenshot: app.screenshot())
        attachment.name = "boot-ready"
        attachment.lifetime = .keepAlways
        add(attachment)
    }
}
