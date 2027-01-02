import Foundation

/// Time for the drain loops; tests pass a fake that advances on `sleep`.
public struct BackgroundClock: Sendable {
    public var now: @Sendable () -> Date
    public var sleep: @Sendable (TimeInterval) async -> Void

    public init(now: @escaping @Sendable () -> Date, sleep: @escaping @Sendable (TimeInterval) async -> Void) {
        self.now = now
        self.sleep = sleep
    }

    public static let system = BackgroundClock(
        now: { Date() },
        sleep: { seconds in try? await Task.sleep(nanoseconds: UInt64(max(0, seconds) * 1_000_000_000)) }
    )
}

/// How a bounded run ended: what comes next and the last engine answer.
public struct BackgroundRunSummary: Sendable, Equatable {
    public var next: BackgroundNextRun
    public var last: WorkerRunResult?
    /// Jobs finished over all slices.
    public var ran: Int

    public init(next: BackgroundNextRun, last: WorkerRunResult?, ran: Int) {
        self.next = next
        self.last = last
        self.ran = ran
    }
}

/// How a transfer the person started ended (Android's `TransferOutcome`, plus the stop iOS can impose).
public enum BackgroundTransferOutcome: Sendable, Equatable {
    /// Nothing left to transfer.
    case drained
    /// Work remains (stalled, time cap, a failed run): scheduled runs take over.
    case more
    /// Expired by the system, cancelled by the person from the system progress UI, or `Pausar`.
    case stopped
}

/// The loops that run inside a background window. Each slice is one `run_worker_until`; the engine cannot be
/// interrupted mid-slice, so slices stay short enough that an expiration never waits long for the current one.
public enum BackgroundDrain {
    /// A slice shorter than this is not worth starting (the engine's pipeline tick alone takes a moment).
    public static let minimumSlice: TimeInterval = 3

    /// A scheduled run (`BGAppRefreshTask`, `BGProcessingTask`, the grace window after leaving the app): slices until
    /// nothing is eligible now, `budgetEnd` passes or `shouldStop` says so; then `BackgroundPlanner.next` decides.
    public static func scheduled(
        slice: TimeInterval,
        budgetEnd: Date?,
        kinds: [String]? = nil,
        clock: BackgroundClock = .system,
        shouldStop: @escaping @Sendable () -> Bool,
        run: @escaping @Sendable (_ deadline: Date, _ kinds: [String]?) async throws -> WorkerRunResult
    ) async -> BackgroundRunSummary {
        var last: WorkerRunResult?
        var ran = 0
        while !shouldStop() {
            let now = clock.now()
            var deadline = now.addingTimeInterval(slice)
            if let budgetEnd { deadline = min(deadline, budgetEnd) }
            guard deadline.timeIntervalSince(now) >= minimumSlice else { break }
            let result: WorkerRunResult
            do {
                result = try await run(deadline, kinds)
            } catch {
                return BackgroundRunSummary(next: .retry, last: last, ran: ran)
            }
            last = result
            ran += result.ran
            let next = BackgroundPlanner.next(result, now: clock.now())
            if next != .again(0) { return BackgroundRunSummary(next: next, last: result, ran: ran) }
        }
        // Out of time or stopped while work was still eligible: the next window should come soon.
        return BackgroundRunSummary(next: last == nil || (last?.remaining ?? 0) > 0 ? .again(0) : .done, last: last,
                                    ran: ran)
    }

    /// A transfer the person started (Android's `runTransfer`): slices until the backlog is empty, waiting out idle
    /// gaps and conditions inside the run (≤ 5 min per wait) instead of ending. `onStep` sees every slice (the system
    /// progress UI shows what holds it back).
    public static func transfer(
        slice: TimeInterval = 60,
        maxRun: TimeInterval = 6 * 60 * 60,
        clock: BackgroundClock = .system,
        shouldStop: @escaping @Sendable () -> Bool,
        run: @escaping @Sendable (_ deadline: Date) async throws -> WorkerRunResult,
        onStep: @escaping @Sendable (WorkerRunResult, BackgroundTransferStep) async -> Void = { _, _ in }
    ) async -> BackgroundTransferOutcome {
        let endAt = clock.now().addingTimeInterval(maxRun)
        var stalled: TimeInterval = 0
        while clock.now() < endAt {
            if shouldStop() { return .stopped }
            let result: WorkerRunResult
            do {
                result = try await run(min(clock.now().addingTimeInterval(slice), endAt))
            } catch {
                return shouldStop() ? .stopped : .more
            }
            if shouldStop() { return .stopped }
            if result.ran > 0 { stalled = 0 }
            let step = BackgroundPlanner.transferStep(result, now: clock.now(), stalled: stalled)
            await onStep(result, step)
            switch step {
            case .drained: return .drained
            case .reschedule: return .more
            case .proceed: continue
            case let .wait(delay, _):
                // Wait in short steps so an expiration or `Pausar` ends the run at once.
                var waited: TimeInterval = 0
                while waited < delay {
                    if shouldStop() { return .stopped }
                    let chunk = min(1, delay - waited)
                    await clock.sleep(chunk)
                    waited += chunk
                }
                stalled += delay
            }
        }
        return .more
    }
}
