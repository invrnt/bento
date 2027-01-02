import BentoAPI
import BentoData
import BentoEngine
import Foundation
import Network
import Observation
import SwiftUI

/// What Archivos, Buscar, Documentos and the Papelera share: the typed and binary clients, the image and media loaders,
/// live invalidation from `/api/events`, the current space, this phone's preferences, the upload queue and the
/// decrypted copies. Created once by `AppModel.files` when the engine is ready.
@MainActor
@Observable
final class FilesServices {
    let api: BentoEndpoints
    let binary: BinaryEndpoints
    let images: BentoImageLoader
    let media: BentoMediaLoader
    let invalidations: Invalidations
    let live: LiveTopics
    let space: CurrentSpace
    let preferences: FilesPreferences
    let recents: RecentSearches
    let connectivity: Connectivity
    let repository: FilesRepository
    let content: ContentFiles
    let uploads: UploadQueue
    /// Archivos' browser, one per space (a switch starts over at the root, as Android rebuilds the screen).
    private(set) var browser: FilesBrowserModel!
    /// "Buscar en esta carpeta": the folder Buscar opens scoped to (taken once by the search screen).
    var searchScope: Destination?
    @ObservationIgnored private var events: Task<Void, Never>?

    init(client: EngineAPIClient, space: CurrentSpace = CurrentSpace(store: DefaultsSpaceStore())) {
        let caches = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("Bento", isDirectory: true)
        let temporary = caches.appendingPathComponent("tmp", isDirectory: true)
        api = BentoEndpoints(client: client)
        let binary = BinaryEndpoints(client: client, temporaryDirectory: temporary)
        self.binary = binary
        images = BentoImageLoader(binary: binary, cacheDirectory: caches)
        media = BentoMediaLoader(client: client)
        let invalidations = Invalidations()
        self.invalidations = invalidations
        live = LiveTopics(invalidations)
        self.space = space
        preferences = FilesPreferences()
        recents = RecentSearches()
        connectivity = Connectivity()
        repository = FilesRepository(api: api, invalidations: invalidations, space: space)
        content = ContentFiles(binary: binary, root: temporary.appendingPathComponent("files", isDirectory: true))
        uploads = UploadQueue(binary: binary, invalidations: invalidations)
        content.sweep(everything: true)
        events = invalidations.follow(EventsClient(client: client))
        browser = FilesBrowserModel(services: self)
        space.onChange { [weak self] _ in
            guard let self else { return }
            browser = FilesBrowserModel(services: self)
        }
    }

    /// The `space` / `space_id` of a request about the space on screen now.
    var wire: String? { space.wire() }
}

// MARK: - Environment

private struct FilesServicesKey: EnvironmentKey {
    static let defaultValue: FilesServices? = nil
}

extension EnvironmentValues {
    var filesServices: FilesServices? {
        get { self[FilesServicesKey.self] }
        set { self[FilesServicesKey.self] = newValue }
    }
}

extension View {
    /// Puts the services and their image loader in the environment of a Files or Search surface.
    func filesEnvironment(_ services: FilesServices) -> some View {
        environment(\.filesServices, services)
            .environment(\.bentoImageLoader, services.images)
    }
}

// MARK: - Connectivity

/// Whether the phone has a network path (Android's `Connectivity.online()`): originals need one unless pinned.
@MainActor
@Observable
final class Connectivity {
    private(set) var online = true
    @ObservationIgnored private let monitor = NWPathMonitor()

    init() {
        monitor.pathUpdateHandler = { @Sendable [weak self] path in
            let online = path.status == .satisfied
            Task { @MainActor in self?.online = online }
        }
        monitor.start(queue: DispatchQueue(label: "dev.bento.files.path"))
    }
}

// MARK: - Preferences

/// Local, per-phone view preferences of Archivos (never synced): sort per folder, list or grid, recent destinations,
/// offline pins this phone asked for, and disclosures the person chose not to see again (Android's FilesPreferences).
@MainActor
@Observable
final class FilesPreferences {
    static let maxRecent = 8
    private static let rootKey = "__root__"
    private static let maxSorts = 500

    private(set) var layout: FilesLayout
    private(set) var recentDestinations: [Destination]
    private(set) var pinned: Set<String>
    @ObservationIgnored private var sorts: [String: FolderSort]
    @ObservationIgnored private var skipped: Set<FilesDisclosure>
    @ObservationIgnored private let defaults: UserDefaults

    init(defaults: UserDefaults = UserDefaults(suiteName: "dev.bento.files") ?? .standard) {
        self.defaults = defaults
        layout = defaults.string(forKey: "layout").flatMap(FilesLayout.init(rawValue:)) ?? .list
        recentDestinations = Self.decode([Destination].self, defaults.data(forKey: "recent")) ?? []
        pinned = Self.decode(Set<String>.self, defaults.data(forKey: "pinned")) ?? []
        sorts = Self.decode([String: FolderSort].self, defaults.data(forKey: "sorts")) ?? [:]
        skipped = Self.decode(Set<FilesDisclosure>.self, defaults.data(forKey: "skipped")) ?? []
    }

