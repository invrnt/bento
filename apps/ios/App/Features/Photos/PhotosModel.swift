import BentoAPI
import Foundation

// Pure rules of Fotos, ported from Android (`feature/photos`, `core/data`): filters, densities, dates, selection
// spans, the top card and the live backup progress. No SwiftUI and no IO here.

/// A server-side view of the photo timeline (`GET /photos/timeline?filter=` and `/photos/timeline/index?filter=`).
/// Favoritos, Videos, Capturas, Movimiento, an album, a device or a person reuse the same grid.
enum TimelineFilter: Hashable, Sendable {
    case all, favorites, videos, screenshots, motion
    case album(String)
    case device(String)
    case person(String)

    /// The `filter` query value.
    var wire: String {
        switch self {
        case .all: "all"
        case .favorites: "favorites"
        case .videos: "videos"
        case .screenshots: "screenshots"
        case .motion: "motion"
        case let .album(id): "album:\(id)"
        case let .device(id): "device:\(id)"
        case let .person(id): "person:\(id)"
        }
    }

    /// Inverse of `wire`; nil for an unknown or empty value.
    init?(wire: String?) {
        let raw = (wire ?? "").trimmingCharacters(in: .whitespaces)
        let value = raw.split(separator: ":", maxSplits: 1).dropFirst().first.map(String.init) ?? ""
        switch raw {
        case "all": self = .all
        case "favorites": self = .favorites
        case "videos": self = .videos
        case "screenshots": self = .screenshots
        case "motion": self = .motion
        default:
            if raw.hasPrefix("album:"), !value.isEmpty { self = .album(value) }
            else if raw.hasPrefix("device:"), !value.isEmpty { self = .device(value) }
            else if raw.hasPrefix("person:"), !value.isEmpty { self = .person(value) }
            else { return nil }
        }
    }

    /// The quick filters Fotos offers in its menu (albums, devices and people open from Colecciones).
    static let quick: [TimelineFilter] = [.all, .favorites, .videos, .screenshots, .motion]
}

/// Bulk actions of `POST /photos/bulk` (`PhotoBulkRequest.action`).
enum PhotoBulkAction {
    static let favorite = "favorite"
    static let unfavorite = "unfavorite"
    static let trash = "trash"
    static let addToAlbum = "add_to_album"
    static let move = "move"
    static let shiftDate = "shift_date"
    static let setDate = "set_date"
}

enum HeaderLevel: Sendable { case day, month, year }

/// Grid densities, from the largest tiles to the year view's micro tiles (product/android.md §4.3).
enum GridDensity: String, CaseIterable, Sendable {
    case large, comfortable, dense, month, year

    private var tile: CGFloat {
        switch self {
        case .large: 180
        case .comfortable: 110
        case .dense: 75
        case .month: 50
        case .year: 34
        }
    }

    private var columnRange: ClosedRange<Int> {
        switch self {
        case .large: 2...5
        case .comfortable: 3...7
        case .dense: 5...10
        case .month: 8...16
        case .year: 12...24
        }
    }

    var headers: HeaderLevel {
        switch self {
        case .large, .comfortable, .dense: .day
        case .month: .month
        case .year: .year
        }
    }

    /// 2/3/5/8/12 columns on a phone, more on wide windows.
    func columns(width: CGFloat) -> Int {
        let raw = Int(width / tile)
        return min(max(raw, columnRange.lowerBound), columnRange.upperBound)
    }

    /// Spreading the fingers: bigger tiles.
    var larger: GridDensity { Self.allCases[max(0, index - 1)] }
    /// Pinching in: more tiles.
    var smaller: GridDensity { Self.allCases[min(Self.allCases.count - 1, index + 1)] }

    private var index: Int { Self.allCases.firstIndex(of: self) ?? 1 }

    /// Micro tiles skip badges and the selection check (the year view is for finding a place, not acting).
    var showsBadges: Bool { self == .large || self == .comfortable || self == .dense }
}

/// Accumulates pinch magnification and reports one density step per threshold crossing (one haptic tick each).
struct PinchStepper {
    private var last: CGFloat = 1
    private var accumulated: CGFloat = 1
    let stepIn: CGFloat = 1.3
    let stepOut: CGFloat = 0.77

