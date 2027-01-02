import Foundation
import XCTest
@testable import BentoEngine

/// The pure background planning: Android's `RunPlannerTest` cases, the drain loops with a fake engine and clock, the
/// progress the system UI shows and the ETA.
final class BackgroundPlannerTests: XCTestCase {
    private let now = Date(timeIntervalSince1970: 1_700_000_000)

    private func result(_ reason: WorkerRunResult.StopReason, ran: Int = 0, remaining: Int = 0,
                        nextIn: TimeInterval? = nil, waiting: [String: Int] = [:]) -> WorkerRunResult {
        WorkerRunResult(ran: ran, remaining: remaining, nextEligibleAt: nextIn.map { now.addingTimeInterval($0) },
                        stoppedReason: reason, waiting: waiting)
    }

    // MARK: Engine report

    func testTheRawReportParsesLikeKotlin() {
        let parsed = WorkerRunResult(ran: 3, remaining: nil, nextEligibleAtEpochMs: 1_700_000_000_500,
                                     stoppedReason: "DEADLINE", waiting: ["wifi": 2])
        XCTAssertEqual(parsed.remaining, 0, "a missing count is zero")
        XCTAssertEqual(parsed.stoppedReason, .deadline)
        XCTAssertEqual(parsed.nextEligibleAt, Date(timeIntervalSince1970: 1_700_000_000.5))
        XCTAssertEqual(WorkerRunResult(ran: 0, remaining: 1, nextEligibleAtEpochMs: nil, stoppedReason: "later",
                                       waiting: [:]).stoppedReason, .error, "an unknown reason is an error")
    }

    // MARK: Next run (RunPlanner.next)

    func testNextRunFollowsTheStopReason() {
        XCTAssertEqual(BackgroundPlanner.next(result(.error, remaining: 5), now: now), .retry)
        XCTAssertEqual(BackgroundPlanner.next(result(.deadline, remaining: 5), now: now), .again(0))
        XCTAssertEqual(BackgroundPlanner.next(result(.deadline, remaining: 0), now: now), .done)
        XCTAssertEqual(BackgroundPlanner.next(result(.conditions, remaining: 5, waiting: ["wifi": 5]), now: now), .done)
        XCTAssertEqual(BackgroundPlanner.next(result(.idle, remaining: 0, nextIn: 60), now: now), .done)
        XCTAssertEqual(BackgroundPlanner.next(result(.idle, remaining: 2), now: now), .done)
    }

    func testIdleRunsAgainWhenTheNextJobIsDueClamped() {
        XCTAssertEqual(BackgroundPlanner.next(result(.idle, remaining: 2, nextIn: 120), now: now), .again(120))
        XCTAssertEqual(BackgroundPlanner.next(result(.idle, remaining: 2, nextIn: 1), now: now), .again(15))
        XCTAssertEqual(BackgroundPlanner.next(result(.idle, remaining: 2, nextIn: -30), now: now), .again(15))
        XCTAssertEqual(BackgroundPlanner.next(result(.idle, remaining: 2, nextIn: 48 * 3600), now: now),
                       .again(6 * 3600))
    }

    // MARK: Transfer step (RunPlanner.transferStep)

    func testTransferDrainsOnlyWhenNothingIsLeft() {
        XCTAssertEqual(BackgroundPlanner.transferStep(result(.idle), now: now, stalled: 0), .drained)
        XCTAssertEqual(BackgroundPlanner.transferStep(result(.deadline), now: now, stalled: 0), .drained)
        XCTAssertEqual(BackgroundPlanner.transferStep(result(.error), now: now, stalled: 0), .wait(30, reason: nil),
                       "an error with nothing counted is not a drained backlog")
        XCTAssertEqual(BackgroundPlanner.transferStep(result(.deadline, remaining: 4), now: now, stalled: 0), .proceed)
    }

    func testTransferWaitsOutIdleGapsAndConditions() {
        XCTAssertEqual(BackgroundPlanner.transferStep(result(.idle, remaining: 3, nextIn: 90), now: now, stalled: 0),
                       .wait(90, reason: nil))
        XCTAssertEqual(BackgroundPlanner.transferStep(result(.idle, remaining: 3, nextIn: 3600), now: now, stalled: 0),
                       .wait(300, reason: nil))
        XCTAssertEqual(BackgroundPlanner.transferStep(result(.idle, remaining: 3), now: now, stalled: 0),
                       .wait(30, reason: nil))
        XCTAssertEqual(
            BackgroundPlanner.transferStep(result(.conditions, remaining: 5, waiting: ["wifi": 4, "battery": 1]),
                                           now: now, stalled: 0),
            .wait(60, reason: "wifi")
        )
    }

