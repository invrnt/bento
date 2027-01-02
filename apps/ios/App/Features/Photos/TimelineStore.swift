import BentoAPI
import BentoData
import Foundation
import Observation

/// One month of the month index (`GET /photos/timeline/index`): local month `YYYY-MM`, newest first.
struct TimelineMonth: Identifiable, Hashable, Sendable {
    let id: String
    var count: Int
    var firstCursor: String?
}

/// A photo with the local day the engine grouped it under (`PhotoTimelineGroupResponse.date`).
struct TimelineItem: Identifiable, Hashable, Sendable {
    let day: String
    let asset: AssetResponse
    var id: String { asset.id }
    var month: String { String(day.prefix(7)) }
}

/// What is loaded of one month: its photos in timeline order, and whether all of them are in.
struct MonthPage: Sendable {
    var items: [TimelineItem]
    var complete: Bool
    var nextCursor: String?
}

/// The positional timeline of one filter in one space (Android's `TimelinePositionalSource`, month by month): the
/// month index gives every month's size up front, so the grid knows its whole height and the fast scroller and
/// Recuerdos jump anywhere. A month's photos load when it comes near the screen, from that month's own cursor, and
/// stay loaded; a refresh keeps what is on screen until the new answer replaces it (no flicker).
@MainActor
@Observable
final class TimelineStore {
    enum Phase: Equatable {
        case idle, loading, ready
        case failed(APIProblem)
    }

    let filter: TimelineFilter
    let space: SpaceRef
    private(set) var months: [TimelineMonth] = []
    private(set) var pages: [String: MonthPage] = [:]
    private(set) var phase: Phase = .idle
    /// The last first screen of Todas (UI cache) until the month index answers: the app never opens to a spinner.
    private(set) var cached: [AssetResponse]?
    /// Bumps on every change of months or pages (memoized layouts key on it).
    private(set) var version = 0

    @ObservationIgnored private let wire: String?
    @ObservationIgnored private unowned let services: PhotosServices
    @ObservationIgnored private var inflight: [String: Task<Void, Never>] = [:]
    @ObservationIgnored private var tokens: [String: UUID] = [:]
    @ObservationIgnored private var onScreen: [String: Int] = [:]
    private var wanted: Set<String> { Set(onScreen.filter { $0.value > 0 }.keys) }
    @ObservationIgnored private var listening: Task<Void, Never>?
    @ObservationIgnored private var indexTask: Task<Void, Never>?
    @ObservationIgnored private var started = false

    /// The backend clamps `limit` to 200.
    static let maxRequest = 200
    static let cacheKey = "fotos"

    init(filter: TimelineFilter, space: SpaceRef, wire: String?, services: PhotosServices) {
        self.filter = filter
        self.space = space
        self.wire = wire
        self.services = services
    }

    private var api: BentoEndpoints { services.api }
    private var overlay: AssetOverlay { services.overlay }

    // MARK: Lifecycle

    /// Shows the cached first screen, loads the month index and follows invalidations. Idempotent.
    func start() {
        guard !started else { return }
        started = true
        if filter == .all { cached = services.uiCache.read(Self.cacheKey, as: AssetResponse.self, space: space) }
        reloadIndex()
        let changes = services.invalidations.changes(of: countTopics.union([.timelineContent]))
        listening = Task { [weak self] in
            for await topics in changes {
                guard let self else { return }
                if !topics.isDisjoint(with: self.countTopics) { self.reloadIndex() } else { self.reloadLoaded() }
            }
        }
    }

    func stop() {
        listening?.cancel()
        indexTask?.cancel()
        inflight.values.forEach { $0.cancel() }
        inflight = [:]
    }

    /// An album's grid also follows album edits (a photo removed from the album changes its counts).
    private var countTopics: Set<Topic> {
        if case .album = filter { return [.timeline, .albums] }
        if case .person = filter { return [.timeline, .people] }
        return [.timeline]
    }

    /// Pull to refresh: waits for the index and the months on screen.
    func refresh() async {
        reloadIndex()
        await indexTask?.value
        for task in Array(inflight.values) { await task.value }
    }

    func retry() {
        reloadIndex()
    }

    // MARK: Reading

    var isEmpty: Bool { phase == .ready && months.allSatisfy { displayCount($0) == 0 } }

    var total: Int { months.reduce(0) { $0 + displayCount($1) } }