    mutating func reset() {
        last = 1
        accumulated = 1
    }

    /// `magnification` is the gesture's running total; returns +1 (bigger tiles), -1 (smaller) or 0.
    mutating func feed(_ magnification: CGFloat) -> Int {
        guard last > 0 else { return 0 }
        accumulated *= magnification / last
        last = magnification
        if accumulated >= stepIn {
            accumulated = 1
            return 1
        }
        if accumulated <= stepOut {
            accumulated = 1
            return -1
        }
        return 0
    }

    /// How far the pinch has gone since the last step (1 = at rest), for live scale feedback.
    var progress: CGFloat { accumulated }
}

/// Dates, durations and sizes for media. Timeline days are the local day the photo was taken (`taken_local`); naive
/// wall times are "floating" values, formatted through GMT so they are never shifted.
@MainActor
enum MediaFormat {
    private static var formatters: [String: DateFormatter] = [:]
    private static let gmt = TimeZone(secondsFromGMT: 0)!

    private static func formatter(_ template: String, floating: Bool = true) -> DateFormatter {
        let key = "\(template)|\(floating)|\(Locale.current.identifier)"
        if let cached = formatters[key] { return cached }
        let formatter = DateFormatter()
        formatter.locale = .current
        formatter.setLocalizedDateFormatFromTemplate(template)
        formatter.formattingContext = .beginningOfSentence
        if floating { formatter.timeZone = gmt }
        formatters[key] = formatter
        return formatter
    }

    private static let dayParser: DateFormatter = {
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.timeZone = TimeZone(secondsFromGMT: 0)!
        formatter.dateFormat = "yyyy-MM-dd"
        return formatter
    }()

    private static let localParser: DateFormatter = {
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.timeZone = TimeZone(secondsFromGMT: 0)!
        formatter.dateFormat = "yyyy-MM-dd'T'HH:mm:ss"
        return formatter
    }()

    /// A `YYYY-MM-DD` day as a floating date (midnight GMT).
    static func parseDay(_ value: String) -> Date? {
        guard value.count >= 10 else { return nil }
        return dayParser.date(from: String(value.prefix(10)))
    }

    /// `YYYY-MM-DDTHH:MM[:SS[.ffffff]]` as a floating date; a bare day is noon.
    static func parseLocal(_ value: String) -> Date? {
        if value.count >= 19, let date = localParser.date(from: String(value.prefix(19))) { return date }
        if value.count >= 16, let date = localParser.date(from: String(value.prefix(16)) + ":00") { return date }
        return parseDay(value).map { $0.addingTimeInterval(12 * 3600) }
    }

    /// Today in the phone's zone, `YYYY-MM-DD` ("Hoy"/"Ayer", Recuerdos).
    static func today(_ now: Date = Date()) -> String {
        localDay(of: now)
    }

    static func localDay(of date: Date) -> String {
        let parts = Calendar.current.dateComponents([.year, .month, .day], from: date)
        return String(format: "%04d-%02d-%02d", parts.year ?? 0, parts.month ?? 0, parts.day ?? 0)
    }

    /// The local day a timeline item belongs to: `taken_local`, else the capture/creation instant in this zone.
    static func dayOf(_ asset: AssetResponse) -> String {
        if let local = asset.takenLocal, local.count >= 10 { return String(local.prefix(10)) }
        let iso = asset.takenAt ?? asset.createdAt
        if let date = parseInstant(iso) { return localDay(of: date) }
        return String(iso.prefix(10))
    }

    static func parseInstant(_ iso: String) -> Date? {
        let fractional = ISO8601DateFormatter()
        fractional.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        if let date = fractional.date(from: iso) { return date }
        let plain = ISO8601DateFormatter()
        plain.formatOptions = [.withInternetDateTime]
        return plain.date(from: iso) ?? localParser.date(from: String(iso.prefix(19)))
    }

    static func isVideo(_ asset: AssetResponse) -> Bool {
        asset.kind == "video" || asset.mimeType.hasPrefix("video/")
    }

