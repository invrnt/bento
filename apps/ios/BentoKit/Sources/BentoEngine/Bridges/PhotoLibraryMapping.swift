import Foundation

/// The backup buckets of an iPhone. The engine gives every item exactly one bucket (`MediaItem.bucket_id`, a backup
/// source per bucket) and classifies buckets by `relative_path` (`bento_domain::media_buckets::classify_bucket`).
/// Photos albums overlap (a photo is in Recents, Favorites and any number of albums), so they cannot be buckets; the
/// library is split into disjoint buckets instead, named with the Android paths the classifier knows:
/// screenshots (`PHAssetMediaSubtype.photoScreenshot`), and the camera roll (everything else: photos, videos, Live
/// Photos, saved images). Only the camera bucket is recommended.
enum PhotoBucket: String, CaseIterable, Sendable {
    case camera
    case screenshots

    var relativePath: String {
        switch self {
        case .camera: "DCIM/Camera/"
        case .screenshots: "Pictures/Screenshots/"
        }
    }

    var nameKey: String {
        switch self {
        case .camera: "photos.bucket.camera"
        case .screenshots: "photos.bucket.screenshots"
        }
    }

    static func of(isScreenshot: Bool) -> PhotoBucket { isScreenshot ? .screenshots : .camera }
}

/// One library item as the engine's `MediaItem` JSON (`architecture/android-runtime.md` §5.1).
struct PhotoMediaRecord: Equatable {
    var mediaID: Int64
    var isVideo: Bool
    var bucket: PhotoBucket
    var displayName: String
    var mimeType: String?
    var sizeBytes: Int64?
    var dateTakenMs: Int64?
    var dateModifiedS: Int64?
    var generation: Int64
    var width: Int?
    var height: Int?
    var durationMs: Int64?

    var uri: String { PhotoLibraryMapping.uri(mediaID: mediaID, isVideo: isVideo) }

    var json: [String: Any] {
        [
            "media_id": mediaID,
            "uri": uri,
            "bucket_id": bucket.rawValue,
            "display_name": displayName,
            "mime_type": BridgeJSON.value(mimeType),
            "size_bytes": BridgeJSON.value(sizeBytes.flatMap { $0 >= 0 ? $0 : nil }),
            "date_taken_ms": BridgeJSON.value(dateTakenMs.flatMap { $0 > 0 ? $0 : nil }),
            "date_modified_s": BridgeJSON.value(dateModifiedS),
            "generation": generation,
            "width": BridgeJSON.value(width.flatMap { $0 > 0 ? $0 : nil }),
            "height": BridgeJSON.value(height.flatMap { $0 > 0 ? $0 : nil }),
            "duration_ms": BridgeJSON.value(durationMs.flatMap { $0 > 0 ? $0 : nil }),
            "relative_path": bucket.relativePath,
        ]
    }
}

/// Pure mapping of the `media_store` bridge on iOS (XCTest covered).
enum PhotoLibraryMapping {
    /// Engine pages hold at most this many items (`SCAN_PAGE`, Kotlin `MAX_PAGE`).
    static let maxPage = 500

    /// Item URIs keep the Android MediaStore form: the engine builds `content://media/external/video/media/<id>` from
    /// a backed-up `media_id` itself to make playback copies (`android::playback_source`), and hands item URIs back
    /// to `openFd`. On iOS the id is this bridge's own `media_id`, never a MediaStore row.
    static func uri(mediaID: Int64, isVideo: Bool) -> String {
        "content://media/external/\(isVideo ? "video" : "images")/media/\(mediaID)"
    }

    /// The `media_id` of an item URI, or nil for anything else.
    static func mediaID(fromURI uri: String) -> Int64? {
        for kind in ["images", "video"] {
            let prefix = "content://media/external/\(kind)/media/"
            if uri.hasPrefix(prefix), let id = Int64(uri.dropFirst(prefix.count)), id > 0 { return id }
        }
        return nil
    }

    /// `{full, partial, location}` from the PhotoKit authorization: limited access is Android's partial access.
    /// Location travels inside the originals whenever the app can read them.
    static func access(authorized: Bool, limited: Bool) -> [String: Any] {
        ["full": authorized, "partial": !authorized && limited, "location": authorized || limited]
    }

    /// `[{bucket_id, name, relative_path, count, video_count, size_bytes}]`, empty buckets left out (as MediaStore
    /// lists only folders with files), sorted by name then id like Kotlin.
    static func buckets(_ counts: [PhotoIndex.BucketCount], name: (PhotoBucket) -> String) -> [[String: Any]] {
        counts.compactMap { count -> (String, [String: Any])? in
            guard count.count > 0, let bucket = PhotoBucket(rawValue: count.bucket) else { return nil }
            let label = name(bucket)
            return (label, [
                "bucket_id": bucket.rawValue,
                "name": label,
                "relative_path": bucket.relativePath,
                "count": count.count,
                "video_count": count.videoCount,
                "size_bytes": count.sizeBytes,
            ])
        }
        .sorted { left, right in
            let leftID = left.1["bucket_id"] as? String ?? ""
            let rightID = right.1["bucket_id"] as? String ?? ""
            return (left.0.lowercased(), leftID) < (right.0.lowercased(), rightID)
        }
        .map(\.1)
    }

    /// The file name the backup shows: the camera's original name (`IMG_0001`) with the extension of the bytes that
    /// are read (an edited HEIC photo is read as its rendered JPEG, `FullSizeRender.jpg`).
    static func displayName(originalFilename: String?, readFilename: String, readExtension: String?) -> String {
        let original = originalFilename?.nonEmpty ?? readFilename
        let base = (original as NSString).deletingPathExtension.nonEmpty ?? "IMG"
        let ext = readExtension?.nonEmpty ?? (readFilename as NSString).pathExtension.nonEmpty
            ?? (original as NSString).pathExtension.nonEmpty
        return ext.map { "\(base).\($0)" } ?? base
    }

    /// Parses `exists`' argument, a JSON list of numbers (numeric strings tolerated).
    static func parseIDs(_ json: String) throws -> [Int64] {
        guard let values = BridgeJSON.decode(json) as? [Any] else { throw BridgeFailure.error(BridgeCode.io) }
        return values.compactMap { value in
            if let number = value as? NSNumber { return number.int64Value }
            if let text = value as? String { return Int64(text) }
            return nil
        }
    }
}
