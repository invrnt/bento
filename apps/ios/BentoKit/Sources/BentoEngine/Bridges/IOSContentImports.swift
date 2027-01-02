import BentoFFI
import Foundation
import UniformTypeIdentifiers

/// Bridge `content_imports` (`api/android-endpoints.md` §4, the Swift twin of Kotlin's `ContentImportRegistry`).
///
/// - Imports: the app opens a file it received (share extension, document picker, Files drag) while it still holds
///   access to it — security-scoped URLs included — and registers the descriptor under a one-time handle for
///   `POST /api/android/imports`. The engine reads the description, adopts the descriptor once and closes it.
///   Unclaimed handles are closed after `ttl`.
/// - Documents (Google Takeout zips): `grantDocument` keeps a bookmark of a picked file and names it with a
///   `content://dev.bento.documents/<id>` URI (the engine accepts only `content://` document URIs); `openDocument`
///   resolves the bookmark and returns a new read-only descriptor each time. Unknown ids are `permission_denied`,
///   so the engine cannot open arbitrary files; a document that is gone is `not_found`.
public final class IOSContentImports: BentoFFI.ContentImports, @unchecked Sendable {
    public static let documentURIPrefix = "content://dev.bento.documents/"
    public static let defaultTTL: TimeInterval = 10 * 60

    private struct Entry {
        var fd: Int32
        var description: [String: Any]
        var registeredAt: Date
    }

    private let lock = NSLock()
    private let ttl: TimeInterval
    private let clock: @Sendable () -> Date
    private let grantsURL: URL
    private var nextHandle: Int64 = 1
    private var entries: [Int64: Entry] = [:]
    private var grants: [String: Data]?

    /// `stateDirectory` keeps the document bookmarks (`Application Support/Bento/host`).
    public init(stateDirectory: URL, ttl: TimeInterval = IOSContentImports.defaultTTL,
                clock: @escaping @Sendable () -> Date = { Date() }) {
        grantsURL = stateDirectory.appendingPathComponent("document-grants.json")
        self.ttl = ttl
        self.clock = clock
    }

    deinit { entries.values.forEach { _ = Darwin.close($0.fd) } }

    // MARK: Imports

    /// Opens `url` now and returns its one-time handle. `displayName`/`mimeType` override what the file says.
    public func register(url: URL, displayName: String? = nil, mimeType: String? = nil) throws -> Int64 {
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        let fd = try Self.openReadOnly(url)
        var info = stat()
        guard fstat(fd, &info) == 0, (info.st_mode & S_IFMT) == S_IFREG else {
            _ = Darwin.close(fd)
            throw BridgeFailure.error(BridgeCode.unsupported)
        }
        let description = Self.description(url: url, displayName: displayName, mimeType: mimeType,
                                           size: Int64(info.st_size))
        return lock.withLock {
            expire()
            let handle = nextHandle
            nextHandle += 1
            entries[handle] = Entry(fd: fd, description: description, registeredAt: clock())
            return handle
        }
    }

    /// `{display_name, mime_type, size_bytes}` of a file about to be imported.
    static func description(url: URL, displayName: String?, mimeType: String?, size: Int64?) -> [String: Any] {
        let name = displayName?.nonEmpty ?? url.lastPathComponent.nonEmpty ?? "archivo"
        let ext = (name as NSString).pathExtension.nonEmpty ?? url.pathExtension
        let mime = mimeType?.nonEmpty ?? UTType(filenameExtension: ext)?.preferredMIMEType
            ?? "application/octet-stream"
        let bytes = size.flatMap { $0 >= 0 ? $0 : nil }
        return ["display_name": name, "mime_type": mime, "size_bytes": BridgeJSON.value(bytes)]
    }

    public func describe(handle: Int64) throws -> String {
        let description = lock.withLock { () -> [String: Any]? in
            expire()
            return entries[handle]?.description
        }
        guard let description else { throw BridgeFailure.error(BridgeCode.notFound) }
        return try BridgeJSON.encode(description)
    }

    public func adopt(handle: Int64) throws -> Int32 {
        let entry = lock.withLock { () -> Entry? in
            expire()
            return entries.removeValue(forKey: handle)
        }
        guard let entry else { throw BridgeFailure.error(BridgeCode.notFound) }
        return entry.fd
    }

