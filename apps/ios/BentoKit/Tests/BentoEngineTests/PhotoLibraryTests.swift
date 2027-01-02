import Foundation
import XCTest
@testable import BentoEngine

/// The parts of the PhotoKit bridge that do not need a photo library: the id index and the JSON shapes.
final class PhotoLibraryTests: XCTestCase {
    private var directory: URL!

    override func setUpWithError() throws {
        directory = try TestMedia.directory()
    }

    override func tearDownWithError() throws {
        try? FileManager.default.removeItem(at: directory)
    }

    private func entry(_ id: String, _ bucket: PhotoBucket = .camera, modified: Int64? = 1, video: Bool = false)
        -> PhotoIndex.Entry {
        PhotoIndex.Entry(localID: id, bucket: bucket.rawValue, modifiedMs: modified, isVideo: video)
    }

    // MARK: Index

    func testIdsAreStableAndGenerationsGrowOnChange() throws {
        let url = directory.appendingPathComponent("photo-library.sqlite3")
        var index: PhotoIndex? = try PhotoIndex(url: url)
        try index!.upsert([entry("A/L0/001"), entry("B/L0/001"), entry("C/L0/001", .screenshots)])
        let first = try index!.changed(since: 0, limit: 10)
        XCTAssertEqual(first.map(\.mediaID), [1, 2, 3])
        XCTAssertEqual(first.map(\.generation), [1, 2, 3])
        let volume = try index!.volumeVersion()
        index = nil

        let reopened = try PhotoIndex(url: url)
        XCTAssertEqual(try reopened.volumeVersion(), volume)
        XCTAssertEqual(try reopened.mediaID(for: "B/L0/001"), 2)
        // Unchanged entries keep their generation; an edit moves it past every other.
        try reopened.upsert([entry("A/L0/001"), entry("B/L0/001", modified: 2)])
        XCTAssertEqual(try reopened.changed(since: 3, limit: 10).map(\.mediaID), [2])
        XCTAssertEqual(try reopened.changed(since: 3, limit: 10).first?.generation, 4)
        XCTAssertEqual(try reopened.localIDs(for: [1, 3, 99]), [1: "A/L0/001", 3: "C/L0/001"])
    }

    func testReconcileMarksMissingAssetsAbsentAndKeepsTheirIds() throws {
        let index = try PhotoIndex(url: directory.appendingPathComponent("p.sqlite3"))
        try index.reconcile([entry("A"), entry("B"), entry("C")])
        try index.reconcile([entry("A"), entry("C")])
        XCTAssertEqual(try index.bucketRows("camera", after: 0, limit: 10).map(\.localID), ["A", "C"])
        XCTAssertEqual(try index.changed(since: 0, limit: 10).map(\.localID), ["A", "C"])
        // Back again: same id, a new generation.
        try index.upsert([entry("B")])
        let back = try index.changed(since: 3, limit: 10)
        XCTAssertEqual(back.map(\.mediaID), [2])
        XCTAssertEqual(back.first?.generation, 4)
        try index.markAbsent(["A"])
        XCTAssertEqual(try index.bucketRows("camera", after: 0, limit: 10).map(\.localID), ["B", "C"])
    }

    func testBucketPagesAndCounts() throws {
        let index = try PhotoIndex(url: directory.appendingPathComponent("p.sqlite3"))
        try index.upsert((1...5).map { entry("id\($0)", $0 == 3 ? .screenshots : .camera, video: $0 == 5) })
        XCTAssertEqual(try index.bucketRows("camera", after: 0, limit: 2).map(\.mediaID), [1, 2])
        XCTAssertEqual(try index.bucketRows("camera", after: 2, limit: 2).map(\.mediaID), [4, 5])
        try index.setSizes([(mediaID: 1, sizeBytes: 100), (mediaID: 5, sizeBytes: 50)])
        XCTAssertEqual(try index.bucketCounts(), [
            PhotoIndex.BucketCount(bucket: "camera", count: 4, videoCount: 1, sizeBytes: 150),
            PhotoIndex.BucketCount(bucket: "screenshots", count: 1, videoCount: 0, sizeBytes: 0),
        ])
    }

    func testVolumeResetsAndChangeTokensPersist() throws {
        let index = try PhotoIndex(url: directory.appendingPathComponent("p.sqlite3"))
        let first = try index.volumeVersion()
        XCTAssertTrue(first.hasPrefix("ios-"))
        XCTAssertNotEqual(try index.resetVolume(), first)
        XCTAssertNil(try index.changeToken())
        try index.setChangeToken(Data([1, 2, 3]))
        XCTAssertEqual(try index.changeToken(), Data([1, 2, 3]))
        try index.setChangeToken(nil)
        XCTAssertNil(try index.changeToken())
    }

    // MARK: Mapping

    func testItemURIsRoundTrip() {
        XCTAssertEqual(PhotoLibraryMapping.uri(mediaID: 42, isVideo: true), "content://media/external/video/media/42")
        XCTAssertEqual(PhotoLibraryMapping.mediaID(fromURI: "content://media/external/video/media/42"), 42)
        XCTAssertEqual(PhotoLibraryMapping.mediaID(fromURI: "content://media/external/images/media/7"), 7)
        XCTAssertNil(PhotoLibraryMapping.mediaID(fromURI: "content://media/external/images/media/x"))
        XCTAssertNil(PhotoLibraryMapping.mediaID(fromURI: "/var/mobile/photo.jpg"))
    }

