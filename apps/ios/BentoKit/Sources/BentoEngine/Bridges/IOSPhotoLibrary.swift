import AVFoundation
import BentoFFI
import Foundation
import Photos
import UniformTypeIdentifiers

/// Bridge `media_store` over PhotoKit (`architecture/android-runtime.md` §5.1, `api/photo-backup-contract.md` §3.3):
/// the camera roll as the engine's MediaStore.
///
/// - Ids and generations come from `PhotoIndex` (a SQLite file under `stateDirectory`, next to the engine data).
/// - Changes come from PhotoKit's persistent change history (`fetchPersistentChanges(since:)`, iOS 16+): each sync
///   applies the inserted, updated and deleted identifiers since the stored token. An expired or unreadable history
///   starts a new `volume_version`, and the engine reconciles in full. `buckets()` (the start of every full
///   reconcile) lists the whole library, so deletions and limited-access changes are caught there, as on Android.
/// - `openFd` exports the resource the backup reads (the current version: the edited render when the photo was
///   edited, else the original; iCloud originals are downloaded) to a file under `exportDirectory`, opens it
///   read-only, unlinks it and hands the descriptor over; the engine closes it.
/// - `startObserving` forwards `PHPhotoLibraryChangeObserver` callbacks as the engine event `media_changed`.
///
/// Every method blocks its (engine) thread; none touches the main thread.
public final class IOSPhotoLibrary: BentoFFI.MediaStoreSource, @unchecked Sendable {
    /// `(kind, payload JSON)` for `engine.send(event:payloadJSON:)`: `media_changed` and `access_changed`.
    public typealias EventHandler = @Sendable (_ kind: String, _ payloadJSON: String) -> Void

    private let lock = NSLock()
    private let indexURL: URL
    private let exportDirectory: URL
    private let exportTimeout: TimeInterval
    private let strings: HostStrings
    private var index: PhotoIndex?
    private var observer: PhotoChangeObserver?
    private var handler: EventHandler?
    private var lastAccess: PHAuthorizationStatus?

    /// `stateDirectory` holds the id index (`Application Support/Bento/host`); `exportDirectory` the short-lived
    /// exports (under the engine cache directory), emptied here on start.
    public init(stateDirectory: URL, exportDirectory: URL, exportTimeout: TimeInterval = 30 * 60,
                strings: HostStrings = HostStrings()) {
        indexURL = stateDirectory.appendingPathComponent("photo-library.sqlite3")
        self.exportDirectory = exportDirectory
        self.exportTimeout = exportTimeout
        self.strings = strings
        try? FileManager.default.removeItem(at: exportDirectory)
    }

    // MARK: Observing

    /// Forwards library changes to `handler` while access is granted; call again after the person grants access.
    public func startObserving(_ handler: @escaping EventHandler) {
        let register: Bool = lock.withLock {
            self.handler = handler
            lastAccess = Self.status
            guard observer == nil, Self.hasAccess(Self.status) else { return false }
            observer = PhotoChangeObserver { [weak self] in self?.emit("media_changed", "{}") }
            return true
        }
        if register, let registered = lock.withLock({ observer }) { PHPhotoLibrary.shared().register(registered) }
    }

    public func stopObserving() {
        let current: PhotoChangeObserver? = lock.withLock {
            defer { observer = nil; handler = nil }
            return observer
        }
        if let current { PHPhotoLibrary.shared().unregisterChangeObserver(current) }
    }

    /// Asks for read access (the system prompt, once), then tells the engine: `access_changed`.
    public func requestAccess() async -> PHAuthorizationStatus {
        let status = await PHPhotoLibrary.requestAuthorization(for: .readWrite)
        refreshAccess()
        return status
    }

    /// Call when the app comes back to the foreground: access may have changed in Settings.
    public func refreshAccess() {
        let (changed, handler): (Bool, EventHandler?) = lock.withLock {
            let now = Self.status
            defer { lastAccess = now }
            return (lastAccess != now, self.handler)
        }
        guard changed, let handler else { return }
        startObserving(handler)
        handler("access_changed", "{}")
    }

