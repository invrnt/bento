import BentoAPI
import BentoData
import Foundation
import Observation

/// Filter sheets of Buscar that are not plain menus.
enum SearchSheet: String, Identifiable {
    case dateRange, folder, device
    var id: String { rawValue }
}

struct SearchSuggestions: Sendable {
    var years: [Int] = []
    var folders: [Destination] = []
    var albums: [AlbumResponse] = []
}

/// Where a hit opens.
enum SearchOpen: Equatable {
    case preview(FilePreview)
    case folder(folderID: String?, itemID: String?)
    case album(String)
}

/// Buscar (product/android.md §4.7): 150 ms debounce, `GET /api/search` with type, date, folder, origin and device
/// filters, grouped results with match reasons, recents kept on this phone and suggestion chips. Once search by meaning
/// is on (Ajustes › Búsqueda), the engine mixes in hits by meaning on its own.
@MainActor
@Observable
final class SearchViewModel {
    static let debounce: Duration = .milliseconds(150)
    static let page = 50
    static let maxAlbums = 6

    private(set) var query = ""
    private(set) var filters = SearchFilters()
    /// The scope the screen was opened with; removing it searches everywhere.
    private(set) var scope: Destination?
    private(set) var loading = false
    private(set) var failed = false
    private(set) var results: [SearchItemResponse] = []
    private(set) var nextCursor: String?
    private(set) var loadingMore = false
    private(set) var suggestions = SearchSuggestions()
    private(set) var devices: [SearchDevice] = []
    private(set) var indexing = false
    /// Search by meaning is on: the field says so with a sparkle.
    private(set) var meaningOn = false
    /// A hit is being resolved before it opens.
    private(set) var opening: String?
    var sheet: SearchSheet?

    @ObservationIgnored let services: FilesServices
    @ObservationIgnored private var searchTask: Task<Void, Never>?
    @ObservationIgnored private var started = false
    @ObservationIgnored private var generation = 0
    @ObservationIgnored var today: () -> Date = { .now }

    init(services: FilesServices) {
        self.services = services
    }

    var recents: [String] { services.recents.items }
    var space: SpaceRef { services.space.value }
    /// Before typing and without filters: recents and suggestion chips.
    var idle: Bool { query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && !filters.active }
    var noResults: Bool { !idle && !loading && !failed && results.isEmpty }
    var grouped: [ResultSection] { ResultGroup.grouped(results) }
    /// The no-results state offers "Buscar en todas las carpetas" only for a scoped search still narrowed to it.
    var canSearchEverywhere: Bool { scope != nil && filters.folder != nil }

    func start() {
        guard !started else { return }
        started = true
        if let scope = services.searchScope {
            services.searchScope = nil
            self.scope = scope
            filters.folder = scope
        }
        loadSuggestions()
        if filters.active { run(immediate: true) }
    }

    private func loadSuggestions() {
        let space = space
        let wire = services.space.wire(space)
        suggestions.folders = Array(services.preferences.recentDestinations(in: space).filter { $0.id != nil }.prefix(4))
        let api = services.api
        let limit = Self.maxAlbums
        Task {
            let today = SearchDay(self.today())
            async let index = try? api.photosTimelineIndex(space: wire)
            async let albums = try? api.listAlbums(limit: limit, space: wire)
            async let status = try? api.smartSearchStatus()
            let (timeline, albumPage, smart) = await (index, albums, status)
            guard self.space.id == space.id else { return }
            suggestions.years = SearchText.detectedYears(timeline?.months.map(\.month) ?? [], today: today)
            suggestions.albums = albumPage?.items ?? []
            meaningOn = smart?.searchAvailable ?? false
        }
    }

    // MARK: Text and recents

    func setQuery(_ value: String) {
        guard value != query else { return }
        query = value
        run()
    }

    func submit() {
        services.recents.add(query)
        run(immediate: true)
    }

    func pickRecent(_ value: String) {
        query = value
        services.recents.add(value)
        run(immediate: true)
    }

    func removeRecent(_ value: String) { services.recents.remove(value) }
    func clearRecents() { services.recents.clear() }

    // MARK: Filters

