import BentoAPI
import Foundation
import Observation

/// A server selection token (`POST /photos/selection`) standing for every photo of `span`, loaded or not.
struct SelectionRange: Hashable, Sendable {
    let span: DateSpan
    let selectionID: String
    let count: Int
}

/// What bulk actions act on: explicit loaded photos plus server tokens for photos that are not loaded.
struct SelectionSnapshot: Sendable {
    var explicit: [AssetResponse]
    var ranges: [SelectionRange] = []

    var count: Int { explicit.count + ranges.reduce(0) { $0 + $1.count } }
    /// Some selected photos are not loaded: bulk actions go through `POST /photos/bulk` with the tokens.
    var hasUnloaded: Bool { !ranges.isEmpty }
    var explicitIDs: [String] { explicit.map(\.id) }
}

/// Multi-selection for media grids (Android's `SelectionState`), keyed by asset id so it survives loading and
/// density changes. It holds explicit photos and, in Fotos, server tokens for a day, a month or everything when those
/// are not all loaded; a photo is selected when it is explicit or its local day falls in a range.
///
/// Range drag: every photo between the anchor and the finger takes the state the anchor switched to, on top of the
/// selection that existed when the drag began; moving back releases what left the range.
@MainActor
@Observable
final class PhotoSelection {
    private(set) var selected: [String: AssetResponse] = [:]
    private(set) var order: [String] = []
    private(set) var ranges: [SelectionRange] = []
    /// Selection mode without anything picked yet ("Seleccionar" from the menu).
    var modeOn = false

    @ObservationIgnored private var dragBaseline: [String: AssetResponse]?
    @ObservationIgnored private var dragAnchor: Int = -1
    @ObservationIgnored private var dragSelects = true

    var active: Bool { modeOn || !selected.isEmpty || !ranges.isEmpty }
    var count: Int { selected.count + ranges.reduce(0) { $0 + $1.count } }
    var isEmpty: Bool { selected.isEmpty && ranges.isEmpty }

    func snapshot() -> SelectionSnapshot {
        SelectionSnapshot(explicit: order.compactMap { selected[$0] }, ranges: ranges)
    }

    func isSelected(_ asset: AssetResponse, day: String) -> Bool {
        selected[asset.id] != nil || covered(day)
    }

    private func covered(_ day: String) -> Bool {
        !ranges.isEmpty && ranges.contains { $0.span.covers(day) }
    }

    /// A tap in selection mode. A photo selected through a range breaks that range: its other loaded photos stay
    /// selected explicitly (the server cannot leave one id out of a token).
    func toggle(_ asset: AssetResponse, day: String, loaded: [TimelineItem]) {
        if let range = ranges.first(where: { $0.span.covers(day) }) {
            ranges.removeAll { $0 == range }
            let keep = loaded.filter { range.span.covers($0.day) && $0.asset.id != asset.id }.map(\.asset)
            add(keep)
            remove([asset.id])
            return
        }
        if selected[asset.id] != nil { remove([asset.id]) } else { add([asset]) }
    }

    func set(_ assets: [AssetResponse], selected on: Bool, days: [String: String] = [:]) {
        if on {
            add(assets.filter { !covered(days[$0.id] ?? "") })
        } else {
            remove(assets.map(\.id))
        }
    }

    /// Every photo of `span` is selected; `loaded` are its loaded photos.
    func spanSelected(_ span: DateSpan, loaded: [AssetResponse]) -> Bool {
        ranges.contains { $0.span.contains(span) } || (!loaded.isEmpty && loaded.allSatisfy { selected[$0.id] != nil })
    }

    /// Selects every photo of `span`: the loaded ones explicitly when `complete`, else one server token for all.
    /// A failed request falls back to the loaded photos.
    func selectSpan(_ span: DateSpan, loaded: [AssetResponse], complete: Bool,
                    resolve: ((DateSpan) async throws -> PhotoSelectionResponse)?) async {
        if ranges.contains(where: { $0.span.contains(span) }) { return }
        guard !complete, let resolve else {
            add(loaded)
            return
        }
        guard let response = try? await resolve(span) else {
            add(loaded)
            return
        }
        ranges.removeAll { span.contains($0.span) }
        ranges.append(SelectionRange(span: span, selectionID: response.selectionId, count: response.count))
        let inside = loaded.map(\.id)
        remove(inside)
    }

    /// Releases every photo of `span`; a wider range that held it keeps its other loaded photos explicitly.
    func unselectSpan(_ span: DateSpan, loaded: [TimelineItem]) {
        let broken = ranges.filter { $0.span.contains(span) && $0.span != span }
        ranges.removeAll { span.contains($0.span) || broken.contains($0) }
        for range in broken {
            add(loaded.filter { range.span.covers($0.day) && !span.covers($0.day) }.map(\.asset))
        }
        remove(loaded.filter { span.covers($0.day) }.map(\.asset.id))
    }

    func clear() {
        selected = [:]
        order = []
        ranges = []
        modeOn = false
        dragBaseline = nil
    }

    /// Replace selected snapshots after an optimistic edit (favorite).
    func refresh(_ assets: [AssetResponse]) {
        for asset in assets where selected[asset.id] != nil { selected[asset.id] = asset }
    }

    /// Trashed elsewhere: they leave the selection.
    func drop(_ ids: [String]) { remove(ids) }

    // MARK: Range drag

    var dragging: Bool { dragBaseline != nil }

    /// Starts a range drag at flat tile index `anchor` over `tiles` (the grid's loaded photos in order).
    /// `selects` is what the drag does (the state the anchor took); nil toggles the anchor's current state.
    func beginDrag(at anchor: Int, tiles: [TimelineItem], selects: Bool? = nil) {
        guard tiles.indices.contains(anchor) else { return }
        dragBaseline = selected
        dragAnchor = anchor
        let item = tiles[anchor]
        dragSelects = selects ?? !isSelected(item.asset, day: item.day)
        applyRange(to: anchor, tiles: tiles)
    }

    func drag(to index: Int, tiles: [TimelineItem]) {
        guard dragBaseline != nil else { return }
        applyRange(to: index, tiles: tiles)
    }

    func endDrag() {
        dragBaseline = nil
        dragAnchor = -1
    }

    private func applyRange(to index: Int, tiles: [TimelineItem]) {
        guard let baseline = dragBaseline, !tiles.isEmpty else { return }
        let lower = max(0, min(dragAnchor, index))
        let upper = min(tiles.count - 1, max(dragAnchor, index))
        guard lower <= upper else { return }
        var next = baseline
        for item in tiles[lower...upper] where !covered(item.day) {
            if dragSelects { next[item.asset.id] = item.asset } else { next.removeValue(forKey: item.asset.id) }
        }
        let added = Set(next.keys.filter { selected[$0] == nil })
        selected = next
        order = order.filter { next[$0] != nil } + tiles.map(\.asset.id).filter { added.contains($0) }
    }

    private func add(_ assets: [AssetResponse]) {
        for asset in assets where selected[asset.id] == nil {
            selected[asset.id] = asset
            order.append(asset.id)
        }
    }

    private func remove(_ ids: [String]) {
        let gone = Set(ids)
        guard !gone.isEmpty else { return }
        for id in gone { selected.removeValue(forKey: id) }
        order.removeAll { gone.contains($0) }
    }
}
