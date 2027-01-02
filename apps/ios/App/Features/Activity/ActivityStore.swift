import BentoAPI
import BentoEngine
import Foundation
import Observation

/// The global status every top bar shows (avatar ring) and what Cuenta y actividad, Actividad and Ajustes read
/// (Android's `ActivityStore`). Refreshed when the engine becomes ready, on every change event of the engine's stream
/// (debounced) and on a slow tick; while a screen that shows transfers is open, `followTransfers()` re-reads
/// `/api/activity` every 2 s so bytes and speed move live.
@MainActor
@Observable
final class ActivityStore {
    private(set) var snapshot = ActivityOverview()
    /// An action of the sheet is running (pause, retry…).
    private(set) var busy = false
    /// Bumps on every `sync` change of the engine (devices, vault): Dispositivos and Ajustes reload on it.
    private(set) var syncVersion = 0
    /// Bumps on every `jobs`/`imports` change: Actividad's history reloads on it.
    private(set) var jobsVersion = 0
    /// The last `Entendido` on a space that ended did not go through.
    private(set) var dismissSpaceFailed = false

    @ObservationIgnored let api: BentoEndpoints?
    @ObservationIgnored let client: EngineAPIClient?
    @ObservationIgnored private(set) weak var engine: BentoEngine?
    @ObservationIgnored private var loop: Task<Void, Never>?
    @ObservationIgnored private var events: Task<Void, Never>?
    @ObservationIgnored private var pendingRefresh: Task<Void, Never>?

    static let tick: Duration = .seconds(15)
    static let live: Duration = .seconds(2)

    init(client: EngineAPIClient?, engine: BentoEngine?) {
        self.client = client
        api = client.map { BentoEndpoints(client: $0) }
        self.engine = engine
    }

    /// The snapshot with the engine's current state (observed live).
    var overview: ActivityOverview {
        var overview = snapshot
        switch engine?.state {
        case .ready?: overview.engineReady = true
        case .degraded?: overview.engineDegraded = true
        default: break
        }
        if api == nil { overview.engineDegraded = true }
        return overview
    }

    var engineReady: Bool {
        if case .ready = engine?.state { true } else { false }
    }

    /// Starts the slow tick and, once the engine serves, follows its event stream. Idempotent.
    func start() {
        guard loop == nil, api != nil else { return }
        loop = Task { [weak self] in
            while !Task.isCancelled {
                guard let self else { return }
                if self.engineReady {
                    if self.events == nil { self.followEvents() }
                    await self.load()
                    try? await Task.sleep(for: Self.tick)
                } else {
                    try? await Task.sleep(for: .seconds(1))
                }
            }
        }
    }

    /// Reloads soon (coalesces bursts of events and taps into one load).
    func refresh() {
        pendingRefresh?.cancel()
        pendingRefresh = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(300))
            guard !Task.isCancelled else { return }
            await self?.load()
        }
    }

    /// Live bytes while the caller's view is on screen (`.task { await store.followTransfers() }`).
    func followTransfers() async {
        while !Task.isCancelled {
            if snapshot.transferring, let api, let value = try? await api.getActivity() {
                snapshot.activity = ActivitySnapshot.parse(value)
                snapshot.loaded = true
            }
            try? await Task.sleep(for: Self.live)
        }
    }

    private func followEvents() {
        guard let client else { return }
        let stream = EventsClient(client: client).events()
        events = Task { [weak self] in
            for await event in stream {
                guard let self else { return }
                let topics = event.topics ?? EventsClient.allTopics
                guard event.event == EventsClient.change || event.event == EventsClient.changed else { continue }
                if topics.contains("sync") || event.event == EventsClient.changed { self.syncVersion += 1 }
                if topics.contains("jobs") || topics.contains("imports") || event.event == EventsClient.changed {
                    self.jobsVersion += 1
                }
                self.refresh()
            }
        }
    }

    /// Everything the status needs; a failed call keeps what was shown.
    func load() async {
        guard let api else { return }
        async let activityValue = try? api.getActivity()
        async let statusValue = try? api.backupStatus()
        async let policyValue = try? api.getBackupPolicy()
        async let sourcesValue = try? api.listBackupSources()
        async let accountValue = try? api.accountStatus()
        async let vaultValue = try? api.vaultStatus()
        async let spacesValue = try? api.listSpaces()
        let (activity, status, policy, sources) = await (activityValue, statusValue, policyValue, sourcesValue)
        let (account, vault, spaces) = await (accountValue, vaultValue, spacesValue)

        var next = snapshot
        if let activity {
            next.activity = ActivitySnapshot.parse(activity)
            next.loaded = true
        }
        if let status { next.backup = BackupStatusSummary(status) }
        if let policy { next.policy = policy }
        if let sources {
            next.backupOn = sources.items.contains { $0.kind == BackupKinds.mediaStore && $0.enabled }
        }
        if let name = account?.account?.displayName, !name.isEmpty { next.accountName = name }
        if let vault {
            next.usageBytes = vault.usage.bytes
            next.devices = vault.devicesCount
            next.vaultState = vault.state
        }
        if let spaces {
            var names: [String: String] = [:]
            for space in spaces.items {
                if let name = space.name, !name.isEmpty { names[space.id] = name }
            }
            next.spaceNames = names
        }
        if next != snapshot { snapshot = next }
    }

    // MARK: Actions

    /// Pausing or resuming the phone backup; true when the engine took it.
    @discardableResult
    func setPaused(_ paused: Bool) async -> Bool {
        await run { api in
            let policy = try await api.updateBackupPolicy(body: BackupPolicyPatchRequest(paused: paused))
            self.snapshot.policy = policy
        }
    }

    /// Retries every job of a notice (one per failed file).
    @discardableResult
    func retry(_ jobIDs: [String]) async -> Bool {
        await run { api in
            for id in jobIDs { _ = try await api.retryJob(jobId: id) }
        }
    }

    @discardableResult
    func retrySync() async -> Bool {
        await run { api in _ = try await api.syncNow() }
    }

    /// `Entendido` on a space that ended: takes it off the list, and its notice with it.
    @discardableResult
    func dismissSpace(_ spaceID: String) async -> Bool {
        dismissSpaceFailed = false
        let ok = await run { api in _ = try await api.dismissSpace(spaceId: spaceID) }
        dismissSpaceFailed = !ok
        return ok
    }

    private func run(_ body: (BentoEndpoints) async throws -> Void) async -> Bool {
        guard let api else { return false }
        busy = true
        defer { busy = false }
        do {
            try await body(api)
            await load()
            return true
        } catch {
            await load()
            return false
        }
    }
}

/// Backup source kinds of `/api/backup/sources` (`api/photo-backup-contract.md`).
enum BackupKinds {
    static let mediaStore = "media_store"
}
