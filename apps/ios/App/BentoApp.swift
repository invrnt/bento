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
            // Host state lives next to the engine data (never inside it: see PhotoIndex), exports under its cache.
            let hostState = configuration.noBackupDirectory.appendingPathComponent("host", isDirectory: true)
            let cache = configuration.cacheDirectory
            let photos = IOSPhotoLibrary(
                stateDirectory: hostState,
                exportDirectory: cache.appendingPathComponent("host-photo-exports", isDirectory: true)
            )
            let engine = BentoEngine(
                configuration: configuration,
                bridges: HostBridgeSet(
                    conditions: conditions,
                    notifier: notifier,
                    mediaTools: IOSMediaTools(
                        photoLibrary: photos,
                        scratchDirectory: cache.appendingPathComponent("host-media", isDirectory: true)
                    ),
                    ocr: IOSOcr(),
                    mediaStore: photos,
                    contentImports: IOSContentImports(stateDirectory: hostState)
                )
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
        let notifications = BentoNotifications()
        notifier.setHandler { event, payload in notifications.handle(event: event, payloadJSON: payload) }
        // Library changes and access changes reach the engine's scan debouncer (`media_changed`, `access_changed`).
        (engine.bridges.mediaStore as? IOSPhotoLibrary)?.startObserving { [weak engine] kind, payload in
            engine?.send(event: kind, payloadJSON: payload)
        }
        engine.start()
        Task {
            health = try? await client.get("/api/health")
        }
    }

    // MARK: - Files

    /// Archivos and Buscar: API clients, image loader, uploads and live invalidation (`Features/Files`). Made on first
    /// use; nil while the engine could not start.
    @ObservationIgnored private var filesStorage: FilesServices?

    var files: FilesServices? {
        if let filesStorage { return filesStorage }
        guard let client else { return nil }
        let services = FilesServices(client: client)
        filesStorage = services
        return services
    }
}
