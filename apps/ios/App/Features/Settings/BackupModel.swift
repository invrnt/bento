import BentoAPI
import BentoDesign
import BentoEngine
import Foundation
import Observation
import Photos
import UIKit

/// Liberar espacio, step by step (Android's `FreeUpState`).
enum FreeUpState: Equatable {
    case loading
    case preview(FreeUpSpacePreviewResponse)
    case deleting
    case done(count: Int, bytes: Int)
    case cancelled
    case failed
}

/// Ajustes › Respaldo del teléfono (Android's `BackupViewModel`): photo access, the library folders and their
/// sources, the policy, the status and Liberar espacio. Rules live in `BackupChooserRules`; this runs them.
@MainActor
@Observable
final class BackupModel {
    private(set) var access = MediaAccess.current
    private(set) var visibleCount = 0
    private(set) var rows: [SettingsBucketRow] = []
    private(set) var policy: BackupPolicyResponse?
    private(set) var status: BackupStatusSummary?
    private(set) var loaded = false
    private(set) var saving = false
    private(set) var runningNow = false
    private(set) var failed = false
    /// Asked for photo access in this session and the answer was no.
    private(set) var deniedThisSession = false
    var chooser: SettingsChooserDraft?
    var showsRationale = false
    var confirmOff: SettingsBucketRow?
    var askSince: SettingsBucketRow?
    var freeUp: FreeUpState?

    @ObservationIgnored private let api: BentoEndpoints?
    @ObservationIgnored private weak var engine: BentoEngine?
    @ObservationIgnored private let notifications: NotificationRouter
    @ObservationIgnored private let activity: ActivityStore
    @ObservationIgnored private var freeUpItems: [FreeUpSpaceItemResponse] = []
    @ObservationIgnored private weak var background: BackgroundScheduler?

    init(api: BentoEndpoints?, engine: BentoEngine?, notifications: NotificationRouter, activity: ActivityStore,
         background: BackgroundScheduler? = nil) {
        self.api = api
        self.engine = engine
        self.notifications = notifications
        self.activity = activity
        self.background = background
    }

    private var library: IOSPhotoLibrary? { engine?.bridges.mediaStore as? IOSPhotoLibrary }

    /// On with at least one enabled phone source, or with the camera intent waiting for the first camera folder.
    var configuredOn: Bool {
        rows.contains(where: \.active)
            || (policy?.cameraAuto == true && !rows.contains { $0.kind == .camera && $0.sourceID != nil }
                && rows.contains(where: \.placeholder))
    }

    var activeRows: [SettingsBucketRow] { rows.filter { $0.active || ($0.placeholder && policy?.cameraAuto == true) } }
    var newFolders: [SettingsBucketRow] { rows.filter { $0.isNew && !$0.active } }

    var header: BackupHeader {
        BackupHeader.of(backupOn: configuredOn, hasAccess: access.canRead, status: status, policy: policy)
    }

    func load() async {
        refreshAccess()
        guard let api else { return }
        async let suggestionsValue = try? api.backupSuggestions()
        async let sourcesValue = try? api.listBackupSources()
        async let policyValue = try? api.getBackupPolicy()
        async let statusValue = try? api.backupStatus()
        let (suggestions, sources, policy, status) = await (suggestionsValue, sourcesValue, policyValue, statusValue)
        if let suggestions, let sources { rows = BackupChooserRules.rows(suggestions.items, sources.items) }
        if let policy { self.policy = policy }
        if let status { self.status = BackupStatusSummary(status) }
        loaded = true
    }

    func refreshAccess() {
        access = MediaAccess.current
        if access == .limited {
            let options = PHFetchOptions()
            options.includeHiddenAssets = false
            visibleCount = PHAsset.fetchAssets(with: options).count
        }
        library?.refreshAccess()
    }

    // MARK: Switch

    /// The main switch on: the chooser, or first the reason for the photo prompt, or Settings after a no.
    func turnOn() {
        refreshAccess()
        switch access {
        case .full, .limited: openChooser()
        case .notDetermined: showsRationale = true
        case .denied: SystemLinks.appSettings()
        }
    }

    /// After "Continuar" on the reason sheet: the system prompt, then the chooser when allowed.
    func requestAccess() async {
        showsRationale = false
        _ = await library?.requestAccess()
        refreshAccess()
        deniedThisSession = !access.canRead
        if access.canRead { openChooser() }
    }

    func turnOff() async {
        await mutate { api in
            for row in self.rows where row.active {
                if let id = row.sourceID {
                    _ = try await api.updateBackupSource(sourceId: id, body: BackupSourcePatchRequest(enabled: false))
                }
            }
            if self.policy?.cameraAuto != false {
                self.policy = try await api.updateBackupPolicy(body: BackupPolicyPatchRequest(cameraAuto: false))
            }
        }
    }

    /// Pausing also ends a continued backup; resuming with files left continues as one (Android's `setPaused`).
    func setPaused(_ paused: Bool) async {
        if paused { background?.stopTransfer() }
        let ok = await mutate { api in
            self.policy = try await api.updateBackupPolicy(body: BackupPolicyPatchRequest(paused: paused))
        }
        if ok, !paused, (status?.pending ?? 0) > 0 { background?.startBackupTransfer() }
    }

    func setIncludeVideos(_ on: Bool) async {
        await mutate { api in
            self.policy = try await api.updateBackupPolicy(body: BackupPolicyPatchRequest(includeVideos: on))
        }
    }

