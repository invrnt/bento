import BentoAPI
import Foundation

/// Path classification done by the backend (`BucketKind`).
enum BucketKind: String, Sendable {
    case camera, screenshots
    case screenRecordings = "screen_recordings"
    case messaging, downloads, apps, other

    init(wire: String?) { self = wire.flatMap(BucketKind.init(rawValue:)) ?? .other }
}

/// Per-folder start point (`since_ms`): `Todo lo que hay` / `Solo lo nuevo desde hoy`.
enum BackupSince: Sendable { case all, newFromToday }

/// One Photos album of "Elige qué respaldar": the backend's suggestion and its source once added. A nil `bucketID`
/// is the `Cámara` placeholder of an empty library (its switch is the policy's `camera_auto`).
struct BucketRow: Identifiable, Hashable, Sendable {
    static let cameraKey = "camera:placeholder"

    let id: String
    let bucketID: String?
    let name: String
    let kind: BucketKind
    let count: Int
    var sizeBytes = 0
    var recommended = false
    var isNew = false
    var sourceID: String?
    var enabled = false
    var sinceMs: Int?

    var placeholder: Bool { bucketID == nil }
    /// `0` is how "everything again" is stored.
    var since: BackupSince { (sinceMs ?? 0) > 0 ? .newFromToday : .all }
    /// Backed up right now.
    var active: Bool { sourceID != nil && enabled }
}

struct FolderChoice: Hashable, Sendable {
    var on: Bool
    var since: BackupSince = .all
}

/// The person's pending choice, applied by `Respaldar N elementos`.
struct ChooserDraft: Equatable, Sendable {
    var choices: [String: FolderChoice]
    var expanded = false

    func choice(_ row: BucketRow) -> FolderChoice { choices[row.id] ?? FolderChoice(on: false, since: row.since) }

    func on(_ row: BucketRow) -> Bool { choice(row).on }
}

struct ChooserSections: Equatable {
    let recommended: [BucketRow]
    let others: [BucketRow]
    let hidden: Int
}

struct ChooserSummary: Equatable {
    let count: Int
    let bytes: Int
    let folders: Int
}

/// The backend calls that apply a draft, in order.
enum ChooserOp: Equatable, Sendable {
    case add(bucketID: String, label: String, sinceMs: Int?)
    case update(sourceID: String, enabled: Bool?, sinceMs: Int?)
    case cameraAuto(Bool)
}

/// Pure rules of "Elige qué respaldar" (Android's `BackupChooser`, docs/design/photo-backup.md §1).
enum BackupChooser {
    /// Other folders shown before "Ver todas (N)".
    static let othersVisible = 5
    /// Turning on a non-camera folder with more items than this first asks where to start.
    static let sincePromptOver = 500

    static func rows(suggestions: [BackupSuggestionResponse], sources: [BackupSourceResponse]) -> [BucketRow] {
        var bySource: [String: BackupSourceResponse] = [:]
        for source in sources where source.kind == "media_store" {
            if let bucket = source.bucketId { bySource[bucket] = source }
        }
        let rows = suggestions.filter { $0.kind == "media_store" }.map { suggestion in
            let source = suggestion.bucketId.flatMap { bySource[$0] }
            return BucketRow(
                id: suggestion.bucketId ?? BucketRow.cameraKey,
                bucketID: suggestion.bucketId,
                name: suggestion.label,
                kind: BucketKind(wire: suggestion.bucketKind),
                count: suggestion.count ?? 0,
                sizeBytes: suggestion.sizeBytes ?? 0,
                recommended: suggestion.recommended,
                isNew: suggestion.isNew,
                sourceID: source?.id,
                enabled: source?.enabled == true,
                sinceMs: source?.sinceMs
            )
        }
        return rows.sorted(by: order)
    }

    /// Recommended first, then screenshots, then the rest by count (the long tail last), then by name.
    private static func order(_ lhs: BucketRow, _ rhs: BucketRow) -> Bool {
        func rank(_ row: BucketRow) -> Int { row.recommended ? 0 : row.kind == .screenshots ? 1 : 2 }
        if rank(lhs) != rank(rhs) { return rank(lhs) < rank(rhs) }
        if lhs.count != rhs.count { return lhs.count > rhs.count }
        return lhs.name.lowercased() < rhs.name.lowercased()
    }

