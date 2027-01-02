import BentoAPI
import CryptoKit
import Foundation
#if canImport(ImageIO)
import ImageIO
#endif
#if canImport(UIKit)
import UIKit
#endif

/// An image of an asset (Android's `BentoImage`). `version` is what makes a cached copy trustworthy: the timeline's
/// `thumbnail_etag` for thumbnails (the stored thumbnail's id), `updated_at` for previews and originals. Versioned
/// images are kept on disk across engine restarts (the port changes, the key does not) and a disk hit is shown
/// without waiting for the engine, so a cold start shows the cached Fotos grid at once. Unversioned ones are kept in
/// memory only.
public struct BentoImage: Sendable, Hashable {
    public enum Kind: Sendable, Hashable {
        /// `/thumbnail?size=` (grids always use the 256 px micro-thumbnail).
        case thumbnail(ThumbnailSize)
        /// `/preview`: the viewer's first sharp step (at most 1600 px).
        case preview
        /// `/content`: full resolution, the viewer's last step when zooming.
        case original
    }

    public let assetID: String
    public let kind: Kind
    public let version: String?

    public init(assetID: String, kind: Kind, version: String? = nil) {
        self.assetID = assetID
        self.kind = kind
        self.version = version?.isEmpty == true ? nil : version
    }

    public static func thumbnail(_ assetID: String, etag: String? = nil, size: ThumbnailSize = .small) -> BentoImage {
        BentoImage(assetID: assetID, kind: .thumbnail(size), version: etag)
    }

    public static func thumbnail(_ asset: AssetResponse, size: ThumbnailSize = .small) -> BentoImage {
        thumbnail(asset.id, etag: asset.thumbnailEtag, size: size)
    }

    public static func preview(_ assetID: String, version: String? = nil) -> BentoImage {
        BentoImage(assetID: assetID, kind: .preview, version: version)
    }

    public static func original(_ assetID: String, version: String? = nil) -> BentoImage {
        BentoImage(assetID: assetID, kind: .original, version: version)
    }

    /// Port-independent: `bento:<kind>:<id>[:<size>][:<version>]`.
    public var cacheKey: String {
        var parts = ["bento"]
        switch kind {
        case let .thumbnail(size): parts += ["thumbnail", assetID, String(size.rawValue)]
        case .preview: parts += ["preview", assetID]
        case .original: parts += ["original", assetID]
        }
        if let version { parts.append(version) }
        return parts.joined(separator: ":")
    }

    /// The loopback path that serves it.
    public var path: String {
        switch kind {
        case let .thumbnail(size): "\(AssetPaths.thumbnail(assetID))?size=\(size.rawValue)"
        case .preview: AssetPaths.preview(assetID)
        case .original: AssetPaths.content(assetID)
        }
    }

    /// The longest side to decode to; nil keeps the full size.
    var maxPixelSize: Int? {
        switch kind {
        case let .thumbnail(size): size.rawValue
        case .preview: 1600
        case .original: 4096
        }
    }
}

/// A decoded image ready to draw, and what it costs in memory.
public final class DecodedImage: @unchecked Sendable {
    /// `UIImage` on iOS; whatever a test decoder returns elsewhere.
    public let image: Any
    public let cost: Int

    public init(image: Any, cost: Int) {
        self.image = image
        self.cost = cost
    }

    #if canImport(UIKit)
    public var uiImage: UIImage? { image as? UIImage }
    #endif
}

/// Turns encoded bytes into a `DecodedImage`, off the main thread.
public protocol ImageDecoding: Sendable {
    func decode(_ data: Data, maxPixelSize: Int?) -> DecodedImage?
}

#if canImport(UIKit) && canImport(ImageIO)
/// ImageIO downsampling (never decodes more pixels than shown) with the EXIF orientation applied.
public struct SystemImageDecoder: ImageDecoding {
    public init() {}