    func runNow() async {
        guard let api else { return }
        runningNow = true
        defer { runningNow = false }
        do {
            _ = try await api.backupRunNow()
            BentoHaptics.perform(.confirm)
            // Android runs it as a user-initiated transfer; here it carries on after the person leaves (iOS 26).
            background?.startBackupTransfer()
        } catch {
            failed = true
        }
        await load()
        activity.refresh()
    }

    // MARK: Chooser

    func openChooser(highlight: Set<String> = []) {
        Task {
            await load()
            chooser = BackupChooserRules.initial(rows, policy: policy, highlight: highlight)
            confirmOff = nil
            askSince = nil
            failed = false
        }
    }

    /// "Hay 1 carpeta nueva: … · Revisar": the chooser with the new folders in view, then acknowledged.
    func reviewNewFolders() {
        let keys = Set(newFolders.map(\.key))
        openChooser(highlight: keys)
        Task { _ = try? await api?.acknowledgeBackupSuggestions() }
    }

    /// A tap on a folder's switch in the chooser: turning off an active folder or on a large one asks first.
    func toggle(_ row: SettingsBucketRow, on: Bool) {
        guard let draft = chooser else { return }
        if !on && BackupChooserRules.confirmsOff(row) {
            confirmOff = row
        } else if on && BackupChooserRules.asksSince(row) {
            askSince = row
        } else {
            chooser = BackupChooserRules.toggle(draft, row, on: on)
        }
    }

    func confirmTurnOff(_ row: SettingsBucketRow) {
        if let draft = chooser { chooser = BackupChooserRules.toggle(draft, row, on: false) }
        confirmOff = nil
    }

    func chooseSince(_ row: SettingsBucketRow, _ since: SettingsBackupSince) {
        if let draft = chooser { chooser = BackupChooserRules.toggle(draft, row, on: true, since: since) }
        askSince = nil
    }

    func expandChooser() {
        chooser?.expanded = true
    }

    var chooserChanged: Bool {
        guard let chooser else { return false }
        return !BackupChooserRules.plan(rows, chooser, policy: policy,
                                        todayStartMs: BackupChooserRules.todayStartMs()).isEmpty
    }

    /// "Respaldar N elementos": sends the plan, then asks (once, ever) to show alerts: the moment backup turns on is
    /// when a failed upload or a new device becomes worth a notification.
    func applyChooser() async -> Bool {
        guard let draft = chooser else { return false }
        let ops = BackupChooserRules.plan(rows, draft, policy: policy, todayStartMs: BackupChooserRules.todayStartMs())
        let turningOn = draft.choices.values.contains(where: \.on)
        let ok = await mutate { api in
            for op in ops {
                switch op {
                case let .add(bucket, label, since):
                    _ = try await api.addBackupSource(body: BackupSourceCreateRequest(
                        bucketId: bucket, kind: BackupKinds.mediaStore, label: label, sinceMs: since))
                case let .update(source, enabled, since):
                    _ = try await api.updateBackupSource(
                        sourceId: source, body: BackupSourcePatchRequest(enabled: enabled, sinceMs: since))
                case let .cameraAuto(on):
                    self.policy = try await api.updateBackupPolicy(body: BackupPolicyPatchRequest(cameraAuto: on))
                }
            }
        }
        if ok {
            chooser = nil
            BentoHaptics.perform(.confirm)
            // The first backup of the chosen folders continues when the person leaves (the backlog may not be
            // counted yet: the scan is queued).
            if turningOn { background?.startBackupTransfer() }
            if turningOn { await notifications.requestIfNeeded() }
        }
        return ok
    }

    // MARK: Liberar espacio

    func openFreeUp() async {
        guard let api else { return }
        freeUp = .loading
        do {
            let preview = try await api.freeUpSpacePreview()
            freeUpItems = preview.items
            freeUp = .preview(preview)
        } catch {
            freeUp = .failed
        }
    }

    /// Deletes from the library what is verified in the cloud (the system asks to confirm), then tells the engine
    /// which ones are gone.
    func confirmFreeUp() async {
        guard let api, let library, case let .preview(preview) = freeUp else { return }
        freeUp = .deleting
        let gone = Set(await library.deleteFromLibrary(mediaIDs: freeUpItems.map(\.mediaId)))
        let removed = freeUpItems.filter { gone.contains($0.mediaId) }
        guard !removed.isEmpty else {
            freeUp = .cancelled
            return
        }
        do {
            _ = try await api.freeUpSpaceConfirm(body: FreeUpSpaceConfirmRequest(mediaIds: removed.map(\.mediaId)))
            let bytes = removed.reduce(0) { $0 + $1.sizeBytes }
            freeUp = .done(count: removed.count, bytes: removed.count == preview.count ? preview.totalBytes : bytes)
            BentoHaptics.perform(.confirm)
        } catch {
            freeUp = .failed
        }
        await load()
    }

    func closeFreeUp() {
        freeUp = nil
    }

    // MARK: Helpers

    @discardableResult
    private func mutate(_ body: (BentoEndpoints) async throws -> Void) async -> Bool {
        guard let api else { return false }
        saving = true
        failed = false
        defer { saving = false }
        do {
            try await body(api)
            await load()
            activity.refresh()
            background?.settingsChanged()
            return true
        } catch {
            failed = true
            await load()
            return false
        }
    }

    /// "Elegir más" with limited access: the system picker of visible photos.
    func chooseMorePhotos() {
        guard let root = UIApplication.shared.connectedScenes.compactMap({ $0 as? UIWindowScene })
            .flatMap(\.windows).first(where: \.isKeyWindow)?.rootViewController else { return }
        var top = root
        while let presented = top.presentedViewController { top = presented }
        PHPhotoLibrary.shared().presentLimitedLibraryPicker(from: top)
    }
}
