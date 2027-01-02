import BentoAPI
import Foundation
import Photos

/// `domain/media_buckets.rs` bucket kinds (the engine classifies the library's albums).
enum SettingsBucketKind: String, Sendable {
    case camera, screenshots
    case screenRecordings = "screen_recordings"
    case messaging, downloads, apps, other

    static func of(_ wire: String?) -> SettingsBucketKind { wire.flatMap(SettingsBucketKind.init(rawValue:)) ?? .other }
}

/// Per-folder start point (`BackupSource.since_ms`): Todo lo que hay / Solo lo nuevo desde hoy.
enum SettingsBackupSince: Equatable, Sendable {
    case all, newFromToday
}

/// What PhotoKit lets Bento see (limited access is Android's partial access).
enum MediaAccess: Equatable, Sendable {
    case notDetermined, denied, limited, full

    static var current: MediaAccess {
        switch PHPhotoLibrary.authorizationStatus(for: .readWrite) {
        case .authorized: .full
        case .limited: .limited
        case .notDetermined: .notDetermined
        default: .denied
        }
    }

    var canRead: Bool { self == .full || self == .limited }
}

/// One library album of "Elige qué respaldar" and of the per-folder status list (Android's `SettingsBucketRow`): the
/// engine's suggestion and its source once added. `bucketID` nil is the Cámara placeholder of an empty library (its
/// switch is the policy's `camera_auto`).
struct SettingsBucketRow: Identifiable, Equatable, Sendable {
    static let cameraKey = "camera:placeholder"
    static let spaceEnded = "space_ended"

    var key: String
    var bucketID: String?
    var name: String
    var kind: SettingsBucketKind
    var count: Int
    var sizeBytes = 0
    var recommended = false
    var isNew = false
    var sourceID: String?
    var enabled = false
    var sinceMs: Int?
    var pending = 0
    var scanned = true
    var error: String?

    var id: String { key }
    var placeholder: Bool { bucketID == nil }
    var since: SettingsBackupSince { (sinceMs ?? 0) > 0 ? .newFromToday : .all }
    /// Backed up right now (an enabled source).
    var active: Bool { sourceID != nil && enabled }
}

struct SettingsFolderChoice: Equatable, Sendable {
    var on: Bool
    var since: SettingsBackupSince = .all
}

/// The person's pending choice on "Elige qué respaldar"; applied by "Respaldar N elementos".
struct SettingsChooserDraft: Equatable, Sendable {
    var choices: [String: SettingsFolderChoice]
    var expanded = false
    /// Folders that were new when the chooser opened ("Revisar"); they stay visible after the acknowledgement.
    var highlight: Set<String> = []

    func choice(_ row: SettingsBucketRow) -> SettingsFolderChoice { choices[row.key] ?? SettingsFolderChoice(on: false, since: row.since) }
    func on(_ row: SettingsBucketRow) -> Bool { choice(row).on }
}

struct SettingsChooserSections: Equatable {
    var recommended: [SettingsBucketRow]
    var others: [SettingsBucketRow]
    var hidden: Int
}

struct SettingsChooserSummary: Equatable {
    var count: Int
    var bytes: Int
    var folders: Int
}

/// What applying a draft sends to the engine, in order.
enum SettingsChooserOp: Equatable, Sendable {
    case add(bucketID: String, label: String, sinceMs: Int?)
    case update(sourceID: String, enabled: Bool?, sinceMs: Int?)
    case cameraAuto(Bool)
}

/// Pure rules of "Elige qué respaldar" (docs/design/photo-backup.md §1, Android's `BackupChooser`).
enum BackupChooserRules {
    /// Other folders shown before "Ver todas (N)".
    static let othersVisible = 5
    /// Turning on a non-camera folder with more items than this first asks where to start.
    static let sincePromptOver = 500

    static func rows(_ suggestions: [BackupSuggestionResponse], _ sources: [BackupSourceResponse]) -> [SettingsBucketRow] {
        var bySource: [String: BackupSourceResponse] = [:]
        for source in sources where source.kind == BackupKinds.mediaStore {
            if let bucket = source.bucketId { bySource[bucket] = source }
        }
        let rows = suggestions.map { suggestion -> SettingsBucketRow in
            let source = suggestion.bucketId.flatMap { bySource[$0] }
            return SettingsBucketRow(
                key: suggestion.bucketId ?? SettingsBucketRow.cameraKey,
                bucketID: suggestion.bucketId,
                name: suggestion.label,
                kind: SettingsBucketKind.of(suggestion.bucketKind),
                count: suggestion.count ?? 0,
                sizeBytes: suggestion.sizeBytes ?? 0,
                recommended: suggestion.recommended,
                isNew: suggestion.isNew,
                sourceID: source?.id,
                enabled: source?.enabled == true,
                sinceMs: source?.sinceMs,
                pending: source?.filesPending ?? 0,
                scanned: source == nil || source?.lastScanAt != nil,
                error: source?.error
            )
        }
        return rows.sorted(by: order)
    }