    func testTransferEndsWhenOnlyAChargerCanHelpOrItStalls() {
        XCTAssertEqual(
            BackgroundPlanner.transferStep(result(.conditions, remaining: 2, waiting: ["charging": 2]),
                                           now: now, stalled: 0),
            .drained
        )
        XCTAssertEqual(
            BackgroundPlanner.transferStep(result(.conditions, remaining: 5, waiting: ["charging": 2]),
                                           now: now, stalled: 0),
            .wait(60, reason: "charging"), "uploads still wait behind the charging jobs"
        )
        XCTAssertEqual(BackgroundPlanner.transferStep(result(.idle, remaining: 3), now: now, stalled: 30 * 60),
                       .reschedule)
    }

    // MARK: Follow-up windows

    func testFollowUpAsksForTheNextWindows() {
        let again = BackgroundPlanner.followUp(after: .again(120), last: result(.idle, remaining: 1), now: now)
        XCTAssertEqual(again, BackgroundFollowUp(backupAt: now.addingTimeInterval(120), maintenanceAt: nil))
        XCTAssertEqual(BackgroundPlanner.followUp(after: .retry, last: nil, now: now).backupAt,
                       now.addingTimeInterval(15 * 60))
        XCTAssertEqual(BackgroundPlanner.followUp(after: .done, last: nil, now: now).backupAt,
                       now.addingTimeInterval(3600))
        let charging = BackgroundPlanner.followUp(after: .done,
                                                  last: result(.conditions, remaining: 3, waiting: ["charging": 3]),
                                                  now: now)
        XCTAssertEqual(charging.maintenanceAt, now, "work that waits for a charger asks for the charging window")
        XCTAssertEqual(BackgroundPlanner.followUp(after: .done, last: result(.idle, ran: 2), ran: 2, now: now)
            .maintenanceAt, now, "new backups may need playback copies")
    }

    func testMaintenanceFollowUp() {
        XCTAssertEqual(BackgroundPlanner.maintenanceFollowUp(after: .done, last: result(.idle), now: now),
                       now.addingTimeInterval(6 * 3600))
        XCTAssertEqual(
            BackgroundPlanner.maintenanceFollowUp(after: .done, last: result(.conditions, remaining: 1,
                                                                              waiting: ["charging": 1]), now: now),
            now
        )
        XCTAssertEqual(BackgroundPlanner.maintenanceFollowUp(after: .again(60), last: nil, now: now),
                       now.addingTimeInterval(60))
    }

    // MARK: Drain loops

    private final class FakeTime: @unchecked Sendable {
        private let lock = NSLock()
        private var current: Date
        private(set) var slept: TimeInterval = 0

        init(_ start: Date) { current = start }

        var now: Date { lock.withLock { current } }

        func advance(_ seconds: TimeInterval) {
            lock.withLock {
                current = current.addingTimeInterval(seconds)
                slept += seconds
            }
        }

        var clock: BackgroundClock {
            BackgroundClock(now: { self.now }, sleep: { self.advance($0) })
        }
    }

    /// Answers each slice with the next scripted result; records the deadlines it was given.
    private final class FakeEngine: @unchecked Sendable {
        private let lock = NSLock()
        private var script: [Result<WorkerRunResult, Error>]
        private(set) var deadlines: [Date] = []
        private let time: FakeTime
        private let sliceCost: TimeInterval

        init(_ script: [Result<WorkerRunResult, Error>], time: FakeTime, sliceCost: TimeInterval = 10) {
            self.script = script
            self.time = time
            self.sliceCost = sliceCost
        }

        var calls: Int { lock.withLock { deadlines.count } }

        func run(_ deadline: Date) throws -> WorkerRunResult {
            let next: Result<WorkerRunResult, Error> = lock.withLock {
                deadlines.append(deadline)
                return script.isEmpty ? .success(WorkerRunResult(ran: 0, remaining: 0, stoppedReason: .idle))
                    : script.removeFirst()
            }
            time.advance(sliceCost)
            return try next.get()
        }
    }

