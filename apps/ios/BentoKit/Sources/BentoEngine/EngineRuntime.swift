import BentoFFI
import Foundation

/// A failed engine entrypoint. `reason` never holds secrets (the engine reduces errors to codes and classes).
public struct EngineCallError: Error, Equatable, CustomStringConvertible {
    public enum Kind: String, Sendable { case config, state, runtime }
    public let kind: Kind
    public let reason: String

    public var description: String { "Engine\(kind.rawValue.capitalized)Error: \(reason)" }

    init(_ error: BentoFFI.EngineError) {
        switch error {
        case let .Config(reason): self.init(kind: .config, reason: reason)
        case let .State(reason): self.init(kind: .state, reason: reason)
        case let .Runtime(reason): self.init(kind: .runtime, reason: reason)
        }
    }

    public init(kind: Kind, reason: String) {
        self.kind = kind
        self.reason = reason
    }
}

public enum EngineWorkerMode: Sendable { case full, drain }

/// The engine's entrypoints (`bento-ffi/src/engine.rs`). Every call blocks; `BentoEngine` runs them off the main
/// thread. Tests replace it with a fake.
public protocol EngineRuntime: Sendable {
    func warmUp() -> String
    func configure(_ configuration: EngineConfiguration, wrappingKey: Data, bridges: HostBridgeSet) throws
    func migrate() throws
    func startWorker(_ mode: EngineWorkerMode) throws
    func startAPI(_ credentials: ApiCredentials) throws -> Int
    /// Drains eligible jobs (`kinds` nil = all) until `deadline` or none is eligible (`run_worker_until`).
    func runWorker(until deadline: Date, kinds: [String]?) throws -> WorkerRunResult
    func stop(timeout: TimeInterval)
    @discardableResult func onEvent(kind: String, payloadJSON: String) -> Bool
}

/// The real engine: the generated uniffi functions over the static `libbento_ffi.a`.
public struct RustEngineRuntime: EngineRuntime {
    public init() {}

    public func warmUp() -> String { BentoFFI.warmUp() }

    public func configure(_ configuration: EngineConfiguration, wrappingKey: Data, bridges: HostBridgeSet) throws {
        try call { _ = try BentoFFI.configure(config: configuration.ffi, wrappingKey: wrappingKey,
                                              bridges: bridges.ffi) }
    }

    public func migrate() throws { try call { _ = try BentoFFI.migrate() } }

    public func startWorker(_ mode: EngineWorkerMode) throws {
        try call { _ = try BentoFFI.startWorker(mode: mode == .full ? .full : .drain) }
    }

    public func startAPI(_ credentials: ApiCredentials) throws -> Int {
        try call { Int(try BentoFFI.startApi(apiToken: credentials.token, serverKey: credentials.serverKey)) }
    }

    public func runWorker(until deadline: Date, kinds: [String]?) throws -> WorkerRunResult {
        let millis = Int64(deadline.timeIntervalSince1970 * 1000)
        let report = try call { try BentoFFI.runWorkerUntil(deadlineEpochMs: millis, kinds: kinds) }
        return WorkerRunResult(
            ran: Int(report.ran),
            remaining: report.remaining.map { Int($0) },
            nextEligibleAtEpochMs: report.nextEligibleAt,
            stoppedReason: report.stoppedReason,
            waiting: report.waiting.mapValues { Int($0) }
        )
    }

    public func stop(timeout: TimeInterval) { _ = BentoFFI.stop(timeoutMs: Int64(timeout * 1000)) }

    public func onEvent(kind: String, payloadJSON: String) -> Bool {
        BentoFFI.onEvent(kind: kind, payloadJson: payloadJSON)
    }

    private func call<T>(_ body: () throws -> T) throws -> T {
        do {
            return try body()
        } catch let error as BentoFFI.EngineError {
            throw EngineCallError(error)
        }
    }
}