    /// Liberar espacio: deletes from the library the photos of these engine media ids (the system asks the person to
    /// confirm, once for all). Returns the ids that are no longer in the library afterwards, whether or not the
    /// person confirmed (a cancel returns none), so only those are reported to the engine.
    public func deleteFromLibrary(mediaIDs: [String]) async -> [String] {
        let ids = mediaIDs.compactMap { Int64($0) }
        guard Self.hasAccess(Self.status), !ids.isEmpty,
              let known = try? lock.withLock({ try openIndex().localIDs(for: ids) }), !known.isEmpty else { return [] }
        let localIDs = Array(Set(known.values))
        try? await PHPhotoLibrary.shared().performChanges {
            let assets = PHAsset.fetchAssets(withLocalIdentifiers: localIDs, options: nil)
            PHAssetChangeRequest.deleteAssets(assets)
        }
        let present = Self.fetch(localIDs: localIDs)
        return ids.filter { id in known[id].map { present[$0] == nil } ?? false }.map(String.init)
    }

    private func emit(_ kind: String, _ payload: String) {
        lock.withLock { handler }?(kind, payload)
    }

    // MARK: MediaStoreSource

    public func access() throws -> String {
        let status = Self.status
        return try BridgeJSON.encode(PhotoLibraryMapping.access(authorized: status == .authorized,
                                                                limited: status == .limited))
    }

    public func buckets() throws -> String {
        try bridgeCall {
            try requireAccess()
            let counts = try lock.withLock {
                let index = try openIndex()
                try sync(index, full: true)
                return try index.bucketCounts()
            }
            return try BridgeJSON.encode(PhotoLibraryMapping.buckets(counts) { strings.text($0.nameKey) })
        }
    }

    public func scan(bucketId: String, afterMediaId: Int64, limit: Int32) throws -> String {
        try bridgeCall {
            try requireAccess()
            let size = min(max(1, Int(limit)), PhotoLibraryMapping.maxPage)
            let (items, next) = try lock.withLock {
                let index = try openIndex()
                try sync(index, full: false)
                let rows = try index.bucketRows(bucketId, after: max(0, afterMediaId), limit: size + 1)
                let page = Array(rows.prefix(size))
                return (try records(page, index: index), rows.count > size ? page.last?.mediaID : nil)
            }
            return try BridgeJSON.encode(["items": items.map(\.json), "next_after": BridgeJSON.value(next)])
        }
    }

    public func changes(sinceGeneration: Int64, limit: Int32) throws -> String {
        try bridgeCall {
            let page = try changedPage(since: sinceGeneration, limit: Int(limit))
            return try BridgeJSON.encode(["items": page.items.map(\.json), "max_generation": page.generation])
        }
    }

    public func mediaChanges(sinceGeneration: Int64) throws -> String {
        try bridgeCall {
            let page = try changedPage(since: sinceGeneration, limit: PhotoLibraryMapping.maxPage)
            return try BridgeJSON.encode([
                "generation": page.generation,
                "volume_version": page.volume,
                "items": page.items.map(\.json),
                // Deletions are found on full reconcile only (photo-backup-contract §4.1).
                "deleted_ids": [String](),
            ])
        }
    }

    public func exists(mediaIds: String) throws -> String {
        try bridgeCall {
            try requireAccess()
            let ids = try PhotoLibraryMapping.parseIDs(mediaIds)
            let known = try lock.withLock { try openIndex().localIDs(for: ids) }
            let present = Self.fetch(localIDs: Array(Set(known.values)))
            return try BridgeJSON.encode(ids.filter { id in known[id].map { present[$0] != nil } ?? false })
        }
    }

    /// The Photos local identifiers of engine media ids (`Liberar espacio` deletes those assets through PhotoKit);
    /// ids the index does not know are left out. Blocks: call it off the main thread.
    public func localIdentifiers(forMediaIDs mediaIDs: [String]) throws -> [String: String] {
        let ids = mediaIDs.compactMap { Int64($0) }
        let known = try lock.withLock { try openIndex().localIDs(for: ids) }
        return Dictionary(known.map { (String($0.key), $0.value) }, uniquingKeysWith: { first, _ in first })
    }

    public func openFd(uri: String, requireOriginal: Bool) throws -> Int32 {
        try bridgeCall {
            guard let mediaID = PhotoLibraryMapping.mediaID(fromURI: uri) else {
                throw BridgeFailure.error(BridgeCode.unsupported)
            }
            try requireAccess()
            let asset = try asset(mediaID: mediaID)
            guard let resource = PhotoResources.read(for: asset) else { throw BridgeFailure.error(BridgeCode.notFound) }
            return try export(resource)
        }
    }

    // MARK: Videos for playback copies

