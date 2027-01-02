import BentoAPI
import BentoDesign
import Foundation

/*
 * `GET /api/activity` declares no response model in the OpenAPI document (the generated call answers `JSONValue`),
 * so these mirror `routes_activity` and read leniently, like Android's `ActivityModels.kt`.
 */

/// Uploads or downloads in flight (`uploads` / `downloads` of `/api/activity`).
struct ActivityTransferStats: Decodable, Equatable, Sendable {
    var active = 0
    var queued = 0
    var bytesTotal = 0
    var bytesDone = 0
    var etaSeconds: Int?
    /// Live speed; nil when unknown, 0 when nothing moved lately.
    var bytesPerSecond: Int?

    var count: Int { active + queued }
    var fraction: Double? { bytesTotal > 0 ? min(max(Double(bytesDone) / Double(bytesTotal), 0), 1) : nil }

    init() {}

    enum CodingKeys: String, CodingKey {
        case active, queued
        case bytesTotal = "bytes_total"
        case bytesDone = "bytes_done"
        case etaSeconds = "eta_seconds"
        case bytesPerSecond = "bytes_per_second"
    }

    init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        active = (try? c.decodeIfPresent(Int.self, forKey: .active)) ?? 0
        queued = (try? c.decodeIfPresent(Int.self, forKey: .queued)) ?? 0
        bytesTotal = (try? c.decodeIfPresent(Int.self, forKey: .bytesTotal)) ?? 0
        bytesDone = (try? c.decodeIfPresent(Int.self, forKey: .bytesDone)) ?? 0
        etaSeconds = try? c.decodeIfPresent(Int.self, forKey: .etaSeconds)
        bytesPerSecond = try? c.decodeIfPresent(Int.self, forKey: .bytesPerSecond)
    }
}

/// One thing the engine says needs the person (or is news about a shared space).
struct ActivityAttentionItem: Decodable, Equatable, Sendable, Identifiable {
    var id: String
    var kind: String
    var params: JSONObject = [:]
    var action = "none"

    init(id: String, kind: String, params: JSONObject = [:], action: String = "none") {
        self.id = id
        self.kind = kind
        self.params = params
        self.action = action
    }

    enum CodingKeys: String, CodingKey { case id, kind, params, action }

    init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        kind = (try? c.decode(String.self, forKey: .kind)) ?? "unknown"
        id = (try? c.decode(String.self, forKey: .id)) ?? kind
        params = (try? c.decodeIfPresent(JSONObject.self, forKey: .params)) ?? [:]
        action = (try? c.decodeIfPresent(String.self, forKey: .action)) ?? "none"
    }

    func string(_ key: String) -> String? {
        guard let value = params[key] else { return nil }
        if case .null = value { return nil }
        return value.stringValue
    }

    func int(_ key: String) -> Int? { params[key]?.intValue }

    var spaceID: String? { string("space_id").flatMap { $0.isEmpty ? nil : $0 } }

    /// Good to know, nothing to fix (api/shared-spaces-contract.md §8).
    var isNews: Bool { ["space_joined", "space_member_joined", "space_bulk_trash"].contains(kind) }

    /// One file's upload (`upload_failed` with a job), as opposed to a backup source's failures (it has `label`).
    var isFileUploadFailure: Bool { kind == "upload_failed" && string("label") == nil }
}

/// A file going out to a Telegram chat for the first time; a failed one stays listed for a few minutes.
struct ActivityTelegramSend: Decodable, Equatable, Sendable, Identifiable {
    var id: String
    var filename: String
    var state = "preparing"
    var bytesDone = 0
    var bytesTotal = 0

    var failed: Bool { state == "failed" }
    var fraction: Double? { bytesTotal > 0 ? min(max(Double(bytesDone) / Double(bytesTotal), 0), 1) : nil }

    init(id: String, filename: String, state: String = "preparing", bytesDone: Int = 0, bytesTotal: Int = 0) {
        self.id = id
        self.filename = filename
        self.state = state
        self.bytesDone = bytesDone
        self.bytesTotal = bytesTotal
    }