    /// The month's photos as they look now (hidden ones left out, optimistic patches applied).
    func items(_ month: String) -> [TimelineItem] {
        guard let page = pages[month] else { return [] }
        if overlay.hidden.isEmpty, overlay.patches.isEmpty { return page.items }
        return page.items.compactMap { item in
            overlay.isHidden(item.asset.id) ? nil : TimelineItem(day: item.day, asset: overlay.apply(item.asset))
        }
    }

    /// How many tiles the month shows: its loaded photos, plus placeholders for the ones not loaded yet.
    func displayCount(_ month: TimelineMonth) -> Int {
        guard let page = pages[month.id] else { return month.count }
        let shown = items(month.id).count
        if page.complete { return shown }
        let hiddenLoaded = page.items.count - shown
        return max(shown, month.count - hiddenLoaded)
    }

    func isComplete(_ month: String) -> Bool { pages[month]?.complete == true }

    /// Every loaded photo, newest first (selection ranges, the viewer's snapshot).
    var loadedItems: [TimelineItem] {
        months.flatMap { items($0.id) }
    }

    // MARK: Positions (viewer)

    /// Start position of each month in the flat timeline.
    private func starts() -> [Int] {
        var sum = 0
        return months.map { month in
            defer { sum += displayCount(month) }
            return sum
        }
    }

    /// The photo at flat `position`, or nil while its month is not loaded (the viewer shows a placeholder).
    func item(at position: Int) -> TimelineItem? {
        guard let (month, offset) = locate(position) else { return nil }
        let loaded = items(month.id)
        return offset < loaded.count ? loaded[offset] : nil
    }

    /// Loads the month holding `position` (and its neighbours).
    func ensure(position: Int) {
        guard let (month, _) = locate(position) else { return }
        request(month.id)
    }

    func position(of assetID: String) -> Int? {
        var start = 0
        for month in months {
            if let index = items(month.id).firstIndex(where: { $0.asset.id == assetID }) { return start + index }
            start += displayCount(month)
        }
        return nil
    }

    private func locate(_ position: Int) -> (TimelineMonth, Int)? {
        guard position >= 0 else { return nil }
        let starts = starts()
        guard let index = starts.lastIndex(where: { $0 <= position }) else { return nil }
        let month = months[index]
        let offset = position - starts[index]
        return offset < displayCount(month) ? (month, offset) : nil
    }

    // MARK: Loading

    /// A month section came on screen: load it and the months around it.
    func monthAppeared(_ id: String) {
        onScreen[id, default: 0] += 1
        request(id)
    }

    func monthDisappeared(_ id: String) {
        onScreen[id] = max(0, (onScreen[id] ?? 0) - 1)
    }

    /// Loads `id` and prefetches one month on either side.
    func request(_ id: String) {
        guard let index = months.firstIndex(where: { $0.id == id }) else { return }
        for neighbour in [index, index + 1, index - 1] where months.indices.contains(neighbour) {
            ensureLoaded(months[neighbour].id)
        }
    }

    /// Waits until `month` is completely loaded (Recuerdos jump to a day).
    func loadCompletely(_ month: String) async {
        ensureLoaded(month)
        while let task = inflight[month] { await task.value }
        if pages[month]?.complete == false {
            ensureLoaded(month)
            while let task = inflight[month] { await task.value }
        }
    }

    private func ensureLoaded(_ id: String) {
        guard inflight[id] == nil else { return }
        if let page = pages[id], page.complete { return }
        load(id, replacing: false)
    }

    private func load(_ id: String, replacing: Bool) {
        guard let month = months.first(where: { $0.id == id }) else { return }
        let isHead = months.first?.id == id
        let resume = replacing ? nil : pages[id].flatMap { $0.complete ? nil : $0 }
        let token = UUID()
        tokens[id] = token
        inflight[id] = Task { [weak self] in
            await self?.fetch(month, isHead: isHead, resume: resume, replacing: replacing)
            guard let self, self.tokens[id] == token else { return }
            self.inflight[id] = nil
        }
    }

