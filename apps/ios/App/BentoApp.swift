import BentoAPI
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
    private(set) var health: EngineHealth?
    private(set) var setupError: String?

    // MARK: - Settings

    /// Global status (avatar ring, Cuenta y actividad, Actividad), refreshed from the engine's events.
    let activity: ActivityStore
    /// Notification permission and taps (the app's `UNUserNotificationCenterDelegate`).
    let notifications = NotificationRouter()
    /// Ajustes: account, vault, the phone's engine settings.
    let settings: SettingsModel

    // MARK: - Photos

    /// Fotos and the viewer: typed API, image and video loaders, invalidations, the current space and the timeline
    /// stores the grid and the viewer share. Nil when the engine could not be set up.
    private(set) var photoServices: PhotosServices?

    init() {
        let conditions = IOSDeviceConditions()
        let notifier = IOSNotifier()
        self.conditions = conditions
        self.notifier = notifier
        let store: ActivityStore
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
            let client = EngineAPIClient(engine: engine)
            self.client = client
            store = ActivityStore(client: client, engine: engine)
            photoServices = PhotosServices(client: client, cacheDirectory: cache, photoLibrary: photos)
        } catch {
            engine = nil
            client = nil
            setupError = String(describing: type(of: error))
            store = ActivityStore(client: nil, engine: nil)
        }
        activity = store
        settings = SettingsModel(api: store.api, engine: store.engine)
        notifications.install()
    }

    // MARK: - Onboarding

    /// Gate between onboarding and the library (`Features/Onboarding/Shared/AppGate.swift`).
    let gate = AppGate()

    /// What the onboarding, pairing and recovery screens call; `nil` when the engine could not be set up.
    var onboardingServices: TrustServices? {
        client.map { TrustServices(api: BentoEndpoints(client: $0), binary: BinaryEndpoints(client: $0)) }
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
        activity.start()
        photoServices?.start()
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

    // MARK: - Links and shared files

    /// `bento://` and universal links waiting for their screen (`Features/Links`).
    let links = AppLinks()
    /// Imports what the share extension left in the App Group inbox (`Features/ShareInbox`).
    let shareInbox = ShareInboxImporter()

    // MARK: - Collections

    @ObservationIgnored private var collectionsStorage: CollectionsServices?

    /// Colecciones, shared spaces and sharing (`App/Features/Collections`), made on first use.
    var collections: CollectionsServices? {
        if let collectionsStorage { return collectionsStorage }
        guard let engine, let client else { return nil }
        let made = CollectionsServices(engine: engine, client: client)
        collectionsStorage = made
        return made
    }
}
