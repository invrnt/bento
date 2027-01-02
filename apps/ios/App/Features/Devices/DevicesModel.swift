import BentoAPI
import Foundation
import Observation

/// The steps of a removal, in the order the engine runs them.
enum RemovalStep: String, CaseIterable, Sendable {
    case keys
    case grants
    case recoveryKit = "recovery_kit"

    var title: String {
        switch self {
        case .keys: String(localized: "Creando claves nuevas")
        case .grants: String(localized: "Enviándolas a tus otros dispositivos")
        case .recoveryKit: String(localized: "Preparando tu nuevo kit de recuperación")
        }
    }
}

enum RemovalFailure: Equatable, Sendable {
    case generic, exclusionInvalid
}

/// Removal in progress: who keeps access, the devices removed along, then the mandatory new kit.
struct RemovalState: Equatable {
    var device: DeviceResponse
    var loadingPreview = true
    var previewFailed = false
    var recipients: [DeviceResponse] = []
    var excluded: Set<String> = []
    var removing = false
    var failed: RemovalFailure?
    var step = RemovalStep.keys
    /// "Quitar otros dispositivos a la vez" unfolded (always open with an unreviewed device).
    var othersOpen = false

    /// Devices that can be removed along with this one: every recipient but this phone.
    var others: [DeviceResponse] { recipients.filter { !$0.current } }
    var showsOthers: Bool { othersOpen || !excluded.isEmpty || others.contains(where: \.needsReview) }
}

/// The new recovery kit after a removal (in memory only), and what to tell afterwards.
struct RemovalResult: Equatable, Identifiable {
    var code: String
    var qr: QrMatrix
    var removedName: String
    var alsoRemoved: Int
    var sessionOpen: Bool
    var excludedSessionsOpen: Bool

    var id: String { code }
}

/// A calm one-line outcome shown at the top of the list after a removal.
struct RemovalNotice: Equatable {
    var name: String
    var alsoRemoved: Int
    var sessionOpen: Bool
    var excludedSessionsOpen: Bool
}

/// Dispositivos (Android's `DevicesViewModel`): the devices of the cloud, join requests, rename, review, and the
/// removal with its progress and new recovery kit.
@MainActor
@Observable
final class DevicesModel {
    static let requestsPoll: Duration = .seconds(5)
    static let removalPoll: Duration = .milliseconds(800)
    nonisolated static let activeWindow: TimeInterval = 5 * 60

    private(set) var loading = true
    private(set) var loadFailed = false
    /// Signed out / local mode: "Conecta tu Telegram" instead of a list.
    private(set) var localOnly = false
    private(set) var devices: [DeviceResponse] = []
    private(set) var requests: [PairingRequestItem] = []
    var renaming: DeviceResponse?
    private(set) var renameBusy = false
    private(set) var renameFailed = false
    private(set) var acknowledging: String?
    private(set) var reviewFailed: String?
    var removal: RemovalState?
    var result: RemovalResult?
    var notice: RemovalNotice?

    @ObservationIgnored let api: BentoEndpoints?

    init(api: BentoEndpoints?) {
        self.api = api
    }

    /// Devices first seen through sync that the person has not reviewed (shown at the top).
    var pendingReviews: [DeviceResponse] { devices.filter { $0.needsReview && $0.removedAt == nil && !$0.current } }

    func load() async {
        guard let api else {
            loading = false
            loadFailed = true
            return
        }
        loading = devices.isEmpty
        loadFailed = false
        if let status = try? await api.vaultStatus(), ["local_only", "signed_out", "no_vault"].contains(status.state) {
            loading = false
            localOnly = true
            return
        }
        do {
            devices = Self.sorted(try await api.listDevices().items)
            localOnly = false
        } catch {
            loadFailed = devices.isEmpty
        }
        loading = false
    }

    /// Join requests while the screen is visible (`.task { await model.watchRequests() }`).
    func watchRequests() async {
        guard let api else { return }
        while !Task.isCancelled {
            if let value = try? await api.listPairingRequests() { requests = value.items }
            try? await Task.sleep(for: Self.requestsPoll)
        }
    }

    // MARK: Rename

    func startRename(_ device: DeviceResponse) {
        renaming = device
        renameFailed = false
    }

    func rename(_ name: String) async {
        guard let api, let device = renaming else { return }
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, trimmed != device.name else {
            renaming = nil
            return
        }
        renameBusy = true
        renameFailed = false
        do {
            let updated = try await api.renameDevice(deviceId: device.id, body: DeviceRenameRequest(name: trimmed))
            replace(updated)
            renaming = nil
        } catch {
            renameFailed = true
        }
        renameBusy = false
    }

    // MARK: Review

    func acknowledge(_ device: DeviceResponse) async -> Bool {
        guard let api else { return false }
        acknowledging = device.id
        reviewFailed = nil
        defer { acknowledging = nil }
        do {
            replace(try await api.acknowledgeDevice(deviceId: device.id))
            return true
        } catch {
            reviewFailed = device.id
            return false
        }
    }

    // MARK: Removal

    /// Opens the removal sheet; unknown devices that would keep access are listed first.
    func startRemoval(_ device: DeviceResponse) {
        removal = RemovalState(device: device)
        Task { await loadPreview(device) }
    }

