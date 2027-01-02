import BentoAPI
import Foundation
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif
import Observation

/// One keyset page from the engine (`items` + `next_cursor`).
public struct CursorPage<Item: Sendable>: Sendable {
    public var items: [Item]
    public var nextCursor: String?

    public init(items: [Item], nextCursor: String?) {
        self.items = items
        self.nextCursor = nextCursor
    }
}

/// Default page sizes: the first page fills a phone grid; later pages amortize the loopback round trip.
public enum PageSizes {
    public static let grid = 120
    public static let list = 50
    public static let search = 50
}

/// Keyset-cursor paging for a screen (Android's `CursorPagingSource` + Paging 3, `architecture/android-runtime.md`
/// §8). Append-only: cursors are opaque and forward-only, so `refresh()` starts again from the first page and keeps
/// the items on screen until it answers (no flicker), and items keep their `id`, so SwiftUI keeps their views. A
/// cursor that comes back unchanged ends the list, like Android. A `refresh()` while a page loads wins: the older
/// answer is dropped.
///
/// ```swift
/// @State private var pager = CursorPager<DriveItemResponse> { cursor, limit in
///     let page = try await api.driveItems(folderId: nil, cursor: cursor, limit: limit, space: space.wire())
///     return CursorPage(items: page.items, nextCursor: page.nextCursor)
/// }
/// List { ForEach(pager.items) { row($0).onAppear { pager.loadMoreIfNeeded(after: $0) } } }
///     .task { await pager.loadFirstPage() }
///     .refreshable { await pager.refresh() }
/// ```
@MainActor
@Observable
public final class CursorPager<Item: Identifiable & Sendable> where Item.ID: Sendable {
    public enum Phase: Sendable, Equatable {
        case idle
        case loadingFirstPage
        case refreshing
        case loadingMore
        case endReached
        case failed(APIProblem)
    }

    public typealias Fetch = @Sendable (_ cursor: String?, _ limit: Int) async throws -> CursorPage<Item>

    public private(set) var items: [Item] = []
    public private(set) var phase: Phase = .idle
    /// The first page answered at least once (an empty list is then really empty).
    public private(set) var loadedOnce = false

    @ObservationIgnored private let fetch: Fetch
    @ObservationIgnored private let pageSize: Int
    @ObservationIgnored private let firstPageSize: Int
    @ObservationIgnored private var nextCursor: String?
    @ObservationIgnored private var generation = 0
    @ObservationIgnored private var task: Task<Void, Never>?
    /// How close to the end an item's appearance triggers the next page.
    @ObservationIgnored public var prefetchDistance: Int

    public init(pageSize: Int = PageSizes.list, firstPageSize: Int? = nil, prefetchDistance: Int = 20,
                initialItems: [Item] = [], fetch: @escaping Fetch) {
        self.fetch = fetch
        self.pageSize = pageSize
        self.firstPageSize = firstPageSize ?? pageSize
        self.prefetchDistance = prefetchDistance
        items = initialItems
    }

    public var hasMore: Bool {
        switch phase {
        case .endReached: false
        case .failed: nextCursor != nil || !loadedOnce
        default: true
        }
    }

    public var isLoading: Bool {
        [.loadingFirstPage, .refreshing, .loadingMore].contains(phase)
    }

    /// Loads the first page unless it already did (the `.task` of a screen).
    public func loadFirstPage() async {
        guard !loadedOnce, !isLoading else { return }
        await load(reset: true)
    }

    /// Starts again from the first page; waits for it (pull to refresh, an invalidation).
    public func refresh() async {
        await load(reset: true)
    }

    /// Loads the next page if there is one and none is loading.
    public func loadMore() async {
        guard loadedOnce, !isLoading, nextCursor != nil else { return }
        await load(reset: false)
    }

    /// Call from an item's `onAppear`: loads the next page when `item` is near the end.
    public func loadMoreIfNeeded(after item: Item) {
        guard loadedOnce, !isLoading, nextCursor != nil else { return }
        let tail = items.suffix(prefetchDistance)
        guard tail.contains(where: { $0.id == item.id }) else { return }
        task = Task { await loadMore() }
    }

    /// Changes items in place (optimistic edits); `nil` removes.
    public func update(_ id: Item.ID, _ transform: (Item) -> Item?) {
        guard let index = items.firstIndex(where: { $0.id == id }) else { return }
        if let changed = transform(items[index]) { items[index] = changed } else { items.remove(at: index) }
    }

    public func remove(ids: Set<Item.ID>) {
        items.removeAll { ids.contains($0.id) }
    }

    private func load(reset: Bool) async {
        generation += 1
        let mine = generation
        let cursor = reset ? nil : nextCursor
        phase = reset ? (loadedOnce || !items.isEmpty ? .refreshing : .loadingFirstPage) : .loadingMore
        do {
            let page = try await fetch(cursor, reset ? firstPageSize : pageSize)
            guard mine == generation else { return }
            if reset {
                items = Self.unique(page.items)
            } else {
                var seen = Set(items.map(\.id))
                items.append(contentsOf: page.items.filter { seen.insert($0.id).inserted })
            }
            loadedOnce = true
            let next = page.nextCursor.flatMap { $0 == cursor ? nil : $0 }
            nextCursor = next
            phase = next == nil ? .endReached : .idle
        } catch {
            guard mine == generation else { return }
            if error is CancellationError || (error as? URLError)?.code == .cancelled {
                phase = loadedOnce ? (nextCursor == nil ? .endReached : .idle) : .idle
                return
            }
            phase = .failed(APIProblem(error))
        }
    }

    private static func unique(_ items: [Item]) -> [Item] {
        var seen = Set<Item.ID>()
        return items.filter { seen.insert($0.id).inserted }
    }
}

/// Reads every page of a listing (folder pickers, small lists); stops after `maxPages`.
public func allPages<Item: Sendable>(
    isolation: isolated (any Actor)? = #isolation,
    limit: Int = 200,
    maxPages: Int = 10,
    _ fetch: (_ cursor: String?, _ limit: Int) async throws -> CursorPage<Item>
) async throws -> [Item] {
    var items: [Item] = []
    var cursor: String?
    for _ in 0..<maxPages {
        let page = try await fetch(cursor, limit)
        items += page.items
        guard let next = page.nextCursor, next != cursor else { break }
        cursor = next
    }
    return items
}
