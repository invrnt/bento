import BentoAPI
import BentoData
import BentoEngine
import Foundation
import Observation
import SwiftUI

/// Everything Fotos and the viewer need from the app: the typed API, the binary routes, the image and video loaders,
/// invalidations, the current space, the UI cache and the optimistic overlay shared by every grid and the viewer.
/// `AppModel` makes one (its `Photos` block) and the shell injects it with `.environment(_:)`.
@MainActor
@Observable
final class PhotosServices {
    let api: BentoEndpoints
    let binary: BinaryEndpoints
    let images: BentoImageLoader
    let media: BentoMediaLoader
    let invalidations: Invalidations
    let live: LiveTopics
    let space: CurrentSpace
    let uiCache: UiCache
    let photoLibrary: IOSPhotoLibrary?
    let overlay = AssetOverlay()
    let prefs = MediaPreferences()
    /// Decrypted copies for sharing and saving; emptied on start and after each export.
    let exportDirectory: URL

    @ObservationIgnored private var timelines: [String: TimelineStore] = [:]
    @ObservationIgnored private var recent: [String] = []
    @ObservationIgnored private var following: Task<Void, Never>?

    init(
        client: EngineAPIClient,
        cacheDirectory: URL,
        photoLibrary: IOSPhotoLibrary?,
        space: CurrentSpace = CurrentSpace(store: DefaultsSpaceStore()),
        invalidations: Invalidations = Invalidations()
    ) {
        let temporary = cacheDirectory.appendingPathComponent("tmp", isDirectory: true)
        api = BentoEndpoints(client: client)
        binary = BinaryEndpoints(client: client, temporaryDirectory: temporary)
        images = BentoImageLoader(binary: binary, cacheDirectory: cacheDirectory)
        media = BentoMediaLoader(client: client)
        self.invalidations = invalidations
        live = LiveTopics(invalidations)
        self.space = space
        uiCache = UiCache(directory: cacheDirectory.appendingPathComponent("ui-cache", isDirectory: true))
        self.photoLibrary = photoLibrary
        exportDirectory = temporary.appendingPathComponent("exports", isDirectory: true)
        try? FileManager.default.removeItem(at: exportDirectory)
        self.events = EventsClient(client: client)
        space.onChange { [weak self] next in
            MainActor.assumeIsolated { self?.dropTimelines(except: next.id) }
        }
    }

    @ObservationIgnored private let events: EventsClient

    /// Starts following `/api/events` (call once the engine runs; the client reconnects on its own).
    func start() {
        guard following == nil else { return }
        following = invalidations.follow(events)
    }

    /// The shared positional timeline of `filter` in the current space: the grid and the viewer page through the
    /// very same months, so opening the viewer never refetches. Todas lives as long as the app; other filters are
    /// kept for the four most recently used.
    func timeline(_ filter: TimelineFilter) -> TimelineStore {
        let key = "\(space.value.id)|\(filter.wire)"
        recent.removeAll { $0 == key }
        recent.append(key)
        if let store = timelines[key] { return store }
        let store = TimelineStore(filter: filter, space: space.value, wire: space.wire(), services: self)
        timelines[key] = store
        let extra = recent.filter { !$0.hasSuffix("|all") }
        if extra.count > 5, let eldest = extra.first {
            timelines.removeValue(forKey: eldest)?.stop()
            recent.removeAll { $0 == eldest }
        }
        return store
    }

    private func dropTimelines(except spaceID: String) {
        for (key, store) in timelines where !key.hasPrefix("\(spaceID)|") {
            store.stop()
            timelines.removeValue(forKey: key)
        }
        recent.removeAll { !$0.hasPrefix("\(spaceID)|") }
    }
}

/// Optimistic edits layered over every loaded page (Android's `OverlayStore`): favorites and rotations patch an
/// asset at once, trash hides it; a fresh page that already shows the change clears its patch.
@MainActor
@Observable
final class AssetOverlay {
    private(set) var hidden: Set<String> = [] {
        didSet { revision &+= 1 }
    }
    private(set) var patches: [String: AssetResponse] = [:] {
        didSet { revision &+= 1 }
    }
    /// Bumps on every change (memoized grid layouts key on it with the store's `version`).
    private(set) var revision = 0