    private func fetch(_ month: TimelineMonth, isHead: Bool, resume: MonthPage?, replacing: Bool) async {
        var items = resume?.items ?? []
        var cursor: String? = resume?.nextCursor ?? (isHead ? nil : month.firstCursor)
        var first = resume == nil
        do {
            while true {
                let remaining = max(1, month.count - items.count)
                let limit = min(Self.maxRequest, remaining)
                let page = try await api.photosTimeline(cursor: cursor, limit: limit, filter: filter.wire, space: wire)
                try Task.checkCancellation()
                var reachedOlder = false
                for group in page.groups {
                    let groupMonth = String(group.date.prefix(7))
                    if groupMonth < month.id {
                        reachedOlder = true
                        break
                    }
                    if groupMonth == month.id {
                        items += group.assets.map { TimelineItem(day: group.date, asset: $0) }
                    }
                }
                if first, isHead, cursor == nil, filter == .all {
                    services.uiCache.write(Self.cacheKey, items: Array(items.prefix(UiCache.maxItems).map(\.asset)),
                                           space: space)
                }
                first = false
                let next = page.nextCursor.flatMap { $0 == cursor ? nil : $0 }
                let done = reachedOlder || next == nil || items.count >= month.count || page.groups.isEmpty
                cursor = next
                if !replacing || done {
                    set(month.id, MonthPage(items: Self.unique(items), complete: done, nextCursor: cursor))
                }
                if done { break }
            }
        } catch is CancellationError {
            return
        } catch {
            if (error as? URLError)?.code == .cancelled { return }
            // Keep what is on screen; the month retries when it comes back into view.
        }
    }

    private func set(_ month: String, _ page: MonthPage) {
        overlay.reconcile(page.items.map(\.asset))
        pages[month] = page
        version &+= 1
        if cached != nil { cached = nil }
    }

    private static func unique(_ items: [TimelineItem]) -> [TimelineItem] {
        var seen = Set<String>()
        return items.filter { seen.insert($0.asset.id).inserted }
    }

    /// Fetches the month index; months whose size or cursor changed reload (the ones on screen at once).
    private func reloadIndex() {
        indexTask?.cancel()
        if months.isEmpty, phase != .ready { phase = .loading }
        indexTask = Task { [weak self] in
            guard let self else { return }
            do {
                let index = try await api.photosTimelineIndex(filter: filter.wire, space: wire)
                try Task.checkCancellation()
                apply(index.months.map { TimelineMonth(id: $0.month, count: $0.count, firstCursor: $0.firstCursor) })
            } catch is CancellationError {
            } catch {
                if (error as? URLError)?.code == .cancelled { return }
                if months.isEmpty { phase = .failed(APIProblem(error)) }
            }
        }
    }

    private func apply(_ next: [TimelineMonth]) {
        let previous = Dictionary(months.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let headChanged = months.first?.id != next.first?.id
        months = next
        phase = .ready
        let valid = Set(next.map(\.id))
        for key in pages.keys where !valid.contains(key) { pages.removeValue(forKey: key) }
        var stale: [String] = []
        for month in next {
            guard pages[month.id] != nil else { continue }
            let old = previous[month.id]
            let changed = old?.count != month.count || old?.firstCursor != month.firstCursor
                || (headChanged && month.id == next.first?.id)
            if changed || !isComplete(month.id) { stale.append(month.id) }
        }
        version &+= 1
        for id in stale {
            inflight[id]?.cancel()
            inflight[id] = nil
            if wanted.contains(id) || pages[id]?.complete == false {
                load(id, replacing: pages[id]?.complete == true)
            } else {
                pages.removeValue(forKey: id)
            }
        }
        // The first screen: the newest months, before any section reports itself on screen.
        for month in next.prefix(2) { ensureLoaded(month.id) }
        for id in wanted { request(id) }
    }

    /// Photos changed in place (rename, rotate, favorite from another device): reload the loaded months.
    private func reloadLoaded() {
        for id in pages.keys {
            inflight[id]?.cancel()
            inflight[id] = nil
            if wanted.contains(id) { load(id, replacing: true) } else { pages.removeValue(forKey: id) }
        }
        version &+= 1
    }

    // MARK: Selections

    /// A server selection token over this filter (select all / a day / a month over photos not loaded); 10 minutes.
    func select(_ span: DateSpan) async throws -> PhotoSelectionResponse {
        try await api.createPhotoSelection(body: PhotoSelectionRequest(
            filter: filter.wire, fromLocal: span.from, spaceId: wire, toLocal: span.to
        ))
    }

    /// Every photo of `span` is loaded (a day or month selection needs no token).
    func isSpanLoaded(_ span: DateSpan) -> Bool {
        months.allSatisfy { month in
            !DateSpan.month(month.id).overlaps(span) || isComplete(month.id)
        }
    }
}

extension DateSpan {
    /// True when some day of `other` (a month or day span) can fall inside this one.
    func overlaps(_ other: DateSpan) -> Bool {
        let upper = [from, other.from].compactMap { $0 }.map { $0 + "\u{FFFF}" }.min()
        let lower = [to, other.to].compactMap { $0 }.map { $0 + "\u{FFFF}" }.max()
        guard let upper, let lower else { return true }
        return upper > lower
    }
}
