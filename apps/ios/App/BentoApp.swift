import BentoDesign
import BentoEngine
import SwiftUI

@main
struct BentoApp: App {
    @State private var model = AppModel()

    init() {
        BentoAppearance.apply()
    }

    var body: some Scene {
        WindowGroup {
            RootView(model: model)
                .task { model.start() }
        }
    }
}

/// App-wide state: the engine, its API client and the host bridges (`docs/architecture/ios-runtime.md` §3).
@MainActor
@Observable
final class AppModel {
    let engine: BentoEngine?
    let client: EngineAPIClient?
    let conditions: IOSDeviceConditions
    let notifier: IOSNotifier
    private(set) var health: HealthResponse?
    private(set) var setupError: String?

    init() {
        let conditions = IOSDeviceConditions()
        let notifier = IOSNotifier()
        self.conditions = conditions
        self.notifier = notifier
        do {
            let configuration = try EngineConfiguration.app()
            let engine = BentoEngine(
                configuration: configuration,
                bridges: HostBridgeSet(conditions: conditions, notifier: notifier)
            )
            self.engine = engine
            client = EngineAPIClient(engine: engine)
        } catch {
            engine = nil
            client = nil
            setupError = String(describing: type(of: error))
        }
    }

    func start() {
        guard let engine, let client else { return }
        conditions.start { [weak engine] snapshot in
            engine?.send(event: "conditions", payloadJSON: snapshot)
        }
        engine.start()
        Task {
            health = try? await client.get("/api/health")
        }
    }
}
