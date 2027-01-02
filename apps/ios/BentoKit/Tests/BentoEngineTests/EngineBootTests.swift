import XCTest
@testable import BentoEngine

/// Boots the real Rust engine in the simulator with the fake Telegram backend and calls its API over loopback: the
/// proof that `libbento_ffi.a` links, configures as `ios`, migrates, and serves verified requests.
@MainActor
final class EngineBootTests: XCTestCase {
    func testTheEngineStartsAndAnswersVerifiedRequests() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("engine-\(UUID().uuidString)")
        let configuration = EngineConfiguration(
            dataDirectory: root.appendingPathComponent("bento"),
            noBackupDirectory: root,
            cacheDirectory: root.appendingPathComponent("cache"),
            environment: "debug",
            storageBackend: "fake",
            appVersion: "0.0.0-test",
            deviceName: "iPhone de prueba",
            fakeTelegramDirectory: root.appendingPathComponent("fake-cloud")
        )
        let conditions = IOSDeviceConditions()
        let engine = BentoEngine(
            configuration: configuration,
            keyStore: InMemoryWrappingKeyStore(),
            bridges: HostBridgeSet(conditions: conditions, notifier: IOSNotifier())
        )
        engine.start()
        let endpoint = try await engine.ready()
        XCTAssertGreaterThan(endpoint.port, 0)
        XCTAssertNotNil(engine.lastStartMilliseconds)

        let client = EngineAPIClient(engine: engine)
        let health: HealthResponse = try await client.get("/api/health")
        XCTAssertEqual(health.status, "ok")
        XCTAssertEqual(health.storageBackend, "fake")

        let snapshot = try JSONSerialization.jsonObject(with: Data(try conditions.snapshot().utf8)) as? [String: Any]
        XCTAssertEqual(snapshot?["thermal"] as? String, "none")
        XCTAssertNotNil(snapshot?["storage_free_bytes"])
        print("engine start: \(Int(engine.lastStartMilliseconds ?? 0)) ms on port \(endpoint.port)")

        // A response without this engine's proof (another server on the port) is refused.
        let wrongKey = EngineEndpoint(port: endpoint.port, credentials: ApiCredentials(token: endpoint.credentials.token,
                                                                                         serverKey: "not-the-key"))
        let impostor = EngineAPIClient(endpoint: { wrongKey })
        do {
            _ = try await impostor.send("/api/health")
            XCTFail("expected unverifiedServer")
        } catch let error as EngineAPIError {
            XCTAssertEqual(error, .unverifiedServer)
        }
        await engine.stop()
    }
}