    /// Recommended first, then Capturas de pantalla, then the rest by count (the long tail last).
    private static func order(_ a: SettingsBucketRow, _ b: SettingsBucketRow) -> Bool {
        func rank(_ row: SettingsBucketRow) -> Int { row.recommended ? 0 : row.kind == .screenshots ? 1 : 2 }
        if rank(a) != rank(b) { return rank(a) < rank(b) }
        if a.count != b.count { return a.count > b.count }
        return a.name.localizedLowercase < b.name.localizedLowercase
    }

    /// Once backup was set up the saved state shows; otherwise only the recommended (camera) folders are on.
    static func initial(_ rows: [SettingsBucketRow], policy: BackupPolicyResponse?,
                        highlight: Set<String> = []) -> SettingsChooserDraft {
        let configured = rows.contains { $0.sourceID != nil }
        var choices: [String: SettingsFolderChoice] = [:]
        for row in rows {
            let on: Bool
            if row.placeholder {
                on = configured ? (policy?.cameraAuto ?? true) : true
            } else {
                on = configured ? row.active : row.recommended
            }
            choices[row.key] = SettingsFolderChoice(on: on, since: row.since)
        }
        return SettingsChooserDraft(choices: choices, highlight: highlight)
    }

    static func sections(_ rows: [SettingsBucketRow], _ draft: SettingsChooserDraft) -> SettingsChooserSections {
        let recommended = rows.filter(\.recommended)
        let others = rows.filter { !$0.recommended }
        if draft.expanded || others.count <= othersVisible {
            return SettingsChooserSections(recommended: recommended, others: others, hidden: 0)
        }
        let head = Array(others.prefix(othersVisible))
        let pinned = others.dropFirst(othersVisible)
            .filter { draft.on($0) || $0.isNew || draft.highlight.contains($0.key) }
        let visible = head + pinned
        return SettingsChooserSections(recommended: recommended, others: visible, hidden: others.count - visible.count)
    }

    /// "Se respaldarán N elementos · 3 GB": a folder that starts from today adds nothing yet.
    static func summary(_ rows: [SettingsBucketRow], _ draft: SettingsChooserDraft) -> SettingsChooserSummary {
        let chosen = rows.filter { draft.on($0) }
        let counted = chosen.filter { draft.choice($0).since == .all }
        return SettingsChooserSummary(count: counted.reduce(0) { $0 + $1.count },
                              bytes: counted.reduce(0) { $0 + $1.sizeBytes },
                              folders: chosen.count)
    }

    static func toggle(_ draft: SettingsChooserDraft, _ row: SettingsBucketRow, on: Bool, since: SettingsBackupSince? = nil) -> SettingsChooserDraft {
        var next = draft
        next.choices[row.key] = SettingsFolderChoice(on: on, since: since ?? draft.choice(row).since)
        return next
    }

    /// Turning off a folder that is backed up right now asks first (what is already in the cloud stays).
    static func confirmsOff(_ row: SettingsBucketRow) -> Bool { row.active }

    /// Turning on a large non-camera folder that is not backed up yet asks "Todo lo que hay / Solo lo nuevo".
    static func asksSince(_ row: SettingsBucketRow) -> Bool {
        row.kind != .camera && !row.placeholder && !row.active && row.count > sincePromptOver
    }

    /// The engine calls that make the saved state match the draft: new folders are added, existing sources are
    /// patched (never removed, so their history and status stay), and `camera_auto` follows the camera rows.
    static func plan(_ rows: [SettingsBucketRow], _ draft: SettingsChooserDraft, policy: BackupPolicyResponse?,
                     todayStartMs: Int) -> [SettingsChooserOp] {
        var ops: [SettingsChooserOp] = []
        for row in rows where !row.placeholder {
            if let op = rowOp(row, draft.choice(row), todayStartMs: todayStartMs) { ops.append(op) }
        }
        let cameraWanted = rows.contains { ($0.kind == .camera || $0.placeholder) && draft.on($0) }
        if policy == nil || policy?.cameraAuto != cameraWanted { ops.append(.cameraAuto(cameraWanted)) }
        return ops
    }

    private static func rowOp(_ row: SettingsBucketRow, _ choice: SettingsFolderChoice, todayStartMs: Int) -> SettingsChooserOp? {
        let wantSince: Int? = switch choice.since {
        case .all: nil
        case .newFromToday: row.since == .newFromToday ? row.sinceMs : todayStartMs
        }
        let sinceChanged = choice.since != row.since
        if choice.on, row.sourceID == nil, let bucket = row.bucketID {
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

    /// Local midnight: "Solo lo nuevo desde hoy".
    static func todayStartMs(now: Date = .now, calendar: Calendar = .current) -> Int {
        Int(calendar.startOfDay(for: now).timeIntervalSince1970 * 1000)
    }
}
