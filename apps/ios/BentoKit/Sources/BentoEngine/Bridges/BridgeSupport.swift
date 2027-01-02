import BentoFFI
import Foundation

/// The error codes the engine keeps from a bridge failure (`architecture/android-runtime.md` §5.1). Any other code
/// becomes `io` on the engine side.
enum BridgeCode {
    static let unsupported = "unsupported"
    static let notFound = "not_found"
    static let permissionDenied = "permission_denied"
    static let io = "io"
    static let cancelled = "cancelled"
    static let transcodeUnsupported = "transcode_unsupported"
}

/// Runs one bridge call and maps unexpected Swift errors to bridge codes, the way Kotlin's `bridgeCall` does. Bridge
/// failures pass through; nothing of an error's message reaches the engine.
func bridgeCall<T>(_ body: () throws -> T) throws -> T {
    do {
        return try body()
    } catch let failure as BentoFFI.HostBridgeError {
        throw failure
    } catch is CancellationError {
        throw BridgeFailure.error(BridgeCode.cancelled)
    } catch let error as CocoaError {
        switch error.code {
        case .fileNoSuchFile, .fileReadNoSuchFile:
            throw BridgeFailure.error(BridgeCode.notFound)
        case .fileReadNoPermission, .fileWriteNoPermission:
            throw BridgeFailure.error(BridgeCode.permissionDenied)
        case .fileReadUnsupportedScheme, .fileReadCorruptFile, .fileReadUnknownStringEncoding:
            throw BridgeFailure.error(BridgeCode.unsupported)
        default:
            throw BridgeFailure.error(BridgeCode.io)
        }
    } catch {
        throw BridgeFailure.error(BridgeCode.io)
    }
}

/// The bridge code of a POSIX `errno` after a failed `open`.
func bridgeCode(errno value: Int32) -> String {
    switch value {
    case ENOENT, ENOTDIR: BridgeCode.notFound
    case EACCES, EPERM: BridgeCode.permissionDenied
    default: BridgeCode.io
    }
}

/// A bridge `source` argument: an absolute path or `fd:<n>`, a descriptor the caller owns (never closed here).
enum BridgeSource: Equatable {
    case path(URL)
    case descriptor(Int32)

    static func parse(_ text: String) throws -> BridgeSource {
        if text.hasPrefix("fd:") {
            guard let fd = Int32(text.dropFirst(3)), fd >= 0 else { throw BridgeFailure.error(BridgeCode.unsupported) }
            return .descriptor(fd)
        }
        guard text.hasPrefix("/") else { throw BridgeFailure.error(BridgeCode.unsupported) }
        return .path(URL(fileURLWithPath: text))
    }

    /// Fails with `not_found` or `permission_denied` before a decoder reports a vaguer error.
    func checkReadable() throws {
        switch self {
        case let .path(url):
            guard FileManager.default.fileExists(atPath: url.path) else {
                throw BridgeFailure.error(BridgeCode.notFound)
            }
            guard access(url.path, R_OK) == 0 else { throw BridgeFailure.error(BridgeCode.permissionDenied) }
        case let .descriptor(fd):
            var info = stat()
            guard fstat(fd, &info) == 0 else { throw BridgeFailure.error(BridgeCode.notFound) }
        }
    }

    /// The whole content (images and PDFs are decoded from memory when they come as a descriptor). Reads with
    /// `pread` from the start, so the caller's file offset is left alone.
    func readData() throws -> Data {
        switch self {
        case let .path(url):
            try checkReadable()
            return try Data(contentsOf: url, options: .mappedIfSafe)
        case let .descriptor(fd):
            var data = Data()
            var buffer = [UInt8](repeating: 0, count: 1 << 20)
            var offset: off_t = 0
            while true {
                let read = buffer.withUnsafeMutableBytes { pread(fd, $0.baseAddress, $0.count, offset) }
                if read < 0 { throw BridgeFailure.error(bridgeCode(errno: errno)) }
                if read == 0 { break }
                data.append(buffer, count: read)
                offset += off_t(read)
            }
            return data
        }
    }

