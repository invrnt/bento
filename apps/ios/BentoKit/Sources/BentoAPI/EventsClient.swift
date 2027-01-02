import Foundation
import BentoEngine

/// One server-sent event.
public struct ServerEvent: Sendable, Hashable {
    public let event: String
    public let data: String
    public let id: String?

    public init(event: String, data: String, id: String? = nil) {
        self.event = event
        self.data = data
        self.id = id
    }

    /// The topics a `ready`/`change` event names (`{"topics": [...]}`); nil when its data is unreadable.
    public var topics: [String]? {
        guard let json = try? APICoding.decoder.decode(JSONValue.self, from: Data(data.utf8)) else { return nil }
        return json["topics"]?.arrayValue?.compactMap(\.stringValue)
    }
}

/// Incremental `text/event-stream` parser (WHATWG rules: `event:`, `data:` joined by newlines, `id:`, `retry:`, a
/// blank line dispatches, `:` lines are comments).
public struct SSEParser: Sendable {
    private var event: String?
    private var data = ""
    private var hasData = false
    private var id: String?
    private var pending = Data()
    /// The last `retry:` the server sent (reconnection delay in milliseconds).
    public private(set) var retryMilliseconds: Int?

    public init() {}

    /// Feeds one line without its terminator; returns an event when the line dispatches one.
    public mutating func line(_ raw: String) -> ServerEvent? {
        if raw.isEmpty { return dispatch() }
        if raw.hasPrefix(":") { return nil }
        let field: Substring
        var value: Substring
        if let colon = raw.firstIndex(of: ":") {
            field = raw[..<colon]
            value = raw[raw.index(after: colon)...]
            if value.hasPrefix(" ") { value = value.dropFirst() }
        } else {
            field = raw[...]
            value = ""
        }
        switch field {
        case "event": event = String(value)
        case "data":
            if hasData { data += "\n" }
            data += value
            hasData = true
        case "id": if !value.contains("\0") { id = String(value) }
        case "retry": if let retry = Int(value), retry >= 0 { retryMilliseconds = retry }
        default: break
        }
        return nil
    }

    /// Feeds raw bytes (any chunking); returns the events they complete. Lines end in LF, CRLF or CR.
    public mutating func feed(_ bytes: Data) -> [ServerEvent] {
        pending.append(bytes)
        var events: [ServerEvent] = []
        while let end = pending.firstIndex(where: { $0 == 0x0A || $0 == 0x0D }) {
            // A CR at the very end may be the first half of a CRLF: wait for the next chunk.
            if pending[end] == 0x0D, end == pending.index(before: pending.endIndex) { break }
            let line = String(decoding: pending[pending.startIndex..<end], as: UTF8.self)
            var next = pending.index(after: end)
            if pending[end] == 0x0D, next < pending.endIndex, pending[next] == 0x0A {
                next = pending.index(after: next)
            }
            pending = Data(pending[next...])
            if let event = self.line(line) { events.append(event) }
        }
        return events
    }

    private mutating func dispatch() -> ServerEvent? {
        defer {
            event = nil
            data = ""
            hasData = false
        }
        return hasData ? ServerEvent(event: event ?? "message", data: data, id: id) : nil
    }
}

/// Reconnection delays: the server's `retry:` hint first, then doubling up to `max`.
public struct Backoff: Sendable, Hashable {
    public var initial: Duration
    public var max: Duration

    public init(initial: Duration = .seconds(1), max: Duration = .seconds(30)) {
        self.initial = initial
        self.max = max
    }

    public func delay(failures: Int, serverRetryMilliseconds: Int?) -> Duration {
        let base = serverRetryMilliseconds.map { Duration.milliseconds($0) } ?? initial
        if failures <= 1 { return base }
        let factor = 1 << Swift.min(failures - 1, 10)
        return Swift.min(base * factor, max)
    }
}

/// Follows `GET /api/events` (`api/android-endpoints.md` §11 Events), Android's `EventsClient`: `change` events name
/// the topics that moved. A dropped stream reconnects with `Backoff`; after `maxFailures` attempts in a row that never
/// reached `ready`, it polls `/api/jobs` + `/api/sync/status` for `pollFallback` (emitting `changed` when either
/// moves) and then tries the stream again. Nothing is replayed after a reconnect, so a stream that comes back emits one
/// `change` for every topic. The stream goes through `EngineAPIClient.open`: bearer token, nonce, server proof.
public struct EventsClient: Sendable {
    public static let streamPath = "/api/events"
    public static let ready = "ready"
    public static let change = "change"
    /// Emitted by polling: something moved, topic unknown.
    public static let changed = "changed"
    public static let allTopics = ["library", "jobs", "imports", "sync", "spaces"]