    public func decode(_ data: Data, maxPixelSize: Int?) -> DecodedImage? {
        let sourceOptions = [kCGImageSourceShouldCache: false] as CFDictionary
        guard let source = CGImageSourceCreateWithData(data as CFData, sourceOptions) else { return nil }
        var options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceShouldCacheImmediately: true,
        ]
        if let maxPixelSize { options[kCGImageSourceThumbnailMaxPixelSize] = maxPixelSize }
        guard let image = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary) else { return nil }
        return DecodedImage(image: UIImage(cgImage: image), cost: image.bytesPerRow * image.height)
    }
}
#endif

/// Encoded images on disk (`Caches/Bento/images`), least recently used first out past `maxBytes`.
public actor ImageDiskCache {
    private let directory: URL
    private let maxBytes: Int
    private var writesSinceTrim = 0

    public init(directory: URL, maxBytes: Int = 256 << 20) {
        self.directory = directory
        self.maxBytes = maxBytes
        try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    }

    public func data(for key: String) -> Data? {
        let url = file(key)
        guard let data = try? Data(contentsOf: url) else { return nil }
        try? FileManager.default.setAttributes([.modificationDate: Date()], ofItemAtPath: url.path)
        return data
    }

    public func store(_ data: Data, for key: String) {
        try? data.write(to: file(key), options: .atomic)
        writesSinceTrim += 1
        if writesSinceTrim >= 64 { trim() }
    }

    public func removeAll() {
        let names = (try? FileManager.default.contentsOfDirectory(atPath: directory.path)) ?? []
        for name in names { try? FileManager.default.removeItem(at: directory.appendingPathComponent(name)) }
    }

    /// Deletes the least recently used files until the cache fits in `maxBytes`.
    public func trim() {
        writesSinceTrim = 0
        let keys: [URLResourceKey] = [.contentModificationDateKey, .fileSizeKey]
        guard let files = try? FileManager.default.contentsOfDirectory(at: directory, includingPropertiesForKeys: keys)
        else { return }
        var entries = files.compactMap { url -> (URL, Date, Int)? in
            guard let values = try? url.resourceValues(forKeys: Set(keys)) else { return nil }
            return (url, values.contentModificationDate ?? .distantPast, values.fileSize ?? 0)
        }
        var total = entries.reduce(0) { $0 + $1.2 }
        guard total > maxBytes else { return }
        entries.sort { $0.1 < $1.1 }
        for (url, _, size) in entries where total > maxBytes {
            try? FileManager.default.removeItem(at: url)
            total -= size
        }
    }

    private func file(_ key: String) -> URL {
        let name = SHA256.hash(data: Data(key.utf8)).map { String(format: "%02x", $0) }.joined()
        return directory.appendingPathComponent(name)
    }
}

/// Thumbnails, previews and originals for every screen (Android's Coil setup in `ImageLoading.kt`): a memory cache of
/// decoded images, a disk cache of versioned bytes, one request per image however many views wait for it (it is
/// cancelled when the last of them goes away), and the bytes always through `EngineAPIClient` (token, nonce, proof).
public final class BentoImageLoader: Sendable {
    private let fetchBytes: @Sendable (String) async throws -> Data
    private let decoder: any ImageDecoding
    private let disk: ImageDiskCache?
    private let memory: MemoryCache
    private let inflight = Locked<[String: Inflight]>([:])

    private struct Inflight: Sendable {
        let task: Task<DecodedImage, Error>
        var waiters: Set<UUID>
    }

    /// `fetch` returns the verified bytes of a loopback path; `BentoImageLoader(binary:)` is the app's.
    public init(
        decoder: any ImageDecoding,
        disk: ImageDiskCache?,
        memoryLimit: Int = BentoImageLoader.defaultMemoryLimit,
        fetch: @escaping @Sendable (String) async throws -> Data
    ) {
        fetchBytes = fetch
        self.decoder = decoder
        self.disk = disk
        memory = MemoryCache(limit: memoryLimit)
    }