    func testMediaItemJSONHasEveryKotlinKey() throws {
        let record = PhotoMediaRecord(mediaID: 9, isVideo: true, bucket: .camera, displayName: "IMG_0009.MOV",
                                      mimeType: "video/quicktime", sizeBytes: 1234, dateTakenMs: 1_700_000_000_000,
                                      dateModifiedS: 1_700_000_100, generation: 17, width: 1920, height: 1080,
                                      durationMs: 3_500)
        let text = try BridgeJSON.encode(["items": [record.json]])
        let item = try XCTUnwrap((TestMedia.json(text)["items"] as? [[String: Any]])?.first)
        XCTAssertEqual(Set(item.keys), [
            "media_id", "uri", "bucket_id", "display_name", "mime_type", "size_bytes", "date_taken_ms",
            "date_modified_s", "generation", "width", "height", "duration_ms", "relative_path",
        ])
        XCTAssertEqual(item["media_id"] as? Int, 9)
        XCTAssertEqual(item["uri"] as? String, "content://media/external/video/media/9")
        XCTAssertEqual(item["bucket_id"] as? String, "camera")
        XCTAssertEqual(item["relative_path"] as? String, "DCIM/Camera/")
        XCTAssertEqual(item["generation"] as? Int, 17)
        let photo = PhotoMediaRecord(mediaID: 1, isVideo: false, bucket: .screenshots, displayName: "IMG_0001.PNG",
                                     mimeType: nil, sizeBytes: nil, dateTakenMs: nil, dateModifiedS: nil,
                                     generation: 1, width: 0, height: 0, durationMs: nil)
        XCTAssertTrue(photo.json["duration_ms"] is NSNull)
        XCTAssertTrue(photo.json["width"] is NSNull)
        XCTAssertEqual(photo.json["relative_path"] as? String, "Pictures/Screenshots/")
    }

    func testAccessAndBucketShapes() throws {
        XCTAssertEqual(PhotoLibraryMapping.access(authorized: true, limited: false) as? [String: Bool],
                       ["full": true, "partial": false, "location": true])
        XCTAssertEqual(PhotoLibraryMapping.access(authorized: false, limited: true) as? [String: Bool],
                       ["full": false, "partial": true, "location": true])
        XCTAssertEqual(PhotoLibraryMapping.access(authorized: false, limited: false) as? [String: Bool],
                       ["full": false, "partial": false, "location": false])
        let buckets = PhotoLibraryMapping.buckets([
            PhotoIndex.BucketCount(bucket: "screenshots", count: 0, videoCount: 0, sizeBytes: 0),
            PhotoIndex.BucketCount(bucket: "camera", count: 12, videoCount: 2, sizeBytes: 900),
            PhotoIndex.BucketCount(bucket: "unknown", count: 3, videoCount: 0, sizeBytes: 0),
        ]) { HostStrings(localization: "es").text($0.nameKey) }
        XCTAssertEqual(buckets.count, 1, "empty and unknown buckets are left out")
        XCTAssertEqual(Set(buckets[0].keys), ["bucket_id", "name", "relative_path", "count", "video_count",
                                              "size_bytes"])
        XCTAssertEqual(buckets[0]["name"] as? String, "Cámara")
        XCTAssertEqual(buckets[0]["relative_path"] as? String, "DCIM/Camera/")
        XCTAssertEqual(HostStrings(localization: "en").text(PhotoBucket.screenshots.nameKey), "Screenshots")
    }

    func testDisplayNamesAndIds() throws {
        XCTAssertEqual(PhotoLibraryMapping.displayName(originalFilename: "IMG_0001.HEIC",
                                                       readFilename: "FullSizeRender.jpg", readExtension: "jpeg"),
                       "IMG_0001.jpeg")
        XCTAssertEqual(PhotoLibraryMapping.displayName(originalFilename: "IMG_0002.MOV", readFilename: "IMG_0002.MOV",
                                                       readExtension: nil), "IMG_0002.MOV")
        XCTAssertEqual(PhotoLibraryMapping.displayName(originalFilename: nil, readFilename: "", readExtension: "heic"),
                       "IMG.heic")
        XCTAssertEqual(try PhotoLibraryMapping.parseIDs("[3, 1, \"7\"]"), [3, 1, 7])
        XCTAssertEqual(TestMedia.code { try PhotoLibraryMapping.parseIDs("{}") }, "io")
    }

    func testTheBridgeReportsAccessWithoutAsking() throws {
        let library = IOSPhotoLibrary(stateDirectory: directory, exportDirectory: directory.appendingPathComponent("x"))
        let access = TestMedia.json(try library.access())
        XCTAssertEqual(Set(access.keys), ["full", "partial", "location"])
        XCTAssertEqual(TestMedia.code { try library.openFd(uri: "/var/photo.jpg", requireOriginal: true) },
                       "unsupported")
    }
}