    /// A file URL for APIs that only open URLs (AVFoundation): the path itself, or a private copy of the descriptor's
    /// content in `scratch` that is removed when `body` returns.
    func withFileURL<T>(scratch: URL, pathExtension: String, _ body: (URL) throws -> T) throws -> T {
        switch self {
        case let .path(url):
            try checkReadable()
            return try body(url)
        case .descriptor:
            try FileManager.default.createDirectory(at: scratch, withIntermediateDirectories: true)
            let copy = scratch.appendingPathComponent(UUID().uuidString).appendingPathExtension(pathExtension)
            try readData().write(to: copy)
            defer { try? FileManager.default.removeItem(at: copy) }
            return try body(copy)
        }
    }
}

/// Holds a non-`Sendable` value handed between the engine thread and an Apple callback that runs elsewhere. Every
/// use is sequenced by a semaphore, so no two threads touch the value at once.
final class Unchecked<Value>: @unchecked Sendable {
    let value: Value
    init(_ value: Value) { self.value = value }
}

/// The result of work finished on another thread, read after a semaphore says it is there.
final class ResultBox<Value>: @unchecked Sendable {
    private let lock = NSLock()
    private var result: Result<Value, Error>?

    func set(_ value: Result<Value, Error>) { lock.withLock { if result == nil { result = value } } }

    func get() -> Result<Value, Error>? { lock.withLock { result } }
}

/// A flag set from one thread and read from others.
final class AtomicFlag: @unchecked Sendable {
    private let lock = NSLock()
    private var value = false

    var isSet: Bool { lock.withLock { value } }

    func set() { lock.withLock { value = true } }
}

/// Bridge calls are synchronous and run on engine threads (tokio blocking threads, never the main thread); Apple's
/// newer APIs are `async`. `wait` runs `body` as a detached task and blocks the calling thread until it ends or
/// `timeout` passes, then cancels it and fails with `cancelled`.
enum Blocking {
    static func wait<T: Sendable>(
        timeout: TimeInterval,
        _ body: @escaping @Sendable () async throws -> T
    ) throws -> T {
        let box = ResultBox<T>()
        let done = DispatchSemaphore(value: 0)
        let task = Task.detached(priority: .utility) {
            do {
                box.set(.success(try await body()))
            } catch {
                box.set(.failure(error))
            }
            done.signal()
        }
        guard done.wait(timeout: .now() + max(0.001, timeout)) == .success else {
            task.cancel()
            throw BridgeFailure.error(BridgeCode.cancelled)
        }
        switch box.get() {
        case let .success(value): return value
        case let .failure(error): throw error
        case nil: throw BridgeFailure.error(BridgeCode.io)
        }
    }
}

extension BridgeJSON {
    /// `NSNull` for a missing value: bridge JSON spells absent fields as explicit nulls, like Kotlin's encoder.
    static func value(_ value: Any?) -> Any { value ?? NSNull() }

    static func decode(_ text: String) -> Any? {
        try? JSONSerialization.jsonObject(with: Data(text.utf8), options: [.fragmentsAllowed])
    }
}

/// Replaces `destination` with `temporary` in one step (`rename(2)`), so readers never see a half-written file.
func replaceFile(_ destination: URL, with temporary: URL) throws {
    guard rename(temporary.path, destination.path) == 0 else {
        let code = bridgeCode(errno: errno)
        try? FileManager.default.removeItem(at: temporary)
        throw BridgeFailure.error(code)
    }
}

/// The hidden sibling an output is written to before it replaces the output.
func temporarySibling(of output: URL, suffix: String = "tmp") -> URL {
    output.deletingLastPathComponent().appendingPathComponent(".\(output.lastPathComponent).\(suffix)")
}

/// An absolute output path the engine asked the bridge to write.
func outputURL(_ path: String) throws -> URL {
    guard path.hasPrefix("/") else { throw BridgeFailure.error(BridgeCode.unsupported) }
    let url = URL(fileURLWithPath: path)
    try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
    return url
}

extension BridgeFailure {
    /// The bridge code `error` carries, if it is a bridge failure.
    static func code(of error: Error) -> String? {
        guard let failure = error as? BentoFFI.HostBridgeError, case let .Failed(code, _) = failure else { return nil }
        return code
    }
}