    private struct Boom: Error {}

    private final class Flag: @unchecked Sendable {
        private let lock = NSLock()
        private var value = false
        var isSet: Bool { lock.withLock { value } }
        func set() { lock.withLock { value = true } }
    }

    func testScheduledDrainSlicesWhileWorkIsEligible() async {
        let time = FakeTime(now)
        let engine = FakeEngine([
            .success(result(.deadline, ran: 4, remaining: 9)),
            .success(result(.deadline, ran: 3, remaining: 6)),
            .success(result(.idle, ran: 6, remaining: 2, nextIn: 600)),
        ], time: time)
        let summary = await BackgroundDrain.scheduled(slice: 60, budgetEnd: nil, clock: time.clock,
                                                      shouldStop: { false }, run: { deadline, _ in
                                                          try engine.run(deadline)
                                                      })
        XCTAssertEqual(engine.calls, 3)
        XCTAssertEqual(summary.ran, 13)
        XCTAssertEqual(summary.next, .again(600 - 30), "the next job is due 10 min after the first slice started")
        XCTAssertEqual(engine.deadlines.first, now.addingTimeInterval(60))
    }

    func testScheduledDrainRespectsTheBudgetAndFailures() async {
        let time = FakeTime(now)
        let budgeted = FakeEngine([.success(result(.deadline, ran: 1, remaining: 50)),
                                   .success(result(.deadline, ran: 1, remaining: 49))], time: time, sliceCost: 23)
        let summary = await BackgroundDrain.scheduled(slice: 60, budgetEnd: now.addingTimeInterval(25),
                                                      clock: time.clock, shouldStop: { false },
                                                      run: { deadline, _ in try budgeted.run(deadline) })
        XCTAssertEqual(budgeted.deadlines, [now.addingTimeInterval(25)], "the 2 s left are too short for a slice")
        XCTAssertEqual(summary.next, .again(0), "out of budget with work left: come back soon")

        let failing = FakeEngine([.failure(Boom())], time: time)
        let failed = await BackgroundDrain.scheduled(slice: 60, budgetEnd: nil, clock: time.clock,
                                                     shouldStop: { false },
                                                     run: { deadline, _ in try failing.run(deadline) })
        XCTAssertEqual(failed.next, .retry)
    }

    func testScheduledDrainStopsWhenExpired() async {
        let time = FakeTime(now)
        let stop = Flag()
        let engine = FakeEngine([.success(result(.deadline, ran: 1, remaining: 10))], time: time)
        let summary = await BackgroundDrain.scheduled(slice: 60, budgetEnd: nil, clock: time.clock,
                                                      shouldStop: { stop.isSet }, run: { deadline, _ in
                                                          defer { stop.set() }
                                                          return try engine.run(deadline)
                                                      })
        XCTAssertEqual(engine.calls, 1)
        XCTAssertEqual(summary.next, .again(0))
    }

    func testTransferWaitsInsideTheRunUntilDrained() async {
        let time = FakeTime(now)
        let engine = FakeEngine([
            .success(result(.deadline, ran: 5, remaining: 20)),
            .success(result(.conditions, ran: 0, remaining: 20, waiting: ["wifi": 20])),
            .success(result(.deadline, ran: 10, remaining: 10)),
            .success(result(.idle, ran: 10, remaining: 0)),
        ], time: time)
        let steps = StepLog()
        let outcome = await BackgroundDrain.transfer(slice: 60, clock: time.clock, shouldStop: { false },
                                                     run: { try engine.run($0) },
                                                     onStep: { _, step in steps.append(step) })
        XCTAssertEqual(outcome, .drained)
        XCTAssertEqual(steps.all, [.proceed, .wait(60, reason: "wifi"), .proceed, .drained])
        XCTAssertEqual(time.slept, 4 * 10 + 60)
    }