    /// `0:42`, `12:05`, `1:02:03`.
    static func duration(milliseconds: Int) -> String {
        let total = max(0, milliseconds / 1000)
        let hours = total / 3600
        let minutes = (total % 3600) / 60
        let seconds = total % 60
        return hours > 0 ? String(format: "%d:%02d:%02d", hours, minutes, seconds)
            : String(format: "%d:%02d", minutes, seconds)
    }

    /// Month header: "Marzo de 2024" / "March 2024". `month` is `YYYY-MM`.
    static func monthTitle(_ month: String) -> String {
        guard let date = parseDay(String(month.prefix(7)) + "-01") else { return month }
        return formatter("MMMMy").string(from: date)
    }

    /// Fast-scroller bubble: "mar 2024".
    static func monthShort(_ month: String) -> String {
        guard let date = parseDay(String(month.prefix(7)) + "-01") else { return month }
        return formatter("MMMy").string(from: date)
    }

    /// Day sub-header: "Hoy", "Ayer", "Mar, 12 mar" (with the year when it is not this year).
    static func dayTitle(_ day: String, today: String = today()) -> String {
        guard let date = parseDay(day) else { return day }
        if day.prefix(10) == today.prefix(10) { return String(localized: "Hoy") }
        if let todayDate = parseDay(today), todayDate.timeIntervalSince(date) == 86_400 {
            return String(localized: "Ayer")
        }
        let sameYear = day.prefix(4) == today.prefix(4)
        return formatter(sameYear ? "EEEMMMd" : "EEEMMMdy").string(from: date)
    }

    /// "12 de marzo de 2024".
    static func longDate(_ day: String) -> String {
        guard let date = parseDay(day) else { return day }
        return formatter("yMMMMd").string(from: date)
    }

    /// A `taken_local` wall time exactly as lived: "12 mar 2024, 18:04".
    static func localDateTime(_ takenLocal: String) -> String {
        guard let date = parseLocal(takenLocal) else { return takenLocal }
        return formatter("yMMMdjm").string(from: date)
    }

    /// An instant in the phone's zone.
    static func dateTime(_ iso: String) -> String {
        guard let date = parseInstant(iso) else { return iso }
        return formatter("yMMMdjm", floating: false).string(from: date)
    }

    /// `UTC−05:00`, `UTC+05:30`, `UTC` (true minus sign). Nil is an unknown zone.
    static func offset(_ minutes: Int?) -> String {
        guard let minutes else { return "" }
        if minutes == 0 { return "UTC" }
        let sign = minutes < 0 ? "−" : "+"
        let value = abs(minutes)
        return String(format: "UTC%@%02d:%02d", sign, value / 60, value % 60)
    }

    /// A byte count the way Files and Photos show it ("1,2 MB").
    static func bytes(_ count: Int) -> String {
        ByteCountFormatter.string(fromByteCount: Int64(count), countStyle: .file)
    }

    /// The year of a `YYYY-MM` or `YYYY-MM-DD` value.
    static func year(_ value: String) -> String { String(value.prefix(4)) }
}

/// A span of the timeline in local dates (contract §3.4): `from` is the inclusive newest bound and `to` the exclusive
/// oldest bound, both `YYYY`, `YYYY-MM` or `YYYY-MM-DD` prefixes of `taken_local`; nil leaves that side open.
struct DateSpan: Hashable, Sendable {
    let from: String?
    let to: String?

    private static let end = "\u{FFFF}"
    private var fromKey: String? { from.map { $0 + Self.end } }
    private var toKey: String? { to.map { $0 + Self.end } }

    func covers(_ day: String) -> Bool {
        (fromKey == nil || day <= fromKey!) && (toKey == nil || day > toKey!)
    }

    /// True when `other` lies entirely inside this span.
    func contains(_ other: DateSpan) -> Bool {
        let fromOK = fromKey == nil || (other.fromKey != nil && other.fromKey! <= fromKey!)
        let toOK = toKey == nil || (other.toKey != nil && other.toKey! >= toKey!)
        return fromOK && toOK
    }