    /// The library video of an engine URI as an `AVAsset`, local only (no iCloud download: playback copies are
    /// made from originals already on the phone). `not_found` when it is gone or only in iCloud.
    func videoAsset(uri: String, timeout: TimeInterval) throws -> AVAsset {
        guard let mediaID = PhotoLibraryMapping.mediaID(fromURI: uri) else {
            throw BridgeFailure.error(BridgeCode.unsupported)
        }
        try requireAccess()
        let asset = try asset(mediaID: mediaID)
        guard asset.mediaType == .video else { throw BridgeFailure.error(BridgeCode.transcodeUnsupported) }
        let options = PHVideoRequestOptions()
        options.version = .current
        options.deliveryMode = .highQualityFormat
        options.isNetworkAccessAllowed = false
        let box = ResultBox<Unchecked<AVAsset>>()
        let done = DispatchSemaphore(value: 0)
        PHImageManager.default().requestAVAsset(forVideo: asset, options: options) { video, _, _ in
            if let video { box.set(.success(Unchecked(video))) }
            done.signal()
        }
        guard done.wait(timeout: .now() + timeout) == .success, case let .success(video) = box.get() else {
            throw BridgeFailure.error(BridgeCode.notFound)
        }
        return video.value
    }

    // MARK: Index

    private func openIndex() throws -> PhotoIndex {
        if let index { return index }
        do {
            let opened = try PhotoIndex(url: indexURL)
            index = opened
            return opened
        } catch {
            throw BridgeFailure.error(BridgeCode.io)
        }
    }

    private struct ChangesPage {
        var generation: Int64
        var volume: String
        var items: [PhotoMediaRecord]
    }

    private func changedPage(since: Int64, limit: Int) throws -> ChangesPage {
        try requireAccess()
        return try lock.withLock {
            let index = try openIndex()
            try sync(index, full: false)
            let rows = try index.changed(since: max(0, since), limit: min(max(1, limit), PhotoLibraryMapping.maxPage))
            // Generations are unique per row, so a page never splits one. The cursor moves past rows whose asset
            // vanished meanwhile too.
            let top = rows.map(\.generation).max() ?? since
            return ChangesPage(generation: max(top, since), volume: try index.volumeVersion(),
                               items: try records(rows, index: index))
        }
    }

    /// Brings the index up to date with the library (called with the lock held).
    private func sync(_ index: PhotoIndex, full: Bool) throws {
        let library = PHPhotoLibrary.shared()
        _ = try index.volumeVersion()
        if !full, let stored = try index.changeToken(), let token = Self.unarchive(stored) {
            let history: PHPersistentChangeFetchResult?
            do {
                history = try library.fetchPersistentChanges(since: token)
            } catch {
                // The history expired (or the library was reset): number generations anew; the engine sees a new
                // volume version and reconciles in full.
                history = nil
                try index.resetVolume()
            }
            if let history {
                let changes = ChangeAccumulator()
                history.enumerateChanges { change, _ in
                    if let details = try? change.changeDetails(for: .asset) {
                        changes.touched.formUnion(details.insertedLocalIdentifiers)
                        changes.touched.formUnion(details.updatedLocalIdentifiers)
                        changes.deleted.formUnion(details.deletedLocalIdentifiers)
                    } else {
                        changes.incomplete = true
                    }
                    changes.last = change.changeToken
                }
                if !changes.incomplete {
                    let touched = changes.touched.subtracting(changes.deleted)
                    let found = Self.fetch(localIDs: Array(touched))
                    try index.upsert(found.values.map(Self.entry))
                    try index.markAbsent(Array(changes.deleted.union(touched.filter { found[$0] == nil })))
                    if let last = changes.last, let data = Self.archive(last) { try index.setChangeToken(data) }
                    return
                }
            }
        }
        let token = library.currentChangeToken
        let listing = ListingAccumulator()
        PHAsset.fetchAssets(with: Self.fetchOptions()).enumerateObjects { asset, _, _ in
            listing.entries.append(Self.entry(asset))
        }
        try index.reconcile(listing.entries)
        try index.setChangeToken(Self.archive(token))
    }