    /// Closes every pending descriptor (engine stop).
    public func clear() {
        let pending = lock.withLock { () -> [Entry] in
            defer { entries.removeAll() }
            return Array(entries.values)
        }
        pending.forEach { _ = Darwin.close($0.fd) }
    }

    public var pendingCount: Int { lock.withLock { entries.count } }

    /// Called with the lock held.
    private func expire() {
        let now = clock()
        for (handle, entry) in entries where now.timeIntervalSince(entry.registeredAt) > ttl {
            entries.removeValue(forKey: handle)
            _ = Darwin.close(entry.fd)
        }
    }

    // MARK: Documents

    /// Keeps a bookmark of `url` (picked with `UIDocumentPickerViewController`, not copied) and returns the URI the
    /// engine stores. Call while holding access to the URL.
    public func grantDocument(url: URL) throws -> String {
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        let bookmark = try url.bookmarkData(options: [], includingResourceValuesForKeys: nil, relativeTo: nil)
        let id = UUID().uuidString.lowercased()
        try lock.withLock {
            var all = loadGrants()
            all[id] = bookmark
            try saveGrants(all)
        }
        return Self.documentURIPrefix + id
    }

    /// Forgets a document once its import ended (done, cancelled or failed).
    public func revokeDocument(uri: String) {
        guard let id = Self.documentID(uri) else { return }
        lock.withLock {
            var all = loadGrants()
            guard all.removeValue(forKey: id) != nil else { return }
            try? saveGrants(all)
        }
    }

    /// The URIs of the documents granted now.
    public var grantedDocuments: [String] {
        lock.withLock { loadGrants().keys.sorted().map { Self.documentURIPrefix + $0 } }
    }

    public func openDocument(uri: String) throws -> Int32 {
        try bridgeCall {
            guard let id = Self.documentID(uri), let bookmark = lock.withLock({ loadGrants()[id] }) else {
                throw BridgeFailure.error(BridgeCode.permissionDenied)
            }
            var stale = false
            guard let url = try? URL(resolvingBookmarkData: bookmark, options: [], relativeTo: nil,
                                     bookmarkDataIsStale: &stale) else {
                throw BridgeFailure.error(BridgeCode.notFound)
            }
            let scoped = url.startAccessingSecurityScopedResource()
            defer { if scoped { url.stopAccessingSecurityScopedResource() } }
            let fd = try Self.openReadOnly(url)
            if stale, let fresh = try? url.bookmarkData(options: [], includingResourceValuesForKeys: nil,
                                                        relativeTo: nil) {
                lock.withLock {
                    var all = loadGrants()
                    all[id] = fresh
                    try? saveGrants(all)
                }
            }
            return fd
        }
    }

    static func documentID(_ uri: String) -> String? {
        guard uri.hasPrefix(documentURIPrefix) else { return nil }
        let id = String(uri.dropFirst(documentURIPrefix.count))
        return !id.isEmpty && id.allSatisfy({ $0.isHexDigit || $0 == "-" }) ? id : nil
    }

    /// Called with the lock held.
    private func loadGrants() -> [String: Data] {
        if let grants { return grants }
        let stored = (try? Data(contentsOf: grantsURL))
            .flatMap { try? JSONSerialization.jsonObject(with: $0) as? [String: String] } ?? [:]
        let loaded = stored.compactMapValues { Data(base64Encoded: $0) }
        grants = loaded
        return loaded
    }

    /// Called with the lock held.
    private func saveGrants(_ all: [String: Data]) throws {
        try FileManager.default.createDirectory(at: grantsURL.deletingLastPathComponent(),
                                                withIntermediateDirectories: true)
        let data = try JSONSerialization.data(withJSONObject: all.mapValues { $0.base64EncodedString() },
                                              options: [.sortedKeys])
        try data.write(to: grantsURL, options: [.atomic])
        grants = all
    }

    private static func openReadOnly(_ url: URL) throws -> Int32 {
        let fd = open(url.path, O_RDONLY | O_CLOEXEC)
        guard fd >= 0 else { throw BridgeFailure.error(bridgeCode(errno: errno)) }
        return fd
    }
}