    static let all = DateSpan(from: nil, to: nil)

    static func day(_ date: String) -> DateSpan {
        let day = String(date.prefix(10))
        guard let parsed = MediaFormatPure.parseDay(day) else { return DateSpan(from: day, to: day) }
        let previous = Calendar.gmt.date(byAdding: .day, value: -1, to: parsed) ?? parsed
        return DateSpan(from: day, to: MediaFormatPure.dayString(previous))
    }

    static func month(_ month: String) -> DateSpan {
        let value = String(month.prefix(7))
        let parts = value.split(separator: "-").compactMap { Int($0) }
        guard parts.count == 2 else { return DateSpan(from: value, to: value) }
        let (year, number) = parts[1] == 1 ? (parts[0] - 1, 12) : (parts[0], parts[1] - 1)
        return DateSpan(from: value, to: String(format: "%04d-%02d", year, number))
    }

    static func year(_ year: String) -> DateSpan {
        let value = Int(year.prefix(4)) ?? 0
        return DateSpan(from: String(format: "%04d", value), to: String(format: "%04d", value - 1))
    }
}

/// Date helpers that need no main actor (selection spans, tests).
enum MediaFormatPure {
    static func parseDay(_ value: String) -> Date? {
        let parts = value.prefix(10).split(separator: "-").compactMap { Int($0) }
        guard parts.count == 3 else { return nil }
        return Calendar.gmt.date(from: DateComponents(year: parts[0], month: parts[1], day: parts[2]))
    }

    static func dayString(_ date: Date) -> String {
        let parts = Calendar.gmt.dateComponents([.year, .month, .day], from: date)
        return String(format: "%04d-%02d-%02d", parts.year ?? 0, parts.month ?? 0, parts.day ?? 0)
    }
}

extension Calendar {
    /// Gregorian in GMT: arithmetic on floating calendar days.
    static let gmt: Calendar = {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(secondsFromGMT: 0)!
        return calendar
    }()
}

/// Live backup and upload progress for the first-backup state and the banner above the grid.
struct BackupLiveProgress: Equatable, Sendable {
    var enabledFolders = 0
    var scanning = false
    var filesDone = 0
    var filesTotal = 0
    var filesPending = 0
    var uploadsActive = 0
    var uploadsQueued = 0
    var bytesDone = 0
    var bytesTotal = 0
    var uploadedToday = 0
    var paused = false
    var effectivePaused = false
    /// `offline`, `wifi`, `charging`, `battery` or `thermal`.
    var waitReason: String?

    var uploadsCount: Int { uploadsActive + uploadsQueued }
    var totalPending: Int { max(filesPending, uploadsCount) }
    var isWaiting: Bool { paused || effectivePaused || waitReason != nil }
    var active: Bool { scanning || totalPending > 0 }

    var fraction: Double? {
        if bytesTotal > 0 { return min(1, max(0, Double(bytesDone) / Double(bytesTotal))) }
        if filesTotal > 0, filesDone > 0 { return min(1, max(0, Double(filesDone) / Double(filesTotal))) }
        return nil
    }

    /// Deferral reasons, in the order the person can act on them (`domain/device.py` `WaitReason`).
    static let waitOrder = ["offline", "wifi", "charging", "battery", "thermal"]

