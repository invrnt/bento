import BackgroundTasks
import Foundation
import UIKit

/// The task identifiers, declared in `BGTaskSchedulerPermittedIdentifiers` (`apps/ios/project.yml`).
public struct BackgroundTaskIdentifiers: Sendable, Equatable {
    /// `BGAppRefreshTask`: short drains (sync pull/flush, small jobs), about every hour at best.
    public var refresh: String
    /// `BGProcessingTask`, network required: backup and upload drains.
    public var backup: String
    /// `BGProcessingTask`, external power required: OCR, playback copies and everything else while charging.
    public var maintenance: String
    /// Prefix of the `BGContinuedProcessingTask` identifiers (`<prefix>.<uuid>`, matched by `<prefix>.*`).
    public var continuedPrefix: String

    public static let app = BackgroundTaskIdentifiers(
        refresh: "dev.bento.app.refresh",
        backup: "dev.bento.app.backup",
        maintenance: "dev.bento.app.maintenance",
        continuedPrefix: "dev.bento.app.continued"
    )

    public init(refresh: String, backup: String, maintenance: String, continuedPrefix: String) {
        self.refresh = refresh
        self.backup = backup
        self.maintenance = maintenance
        self.continuedPrefix = continuedPrefix
    }

    /// A fresh identifier for one continued backup (each registration needs its own).
    public func continued(_ id: UUID = UUID()) -> String {
        "\(continuedPrefix).backup-\(id.uuidString.lowercased())"
    }
}

/// `BGTask` is not `Sendable`; its methods are documented thread-safe, so it crosses actors in this box.
struct BackgroundTaskBox: @unchecked Sendable {
    let task: BGTask
}

/// One background window's flags: expired/stopped, and `setTaskCompleted` exactly once.
final class BackgroundRunControl: @unchecked Sendable {
    private let lock = NSLock()
    private var stopped = false
    private var completed = false
    private let complete: @Sendable (Bool) -> Void

    init(complete: @escaping @Sendable (Bool) -> Void) {
        self.complete = complete
    }

    var isStopped: Bool { lock.withLock { stopped } }

    func stop() { lock.withLock { stopped = true } }

    /// The system's expiration (or the person's cancel in the progress UI): stop after the current slice and hand
    /// the window back now, so the system does not count an overrun against the app.
    func expire() {
        stop()
        finish(success: false)
    }

    func finish(success: Bool) {
        let first: Bool = lock.withLock {
            defer { completed = true }
            return !completed
        }
        if first { complete(success) }
    }
}

/// Background execution on iPhone (`architecture/ios-runtime.md` §6), Android's `BackgroundScheduler` and
/// `TransferScheduler` as far as iOS allows. Register at launch (`register()`, before the app finishes launching), then
/// tell it about launch, leaving the app, library and settings changes, and backups the person starts.
@MainActor
public final class BackgroundScheduler {
    public typealias TransferStatusProvider = @MainActor () async -> BackgroundTransferStatus?

    /// Slices of the runs; the engine cannot stop mid-slice, so they bound how late an expiration is honored.
    public static let processingSlice: TimeInterval = 60
    /// App refresh windows are about 30 s, engine start included.
    public static let refreshBudget: TimeInterval = 25
    /// The grace window after leaving the app (`beginBackgroundTask`), capped below the system's ~30 s.
    public static let graceBudget: TimeInterval = 25
    /// The system progress UI is refreshed this often while a continued backup runs.
    public static let progressInterval: TimeInterval = 2

    public let identifiers: BackgroundTaskIdentifiers
    private let engine: BentoEngine
    private let scheduler: BGTaskScheduler

    /// Called before every background run: the app starts its bridges and the engine (idempotent).
    public var prepare: (@MainActor () -> Void)?
    /// What the system progress UI shows for a continued backup.
    public var transferStatus: TransferStatusProvider?

    private var registered = false
    private var scheduledRun: BackgroundRunControl?
    private var grace: BackgroundRunControl?
    private var graceTask: UIBackgroundTaskIdentifier = .invalid
    private var continued: BackgroundRunControl?
    /// Continued backups submitted but not started yet, by identifier.
    private var pendingContinued: [String: BackgroundRunControl] = [:]
    private var mediaDebounce: Task<Void, Never>?

