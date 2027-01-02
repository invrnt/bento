import Foundation

/// A `run_worker_until` result (`api/android-endpoints.md`): what ran, what is left and why the run stopped.
public struct WorkerRunResult: Sendable, Equatable {
    public enum StopReason: String, Sendable, Equatable {
        case idle, deadline, conditions, error
    }

    public var ran: Int
    /// Jobs left in the queue (0 when the engine did not say).
    public var remaining: Int
    /// When the next queued job becomes eligible (a retry backoff, a scheduled step).
    public var nextEligibleAt: Date?
    public var stoppedReason: StopReason
    /// Jobs held back by the device conditions, per reason (`battery`, `charging`, `thermal`, `wifi`, `offline`).
    public var waiting: [String: Int]

    public init(ran: Int, remaining: Int, nextEligibleAt: Date? = nil, stoppedReason: StopReason,
                waiting: [String: Int] = [:]) {
        self.ran = ran
        self.remaining = remaining
        self.nextEligibleAt = nextEligibleAt
        self.stoppedReason = stoppedReason
        self.waiting = waiting
    }

    /// From the engine's raw report; an unknown stop reason reads as `error` (like Kotlin).
    public init(ran: Int, remaining: Int?, nextEligibleAtEpochMs: Int64?, stoppedReason: String,
                waiting: [String: Int]) {
        self.init(
            ran: ran,
            remaining: max(0, remaining ?? 0),
            nextEligibleAt: nextEligibleAtEpochMs.map { Date(timeIntervalSince1970: TimeInterval($0) / 1000) },
            stoppedReason: StopReason(rawValue: stoppedReason.lowercased()) ?? .error,
            waiting: waiting
        )
    }

    /// Jobs that only a charger can release (playback copies, charging-only indexing, the "only while charging"
    /// setting).
    public var waitsForCharger: Bool { (waiting[BackgroundPlanner.waitCharging] ?? 0) > 0 }
}

/// What a background run does next with a `run_worker_until` result (Android's `NextRun`).
public enum BackgroundNextRun: Sendable, Equatable {
    /// Nothing eligible left; the next signal or the periodic backstop brings the next run.
    case done
    /// Run again after this many seconds (0 = more work is eligible now).
    case again(TimeInterval)
    /// The run failed; try again later.
    case retry
}

/// The next move of a backup the person started (Android's `TransferStep`).
public enum BackgroundTransferStep: Sendable, Equatable {
    /// Sliced by the deadline with work left: run the next slice now.
    case proceed
    /// Nothing runnable right now but work remains: wait, then run again. `reason` is what holds most of it back
    /// (`battery`, `wifi`…) when the device conditions do; nil while it only waits for a retry.
    case wait(TimeInterval, reason: String?)
    /// The backlog is empty (or only waits for a charger, which a transfer cannot bring).
    case drained
    /// No job finished for `BackgroundPlanner.transferMaxStall`: end and leave the rest to scheduled runs.
    case reschedule
}

/// When the system should offer the app its next background windows (`BGTaskScheduler` requests).
public struct BackgroundFollowUp: Sendable, Equatable {
    /// Earliest start of the next backup run (`BGProcessingTask`, network required).
    public var backupAt: Date
    /// Earliest start of the next charging run (`BGProcessingTask`, external power), or nil to keep the one armed.
    public var maintenanceAt: Date?

    public init(backupAt: Date, maintenanceAt: Date?) {
        self.backupAt = backupAt
        self.maintenanceAt = maintenanceAt
    }
}

/// Pure planning over `run_worker_until` results, the iOS twin of Android's `RunPlanner` (`RunPlanner.kt`).
/// iOS only ever gets an *earliest* start date: the system picks the actual moment (`architecture/ios-runtime.md` §6).
public enum BackgroundPlanner {
    public static let minDelay: TimeInterval = 15
    public static let maxDelay: TimeInterval = 6 * 60 * 60

    /// Pauses of a transfer the person started while it waits for a retry, Wi-Fi, charging or a cooler phone.
    public static let transferRetry: TimeInterval = 30
    public static let transferConditions: TimeInterval = 60
    public static let transferMaxWait: TimeInterval = 5 * 60
    /// Waiting this long without finishing a job ends the transfer; scheduled runs take over.
    public static let transferMaxStall: TimeInterval = 30 * 60