    private func loadPreview(_ device: DeviceResponse) async {
        guard let api else { return }
        do {
            let preview = try await api.previewDeviceRemoval(deviceId: device.id)
            let recipients = preview.recipients.sorted { a, b in
                if a.current != b.current { return a.current }
                return a.needsReview && !b.needsReview
            }
            guard removal?.device.id == device.id else { return }
            removal?.loadingPreview = false
            removal?.recipients = recipients
        } catch {
            guard removal?.device.id == device.id else { return }
            removal?.loadingPreview = false
            removal?.previewFailed = true
        }
    }

    func toggleRemoveAlong(_ deviceID: String, remove: Bool) {
        guard removal != nil else { return }
        if remove { removal?.excluded.insert(deviceID) } else { removal?.excluded.remove(deviceID) }
        removal?.failed = nil
    }

    func toggleOthers() {
        removal?.othersOpen.toggle()
    }

    func cancelRemoval() {
        if removal?.removing != true { removal = nil }
    }

    func confirmRemoval() async {
        guard let api, var current = removal, !current.removing else { return }
        current.removing = true
        current.failed = nil
        current.step = .keys
        removal = current
        let deviceID = current.device.id
        let progress = Task { await followSteps(deviceID) }
        defer { progress.cancel() }
        do {
            let excluded = current.excluded.isEmpty ? nil : Array(current.excluded)
            let response = try await api.removeDevice(deviceId: deviceID,
                                                      body: DeviceRemovalRequest(excludeDeviceIds: excluded))
            progress.cancel()
            removed(current, response)
        } catch {
            progress.cancel()
            let invalid = APIError.from(error)?.code == "device_exclusion_invalid"
            current.removing = false
            current.failed = invalid ? .exclusionInvalid : .generic
            removal = current
            if invalid {
                removal?.loadingPreview = true
                removal?.previewFailed = false
                await loadPreview(current.device)
            }
        }
    }

    /// Polls the engine's removal steps until cancelled; a failed poll keeps the last step.
    private func followSteps(_ deviceID: String) async {
        guard let api else { return }
        while !Task.isCancelled {
            if let status = try? await api.deviceRemovalStatus().removal, status.deviceId == deviceID,
               status.state == "running", let step = RemovalStep(rawValue: status.step) {
                removal?.step = step
            }
            try? await Task.sleep(for: Self.removalPoll)
        }
    }

    private func removed(_ removal: RemovalState, _ response: DeviceRemovalResponse) {
        var ids = Set(response.removedDeviceIds)
        ids.insert(removal.device.id)
        self.removal = nil
        devices.removeAll { ids.contains($0.id) }
        result = RemovalResult(
            code: response.recoveryCode,
            qr: response.recoveryQr,
            removedName: DeviceLabels.displayName(removal.device.name, platform: removal.device.platform),
            alsoRemoved: ids.count - 1,
            sessionOpen: !response.telegramSessionClosed,
            excludedSessionsOpen: !removal.excluded.isEmpty
        )
    }

    /// The mandatory kit was confirmed: forget the code, keep a one-line notice.
    func kitSaved() {
        guard let result else { return }
        notice = RemovalNotice(name: result.removedName, alsoRemoved: result.alsoRemoved,
                               sessionOpen: result.sessionOpen, excludedSessionsOpen: result.excludedSessionsOpen)
        self.result = nil
    }

    private func replace(_ device: DeviceResponse) {
        devices = Self.sorted(devices.map { $0.id == device.id ? device : $0 })
    }

    /// This phone first, then pending reviews, then most recently seen.
    static func sorted(_ items: [DeviceResponse]) -> [DeviceResponse] {
        items.filter { $0.removedAt == nil }.sorted { a, b in
            if a.current != b.current { return a.current }
            if a.needsReview != b.needsReview { return a.needsReview }
            let seenA = SettingsFormat.date(a.lastSeenAt ?? a.addedAt) ?? .distantPast
            let seenB = SettingsFormat.date(b.lastSeenAt ?? b.addedAt) ?? .distantPast
            return seenA > seenB
        }
    }
}

/// Platform names and icons for devices and pairing peers (Android's `DeviceLabels`).
enum DeviceLabels {
    static func platform(_ platform: String?) -> String {
        switch platform?.lowercased() {
        case "linux": "Linux"
        case "macos": "macOS"
        case "windows": "Windows"
        case "android": "Android"
        case "ios": "iPhone"
        default: String(localized: "Otro dispositivo")
        }
    }

    static func symbol(_ platform: String?) -> String {
        switch platform?.lowercased() {
        case "android": "smartphone"
        case "ios": "iphone"
        case "macos": "laptopcomputer"
        case "linux", "windows": "desktopcomputer"
        default: "laptopcomputer.and.iphone"
        }
    }

    /// "Portátil de Ana · Linux": appends the platform unless the name already ends with it.
    static func displayName(_ name: String, platform: String?) -> String {
        let label = self.platform(platform)
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty { return label }
        return trimmed.lowercased().hasSuffix(label.lowercased()) ? trimmed : "\(trimmed) · \(label)"
    }
}
