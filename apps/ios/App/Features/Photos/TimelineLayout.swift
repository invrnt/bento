import BentoAPI
import CoreGraphics
import Foundation

/// One tile of the grid: a loaded photo (`flat` is its index among the loaded photos, for range selection) or a
/// placeholder for a photo whose month is not loaded yet.
struct GridTile: Identifiable, Hashable {
    let id: String
    let item: TimelineItem?
    let flat: Int
    let month: String
}

enum GridRowKind: Hashable {
    /// A day sub-header (day densities).
    case day(String)
    case tiles([GridTile])
}

struct GridRow: Identifiable, Hashable {
    let id: String
    let kind: GridRowKind
    /// The month the row belongs to (what loads when it comes on screen).
    let month: String
    /// Top of the row in grid coordinates (section headers included).
    let y: CGFloat
    let height: CGFloat

    /// Every month with a tile in the row (a year-view row can span two): they load when the row comes on screen.
    var months: [String] {
        guard case let .tiles(cells) = kind, let first = cells.first?.month else { return [month] }
        var result = [first]
        for cell in cells where cell.month != result.last { result.append(cell.month) }
        return result
    }
}

/// A month (or, in the year view, a year) with its sticky header.
struct GridSection: Identifiable, Hashable {
    let id: String
    let title: String
    let span: DateSpan
    let months: [String]
    let rows: [GridRow]
    let y: CGFloat
    let count: Int
}

/// One month of input for the layout: what the store (or the cached first screen) has of it.
struct LayoutMonth {
    let id: String
    let items: [TimelineItem]
    let count: Int
}

/// The grid as rows of equal tiles between headers, with every row's position known up front: the fast scroller,
/// pinch anchoring and drag selection all work from these numbers (no measuring). Pure; built in `body`.
struct TimelineLayout {
    struct Metrics: Equatable {
        var columns: Int
        var tile: CGFloat
        var spacing: CGFloat = 2
        var sectionHeader: CGFloat
        var dayHeader: CGFloat
    }

    let metrics: Metrics
    let level: HeaderLevel
    let sections: [GridSection]
    /// Every loaded photo in grid order (range selection, the viewer's snapshot of a cached grid).
    let tiles: [TimelineItem]
    let height: CGFloat
    let rowOfAsset: [String: String]
    /// Day → its header row (Recuerdos jump).
    let rowOfDay: [String: String]
    /// Rows in order with their section index, for hit tests and the scroller.
    let rows: [(section: Int, row: GridRow)]
    /// Where each day's and month's loaded photos sit in `tiles` (they are contiguous).
    let dayRanges: [String: Range<Int>]
    let monthRanges: [String: Range<Int>]

    static let empty = TimelineLayout(metrics: Metrics(columns: 3, tile: 100, sectionHeader: 52, dayHeader: 40),
                                      level: .day, sections: [], tiles: [], height: 0, rowOfAsset: [:],
                                      rowOfDay: [:], rows: [], dayRanges: [:], monthRanges: [:])

    /// The loaded photos of a day (select a day).
    func items(ofDay day: String) -> ArraySlice<TimelineItem> {
        dayRanges[day].map { tiles[$0] } ?? []
    }

    /// The loaded photos of a section (a month, or a year in the year view).
    func items(of section: GridSection) -> [TimelineItem] {
        section.months.flatMap { month in monthRanges[month].map { Array(tiles[$0]) } ?? [] }
    }