    public init(engine: BentoEngine, identifiers: BackgroundTaskIdentifiers = .app,
                scheduler: BGTaskScheduler = .shared) {
        self.engine = engine
        self.identifiers = identifiers
        self.scheduler = scheduler
    }

    /// Whether a backup the person started is running as a continued task (iOS 26).
    public var transferActive: Bool { continued != nil || !pendingContinued.isEmpty }

    // MARK: - Registration

    /// Registers the launch handlers. Must run before the app finishes launching (the app's `init`); later calls do
    /// nothing. Continued tasks register per request (`startTransfer`).
    public func register() {
        guard !registered else { return }
        registered = true
        let runs: [(String, RunKind)] = [(identifiers.refresh, .refresh), (identifiers.backup, .backup),
                                         (identifiers.maintenance, .maintenance)]
        for (identifier, kind) in runs {
            _ = scheduler.register(forTaskWithIdentifier: identifier, using: .main) { [weak self] task in
                let box = BackgroundTaskBox(task: task)
                MainActor.assumeIsolated {
                    guard let self else {
                        box.task.setTaskCompleted(success: false)
                        return
                    }
                    self.handle(box, kind: kind)
                }
            }
        }
    }

    // MARK: - Signals

    /// App start: the periodic refresh, a backup window and a charging window are always asked for (Android's
    /// `ensureScheduled`). Submitting an identifier again replaces its pending request.
    public func ensureScheduled() {
        let now = Date()
        submitRefresh(at: now.addingTimeInterval(BackgroundPlanner.refreshInterval))
        submitBackup(at: nil)
        submitMaintenance(at: nil)
    }

    /// The app left the screen: ask for the next windows and finish what is eligible in the grace window the system
    /// gives (`beginBackgroundTask`, about 30 s), which also tells when the next backup window should be.
    public func didEnterBackground() {
        submitRefresh(at: Date().addingTimeInterval(BackgroundPlanner.refreshInterval))
        submitBackup(at: nil)
        guard !transferActive, grace == nil, scheduledRun == nil else { return }
        let application = UIApplication.shared
        let control = BackgroundRunControl { _ in }
        grace = control
        graceTask = application.beginBackgroundTask(withName: "dev.bento.grace") { [weak self] in
            MainActor.assumeIsolated { self?.endGrace(control) }
        }
        guard graceTask != .invalid else {
            grace = nil
            return
        }
        let remaining = application.backgroundTimeRemaining
        let budget = min(Self.graceBudget, remaining.isFinite ? max(0, remaining - 5) : Self.graceBudget)
        let end = Date().addingTimeInterval(budget)
        Task { @MainActor [weak self] in
            guard let self else { return }
            let summary = await self.drain(budgetEnd: end, control: control)
            if !control.isStopped { self.applyFollowUp(summary) }
            self.endGrace(control)
        }
    }

    /// Back on screen: the foreground worker takes over from the grace window.
    public func willEnterForeground() {
        if let grace { endGrace(grace) }
    }

    /// PhotoKit reported library changes (the engine already got `media_changed`): ask for a backup window soon.
    /// Debounced like Android's content trigger (5 s) so a burst of changes submits once.
    public func mediaChanged() {
        mediaDebounce?.cancel()
        mediaDebounce = Task { @MainActor [weak self] in
            try? await Task.sleep(nanoseconds: 5_000_000_000)
            guard !Task.isCancelled else { return }
            self?.submitBackup(at: nil)
        }
    }

    /// Backup sources, policy or phone backup settings changed: the next backup window as soon as possible.
    public func settingsChanged() {
        submitBackup(at: nil)
        submitMaintenance(at: nil)
    }

    // MARK: - Backups the person starts