    enum CodingKeys: String, CodingKey {
        case id, filename, state
        case bytesDone = "bytes_done"
        case bytesTotal = "bytes_total"
    }

    init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = (try? c.decode(String.self, forKey: .id)) ?? UUID().uuidString
        filename = (try? c.decode(String.self, forKey: .filename)) ?? ""
        state = (try? c.decodeIfPresent(String.self, forKey: .state)) ?? "preparing"
        bytesDone = (try? c.decodeIfPresent(Int.self, forKey: .bytesDone)) ?? 0
        bytesTotal = (try? c.decodeIfPresent(Int.self, forKey: .bytesTotal)) ?? 0
    }
}

/// `GET /api/activity`.
struct ActivitySnapshot: Decodable, Equatable, Sendable {
    var summary = "up_to_date"
    var uploads = ActivityTransferStats()
    var downloads = ActivityTransferStats()
    var attention: [ActivityAttentionItem] = []
    var telegramSends: [ActivityTelegramSend] = []

    var activeTelegramSends: Int { telegramSends.filter { !$0.failed }.count }

    init() {}

    enum CodingKeys: String, CodingKey {
        case summary, uploads, downloads, attention
        case telegramSends = "telegram_sends"
    }

    init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        summary = (try? c.decodeIfPresent(String.self, forKey: .summary)) ?? "up_to_date"
        uploads = (try? c.decodeIfPresent(ActivityTransferStats.self, forKey: .uploads)) ?? ActivityTransferStats()
        downloads = (try? c.decodeIfPresent(ActivityTransferStats.self, forKey: .downloads)) ?? ActivityTransferStats()
        attention = (try? c.decodeIfPresent([ActivityAttentionItem].self, forKey: .attention)) ?? []
        telegramSends = (try? c.decodeIfPresent([ActivityTelegramSend].self, forKey: .telegramSends)) ?? []
    }

    static func parse(_ value: JSONValue) -> ActivitySnapshot {
        (try? value.decode(ActivitySnapshot.self)) ?? ActivitySnapshot()
    }
}

/// Why a phone backup backlog waits (`domain/device.py` `WaitReason`), most actionable first.
enum BackupWaitReason: String, CaseIterable, Sendable {
    case offline, wifi, charging, battery, thermal

    /// "esperando Wi-Fi", "esperando a que cargue"…
    var text: String {
        switch self {
        case .wifi: String(localized: "esperando Wi-Fi")
        case .charging: String(localized: "esperando a que cargue")
        case .battery: String(localized: "batería baja")
        case .thermal: String(localized: "el teléfono está caliente")
        case .offline: String(localized: "sin conexión")
        }
    }

    /// The first reason the backlog waits for (`waiting` of `/api/backup/status` counts files per reason).
    static func first(in waiting: [String: Int]) -> BackupWaitReason? {
        allCases.first { (waiting[$0.rawValue] ?? 0) > 0 }
    }
}

/// One thing that needs the person, with at most one action (product/android.md §7).
enum ActivityEntry: Identifiable, Equatable, Sendable {
    /// `spaceName` is how the space of a `space_*` notice is called here.
    case backend(ActivityAttentionItem, ActivityAction, spaceName: String?)
    /// Every file whose upload ran out of attempts, as one notice; `jobIDs` are what "Reintentar" retries.
    case uploadsFailed(count: Int, jobIDs: [String])
    /// Everything the Inbox could not import, as one notice.
    case inboxFailed(count: Int)

    var id: String {
        switch self {
        case let .backend(item, _, _): "backend:\(item.id)"
        case .uploadsFailed: "uploads_failed"
        case .inboxFailed: "inbox_failed"
        }
    }

    var isNews: Bool {
        if case let .backend(item, _, _) = self { item.isNews } else { false }
    }
}

/// The single action of an attention item.
enum ActivityAction: Equatable, Sendable {
    case retry, retrySync, reconnect, saveKit, reviewDevice, reviewRemoved
    case openSpace, openSpacePeople, openSpaceTrash, dismissSpace, none