    func testTransferReschedulesWhenStalledAndStopsOnPause() async {
        let time = FakeTime(now)
        let stalled = FakeEngine(Array(repeating: .success(result(.idle, remaining: 3)), count: 100), time: time,
                                 sliceCost: 1)
        let outcome = await BackgroundDrain.transfer(slice: 60, clock: time.clock, shouldStop: { false },
                                                     run: { try stalled.run($0) })
        XCTAssertEqual(outcome, .more)
        XCTAssertEqual(stalled.calls, 61, "30 s waits until 30 min without a finished job, then one last look")

        let stop = Flag()
        let paused = FakeEngine([.success(result(.idle, remaining: 3))], time: time)
        let stopped = await BackgroundDrain.transfer(slice: 60, clock: time.clock, shouldStop: { stop.isSet },
                                                     run: { try paused.run($0) },
                                                     onStep: { _, _ in stop.set() })
        XCTAssertEqual(stopped, .stopped)
        XCTAssertEqual(paused.calls, 1)
    }

    private final class StepLog: @unchecked Sendable {
        private let lock = NSLock()
        private var steps: [BackgroundTransferStep] = []
        var all: [BackgroundTransferStep] { lock.withLock { steps } }
        func append(_ step: BackgroundTransferStep) { lock.withLock { steps.append(step) } }
    }

    // MARK: Progress and ETA

    func testProgressNeverGoesBackwards() {
        var tracker = BackgroundProgressTracker()
        XCTAssertEqual(tracker.record(remaining: 100, unit: .files, finished: false), 0)
        XCTAssertEqual(tracker.record(remaining: 60, unit: .files, finished: false), 0.4, accuracy: 0.0001)
        // More photos queued: the bar holds, then the rest is shared out from there.
        XCTAssertEqual(tracker.record(remaining: 200, unit: .files, finished: false), 0.4, accuracy: 0.0001)
        XCTAssertEqual(tracker.record(remaining: 100, unit: .files, finished: false), 0.7, accuracy: 0.0001)
        // The engine now knows the bytes: a new base, same point.
        XCTAssertEqual(tracker.record(remaining: 5_000, unit: .bytes, finished: false), 0.7, accuracy: 0.0001)
        XCTAssertEqual(tracker.record(remaining: 0, unit: .bytes, finished: false), 1, accuracy: 0.0001)
        XCTAssertEqual(tracker.record(remaining: 0, unit: .bytes, finished: true), 1)
        XCTAssertEqual(tracker.completedUnits, BackgroundProgressTracker.totalUnits)
    }

    func testProgressNeverClaimsDoneWithWorkLeft() {
        var tracker = BackgroundProgressTracker()
        tracker.record(remaining: 1_000_000, unit: .bytes, finished: false)
        XCTAssertLessThan(tracker.record(remaining: 1, unit: .bytes, finished: false), 1)
    }

    func testEtaNeedsAFullWindowOfMovement() {
        var eta = BackgroundEtaEstimator(window: 120)
        eta.record(now, bytesDone: 0)
        eta.record(now.addingTimeInterval(60), bytesDone: 600)
        XCTAssertNil(eta.seconds(remainingBytes: 1000, now: now.addingTimeInterval(60)))
        eta.record(now.addingTimeInterval(120), bytesDone: 1200)
        XCTAssertEqual(eta.seconds(remainingBytes: 1000, now: now.addingTimeInterval(120)), 100)
        // A small dip is skipped, a big fall starts over.
        eta.record(now.addingTimeInterval(125), bytesDone: 1100)
        XCTAssertEqual(eta.seconds(remainingBytes: 0, now: now.addingTimeInterval(125)), 0)
        eta.record(now.addingTimeInterval(130), bytesDone: 10)
        XCTAssertNil(eta.seconds(remainingBytes: 1000, now: now.addingTimeInterval(130)))
    }

    func testEtaFormatsLikeAndroid() {
        XCTAssertEqual(BackgroundEtaEstimator.format(0), "1 min")
        XCTAssertEqual(BackgroundEtaEstimator.format(61), "2 min")
        XCTAssertEqual(BackgroundEtaEstimator.format(3600), "1 h")
        XCTAssertEqual(BackgroundEtaEstimator.format(4800), "1 h 20 min")
    }

    func testContinuedIdentifiersMatchTheWildcard() {
        let id = BackgroundTaskIdentifiers.app.continued(UUID(uuidString: "00000000-0000-0000-0000-00000000ABCD")!)
        XCTAssertEqual(id, "dev.bento.app.continued.backup-00000000-0000-0000-0000-00000000abcd")
        XCTAssertTrue(id.hasPrefix(BackgroundTaskIdentifiers.app.continuedPrefix + "."))
    }
}