    func apply(_ asset: AssetResponse) -> AssetResponse { patches[asset.id] ?? asset }

    func isHidden(_ id: String) -> Bool { hidden.contains(id) }

    func hide(_ ids: some Sequence<String>) { hidden.formUnion(ids) }

    func unhide(_ ids: some Sequence<String>) { hidden.subtract(ids) }

    func patch(_ asset: AssetResponse, _ change: (inout AssetResponse) -> Void) {
        var next = apply(asset)
        change(&next)
        patches[asset.id] = next
    }

    func replace(_ asset: AssetResponse) { patches[asset.id] = asset }

    func clear(_ ids: some Sequence<String>) {
        for id in ids { patches.removeValue(forKey: id) }
    }

    /// Fresh data from the engine: patches it already reflects are no longer needed.
    func reconcile(_ fresh: [AssetResponse]) {
        guard !patches.isEmpty else { return }
        for asset in fresh {
            guard let patch = patches[asset.id] else { continue }
            if patch.favorite == asset.favorite, patch.rotation == asset.rotation, patch.filename == asset.filename,
               patch.takenLocal == asset.takenLocal {
                patches.removeValue(forKey: asset.id)
            }
        }
    }
}

/// Purely local Fotos state (Android's `MediaPreferences` and `MemoriesPreferences`): the grid density, the
/// plaintext disclosures the person chose not to see again, when the backup cards were put off, and Recuerdos.
@MainActor
@Observable
final class MediaPreferences {
    @ObservationIgnored private let defaults: UserDefaults

    init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
        density = defaults.string(forKey: Keys.density).flatMap(GridDensity.init(rawValue:)) ?? .comfortable
        backupCardDismissedAt = defaults.object(forKey: Keys.backupCard) as? Date
        noCloudCardDismissedAt = defaults.object(forKey: Keys.noCloudCard) as? Date
        memoriesDismissedDay = defaults.string(forKey: Keys.memoriesDismissed)
    }

    enum Keys {
        static let density = "bento.photos.density"
        static let backupCard = "bento.photos.backupCardDismissedAt"
        static let noCloudCard = "bento.photos.noCloudCardDismissedAt"
        static let memoriesDismissed = "bento.memories.dismissedDay"
        /// Ajustes › Fotos › Recuerdos (on unless turned off).
        static let memoriesEnabled = "bento.memories.enabled"
        static func disclosure(_ kind: Disclosure) -> String { "bento.photos.disclosureHidden.\(kind.rawValue)" }
    }

    var density: GridDensity {
        didSet { defaults.set(density.rawValue, forKey: Keys.density) }
    }

    private(set) var backupCardDismissedAt: Date?
    private(set) var noCloudCardDismissedAt: Date?
    private(set) var memoriesDismissedDay: String?

    var memoriesEnabled: Bool { defaults.object(forKey: Keys.memoriesEnabled) as? Bool ?? true }

    func dismissBackupCard(_ now: Date = Date()) {
        backupCardDismissedAt = now
        defaults.set(now, forKey: Keys.backupCard)
    }

    func dismissNoCloudCard(_ now: Date = Date()) {
        noCloudCardDismissedAt = now
        defaults.set(now, forKey: Keys.noCloudCard)
    }

    func dismissMemory(today: String) {
        memoriesDismissedDay = today
        defaults.set(today, forKey: Keys.memoriesDismissed)
    }

    func disclosureHidden(_ kind: Disclosure) -> Bool { defaults.bool(forKey: Keys.disclosure(kind)) }

    func hideDisclosure(_ kind: Disclosure) { defaults.set(true, forKey: Keys.disclosure(kind)) }
}

/// Plaintext disclosure kinds: shown the first time per kind (Telegram always says it in its sheet).
enum Disclosure: String, Identifiable, Sendable {
    case share, saveToPhotos

    var id: String { rawValue }

    var body: LocalizedStringKey {
        switch self {
        case .share: "Se compartirá una copia sin cifrar."
        case .saveToPhotos: "Se guardará una copia sin cifrar en Fotos, fuera de Bento."
        }
    }
}