    private static let signedOut: Set<String> = [
        "telegram_session_revoked", "session_revoked", "telegram_signed_out", "signed_out", "telegram_auth_required",
    ]

    static func of(_ item: ActivityAttentionItem) -> ActivityAction {
        switch item.kind {
        case "upload_failed": item.string("job_id") != nil ? .retry : .none
        case "sync_error": signedOut.contains(item.string("code") ?? "") ? .reconnect : .retrySync
        case "recovery_kit": .saveKit
        case "new_device": item.string("device_id") != nil ? .reviewDevice : .none
        case "device_removed": .reviewRemoved
        default: spaceAction(item)
        }
    }

    /// The engine says where a space notice leads; without its space there is nowhere to go.
    private static func spaceAction(_ item: ActivityAttentionItem) -> ActivityAction {
        guard item.spaceID != nil else { return .none }
        switch item.action {
        case "open_space": return .openSpace
        case "open_space_people": return .openSpacePeople
        case "open_space_trash": return .openSpaceTrash
        case "dismiss_space": return .dismissSpace
        default: return .none
        }
    }
}

enum ActivityEntries {
    /// The attention list as people read it: kinds the engine reports per file or per message become one entry in
    /// the place of their first item; Telegram waits are left out (they are the status line).
    static func of(_ items: [ActivityAttentionItem], spaceNames: [String: String] = [:]) -> [ActivityEntry] {
        let shown = items.filter { $0.kind != "flood_wait" }
        let uploads = shown.filter(\.isFileUploadFailure)
        let inbox = shown.filter { $0.kind == "inbox_failed" }.count
        var entries: [ActivityEntry] = []
        for item in shown {
            if item.isFileUploadFailure {
                if !entries.contains(where: { if case .uploadsFailed = $0 { true } else { false } }) {
                    let jobIDs = uploads.compactMap { $0.string("job_id") }
                    entries.append(.uploadsFailed(count: uploads.count, jobIDs: jobIDs))
                }
            } else if item.kind == "inbox_failed" {
                if !entries.contains(where: { if case .inboxFailed = $0 { true } else { false } }) {
                    entries.append(.inboxFailed(count: inbox))
                }
            } else {
                let spaceName = item.spaceID.flatMap { spaceNames[$0] }
                entries.append(.backend(item, ActivityAction.of(item), spaceName: spaceName))
            }
        }
        return entries
    }
}

/// The status line of the sheet and the VoiceOver text of the avatar.
enum ActivityStatusLine: Equatable, Sendable {
    case upToDate, starting, syncing, offline
    case uploading(count: Int, etaSeconds: Int?)
    case downloading(count: Int)
    case sendingToTelegram(count: Int)
    case floodWait(minutes: Int)
    case paused(lowBattery: Bool)
    case waiting(pending: Int, reason: BackupWaitReason)
    case attention(count: Int)

    var text: String {
        switch self {
        case .upToDate: String(localized: "Todo al día ✓")
        case .starting: String(localized: "Abriendo tu nube…")
        case .syncing: String(localized: "Sincronizando…")
        case .offline: String(localized: "Sin conexión — se reanudará solo")
        case let .floodWait(minutes): String(localized: "Telegram pidió esperar \(max(minutes, 1)) min")
        case let .paused(lowBattery):
            lowBattery ? String(localized: "Pausado · batería baja") : String(localized: "Respaldo en pausa")
        case let .uploading(count, eta):
            Self.withEta(count == 1 ? String(localized: "Subiendo 1 archivo")
                : String(localized: "Subiendo \(count) archivos"), eta)
        case let .downloading(count):
            count == 1 ? String(localized: "Descargando 1 archivo") : String(localized: "Descargando \(count) archivos")
        case let .sendingToTelegram(count):
            count == 1 ? String(localized: "Enviando 1 archivo a Telegram")
                : String(localized: "Enviando \(count) archivos a Telegram")
        case let .waiting(pending, reason): BackupHeader.waitingText(pending, reason)
        case let .attention(count):
            count == 1 ? String(localized: "1 cosa necesita tu atención")
                : String(localized: "\(count) cosas necesitan tu atención")
        }
    }