    /// Combines the backup sources, status, policy and the activity's upload counters (`PhoneFoldersRepository`).
    static func from(
        sources: [BackupSourceResponse],
        status: BackupStatusResponse?,
        policy: BackupPolicyResponse?,
        activity: JSONValue?
    ) -> BackupLiveProgress {
        let phone = sources.filter { $0.kind == "media_store" && $0.enabled }
        let uploads = activity?["uploads"]
        let active = uploads?["active"]?.intValue ?? 0
        let queued = uploads?["queued"]?.intValue ?? 0
        let bytesDone = uploads?["bytes_done"]?.intValue ?? 0
        let bytesTotal = uploads?["bytes_total"]?.intValue ?? 0
        let batch = uploads?["files_total"]?.intValue ?? 0
        let filesDone: Int
        let filesTotal: Int
        if batch > 0 {
            filesDone = uploads?["files_done"]?.intValue ?? 0
            filesTotal = batch
        } else {
            filesDone = phone.reduce(0) { $0 + $1.filesDone }
            filesTotal = phone.reduce(0) { $0 + $1.filesTotal }
        }
        let sourcePending = phone.reduce(0) { $0 + $1.filesPending }
        let statusPending = status?.pending ?? 0
        let idleQueues = sourcePending == 0 && active + queued == 0
        let scanning = phone.contains { $0.lastScanAt == nil } || (!phone.isEmpty && statusPending > 0 && idleQueues)
        let waiting = status?.waiting ?? [:]
        let reason = waitOrder.first { (waiting[$0] ?? 0) > 0 } ?? waiting.first { $0.value > 0 }?.key
        return BackupLiveProgress(
            enabledFolders: phone.count,
            scanning: scanning,
            filesDone: filesDone,
            filesTotal: filesTotal,
            filesPending: max(sourcePending, statusPending),
            uploadsActive: active,
            uploadsQueued: queued,
            bytesDone: bytesDone,
            bytesTotal: bytesTotal > 0 ? bytesTotal : phone.reduce(0) { $0 + $1.bytesPending },
            uploadedToday: status?.uploadedToday ?? 0,
            paused: policy?.paused == true,
            effectivePaused: policy?.effectivePaused == true,
            waitReason: reason
        )
    }
}

/// The single card at the top of Fotos (product/android.md §4.3), most important first.
enum PhotosCard: Equatable, Sendable {
    /// "Probar sin cuenta": `files` photos and files live only on this phone until the Telegram backup is on.
    case noCloud(files: Int)
    case signInNeeded
    case kitPending
    case partialAccess(visible: Int)
    case backupOff

    /// No cloud yet > sign-in > kit > partial access > backup off. "Ahora no" hides the no-cloud and backup-off cards
    /// for 7 days; while there is no cloud, the sign-in card never shows (nothing was disconnected).
    static func pick(
        signedIn: Bool?,
        kitSaved: Bool?,
        partialVisible: Int?,
        backupOn: Bool?,
        backupDismissedAt: Date?,
        now: Date,
        noCloudFiles: Int? = nil,
        noCloudDismissedAt: Date? = nil
    ) -> PhotosCard? {
        if let noCloudFiles { return snoozed(noCloudDismissedAt, now) ? nil : .noCloud(files: noCloudFiles) }
        if signedIn == false { return .signInNeeded }
        if kitSaved == false { return .kitPending }
        if let partialVisible { return .partialAccess(visible: partialVisible) }
        if backupOn == false, !snoozed(backupDismissedAt, now) { return .backupOff }
        return nil
    }

    static let snooze: TimeInterval = 7 * 24 * 3600

    private static func snoozed(_ dismissedAt: Date?, _ now: Date) -> Bool {
        guard let dismissedAt else { return false }
        return now.timeIntervalSince(dismissedAt) <= snooze
    }

    /// Cards the person may put off ("Ahora no").
    var dismissible: Bool {
        switch self {
        case .noCloud, .backupOff: true
        default: false
        }
    }
}

/// The library has no cloud copy ("Probar sin cuenta"); a phone that lost its session reconnects instead.
func needsBackup(_ vault: VaultStatusResponse) -> Bool {
    switch vault.state {
    case "local_only", "no_vault": true
    case "signed_out": vault.reason == nil
    default: false
    }
}

/// Recuerdos: the nearest year's memory unless they are off or the card was dismissed today.
enum Memories {
    static func pick(_ items: [PhotoMemoryResponse], enabled: Bool, dismissedDay: String?,
                     today: String) -> PhotoMemoryResponse? {
        guard enabled, dismissedDay != today else { return nil }
        return items.min { $0.yearsAgo < $1.yearsAgo }
    }
}

/// Where a tile's upload stands (the cloud badge on tiles).
enum UploadBadge {
    case none, pending, failed

    init(_ asset: AssetResponse) {
        switch asset.remoteState {
        case "local_only", "uploading": self = .pending
        case "failed": self = .failed
        default: self = .none
        }
    }
}
