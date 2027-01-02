import Foundation
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif

/// A response from `EngineAPIClient.open` whose headers were verified: the body arrives in `chunks` as the engine
/// sends it. It has its own session (the delegate delivers the bytes), invalidated when the body ends or `cancel()`.
public final class EngineStream: NSObject, URLSessionDataDelegate, @unchecked Sendable {
    public let chunks: AsyncThrowingStream<Data, Error>
    private let continuation: AsyncThrowingStream<Data, Error>.Continuation
    private let request: URLRequest
    private let configuration: URLSessionConfiguration
    private let lock = NSLock()
    private var session: URLSession?
    private var task: URLSessionDataTask?
    private var responseWaiter: CheckedContinuation<URLResponse, Error>?
    private var receivedResponse: HTTPURLResponse?
    private var cancelled = false

    init(request: URLRequest, configuration: URLSessionConfiguration) {
        self.request = request
        self.configuration = configuration
        (chunks, continuation) = AsyncThrowingStream.makeStream(of: Data.self, bufferingPolicy: .unbounded)
        super.init()
        continuation.onTermination = { [weak self] _ in self?.cancel() }
    }

    /// The verified response (status and headers); set before `EngineAPIClient.open` returns the stream.
    public var response: HTTPURLResponse {
        lock.withLock { receivedResponse }!
    }

    /// Reads the whole body (small error bodies, tests).
    public func readAll(limit: Int = 1 << 20) async throws -> Data {
        var data = Data()
        for try await chunk in chunks {
            data.append(chunk)
            if data.count >= limit { break }
        }
        return data
    }

    /// Safe from any thread; ends `chunks` with a `CancellationError`.
    public func cancel() {
        let (task, session, waiter): (URLSessionDataTask?, URLSession?, CheckedContinuation<URLResponse, Error>?) =
            lock.withLock {
                cancelled = true
                defer {
                    self.task = nil
                    self.session = nil
                    responseWaiter = nil
                }
                return (self.task, self.session, responseWaiter)
            }
        task?.cancel()
        session?.invalidateAndCancel()
        waiter?.resume(throwing: CancellationError())
        continuation.finish(throwing: CancellationError())
    }

    func start() async throws -> URLResponse {
        try await withCheckedThrowingContinuation { waiter in
            let session = URLSession(configuration: configuration, delegate: self, delegateQueue: nil)
            let task = session.dataTask(with: request)
            let proceed: Bool = lock.withLock {
                guard !cancelled else { return false }
                self.session = session
                self.task = task
                responseWaiter = waiter
                return true
            }
            guard proceed else {
                session.invalidateAndCancel()
                waiter.resume(throwing: CancellationError())
                return
            }
            task.resume()
        }
    }

    // The response is taken from the task when the first bytes (or the end) arrive, not from the
    // `didReceive response:completionHandler:` callback, whose completion handler is `@Sendable` in some SDKs and not
    // in others: a signature that does not match would never be called.
    private func deliverResponse(of task: URLSessionTask) {
        let waiter: CheckedContinuation<URLResponse, Error>? = lock.withLock {
            guard let waiter = responseWaiter, let http = task.response as? HTTPURLResponse else { return nil }
            receivedResponse = http
            responseWaiter = nil
            return waiter
        }
        if let waiter, let response = task.response { waiter.resume(returning: response) }
    }

    public func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive data: Data) {
        deliverResponse(of: dataTask)
        continuation.yield(data)
    }

    public func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        if error == nil { deliverResponse(of: task) }
        let waiter: CheckedContinuation<URLResponse, Error>? = lock.withLock {
            defer {
                responseWaiter = nil
                self.task = nil
                self.session = nil
            }
            return responseWaiter
        }
        session.finishTasksAndInvalidate()
        if let error {
            waiter?.resume(throwing: error)
            continuation.finish(throwing: error)
        } else {
            waiter?.resume(throwing: EngineAPIError.invalidResponse)
            continuation.finish()
        }
    }
}

/// Holds a task for a cancellation handler that may run before or after it exists.
final class TaskBox: @unchecked Sendable {
    private let lock = NSLock()
    private var task: URLSessionTask?
    private var cancelled = false

    func set(_ task: URLSessionTask) {
        let cancelNow: Bool = lock.withLock {
            self.task = task
            return cancelled
        }
        if cancelNow { task.cancel() }
    }

    func cancel() {
        let task: URLSessionTask? = lock.withLock {
            cancelled = true
            return self.task
        }
        task?.cancel()
    }
}