    func setKind(_ kind: SearchKind?) { update { $0.kind = kind } }
    func setDate(_ date: DateFilter?) { update { $0.date = date } }
    func setFolder(_ folder: Destination?) { update { $0.folder = folder } }
    func setOrigin(_ origin: OriginFilter?) { update { $0.origin = origin } }
    func setDevice(_ device: SearchDevice?) { update { $0.device = device } }
    func thisMonth() { setDate(.thisMonth(today: SearchDay(today()))) }
    func lastYear() { setDate(.lastYear(today: SearchDay(today()))) }
    func year(_ year: Int) { setDate(.year(year)) }

    /// No results: removes every filter, keeps the text.
    func clearFilters() { update { $0 = SearchFilters() } }

    func searchEverywhere() {
        scope = nil
        update { $0.folder = nil }
    }

    func showDevices() {
        sheet = .device
        guard devices.isEmpty else { return }
        let api = services.api
        Task {
            let known = (try? await api.listDevices().items) ?? []
            let rows = known.filter { $0.removedAt == nil }
                .map { SearchDevice(id: $0.id, name: $0.name.isEmpty ? nil : $0.name) }
            devices = SearchDevice.merge(devices, rows)
        }
    }

    private func update(_ change: (inout SearchFilters) -> Void) {
        var next = filters
        change(&next)
        sheet = nil
        guard next != filters else { return }
        filters = next
        run(immediate: true)
    }

    // MARK: Searching

    func retry() { run(immediate: true) }

    private func run(immediate: Bool = false) {
        searchTask?.cancel()
        generation += 1
        loadingMore = false
        let generation = generation
        guard !idle else {
            loading = false
            failed = false
            results = []
            nextCursor = nil
            indexing = false
            return
        }
        loading = true
        failed = false
        let query = query.trimmingCharacters(in: .whitespacesAndNewlines)
        let filters = filters
        searchTask = Task {
            if !immediate {
                try? await Task.sleep(for: Self.debounce)
                guard !Task.isCancelled else { return }
            }
            do {
                let page = try await fetch(query: query, filters: filters, cursor: nil)
                guard generation == self.generation else { return }
                results = page.items
                nextCursor = page.next
                indexing = page.items.contains(where: SearchText.stillIndexing)
                loading = false
            } catch {
                guard generation == self.generation, !(error is CancellationError) else { return }
                loading = false
                failed = true
            }
        }
    }

    func loadMore() {
        guard let cursor = nextCursor, !loadingMore, !loading else { return }
        loadingMore = true
        let generation = generation
        let query = query.trimmingCharacters(in: .whitespacesAndNewlines)
        let filters = filters
        Task {
            let page = try? await fetch(query: query, filters: filters, cursor: cursor)
            // The search changed meanwhile: these hits (and their cursor) belong to the one before.
            guard generation == self.generation else { return }
            loadingMore = false
            guard let page else { return }
            // Pages can repeat a hit across the boundary: one row per (type, id).
            let known = Set(results.map(\.resultKey))
            results += page.items.filter { !known.contains($0.resultKey) }
            nextCursor = page.next
            if page.items.contains(where: SearchText.stillIndexing) { indexing = true }
        }
    }

    private func fetch(query: String, filters: SearchFilters, cursor: String?) async throws
        -> (items: [SearchItemResponse], next: String?) {
        let response = try await services.api.search(
            q: query,
            type: filters.kind?.type,
            folderId: filters.folder?.id,
            dateFrom: filters.date?.from.wire,
            dateTo: filters.date?.to.wire,
            limit: Self.page,
            cursor: cursor,
            origin: filters.origin?.wire,
            deviceId: filters.device?.id,
            space: services.space.wire(space)
        )
        if !response.devices.isEmpty {
            let facet = response.devices.map { SearchDevice(id: $0.id, name: ($0.name?.isEmpty ?? true) ? nil : $0.name) }
            devices = SearchDevice.merge(facet, devices)
        }
        let items = response.items.filter { filters.kind?.accepts($0) ?? true }
        return (items, response.nextCursor)
    }

    // MARK: Opening

    /// Resolves where a hit opens: media and documents in their preview, folders and albums in their screens.
    func resolve(_ item: SearchItemResponse) async throws -> SearchOpen? {
        services.recents.add(query)
        switch item.type {
        case "folder":
            return .folder(folderID: item.id, itemID: nil)
        case "album":
            return .album(item.id)
        default:
            guard let assetID = item.assetId else { return nil }
            opening = item.id
            defer { opening = nil }
            let asset = try await services.repository.asset(assetID)
            return .preview(FilePreview.of(asset))
        }
    }
}