    #if canImport(UIKit) && canImport(ImageIO)
    /// The app's loader: disk cache in `cacheDirectory/images`.
    public convenience init(binary: BinaryEndpoints, cacheDirectory: URL) {
        self.init(
            decoder: SystemImageDecoder(),
            disk: ImageDiskCache(directory: cacheDirectory.appendingPathComponent("images", isDirectory: true))
        ) { path in
            try await binary.bytes(path: path).body
        }
    }
    #endif

    /// About a tenth of the device's memory, at most 384 MB (Android keeps 20 % of a much smaller app heap).
    public static let defaultMemoryLimit = Int(min(ProcessInfo.processInfo.physicalMemory / 10, 384 << 20))

    /// A decoded image already in memory: call it in `body` so a reused cell draws at once, without a frame of
    /// placeholder.
    public func cached(_ image: BentoImage) -> DecodedImage? {
        memory.get(image.cacheKey)
    }

    public func load(_ image: BentoImage) async throws -> DecodedImage {
        if let hit = cached(image) { return hit }
        let key = image.cacheKey
        let token = UUID()
        let task: Task<DecodedImage, Error> = inflight.update { map in
            if var entry = map[key] {
                entry.waiters.insert(token)
                map[key] = entry
                return entry.task
            }
            let task = Task { [self] in try await fetch(image) }
            map[key] = Inflight(task: task, waiters: [token])
            return task
        }
        return try await withTaskCancellationHandler {
            try await task.value
        } onCancel: {
            leave(key, token)
        }
    }

    /// Drops an asset's images from memory (rotated, edited, deleted); versioned disk copies change key by themselves.
    public func evict(assetID: String) {
        memory.removeAsset(assetID)
    }

    /// Drops everything (sign-out, another vault).
    public func removeAll() async {
        memory.removeAll()
        await disk?.removeAll()
    }

    private func leave(_ key: String, _ token: UUID) {
        let orphan: Task<DecodedImage, Error>? = inflight.update { map in
            guard var entry = map[key] else { return nil }
            entry.waiters.remove(token)
            if entry.waiters.isEmpty {
                map.removeValue(forKey: key)
                return entry.task
            }
            map[key] = entry
            return nil
        }
        orphan?.cancel()
    }

    private func fetch(_ image: BentoImage) async throws -> DecodedImage {
        let key = image.cacheKey
        defer { inflight.update { _ = $0.removeValue(forKey: key) } }
        let data: Data
        if image.version != nil, let stored = await disk?.data(for: key) {
            data = stored
        } else {
            data = try await fetchBytes(image.path)
            try Task.checkCancellation()
            if image.version != nil { await disk?.store(data, for: key) }
        }
        guard let decoded = decoder.decode(data, maxPixelSize: image.maxPixelSize) else {
            throw APIError.decoding("image \(image.assetID)")
        }
        memory.set(decoded, for: key, assetID: image.assetID)
        return decoded
    }
}

/// `NSCache` by cost, plus which keys belong to which asset (so an asset can be evicted by id).
private final class MemoryCache: @unchecked Sendable {
    private let cache = NSCache<NSString, DecodedImage>()
    private let keysByAsset = Locked<[String: Set<String>]>([:])

    init(limit: Int) {
        cache.totalCostLimit = limit
    }

    func get(_ key: String) -> DecodedImage? {
        cache.object(forKey: key as NSString)
    }

    func set(_ image: DecodedImage, for key: String, assetID: String) {
        cache.setObject(image, forKey: key as NSString, cost: image.cost)
        keysByAsset.update { $0[assetID, default: []].insert(key) }
    }

    func removeAsset(_ assetID: String) {
        let keys = keysByAsset.update { $0.removeValue(forKey: assetID) } ?? []
        for key in keys { cache.removeObject(forKey: key as NSString) }
    }

    func removeAll() {
        cache.removeAllObjects()
        keysByAsset.set([:])
    }
}