    /// A failed run asks for the next window this much later (WorkManager backs off from 30 s; iOS rarely offers a
    /// processing window sooner than ~15 min anyway).
    public static let retryDelay: TimeInterval = 15 * 60
    /// Backstop between backup runs when nothing was left (Android re-arms its media trigger; iOS cannot observe the
    /// library while suspended, so it asks again: every run starts with `media_changed`, which reads the PhotoKit
    /// change history).
    public static let idleBackupDelay: TimeInterval = 60 * 60
    /// Charging runs (OCR, playback copies) when nothing waited for a charger: Android's 6 h periodic transcode.
    public static let idleMaintenanceDelay: TimeInterval = 6 * 60 * 60
    /// Periodic sync (Android: 1 h periodic `SyncWorker`).
    public static let refreshInterval: TimeInterval = 60 * 60

    static let waitCharging = "charging"

    /// Android's `RunPlanner.next`.
    public static func next(_ result: WorkerRunResult, now: Date) -> BackgroundNextRun {
        switch result.stoppedReason {
        case .error:
            return .retry
        case .deadline:
            return result.remaining > 0 ? .again(0) : .done
        case .conditions:
            return .done
        case .idle:
            guard result.remaining > 0, let next = result.nextEligibleAt else { return .done }
            return .again(clamp(next.timeIntervalSince(now), minDelay, maxDelay))
        }
    }

    /// Android's `RunPlanner.transferStep`: a transfer never ends just because the queue is momentarily idle.
    public static func transferStep(_ result: WorkerRunResult, now: Date, stalled: TimeInterval)
        -> BackgroundTransferStep {
        if result.remaining == 0 && result.stoppedReason != .error { return .drained }
        if result.stoppedReason == .deadline { return .proceed }
        if onlyWaitsForACharger(result) { return .drained }
        if stalled >= transferMaxStall { return .reschedule }
        switch result.stoppedReason {
        case .idle:
            let delay = result.nextEligibleAt.map { clamp($0.timeIntervalSince(now), minDelay, transferMaxWait) }
            return .wait(delay ?? transferRetry, reason: nil)
        case .conditions:
            let reason = result.waiting.max { lhs, rhs in
                lhs.value == rhs.value ? lhs.key > rhs.key : lhs.value < rhs.value
            }?.key
            return .wait(transferConditions, reason: reason)
        case .error, .deadline:
            return .wait(transferRetry, reason: nil)
        }
    }

    /// Everything left waits for a charger; a transfer cannot plug the phone in, the charging run does that work.
    static func onlyWaitsForACharger(_ result: WorkerRunResult) -> Bool {
        result.stoppedReason == .conditions && Set(result.waiting.keys) == [waitCharging]
            && (result.waiting[waitCharging] ?? 0) >= result.remaining
    }

    /// The windows to ask for after a run ended with `next` (its last result is `last`, nil when it never ran; `ran`
    /// jobs finished over the run). New backups may be videos that need a playback copy: like Android, a run that did
    /// work asks for the charging window too.
    public static func followUp(after next: BackgroundNextRun, last: WorkerRunResult?, ran: Int = 0, now: Date)
        -> BackgroundFollowUp {
        let backupAt: Date = switch next {
        case let .again(delay): now.addingTimeInterval(max(0, delay))
        case .retry: now.addingTimeInterval(retryDelay)
        case .done: now.addingTimeInterval(idleBackupDelay)
        }
        let charging = ran > 0 || last?.waitsForCharger == true
        return BackgroundFollowUp(backupAt: backupAt, maintenanceAt: charging ? now : nil)
    }

    /// After a charging run: again as soon as the phone charges while work is left, else the 6 h backstop.
    public static func maintenanceFollowUp(after next: BackgroundNextRun, last: WorkerRunResult?, now: Date) -> Date {
        switch next {
        case let .again(delay): return now.addingTimeInterval(max(0, delay))
        case .retry: return now.addingTimeInterval(retryDelay)
        case .done:
            return last?.waitsForCharger == true ? now : now.addingTimeInterval(idleMaintenanceDelay)
        }
    }

    static func clamp(_ value: TimeInterval, _ lower: TimeInterval, _ upper: TimeInterval) -> TimeInterval {
        min(max(value, lower), upper)
    }
}
