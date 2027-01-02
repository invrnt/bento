import BentoAPI
import BentoData
import Foundation
import Observation
import Photos

/// What sits above the Fotos grid (Android's `PhotosViewModel` status part): the one card, the live backup banner
/// and today's Recuerdos. Refreshed on open, on return to the foreground and (debounced) when account, settings,
/// devices, activity or the timeline change; the banner polls every 3 s while a backup is running.
@MainActor
@Observable
final class PhotosStatus {
    private(set) var card: PhotosCard?
    private(set) var progress: BackupLiveProgress?
    private(set) var memory: PhotoMemoryResponse?
    /// The Telegram account's name, for the avatar.
    private(set) var accountName: String?
    private(set) var signedIn: Bool?
    /// Every phone folder that is backed up (Del teléfono); nil before the first answer.
    private(set) var backupOn: Bool?

    @ObservationIgnored private let services: PhotosServices
    @ObservationIgnored private var inputs = Inputs()
    @ObservationIgnored private var memories: (day: String, items: [PhotoMemoryResponse])?
    @ObservationIgnored private var lastDone = -1
    @ObservationIgnored private var tasks: [Task<Void, Never>] = []

    private struct Inputs {
        var signedIn: Bool?
        var kitSaved: Bool?
        var partial: Int?
        var backupOn: Bool?
        var noCloudFiles: Int?
    }

    init(services: PhotosServices) {
        self.services = services
    }

    /// Starts the refresh loops (the screen's `.task`); they end with the task.
    func run() async {
        refresh()
        await withTaskGroup(of: Void.self) { group in
            group.addTask { @Sendable @MainActor [weak self] in
                // Media access is reported by the bridge right after the engine starts: look once more.
                try? await Task.sleep(for: .seconds(4))
                self?.refresh()
            }
            group.addTask { @Sendable @MainActor [weak self] in
                guard let changes = self?.services.invalidations
                    .changes(of: [.account, .settings, .devices, .activity, .timeline]) else { return }
                var pending: Task<Void, Never>?
                for await _ in changes {
                    pending?.cancel()
                    pending = Task { @MainActor [weak self] in
                        try? await Task.sleep(for: .milliseconds(1500))
                        guard !Task.isCancelled else { return }
                        self?.refresh()
                    }
                }
            }
            group.addTask { @Sendable @MainActor [weak self] in
                while !Task.isCancelled {
                    try? await Task.sleep(for: .seconds(3))
                    guard let self else { return }
                    if self.progress?.active == true { await self.refreshProgress() }
                }
            }
        }
    }

    func refresh() {
        Task { await load() }
        refreshMemories()
    }

    private func load() async {
        let api = services.api
        if let account = try? await api.accountStatus() {
            inputs.signedIn = account.step == "authorized"
            signedIn = inputs.signedIn
            accountName = account.account?.displayName
        }
        if let vault = try? await api.vaultStatus() {
            inputs.kitSaved = vault.state != "ready" || vault.recoveryKitSaved
            inputs.noCloudFiles = needsBackup(vault) ? vault.usage.files : nil
        }
        if let sources = try? await api.listBackupSources().items {
            let phone = sources.filter { $0.kind == "media_store" }
            inputs.backupOn = phone.contains { $0.enabled }
            backupOn = inputs.backupOn
            let status = try? await api.backupStatus()
            let limited = PHPhotoLibrary.authorizationStatus(for: .readWrite) == .limited
            inputs.partial = status?.partialAccess == true || limited
                ? phone.reduce(0) { $0 + $1.filesTotal } : nil
        }
        pickCard()
        await refreshProgress()
    }

    private func refreshProgress() async {
        let api = services.api
        guard let sources = try? await api.listBackupSources().items else { return }
        async let status: BackupStatusResponse? = try? await api.backupStatus()
        async let policy: BackupPolicyResponse? = try? await api.getBackupPolicy()
        async let activity: JSONValue? = try? await api.getActivity(space: nil)
        let snapshot = BackupLiveProgress.from(sources: sources, status: await status, policy: await policy,
                                               activity: await activity)
        progress = (snapshot.active || (snapshot.isWaiting && snapshot.totalPending > 0)) ? snapshot : nil
        let mark = snapshot.filesDone + snapshot.uploadedToday
        if lastDone >= 0, mark > lastDone { services.invalidations.invalidate(.timeline) }
        lastDone = mark
    }

    /// Recuerdos are per local day: fetched once a day (on open, and on return after midnight).
    private func refreshMemories() {
        let today = MediaFormat.today()
        if memories?.day == today {
            pickMemory()
            return
        }
        Task {
            guard let response = try? await services.api.photoMemories(today: today, space: services.space.wire())
            else { return }
            memories = (today, response.items)
            pickMemory()
        }
    }

    private func pickCard() {
        let prefs = services.prefs
        card = PhotosCard.pick(
            signedIn: inputs.signedIn, kitSaved: inputs.kitSaved, partialVisible: inputs.partial,
            backupOn: inputs.backupOn, backupDismissedAt: prefs.backupCardDismissedAt, now: Date(),
            noCloudFiles: inputs.noCloudFiles, noCloudDismissedAt: prefs.noCloudCardDismissedAt
        )
    }

    private func pickMemory() {
        guard let memories else {
            memory = nil
            return
        }
        let prefs = services.prefs
        memory = Memories.pick(memories.items, enabled: prefs.memoriesEnabled, dismissedDay: prefs.memoriesDismissedDay,
                               today: memories.day)
    }

    func dismissCard() {
        if case .noCloud = card { services.prefs.dismissNoCloudCard() } else { services.prefs.dismissBackupCard() }
        pickCard()
    }

    func dismissMemory() {
        services.prefs.dismissMemory(today: MediaFormat.today())
        pickMemory()
    }
}