    @MainActor
    static func build(_ months: [LayoutMonth], level: HeaderLevel, metrics: Metrics) -> TimelineLayout {
        var sections: [GridSection] = []
        var tiles: [TimelineItem] = []
        var rowOfAsset: [String: String] = [:]
        var rowOfDay: [String: String] = [:]
        var flatRows: [(section: Int, row: GridRow)] = []
        var dayRanges: [String: Range<Int>] = [:]
        var monthRanges: [String: Range<Int>] = [:]
        var y: CGFloat = 0
        let rowHeight = metrics.tile + metrics.spacing
        let columns = max(1, metrics.columns)

        func chunk(_ cells: [GridTile], id: String, month: String, into rows: inout [GridRow]) {
            var index = 0
            var start = 0
            while start < cells.count {
                let slice = Array(cells[start..<min(start + columns, cells.count)])
                let row = GridRow(id: "\(id):\(index)", kind: .tiles(slice), month: month, y: y, height: rowHeight)
                for cell in slice where cell.item != nil { rowOfAsset[cell.id] = row.id }
                rows.append(row)
                y += rowHeight
                index += 1
                start += columns
            }
        }

        func tilesOf(_ month: LayoutMonth) -> [GridTile] {
            let start = tiles.count
            defer { monthRanges[month.id] = start..<tiles.count }
            var cells: [GridTile] = month.items.map { item in
                defer { tiles.append(item) }
                return GridTile(id: item.asset.id, item: item, flat: tiles.count, month: month.id)
            }
            let missing = max(0, month.count - month.items.count)
            cells += (0..<missing).map { GridTile(id: "ph:\(month.id):\($0)", item: nil, flat: -1, month: month.id) }
            return cells
        }

        // The year view groups months by year; the other views have one section per month.
        var groups: [(id: String, months: [LayoutMonth])] = []
        for month in months where month.count > 0 || !month.items.isEmpty {
            let key = level == .year ? String(month.id.prefix(4)) : month.id
            if groups.last?.id == key { groups[groups.count - 1].months.append(month) } else {
                groups.append((key, [month]))
            }
        }

        for group in groups {
            let sectionY = y
            y += metrics.sectionHeader
            var rows: [GridRow] = []
            switch level {
            case .year:
                var cells: [GridTile] = []
                for month in group.months { cells += tilesOf(month) }
                chunk(cells, id: "r:\(group.id)", month: group.months.first?.id ?? group.id, into: &rows)
            case .month:
                for month in group.months { chunk(tilesOf(month), id: "r:\(month.id)", month: month.id, into: &rows) }
            case .day:
                for month in group.months {
                    let monthStart = tiles.count
                    var days: [(String, [TimelineItem])] = []
                    for item in month.items {
                        if days.last?.0 == item.day { days[days.count - 1].1.append(item) } else {
                            days.append((item.day, [item]))
                        }
                    }
                    for (day, items) in days {
                        let header = GridRow(id: "day:\(day)", kind: .day(day), month: month.id, y: y,
                                             height: metrics.dayHeader)
                        rowOfDay[day] = header.id
                        rows.append(header)
                        y += metrics.dayHeader
                        let dayStart = tiles.count
                        let cells = items.map { item in
                            defer { tiles.append(item) }
                            return GridTile(id: item.asset.id, item: item, flat: tiles.count, month: month.id)
                        }
                        chunk(cells, id: "r:\(day)", month: month.id, into: &rows)
                        dayRanges[day] = dayStart..<tiles.count
                    }
                    monthRanges[month.id] = monthStart..<tiles.count
                    let missing = max(0, month.count - month.items.count)
                    if missing > 0 {
                        let cells = (0..<missing).map {
                            GridTile(id: "ph:\(month.id):\($0)", item: nil, flat: -1, month: month.id)
                        }
                        chunk(cells, id: "p:\(month.id)", month: month.id, into: &rows)
                    }
                }
            }
            let first = group.months.first?.id ?? group.id
            let title = level == .year ? group.id : MediaFormat.monthTitle(first)
            let span = level == .year ? DateSpan.year(group.id) : DateSpan.month(first)
            let count = group.months.reduce(0) { $0 + max($1.count, $1.items.count) }
            let index = sections.count
            sections.append(GridSection(id: "s:\(group.id)", title: title, span: span,
                                        months: group.months.map(\.id), rows: rows, y: sectionY, count: count))
            flatRows += rows.map { (index, $0) }
        }
        return TimelineLayout(metrics: metrics, level: level, sections: sections, tiles: tiles, height: y,
                              rowOfAsset: rowOfAsset, rowOfDay: rowOfDay, rows: flatRows, dayRanges: dayRanges,
                              monthRanges: monthRanges)
    }

    /// The row at grid `y` (binary search), clamped to the first and last rows.
    func rowIndex(atY value: CGFloat) -> Int? {
        guard !rows.isEmpty else { return nil }
        var low = 0
        var high = rows.count - 1
        while low < high {
            let mid = (low + high + 1) / 2
            if rows[mid].row.y <= value { low = mid } else { high = mid - 1 }
        }
        return low
    }

    /// The loaded photo under a grid point, or nil over headers, gaps and placeholders.
    func tile(at point: CGPoint) -> GridTile? {
        guard let index = rowIndex(atY: point.y) else { return nil }
        let row = rows[index].row
        guard case let .tiles(cells) = row.kind, point.y <= row.y + row.height else { return nil }
        let column = Int(max(0, point.x) / (metrics.tile + metrics.spacing))
        guard cells.indices.contains(column), cells[column].item != nil else { return nil }
        return cells[column]
    }

    /// The nearest loaded photo to a grid point, for drags that run past a row's end, over headers and gaps.
    func nearestTile(at point: CGPoint) -> GridTile? {
        guard let start = rowIndex(atY: point.y) else { return nil }
        if case let .tiles(cells) = rows[start].row.kind {
            let column = min(cells.count - 1, Int(max(0, point.x) / (metrics.tile + metrics.spacing)))
            if cells.indices.contains(column), cells[column].item != nil { return cells[column] }
        }
        for index in start..<rows.count {
            if case let .tiles(cells) = rows[index].row.kind, let first = cells.first(where: { $0.item != nil }) {
                return first
            }
        }
        return nil
    }

    func section(containingRow index: Int) -> GridSection? {
        rows.indices.contains(index) ? sections[rows[index].section] : nil
    }
}
