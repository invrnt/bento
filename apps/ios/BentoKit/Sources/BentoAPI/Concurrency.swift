import Foundation

/// A value behind a lock, for the few shared mutable states that are not actors (they are read synchronously).
public final class Locked<Value: Sendable>: @unchecked Sendable {
    private let lock = NSLock()
    private var value: Value

    public init(_ value: Value) {
        self.value = value
    }

    public func get() -> Value {
        lock.withLock { value }
    }

    public func set(_ newValue: Value) {
        lock.withLock { value = newValue }
    }

    @discardableResult
    public func update<T>(_ body: (inout Value) -> T) -> T {
        lock.withLock { body(&value) }
    }
}

/// Fan-out of values to any number of `AsyncStream` subscribers (each keeps the newest `buffer` values it has not
/// read yet). A subscriber that stops iterating is dropped.
public final class Broadcast<Element: Sendable>: Sendable {
    private let subscribers = Locked<[UUID: AsyncStream<Element>.Continuation]>([:])
    private let buffer: Int

    public init(buffer: Int = 16) {
        self.buffer = buffer
    }

    /// A new subscription: it sees what is sent from now on.
    public func stream() -> AsyncStream<Element> {
        let (stream, continuation) = AsyncStream.makeStream(of: Element.self, bufferingPolicy: .bufferingNewest(buffer))
        let id = UUID()
        subscribers.update { $0[id] = continuation }
        continuation.onTermination = { [weak self] _ in
            _ = self?.subscribers.update { $0.removeValue(forKey: id) }
        }
        return stream
    }

    public func send(_ value: Element) {
        for continuation in subscribers.get().values { continuation.yield(value) }
    }

    public var subscriberCount: Int { subscribers.get().count }
}