    func sort(for folderID: String?) -> FolderSort {
        sorts[folderID ?? Self.rootKey] ?? FolderSort()
    }

    func setSort(_ sort: FolderSort, for folderID: String?) {
        sorts[folderID ?? Self.rootKey] = sort
        if sorts.count > Self.maxSorts, let first = sorts.keys.first(where: { $0 != Self.rootKey }) {
            sorts[first] = nil
        }
        write(sorts, "sorts")
    }

    func setLayout(_ layout: FilesLayout) {
        self.layout = layout
        defaults.set(layout.rawValue, forKey: "layout")
    }

    func rememberDestination(_ destination: Destination) {
        recentDestinations = Array(([destination] + recentDestinations.filter {
            !($0.id == destination.id && $0.spaceID == destination.spaceID)
        }).prefix(Self.maxRecent))
        write(recentDestinations, "recent")
    }

    func recentDestinations(in space: SpaceRef) -> [Destination] {
        recentDestinations.filter { $0.spaceID == space.id }
    }

    func setPinned(_ assetID: String, _ value: Bool) {
        if value { pinned.insert(assetID) } else { pinned.remove(assetID) }
        write(pinned, "pinned")
    }

    func skipsDisclosure(_ kind: FilesDisclosure) -> Bool { skipped.contains(kind) }

    func skipDisclosure(_ kind: FilesDisclosure) {
        skipped.insert(kind)
        write(skipped, "skipped")
    }

    private func write<T: Encodable>(_ value: T, _ key: String) {
        defaults.set(try? JSONEncoder().encode(value), forKey: key)
    }

    private static func decode<T: Decodable>(_ type: T.Type, _ data: Data?) -> T? {
        data.flatMap { try? JSONDecoder().decode(T.self, from: $0) }
    }
}

/// Recent searches: on this phone only, never synced (product/android.md §4.7).
@MainActor
@Observable
final class RecentSearches {
    static let max = 12
    private static let minLength = 2
    private(set) var items: [String]
    @ObservationIgnored private let defaults: UserDefaults

    init(defaults: UserDefaults = UserDefaults(suiteName: "dev.bento.search") ?? .standard) {
        self.defaults = defaults
        items = defaults.stringArray(forKey: "recent") ?? []
    }

    func add(_ query: String) {
        let clean = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard clean.count >= Self.minLength else { return }
        items = Array(([clean] + items.filter { $0.caseInsensitiveCompare(clean) != .orderedSame }).prefix(Self.max))
        defaults.set(items, forKey: "recent")
    }

    func remove(_ query: String) {
        items.removeAll { $0 == query }
        defaults.set(items, forKey: "recent")
    }

    func clear() {
        items = []
        defaults.set(items, forKey: "recent")
    }
}

// MARK: - Decrypted copies

/// Plaintext copies of originals for the readers, QuickLook, the share sheet and "Guardar en Archivos": one random
/// directory per copy under `Caches/Bento/tmp/files`, deleted when done, after an hour, or at the next start.
struct ContentFiles: Sendable {
    let binary: BinaryEndpoints
    let root: URL
    static let textLimit = 2 * 1024 * 1024
    private static let maxAge: TimeInterval = 60 * 60

    /// Streams the original of `assetID` to a fresh copy named `filename` (sanitized).
    func plaintextCopy(assetID: String, filename: String) async throws -> URL {
        let directory = root.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let url = directory.appendingPathComponent(SafeNames.file(filename))
        do {
            try await binary.download(assetID, to: url)
        } catch {
            try? FileManager.default.removeItem(at: directory)
            throw error
        }
        return url
    }

    func discard(_ url: URL) {
        let directory = url.deletingLastPathComponent()
        guard directory.deletingLastPathComponent().standardizedFileURL == root.standardizedFileURL else { return }
        try? FileManager.default.removeItem(at: directory)
    }

    func discard(_ urls: [URL]) {
        urls.forEach(discard)
    }

    /// Deletes copies older than an hour (all of them with `everything`, at start).
    func sweep(everything: Bool = false) {
        let manager = FileManager.default
        guard let entries = try? manager.contentsOfDirectory(at: root, includingPropertiesForKeys: [
            .contentModificationDateKey,
        ]) else { return }
        let now = Date()
        for entry in entries {
            let modified = (try? entry.resourceValues(forKeys: [.contentModificationDateKey]))?
                .contentModificationDate ?? .distantPast
            if everything || now.timeIntervalSince(modified) > Self.maxAge { try? manager.removeItem(at: entry) }
        }
    }
}
