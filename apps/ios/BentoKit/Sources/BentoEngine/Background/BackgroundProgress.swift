import Foundation

/// What the app says about a running backup for the system progress UI (`BGContinuedProcessingTask`, iOS 26). The
/// app builds it from the same HTTP status the Fotos banner polls, with its own localized strings.
public struct BackgroundTransferStatus: Sendable, Equatable {
    public enum Unit: Sendable, Equatable { case bytes, files }

    public var title: String
    public var subtitle: String
    /// Work left, in `unit`: bytes when the engine knows the batch size, else files.
    public var remaining: Double
    public var unit: Unit
    /// Nothing is left to back up.
    public var finished: Bool

    public init(title: String, subtitle: String, remaining: Double, unit: Unit, finished: Bool) {
        self.title = title
        self.subtitle = subtitle
        self.remaining = remaining
        self.unit = unit
        self.finished = finished
    }
}

/// Turns "work left" samples into a progress fraction that never goes backwards (the system may cancel a task that
/// looks stuck, and a bar that jumps back reads as broken). New work (more photos queued) or a change of unit re-bases
/// the rest of the bar from where it stands.
public struct BackgroundProgressTracker: Sendable, Equatable {
    public static let totalUnits: Int64 = 1000

    private var floor: Double = 0
    private var base: Double?
    private var unit: BackgroundTransferStatus.Unit?
    public private(set) var fraction: Double = 0

    public init() {}

    public var completedUnits: Int64 {
        Int64((fraction * Double(Self.totalUnits)).rounded(.down))
    }

    /// Records a sample; returns the new fraction in 0…1.
    @discardableResult
    public mutating func record(remaining: Double, unit: BackgroundTransferStatus.Unit, finished: Bool) -> Double {
        if finished {
            fraction = 1
            return fraction
        }
        let left = max(0, remaining)
        if let base, self.unit == unit, left <= base {
            fraction = max(fraction, floor + (1 - floor) * (base > 0 ? 1 - left / base : 1))
        } else {
            floor = fraction
            base = left
            self.unit = unit
        }
        // Never claim done while work is left.
        if left > 0 { fraction = min(fraction, 0.999) }
        return fraction
    }
}

/// Remaining-time estimate from a rolling window of `(time, bytes done)` samples (Android's `EtaEstimator`). No
/// estimate until the window holds `window` of data, or while nothing moves.
public struct BackgroundEtaEstimator: Sendable, Equatable {
    public static let defaultWindow: TimeInterval = 2 * 60
    static let dipTolerance = 0.25

    private struct Sample: Sendable, Equatable {
        var at: Date
        var bytes: Int
    }

    private let window: TimeInterval
    private var samples: [Sample] = []
    private var firstAt: Date?

    public init(window: TimeInterval = BackgroundEtaEstimator.defaultWindow) {
        self.window = window
    }

    public mutating func record(_ now: Date, bytesDone: Int) {
        if let last = samples.last {
            // A clock jump back or a new transfer (the counter fell far back) starts over; a small dip (bytes in
            // flight handed over to the confirmed count) is skipped.
            if now < last.at || Double(bytesDone) < Double(last.bytes) * (1 - Self.dipTolerance) {
                reset()
            } else if bytesDone < last.bytes {
                return
            }
        }
        if firstAt == nil { firstAt = now }
        samples.append(Sample(at: now, bytes: bytesDone))
        prune(now)
    }

    public mutating func seconds(remainingBytes: Int, now: Date) -> TimeInterval? {
        guard let firstAt, now.timeIntervalSince(firstAt) >= window, samples.count >= 2 else { return nil }
        prune(now)
        guard let oldest = samples.first, let newest = samples.last else { return nil }
        let span = now.timeIntervalSince(oldest.at)
        let moved = newest.bytes - oldest.bytes
        guard span > 0, moved > 0 else { return nil }
        if remainingBytes <= 0 { return 0 }
        return (Double(remainingBytes) * span / Double(moved)).rounded(.up)
    }

    public mutating func reset() {
        samples.removeAll()
        firstAt = nil
    }

    /// Keeps one sample at or before the window start so the window always spans `window`.
    private mutating func prune(_ now: Date) {
        let cutoff = now.addingTimeInterval(-window)
        while samples.count >= 2, samples[1].at <= cutoff { samples.removeFirst() }
    }

    /// Compact duration: "3 min", "1 h 20 min", "2 h" (minutes rounded up, at least 1 min), as on Android.
    public static func format(_ seconds: TimeInterval) -> String {
        let minutes = max(1, (Int(max(0, seconds).rounded(.up)) + 59) / 60)
        let hours = minutes / 60
        let rest = minutes % 60
        if hours == 0 { return "\(rest) min" }
        if rest == 0 { return "\(hours) h" }
        return "\(hours) h \(rest) min"
    }
}