    private static func withEta(_ files: String, _ seconds: Int?) -> String {
        guard let seconds, seconds > 0 else { return files }
        let minutes = (seconds + 59) / 60
        let eta = seconds < 60
            ? (seconds == 1 ? String(localized: "1 segundo") : String(localized: "\(seconds) segundos"))
            : (minutes == 1 ? String(localized: "1 minuto") : String(localized: "\(minutes) minutos"))
        return "\(files) · \(eta)"
    }
}

/// `GET /api/backup/status` as the screens read it.
struct BackupStatusSummary: Equatable, Sendable {
    var pending: Int
    var waitReason: BackupWaitReason?
    var lastBackupAt: Date?
    var uploadedToday: Int
    var partialAccess: Bool
    var locationAccess: Bool

    init(_ response: BackupStatusResponse) {
        pending = response.pending
        waitReason = BackupWaitReason.first(in: response.waiting)
        lastBackupAt = SettingsFormat.date(response.lastBackupAt)
        uploadedToday = response.uploadedToday
        partialAccess = response.partialAccess
        locationAccess = response.locationAccess
    }

    init(pending: Int = 0, waitReason: BackupWaitReason? = nil, lastBackupAt: Date? = nil) {
        self.pending = pending
        self.waitReason = waitReason
        self.lastBackupAt = lastBackupAt
        uploadedToday = 0
        partialAccess = false
        locationAccess = true
    }
}

/// Ajustes › Respaldo header and the backup row of Actividad: "Todo respaldado ✓ · hace 3 min",
/// "Quedan 340 · esperando Wi-Fi", "Pausado · batería baja".
enum BackupHeader: Equatable, Sendable {
    case off, noAccess
    case done(lastBackupAt: Date?)
    case waiting(pending: Int, reason: BackupWaitReason)
    case paused(lowBattery: Bool)
    case running(pending: Int)

    static func of(backupOn: Bool, hasAccess: Bool, status: BackupStatusSummary?,
                   policy: BackupPolicyResponse?) -> BackupHeader {
        if !backupOn { return .off }
        if !hasAccess { return .noAccess }
        if policy?.paused == true { return .paused(lowBattery: false) }
        if policy?.effectivePaused == true { return .paused(lowBattery: true) }
        guard let status, status.pending > 0 else { return .done(lastBackupAt: status?.lastBackupAt) }
        if status.waitReason == .battery { return .paused(lowBattery: true) }
        if let reason = status.waitReason { return .waiting(pending: status.pending, reason: reason) }
        return .running(pending: status.pending)
    }

    func text(now: Date = .now) -> String {
        switch self {
        case .off: String(localized: "El respaldo está apagado")
        case .noAccess: String(localized: "Bento no puede ver tus fotos")
        case let .done(last):
            if let last {
                String(localized: "Todo respaldado ✓ · \(SettingsFormat.relative(last, now: now))")
            } else {
                String(localized: "Todo respaldado ✓")
            }
        case let .paused(lowBattery):
            lowBattery ? String(localized: "Pausado · batería baja") : String(localized: "Respaldo en pausa")
        case let .running(pending):
            pending == 1 ? String(localized: "Respaldando · queda 1")
                : String(localized: "Respaldando · quedan \(pending)")
        case let .waiting(pending, reason): Self.waitingText(pending, reason)
        }
    }

    /// "Quedan 340 · esperando Wi-Fi".
    static func waitingText(_ pending: Int, _ reason: BackupWaitReason) -> String {
        pending == 1 ? String(localized: "Queda 1 · \(reason.text)")
            : String(localized: "Quedan \(pending) · \(reason.text)")
    }

    var symbol: String {
        switch self {
        case .done: "checkmark.circle.fill"
        case let .waiting(_, reason): reason == .wifi ? "wifi.slash" : "timer"
        case let .paused(lowBattery): lowBattery ? "battery.25" : "pause.circle"
        case .running: "icloud.and.arrow.up"
        case .noAccess: "exclamationmark.triangle"
        case .off: "icloud.slash"
        }
    }