    /// Once backup was set up the saved state shows; otherwise only the recommended (camera) folders are on.
    static func initial(_ rows: [BucketRow], cameraAuto: Bool?) -> ChooserDraft {
        let configured = rows.contains { $0.sourceID != nil }
        var choices: [String: FolderChoice] = [:]
        for row in rows {
            let on: Bool
            if row.placeholder {
                on = configured ? (cameraAuto ?? true) : true
            } else if configured {
                on = row.active
            } else {
                on = row.recommended
            }
            choices[row.id] = FolderChoice(on: on, since: row.since)
        }
        return ChooserDraft(choices: choices)
    }

    static func sections(_ rows: [BucketRow], _ draft: ChooserDraft) -> ChooserSections {
        let recommended = rows.filter(\.recommended)
        let others = rows.filter { !$0.recommended }
        if draft.expanded || others.count <= othersVisible {
            return ChooserSections(recommended: recommended, others: others, hidden: 0)
        }
        let head = Array(others.prefix(othersVisible))
        let pinned = others.dropFirst(othersVisible).filter { draft.on($0) || $0.isNew }
        let visible = head + pinned
        return ChooserSections(recommended: recommended, others: visible, hidden: others.count - visible.count)
    }

    /// "Se respaldarán N elementos · size": a folder that starts from today adds nothing yet.
    static func summary(_ rows: [BucketRow], _ draft: ChooserDraft) -> ChooserSummary {
        let chosen = rows.filter { draft.on($0) }
        let counted = chosen.filter { draft.choice($0).since == .all }
        return ChooserSummary(count: counted.reduce(0) { $0 + $1.count }, bytes: counted.reduce(0) { $0 + $1.sizeBytes },
                              folders: chosen.count)
    }

    static func toggle(_ draft: ChooserDraft, _ row: BucketRow, on: Bool, since: BackupSince? = nil) -> ChooserDraft {
        var next = draft
        next.choices[row.id] = FolderChoice(on: on, since: since ?? draft.choice(row).since)
        return next
    }

    /// Turning off a folder that is backed up right now asks first (what is already in the cloud stays).
    static func confirmsOff(_ row: BucketRow) -> Bool { row.active }

    /// Turning on a large non-camera folder that is not backed up yet asks "Todo lo que hay / Solo lo nuevo".
    static func asksSince(_ row: BucketRow) -> Bool {
        row.kind != .camera && !row.placeholder && !row.active && row.count > sincePromptOver
    }

    /// New folders are added, existing sources patched (never removed), and `camera_auto` follows the camera rows.
    static func plan(_ rows: [BucketRow], _ draft: ChooserDraft, cameraAuto: Bool?, todayStartMs: Int) -> [ChooserOp] {
        var ops: [ChooserOp] = rows.filter { !$0.placeholder }.compactMap { rowOp($0, draft.choice($0), todayStartMs) }
        let cameraWanted = rows.contains { ($0.kind == .camera || $0.placeholder) && draft.on($0) }
        if cameraAuto != cameraWanted { ops.append(.cameraAuto(cameraWanted)) }
        return ops
    }

    private static func rowOp(_ row: BucketRow, _ choice: FolderChoice, _ todayStartMs: Int) -> ChooserOp? {
        let wantSince: Int? = switch choice.since {
        case .all: nil
        case .newFromToday: row.since == .newFromToday ? row.sinceMs : todayStartMs
        }
        let sinceChanged = choice.since != row.since
        if choice.on, let bucket = row.bucketID, row.sourceID == nil {
            return .add(bucketID: bucket, label: row.name, sinceMs: wantSince)
        }
        if choice.on, let source = row.sourceID {
            guard !row.enabled || sinceChanged else { return nil }
            return .update(sourceID: source, enabled: row.enabled ? nil : true,
                           sinceMs: sinceChanged ? (wantSince ?? 0) : nil)
        }
        if row.active, let source = row.sourceID { return .update(sourceID: source, enabled: false, sinceMs: nil) }
        return nil
    }

    /// Local midnight of `now`: "Solo lo nuevo desde hoy".
    static func todayStart(_ now: Date = Date(), calendar: Calendar = .current) -> Int {
        Int(calendar.startOfDay(for: now).timeIntervalSince1970 * 1000)
    }
}