    /// The `MediaItem`s of `rows` (assets that vanished since are marked absent and left out).
    private func records(_ rows: [PhotoIndex.Row], index: PhotoIndex) throws -> [PhotoMediaRecord] {
        let assets = Self.fetch(localIDs: rows.map(\.localID))
        var records: [PhotoMediaRecord] = []
        var gone: [String] = []
        var sizes: [(mediaID: Int64, sizeBytes: Int64)] = []
        for row in rows {
            guard let asset = assets[row.localID] else {
                gone.append(row.localID)
                continue
            }
            let record = PhotoResources.record(asset, mediaID: row.mediaID, generation: row.generation)
            if let size = record.sizeBytes { sizes.append((row.mediaID, size)) }
            records.append(record)
        }
        try index.markAbsent(gone)
        try index.setSizes(sizes)
        return records
    }

    private func asset(mediaID: Int64) throws -> PHAsset {
        let localID = try lock.withLock { try openIndex().localIDs(for: [mediaID])[mediaID] }
        guard let localID, let asset = Self.fetch(localIDs: [localID])[localID] else {
            throw BridgeFailure.error(BridgeCode.notFound)
        }
        return asset
    }

    // MARK: Export

    /// Writes `resource` to a private file, opens it, unlinks it, and returns the descriptor (the engine owns it).
    private func export(_ resource: PHAssetResource) throws -> Int32 {
        try FileManager.default.createDirectory(at: exportDirectory, withIntermediateDirectories: true)
        let file = exportDirectory.appendingPathComponent(UUID().uuidString)
        defer { unlink(file.path) }
        guard FileManager.default.createFile(atPath: file.path, contents: nil) else {
            throw BridgeFailure.error(BridgeCode.io)
        }
        let writer = ExportWriter(handle: try FileHandle(forWritingTo: file))
        let options = PHAssetResourceRequestOptions()
        options.isNetworkAccessAllowed = true
        let manager = PHAssetResourceManager.default()
        let done = DispatchSemaphore(value: 0)
        let request = manager.requestData(for: resource, options: options, dataReceivedHandler: { data in
            writer.write(data)
        }, completionHandler: { error in
            writer.finish(error)
            done.signal()
        })
        guard done.wait(timeout: .now() + exportTimeout) == .success else {
            manager.cancelDataRequest(request)
            _ = done.wait(timeout: .now() + 10)
            writer.close()
            throw BridgeFailure.error(BridgeCode.io)
        }
        writer.close()
        if let code = writer.failureCode { throw BridgeFailure.error(code) }
        let fd = open(file.path, O_RDONLY | O_CLOEXEC)
        guard fd >= 0 else { throw BridgeFailure.error(bridgeCode(errno: errno)) }
        return fd
    }

    // MARK: PhotoKit helpers

    private static var status: PHAuthorizationStatus { PHPhotoLibrary.authorizationStatus(for: .readWrite) }

    private static func hasAccess(_ status: PHAuthorizationStatus) -> Bool {
        status == .authorized || status == .limited
    }

    private func requireAccess() throws {
        guard Self.hasAccess(Self.status) else { throw BridgeFailure.error(BridgeCode.permissionDenied) }
    }

    /// Photos and videos of the person's library (hidden assets and shared albums left out).
    static func fetchOptions() -> PHFetchOptions {
        let options = PHFetchOptions()
        options.predicate = NSPredicate(format: "mediaType == %ld || mediaType == %ld",
                                        PHAssetMediaType.image.rawValue, PHAssetMediaType.video.rawValue)
        options.includeHiddenAssets = false
        options.includeAssetSourceTypes = [.typeUserLibrary, .typeiTunesSynced]
        return options
    }

    private static func fetch(localIDs: [String]) -> [String: PHAsset] {
        var found: [String: PHAsset] = [:]
        for chunk in localIDs.chunked(into: 500) where !chunk.isEmpty {
            let result = PHAsset.fetchAssets(withLocalIdentifiers: chunk, options: fetchOptions())
            for position in 0..<result.count {
                let asset = result.object(at: position)
                found[asset.localIdentifier] = asset
            }
        }
        return found
    }

    private static func entry(_ asset: PHAsset) -> PhotoIndex.Entry {
        PhotoIndex.Entry(
            localID: asset.localIdentifier,
            bucket: PhotoBucket.of(isScreenshot: asset.mediaSubtypes.contains(.photoScreenshot)).rawValue,
            modifiedMs: asset.modificationDate.map { Int64(($0.timeIntervalSince1970 * 1000).rounded()) },
            isVideo: asset.mediaType == .video
        )
    }

    private static func archive(_ token: PHPersistentChangeToken) -> Data? {
        try? NSKeyedArchiver.archivedData(withRootObject: token, requiringSecureCoding: true)
    }

