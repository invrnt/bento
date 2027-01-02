import BentoAPI
import BentoDesign
import BentoEngine
import SwiftUI

@main
struct BentoApp: App {
    @State private var model: AppModel
    @Environment(\.scenePhase) private var scenePhase

    init() {
        BentoAppearance.apply()
        let model = AppModel()
        // BGTaskScheduler launch handlers must be registered before the app finishes launching.
        model.background?.register()
        _model = State(initialValue: model)
    }

    var body: some Scene {
        WindowGroup {
            RootView(model: model)
                .task { model.start() }
        }
        .onChange(of: scenePhase) { _, phase in model.scenePhaseChanged(phase) }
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

    // MARK: - Background

    /// BGTaskScheduler windows and continued backups (`Features/Background`, `architecture/ios-runtime.md` §6). Nil
    /// when the engine could not be set up.
    let background: BackgroundScheduler?
    @ObservationIgnored private var started = false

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
            background = BackgroundScheduler(engine: engine)
            let client = EngineAPIClient(engine: engine)
            self.client = client
            store = ActivityStore(client: client, engine: engine)
            photoServices = PhotosServices(client: client, cacheDirectory: cache, photoLibrary: photos)
        } catch {
            engine = nil
            background = nil
            client = nil
            setupError = String(describing: type(of: error))
            store = ActivityStore(client: nil, engine: nil)
        }
        activity = store
        settings = SettingsModel(api: store.api, engine: store.engine)
        notifications.install()
        // A background launch has no scene: each background run starts the bridges and the engine itself.
        background?.prepare = { [weak self] in self?.start() }
        if let api = store.api {
            let status = BackgroundBackupStatus(api: api)
            background?.transferStatus = { await status.status() }
        }
        settings.background = background
    }

    /// Leaving the app asks for the next background windows and uses the short grace window; coming back hands over
    /// to the foreground worker.
    func scenePhaseChanged(_ phase: ScenePhase) {
        switch phase {
        case .background: background?.didEnterBackground()
        case .active: background?.willEnterForeground()
        default: break
        }
    }

    // MARK: - Onboarding

    /// Gate between onboarding and the library (`Features/Onboarding/Shared/AppGate.swift`).
    let gate = AppGate()

    /// What the onboarding, pairing and recovery screens call; `nil` when the engine could not be set up.
    var onboardingServices: TrustServices? {
        client.map { TrustServices(api: BentoEndpoints(client: $0), binary: BinaryEndpoints(client: $0)) }
    }

    /// Idempotent: the scene's task and every background run call it.
    func start() {
        guard !started, let engine, let client else { return }
        started = true
        conditions.start { [weak engine] snapshot in
            engine?.send(event: "conditions", payloadJSON: snapshot)
        }
        let notifications = BentoNotifications()
        notifier.setHandler { event, payload in notifications.handle(event: event, payloadJSON: payload) }
        // Library changes and access changes reach the engine's scan debouncer (`media_changed`, `access_changed`).
        // … and ask for a backup window soon (the engine scans on its own while the app runs).
        let scheduler = background
        (engine.bridges.mediaStore as? IOSPhotoLibrary)?.startObserving { [weak engine] kind, payload in
            engine?.send(event: kind, payloadJSON: payload)
            if kind == "media_changed" || kind == "access_changed" {
                Task { @MainActor in scheduler?.mediaChanged() }
            }
        }
        engine.start()
        background?.ensureScheduled()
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