    var tone: BentoTone {
        switch self {
        case .done: .success
        case .running: .accent
        case .paused, .noAccess: .warning
        case .waiting, .off: .neutral
        }
    }
}

/// Everything the avatar, the account sheet and Actividad show, derived from the engine's answers (pure).
struct ActivityOverview: Equatable, Sendable {
    var loaded = false
    var engineReady = false
    var engineDegraded = false
    var accountName: String?
    var usageBytes: Int?
    var devices: Int?
    var vaultState: String?
    var activity = ActivitySnapshot()
    var backup: BackupStatusSummary?
    var policy: BackupPolicyResponse?
    var backupOn = false
    var spaceNames: [String: String] = [:]

    var entries: [ActivityEntry] { ActivityEntries.of(activity.attention, spaceNames: spaceNames) }
    /// What needs the person: it marks the avatar and is counted in the status line.
    var attention: [ActivityEntry] { entries.filter { !$0.isNews } }
    /// What happened in shared spaces and only has to be known.
    var news: [ActivityEntry] { entries.filter(\.isNews) }
    var paused: Bool { policy?.paused == true }
    var offline: Bool { activity.summary == "offline" || engineDegraded }

    /// Signed out or local mode: nothing syncs, there is no cloud to show.
    var localOnly: Bool { ["local_only", "signed_out", "no_vault"].contains(vaultState ?? "") }

    /// Something is (or should be) moving: worth following live while a screen shows it.
    var transferring: Bool {
        activity.uploads.count > 0 || activity.downloads.count > 0 || activity.activeTelegramSends > 0
            || (backupOn && (backup?.pending ?? 0) > 0)
    }

    private var backupPending: Bool { backupOn && (backup?.pending ?? 0) > 0 }

    var status: ActivityStatusLine {
        let a = activity
        if !loaded && !engineReady { return .starting }
        if offline { return .offline }
        if let flood = a.attention.first(where: { $0.kind == "flood_wait" }) {
            let seconds = flood.int("retry_after_seconds") ?? 60
            return .floodWait(minutes: flood.int("retry_after_minutes") ?? (seconds / 60))
        }
        if paused { return .paused(lowBattery: false) }
        if a.uploads.count > 0 { return .uploading(count: a.uploads.count, etaSeconds: a.uploads.etaSeconds) }
        if a.downloads.count > 0 { return .downloading(count: a.downloads.count) }
        if a.activeTelegramSends > 0 { return .sendingToTelegram(count: a.activeTelegramSends) }
        if policy?.effectivePaused == true { return .paused(lowBattery: true) }
        if backupPending, let backup, let reason = backup.waitReason {
            return reason == .battery ? .paused(lowBattery: true) : .waiting(pending: backup.pending, reason: reason)
        }
        if backupPending, let backup { return .uploading(count: backup.pending, etaSeconds: a.uploads.etaSeconds) }
        if a.summary == "syncing" { return .syncing }
        if !attention.isEmpty { return .attention(count: attention.count) }
        return .upToDate
    }

    /// Ring states of product/android.md §7: offline > attention > paused > syncing > none.
    var avatar: BentoAvatarStatus {
        if offline || (!loaded && !engineReady && engineDegraded) { return .offline }
        if !attention.isEmpty { return .attention }
        if paused || policy?.effectivePaused == true || (backupPending && backup?.waitReason == .battery) {
            return .paused
        }
        if activity.uploads.count > 0 || activity.downloads.count > 0 || (backupPending && backup?.waitReason == nil)
            || ["uploading", "downloading", "syncing"].contains(activity.summary) || (!loaded && !engineReady) {
            return .syncing
        }
        return .idle
    }

    /// Determinate ring while uploading with known bytes.
    var progress: Double? {
        avatar == .syncing ? (activity.uploads.fraction ?? activity.downloads.fraction) : nil
    }

    var backupHeader: BackupHeader {
        BackupHeader.of(backupOn: backupOn, hasAccess: true, status: backup, policy: policy)
    }
}