    /// "Respaldar ahora", turning the backup on, "Reanudar": on iOS 26 the backup continues as a
    /// `BGContinuedProcessingTask` with the system progress UI when the person leaves the app. Call it from the
    /// person's action, with the app on screen. Earlier iOS versions keep the foreground worker plus the scheduled
    /// windows. Returns whether a continued task was submitted.
    @discardableResult
    public func startTransfer(title: String, subtitle: String) -> Bool {
        submitBackup(at: nil)
        guard !transferActive else { return false }
        if #available(iOS 26.0, *) {
            return submitContinued(title: title, subtitle: subtitle)
        }
        return false
    }

    /// `Pausar`: ends the continued backup (the backlog stays queued; the engine holds it while paused).
    public func stopTransfer() {
        for (identifier, placeholder) in pendingContinued {
            placeholder.stop()
            scheduler.cancel(taskRequestWithIdentifier: identifier)
        }
        pendingContinued.removeAll()
        continued?.expire()
        continued = nil
    }

    // MARK: - Runs

    private enum RunKind {
        case refresh, backup, maintenance
    }

    private func handle(_ box: BackgroundTaskBox, kind: RunKind) {
        let task = box.task
        let control = BackgroundRunControl { success in box.task.setTaskCompleted(success: success) }
        task.expirationHandler = { control.expire() }
        // A continued backup, or another scheduled run, is already draining: hand this window back, keep it armed.
        if continued != nil || scheduledRun != nil {
            resubmit(kind)
            control.finish(success: true)
            return
        }
        scheduledRun = control
        if let grace { endGrace(grace) }
        let started = Date()
        Task { @MainActor [weak self] in
            guard let self else {
                control.finish(success: false)
                return
            }
            defer { if self.scheduledRun === control { self.scheduledRun = nil } }
            self.prepare?()
            do {
                _ = try await self.engine.ready()
            } catch let error as EngineUnavailable where error.reason == .keyLost {
                // Nothing can run until the person resets or links this phone again.
                control.finish(success: false)
                return
            } catch {
                self.resubmit(kind, at: Date().addingTimeInterval(BackgroundPlanner.retryDelay))
                control.finish(success: false)
                return
            }
            // The library may have changed while Bento was suspended: the engine reads the PhotoKit change history.
            self.engine.send(event: "media_changed")
            let budgetEnd: Date? = kind == .refresh ? started.addingTimeInterval(Self.refreshBudget) : nil
            let summary = await self.drain(budgetEnd: budgetEnd, control: control)
            switch kind {
            case .refresh:
                self.submitRefresh(at: Date().addingTimeInterval(BackgroundPlanner.refreshInterval))
                self.applyFollowUp(summary)
            case .backup:
                self.applyFollowUp(summary)
            case .maintenance:
                self.submitMaintenance(at: BackgroundPlanner.maintenanceFollowUp(after: summary.next,
                                                                                 last: summary.last, now: Date()))
                if (summary.last?.remaining ?? 0) > 0 { self.submitBackup(at: nil) }
            }
            control.finish(success: summary.next != .retry)
        }
    }

    private func drain(budgetEnd: Date?, control: BackgroundRunControl) async -> BackgroundRunSummary {
        let engine = engine
        return await BackgroundDrain.scheduled(
            slice: Self.processingSlice,
            budgetEnd: budgetEnd,
            shouldStop: { control.isStopped },
            run: { deadline, kinds in try await engine.runWorker(until: deadline, kinds: kinds) }
        )
    }

    private func applyFollowUp(_ summary: BackgroundRunSummary) {
        let followUp = BackgroundPlanner.followUp(after: summary.next, last: summary.last, ran: summary.ran,
                                                  now: Date())
        submitBackup(at: followUp.backupAt)
        if let at = followUp.maintenanceAt { submitMaintenance(at: at) }
    }

    private func endGrace(_ control: BackgroundRunControl) {
        control.stop()
        guard grace === control else { return }
        grace = nil
        if graceTask != .invalid {
            UIApplication.shared.endBackgroundTask(graceTask)
            graceTask = .invalid
        }
    }

    // MARK: - Requests

    private func resubmit(_ kind: RunKind, at date: Date? = nil) {
        switch kind {
        case .refresh: submitRefresh(at: date ?? Date().addingTimeInterval(BackgroundPlanner.refreshInterval))
        case .backup: submitBackup(at: date)
        case .maintenance: submitMaintenance(at: date)
        }
    }

    private func submitRefresh(at date: Date) {
        let request = BGAppRefreshTaskRequest(identifier: identifiers.refresh)
        request.earliestBeginDate = date
        submit(request)
    }

    /// Network required, power not (Android's backup runs only need a connection; the engine applies the person's
    /// Wi-Fi and charging rules itself).
    private func submitBackup(at date: Date?) {
        let request = BGProcessingTaskRequest(identifier: identifiers.backup)
        request.requiresNetworkConnectivity = true
        request.requiresExternalPower = false
        request.earliestBeginDate = date.flatMap { $0.timeIntervalSinceNow > 1 ? $0 : nil }
        submit(request)
    }

    /// External power required (Android's OCR and playback-copy workers); no network so OCR can run offline.
    private func submitMaintenance(at date: Date?) {
        let request = BGProcessingTaskRequest(identifier: identifiers.maintenance)
        request.requiresNetworkConnectivity = false
        request.requiresExternalPower = true
        request.earliestBeginDate = date.flatMap { $0.timeIntervalSinceNow > 1 ? $0 : nil }
        submit(request)
    }

    private func submit(_ request: BGTaskRequest) {
        // Fails in the simulator and when Background App Refresh is off: the foreground worker still runs.
        try? scheduler.submit(request)
    }

    // MARK: - Continued backup (iOS 26)

    @available(iOS 26.0, *)
    private func submitContinued(title: String, subtitle: String) -> Bool {
        let identifier = identifiers.continued()
        let registered = scheduler.register(forTaskWithIdentifier: identifier, using: .main) { [weak self] task in
            let box = BackgroundTaskBox(task: task)
            MainActor.assumeIsolated {
                guard let self else {
                    box.task.setTaskCompleted(success: false)
                    return
                }
                self.runContinued(box, identifier: identifier)
            }
        }
        guard registered else { return false }
        let request = BGContinuedProcessingTaskRequest(identifier: identifier, title: title, subtitle: subtitle)
        // Queued when the system has no room right now: it still starts as soon as it can.
        request.strategy = .queue
        do {
            try scheduler.submit(request)
        } catch {
            return false
        }
        // Held until the system starts it, so a second tap does not submit another one and `Pausar` can cancel it.
        pendingContinued[identifier] = BackgroundRunControl { _ in }
        return true
    }

    @available(iOS 26.0, *)
    private func runContinued(_ box: BackgroundTaskBox, identifier: String) {
        let control = BackgroundRunControl { success in box.task.setTaskCompleted(success: success) }
        // Paused (or replaced) between submission and start: hand it back at once.
        guard let placeholder = pendingContinued.removeValue(forKey: identifier), !placeholder.isStopped,
              continued == nil, box.continuedTask != nil else {
            control.finish(success: false)
            return
        }
        continued = control
        box.task.expirationHandler = { control.expire() }
        box.setProgress(completed: 0)
        prepare?()
        let engine = engine
        let reporter = Task { @MainActor [weak self] in
            var tracker = BackgroundProgressTracker()
            var shown: [String] = []
            while !Task.isCancelled, !control.isStopped {
                if let status = await self?.transferStatus?() {
                    tracker.record(remaining: status.remaining, unit: status.unit, finished: status.finished)
                    box.setProgress(completed: tracker.completedUnits)
                    if shown != [status.title, status.subtitle] {
                        box.continuedTask?.updateTitle(status.title, subtitle: status.subtitle)
                        shown = [status.title, status.subtitle]
                    }
                }
                try? await Task.sleep(nanoseconds: UInt64(Self.progressInterval * 1_000_000_000))
            }
        }
        Task { @MainActor [weak self] in
            let outcome = await BackgroundDrain.transfer(
                slice: Self.processingSlice,
                shouldStop: { control.isStopped },
                run: { deadline in try await engine.runWorker(until: deadline) }
            )
            reporter.cancel()
            if outcome == .drained { box.setProgress(completed: BackgroundProgressTracker.totalUnits) }
            if let self {
                if self.continued === control { self.continued = nil }
                // What is left goes to the scheduled windows: a continued task cannot start from the background.
                if outcome != .drained { self.submitBackup(at: nil) }
                self.submitMaintenance(at: nil)
            }
            control.finish(success: outcome == .drained)
        }
    }
}

@available(iOS 26.0, *)
private extension BackgroundTaskBox {
    var continuedTask: BGContinuedProcessingTask? { task as? BGContinuedProcessingTask }

    /// The system progress UI: thousandths, never backwards.
    func setProgress(completed: Int64) {
        guard let progress = continuedTask?.progress else { return }
        if progress.totalUnitCount != BackgroundProgressTracker.totalUnits {
            progress.totalUnitCount = BackgroundProgressTracker.totalUnits
        }
        progress.completedUnitCount = max(progress.completedUnitCount, min(completed, progress.totalUnitCount))
    }
}