    private let client: EngineAPIClient
    private let streamPath: String?
    private let backoff: Backoff
    private let maxFailures: Int
    private let pollInterval: Duration
    private let pollFallback: Duration
    /// The engine pings every 15 s while idle; silence for longer than this means the stream is dead.
    private let idleTimeout: TimeInterval

    public init(
        client: EngineAPIClient,
        streamPath: String? = EventsClient.streamPath,
        backoff: Backoff = Backoff(),
        maxFailures: Int = 3,
        pollInterval: Duration = .seconds(5),
        pollFallback: Duration = .seconds(60),
        idleTimeout: TimeInterval = 45
    ) {
        self.client = client
        self.streamPath = streamPath
        self.backoff = backoff
        self.maxFailures = maxFailures
        self.pollInterval = pollInterval
        self.pollFallback = pollFallback
        self.idleTimeout = idleTimeout
    }

    /// Events until the consumer stops iterating (which closes the connection).
    public func events() -> AsyncStream<ServerEvent> {
        AsyncStream(bufferingPolicy: .bufferingNewest(64)) { continuation in
            let task = Task { await run(continuation) }
            continuation.onTermination = { _ in task.cancel() }
        }
    }

    private func run(_ output: AsyncStream<ServerEvent>.Continuation) async {
        defer { output.finish() }
        guard let path = streamPath else {
            await poll(output, until: nil)
            return
        }
        var failures = 0
        var connectedBefore = false
        var serverRetry: Int?
        while !Task.isCancelled {
            var parser = SSEParser()
            let reachedReady = await connect(path, parser: &parser, replayAll: connectedBefore, output: output)
            serverRetry = parser.retryMilliseconds ?? serverRetry
            if Task.isCancelled { return }
            if reachedReady {
                connectedBefore = true
                failures = 0
                // A clean close (max_seconds) or a dropped stream: reconnect after the server's hint.
                try? await Task.sleep(for: serverRetry.map { .milliseconds($0) } ?? backoff.initial)
                continue
            }
            failures += 1
            if failures >= maxFailures {
                await poll(output, until: pollFallback)
                failures = 0
                connectedBefore = true
            } else {
                try? await Task.sleep(for: backoff.delay(failures: failures, serverRetryMilliseconds: serverRetry))
            }
        }
    }

    /// One stream connection; true once the server said `ready`.
    private func connect(
        _ path: String,
        parser: inout SSEParser,
        replayAll: Bool,
        output: AsyncStream<ServerEvent>.Continuation
    ) async -> Bool {
        var ready = false
        do {
            let stream = try await client.open(path: path, headers: ["Accept": "text/event-stream"],
                                               timeout: idleTimeout)
            defer { stream.cancel() }
            guard (200..<300).contains(stream.response.statusCode) else { return false }
            for try await chunk in stream.chunks {
                for event in parser.feed(chunk) {
                    if event.event == Self.ready {
                        ready = true
                        if replayAll {
                            output.yield(ServerEvent(event: Self.change, data: Self.allTopicsJSON))
                        }
                    }
                    output.yield(event)
                }
            }
        } catch {
            return ready
        }
        return ready
    }

    /// Fingerprint polling; forever when `until` is nil.
    private func poll(_ output: AsyncStream<ServerEvent>.Continuation, until: Duration?) async {
        let clock = ContinuousClock()
        let deadline = until.map { clock.now + $0 }
        var last: Int?
        while !Task.isCancelled {
            if let deadline, clock.now >= deadline { return }
            if let jobs = try? await client.send(method: "GET", path: "/api/jobs?limit=20"),
               let sync = try? await client.send(method: "GET", path: "/api/sync/status"),
               (200..<300).contains(jobs.1.statusCode), (200..<300).contains(sync.1.statusCode) {
                var hasher = Hasher()
                hasher.combine(jobs.0)
                hasher.combine(sync.0)
                let fingerprint = hasher.finalize()
                if let last, last != fingerprint {
                    output.yield(ServerEvent(event: Self.changed, data: String(fingerprint)))
                }
                last = fingerprint
            }
            try? await Task.sleep(for: pollInterval)
        }
    }

    static let allTopicsJSON = "{\"topics\":[\(allTopics.map { "\"\($0)\"" }.joined(separator: ","))]}"
}