    private static func unarchive(_ data: Data) -> PHPersistentChangeToken? {
        try? NSKeyedUnarchiver.unarchivedObject(ofClass: PHPersistentChangeToken.self, from: data)
    }
}

/// The resource the backup reads and the `MediaItem` that describes it.
enum PhotoResources {
    /// The current version: the edited render when there is one, else the original (Live Photos: the still).
    static func read(for asset: PHAsset) -> PHAssetResource? {
        let resources = PHAssetResource.assetResources(for: asset)
        let order: [PHAssetResourceType] = asset.mediaType == .video
            ? [.fullSizeVideo, .video]
            : [.fullSizePhoto, .photo, .alternatePhoto]
        for type in order {
            if let resource = resources.first(where: { $0.type == type }) { return resource }
        }
        return nil
    }

    static func record(_ asset: PHAsset, mediaID: Int64, generation: Int64) -> PhotoMediaRecord {
        let resources = PHAssetResource.assetResources(for: asset)
        let resource = read(for: asset)
        let original = resources.first { $0.type == .photo || $0.type == .video }
        let type = resource.flatMap { UTType($0.uniformTypeIdentifier) }
        let isVideo = asset.mediaType == .video
        return PhotoMediaRecord(
            mediaID: mediaID,
            isVideo: isVideo,
            bucket: PhotoBucket.of(isScreenshot: asset.mediaSubtypes.contains(.photoScreenshot)),
            displayName: PhotoLibraryMapping.displayName(
                originalFilename: original?.originalFilename,
                readFilename: resource?.originalFilename ?? "",
                readExtension: type?.preferredFilenameExtension
            ),
            mimeType: type?.preferredMIMEType,
            sizeBytes: resource.flatMap(fileSize),
            dateTakenMs: asset.creationDate.map { Int64(($0.timeIntervalSince1970 * 1000).rounded()) },
            dateModifiedS: (asset.modificationDate ?? asset.creationDate).map { Int64($0.timeIntervalSince1970) },
            generation: generation,
            width: asset.pixelWidth,
            height: asset.pixelHeight,
            durationMs: isVideo ? Int64((asset.duration * 1000).rounded()) : nil
        )
    }

    /// The resource's byte size. PhotoKit has no public accessor; `fileSize` is read by key only where the object
    /// answers to it, so a future SDK without it yields nil instead of an exception.
    private static func fileSize(_ resource: PHAssetResource) -> Int64? {
        guard resource.responds(to: NSSelectorFromString("fileSize")) else { return nil }
        return (resource.value(forKey: "fileSize") as? NSNumber)?.int64Value
    }
}

private final class PhotoChangeObserver: NSObject, PHPhotoLibraryChangeObserver, @unchecked Sendable {
    private let onChange: @Sendable () -> Void

    init(onChange: @escaping @Sendable () -> Void) {
        self.onChange = onChange
    }

    func photoLibraryDidChange(_ changeInstance: PHChange) { onChange() }
}

/// Collected by PhotoKit's enumeration blocks, which run synchronously on the calling thread.
private final class ChangeAccumulator: @unchecked Sendable {
    var touched = Set<String>()
    var deleted = Set<String>()
    var incomplete = false
    var last: PHPersistentChangeToken?
}

private final class ListingAccumulator: @unchecked Sendable {
    var entries: [PhotoIndex.Entry] = []
}

/// Receives an export's chunks on PhotoKit's queue; the first failure stops writing.
private final class ExportWriter: @unchecked Sendable {
    private let lock = NSLock()
    private let handle: FileHandle
    private var failed: String?
    private var closed = false

    init(handle: FileHandle) {
        self.handle = handle
    }

    var failureCode: String? { lock.withLock { failed } }

    func write(_ data: Data) {
        lock.withLock {
            guard failed == nil, !closed else { return }
            do {
                try handle.write(contentsOf: data)
            } catch {
                failed = BridgeCode.io
            }
        }
    }

    func finish(_ error: Error?) {
        guard let error else { return }
        lock.withLock {
            if failed == nil {
                let cocoa = error as NSError
                failed = cocoa.domain == NSCocoaErrorDomain && cocoa.code == NSUserCancelledError
                    ? BridgeCode.cancelled : BridgeCode.io
            }
        }
    }

    func close() {
        lock.withLock {
            guard !closed else { return }
            closed = true
            try? handle.close()
        }
    }
}
