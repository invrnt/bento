import Foundation
import Observation

/// Where the running loopback API answers, with the credentials of this start.
public struct EngineEndpoint: Sendable, Equatable {
    public let port: Int
    public let credentials: ApiCredentials

    public var baseURL: URL { URL(string: "http://127.0.0.1:\(port)")! }
}

public enum EngineState: Sendable, Equatable {
    case stopped
    case starting
    case ready(EngineEndpoint)
    case degraded(EngineDegradedReason)
}

public enum EngineDegradedReason: Sendable, Equatable {
    /// The engine's data is here but the Keychain key that opens it is gone: reset this phone.
    case keyLost
    /// A start step failed; `reason` is the engine's class and code, never a secret.
    case failed(String)
}

/// Owns the embedded engine's lifecycle in the app process (`architecture/ios-runtime.md` §3): warm up → configure →
/// migrate → worker → API with fresh credentials → `ready`. UI code reads `state` and talks HTTP through
/// `EngineAPIClient`; it never calls the engine functions itself.
@MainActor
@Observable
public final class BentoEngine {
    public private(set) var state: EngineState = .stopped
    /// Milliseconds the last start took, for the startup trace.
    public private(set) var lastStartMilliseconds: Double?

    public let configuration: EngineConfiguration
    @ObservationIgnored private let runtime: EngineRuntime
    @ObservationIgnored private let keyStore: WrappingKeyStore
    @ObservationIgnored public let bridges: HostBridgeSet
    @ObservationIgnored private var startTask: Task<Void, Never>?
    @ObservationIgnored private var readyWaiters: [CheckedContinuation<EngineEndpoint, Error>] = []

    public init(
        configuration: EngineConfiguration,
        runtime: EngineRuntime = RustEngineRuntime(),
        keyStore: WrappingKeyStore = KeychainWrappingKeyStore(),
        bridges: HostBridgeSet = HostBridgeSet()
    ) {
        self.configuration = configuration
        self.runtime = runtime
        self.keyStore = keyStore
        self.bridges = bridges
    }

    public var endpoint: EngineEndpoint? {
        if case let .ready(endpoint) = state { endpoint } else { nil }
    }

    /// Starts the engine once; later calls while it starts or runs do nothing.
    public func start() {
        switch state {
        case .starting, .ready: return
        case .stopped, .degraded: break
        }
        state = .starting
        let runtime = runtime
        let keyStore = keyStore
        let configuration = configuration
        let bridges = bridges
        startTask = Task {
            let started = Date()
            let result = await Task.detached(priority: .userInitiated) { () -> Result<EngineEndpoint, Error> in
                Result {
                    _ = runtime.warmUp()
                    try FileManager.default.createDirectory(at: configuration.noBackupDirectory,
                                                            withIntermediateDirectories: true)
                    try FileManager.default.createDirectory(at: configuration.cacheDirectory,
                                                            withIntermediateDirectories: true)
                    let key = try WrappingKey.resolve(store: keyStore, dataDirectory: configuration.dataDirectory)
                    try runtime.configure(configuration, wrappingKey: key, bridges: bridges)
                    try runtime.migrate()
                    try runtime.startWorker(.full)
                    let credentials = ApiCredentials.random()
                    let port = try runtime.startAPI(credentials)
                    return EngineEndpoint(port: port, credentials: credentials)
                }
            }.value
            lastStartMilliseconds = Date().timeIntervalSince(started) * 1000
            switch result {
            case let .success(endpoint): becomeReady(endpoint)
            case let .failure(error): fail(error)
            }
        }
    }

    /// The endpoint once the engine is ready (waits while it starts).
    public func ready() async throws -> EngineEndpoint {
        switch state {
        case let .ready(endpoint): return endpoint
        case let .degraded(reason): throw EngineUnavailable(reason: reason)
        case .stopped: start()
        case .starting: break
        }
        return try await withCheckedThrowingContinuation { readyWaiters.append($0) }
    }

    /// A response on `port` failed the server proof: leave `ready` at once and restart the API with new credentials
    /// (`architecture/android-runtime.md` §2.1).
    public func reportUnverifiedServer(port: Int) {
        guard case let .ready(endpoint) = state, endpoint.port == port else { return }
        state = .starting
        let runtime = runtime
        Task {
            let result = await Task.detached { () -> Result<EngineEndpoint, Error> in
                Result {
                    let credentials = ApiCredentials.random()
                    return EngineEndpoint(port: try runtime.startAPI(credentials), credentials: credentials)
                }
            }.value
            switch result {
            case let .success(endpoint): becomeReady(endpoint)
            case let .failure(error): fail(error)
            }
        }
    }

    /// Stops the API and worker (the library stays loaded).
    public func stop(timeout: TimeInterval = 10) async {
        state = .stopped
        let runtime = runtime
        await Task.detached { runtime.stop(timeout: timeout) }.value
    }

    /// Notifications from the app to the engine (`media_changed`, `conditions`, `access_changed`, `low_memory`).
    nonisolated public func send(event kind: String, payloadJSON: String = "{}") {
        _ = runtime.onEvent(kind: kind, payloadJSON: payloadJSON)
    }

    /// One bounded background run (`architecture/ios-runtime.md` §6): waits for `ready`, then drains eligible jobs
    /// (`kinds` nil = all) until `deadline` off the main thread. The engine stops at the next safe step boundary.
    public func runWorker(until deadline: Date, kinds: [String]? = nil) async throws -> WorkerRunResult {
        _ = try await ready()
        let runtime = runtime
        return try await Task.detached(priority: .utility) {
            try runtime.runWorker(until: deadline, kinds: kinds)
        }.value
    }

    private func becomeReady(_ endpoint: EngineEndpoint) {
        state = .ready(endpoint)
        let waiters = readyWaiters
        readyWaiters.removeAll()
        waiters.forEach { $0.resume(returning: endpoint) }
    }

    private func fail(_ error: Error) {
        let reason: EngineDegradedReason = switch error {
        case WrappingKeyError.keyLost: .keyLost
        case let error as EngineCallError: .failed(error.description)
        case let error as WrappingKeyError: .failed("WrappingKeyError: \(error)")
        default: .failed(String(describing: type(of: error)))
        }
        state = .degraded(reason)
        let waiters = readyWaiters
        readyWaiters.removeAll()
        waiters.forEach { $0.resume(throwing: EngineUnavailable(reason: reason)) }
    }
}

public struct EngineUnavailable: Error, Equatable {
    public let reason: EngineDegradedReason
}
