import CoreGraphics
import ImageIO
import UniformTypeIdentifiers
import XCTest
@testable import BentoEngine

/// `IOSMediaTools` against files made on the fly: the JSON shapes and error codes the engine's `media_tools` adapter
/// reads (the same as Kotlin's `AndroidMediaTools`).
final class MediaToolsTests: XCTestCase {
    private var directory: URL!
    private let tools = IOSMediaTools()

    override func setUpWithError() throws {
        directory = try TestMedia.directory()
    }

    override func tearDownWithError() throws {
        try? FileManager.default.removeItem(at: directory)
    }

    // MARK: Pure helpers

    func testThumbHashMatchesTheKotlinEncoderOnAnOpaqueImage() {
        let rgba: [UInt8] = [
            240, 30, 15, 255, 200, 90, 40, 255, 110, 140, 80, 255, 20, 60, 190, 255,
            180, 70, 50, 255, 150, 180, 90, 255, 60, 200, 140, 255, 30, 120, 230, 255,
            90, 40, 110, 255, 70, 110, 170, 255, 45, 160, 210, 255, 15, 85, 245, 255,
        ]
        let hash = ThumbHash.encode(width: 4, height: 3, rgba: rgba).map { Data($0).base64EncodedString() }
        XCTAssertEqual(hash, "HPcFdZoDd/ileYiCl4h3fU+d9sup")
    }

    func testThumbHashMatchesTheKotlinEncoderOnATransparentImage() {
        let rgba: [UInt8] = [
            250, 40, 20, 255, 210, 100, 60, 200, 90, 170, 110, 140,
            190, 80, 45, 180, 120, 210, 130, 255, 50, 150, 220, 160,
            100, 60, 150, 120, 65, 130, 195, 220, 30, 95, 240, 255,
            40, 30, 80, 90, 85, 115, 160, 175, 15, 215, 185, 240,
        ]
        let hash = ThumbHash.encode(width: 3, height: 4, rgba: rgba).map { Data($0).base64EncodedString() }
        XCTAssertEqual(hash, "XueFTBgbIIhpR5aU5/bJj51KhKt/Z6loBw==")
    }

    func testThumbHashRefusesWrongSizes() {
        XCTAssertNil(ThumbHash.encode(width: 101, height: 1, rgba: [UInt8](repeating: 0, count: 404)))
        XCTAssertNil(ThumbHash.encode(width: 2, height: 2, rgba: [0, 0, 0]))
    }

    func testFitNeverUpscalesAndKeepsTheAspect() {
        XCTAssertEqual(MediaMath.fit(width: 4000, height: 3000, maxSide: 256), PixelSize(width: 256, height: 192))
        XCTAssertEqual(MediaMath.fit(width: 100, height: 50, maxSide: 256), PixelSize(width: 100, height: 50))
        XCTAssertEqual(MediaMath.fit(width: 3000, height: 1, maxSide: 256), PixelSize(width: 256, height: 1))
        XCTAssertNil(MediaMath.fit(width: 0, height: 10, maxSide: 256))
    }

    func testExifDatesBecomeISOText() {
        XCTAssertEqual(MediaMath.exifDateToISO("2024:03:05 10:11:12", offset: "+01:00"), "2024-03-05T10:11:12+01:00")
        XCTAssertEqual(MediaMath.exifDateToISO(" 2024:03:05 10:11:12 ", offset: "bad"), "2024-03-05T10:11:12")
        XCTAssertNil(MediaMath.exifDateToISO("0000:00:00 00:00:00", offset: nil))
        XCTAssertNil(MediaMath.exifDateToISO("2024-03-05 10:11:12", offset: nil))
        XCTAssertNil(MediaMath.exifDateToISO(nil, offset: nil))
        XCTAssertEqual(MediaMath.isoUTC(Date(timeIntervalSince1970: 1_709_633_472)), "2024-03-05T10:11:12Z")
    }

    func testOutputFormats() throws {
        XCTAssertEqual(try MediaMath.outputFormat("JPG"), .jpeg)
        XCTAssertEqual(try MediaMath.outputFormat("webp"), .webp)
        XCTAssertEqual(TestMedia.code { try MediaMath.outputFormat("gif") }, "unsupported")
        XCTAssertEqual(MediaMath.format(forOutput: "/x/thumb-sm.webp"), .webp)
        XCTAssertEqual(MediaMath.format(forOutput: "/x/page-0001.jpg"), .jpeg)
    }

    func testTranscodePlanFollowsThePlaybackSpec() throws {
        let spec = try TranscodeMath.parseSpec(#"{"short_side":720,"max_fps":30,"video_bitrate":2500000,"#
            + #""audio_bitrate":128000,"max_audio_passthrough":320000}"#)
        XCTAssertEqual(spec.shortSide, 720)
        XCTAssertEqual(TranscodeMath.outputSize(width: 1920, height: 1080, shortSide: 720),
                       PixelSize(width: 1280, height: 720))
        XCTAssertEqual(TranscodeMath.outputSize(width: 1080, height: 1920, shortSide: 720),
                       PixelSize(width: 720, height: 1280))
        XCTAssertEqual(TranscodeMath.outputSize(width: 641, height: 361, shortSide: 720),
                       PixelSize(width: 640, height: 360))
        XCTAssertNil(TranscodeMath.frameRateCap(sourceFps: 30.02, maxFps: 30))
        XCTAssertEqual(TranscodeMath.frameRateCap(sourceFps: 59.94, maxFps: 30), 30)
        XCTAssertTrue(TranscodeMath.audioPassthrough(isAAC: true, bitrate: nil, spec: spec))
        XCTAssertFalse(TranscodeMath.audioPassthrough(isAAC: true, bitrate: 384_000, spec: spec))
        XCTAssertFalse(TranscodeMath.audioPassthrough(isAAC: false, bitrate: 96_000, spec: spec))
        let plan = TranscodeMath.plan(displayWidth: 3840, displayHeight: 2160, sourceFps: 60,
                                      audio: (isAAC: false, bitrate: nil, channels: 6), canPassAudioThrough: true,
                                      spec: spec)
        XCTAssertEqual(plan.output, PixelSize(width: 1280, height: 720))
        XCTAssertEqual(plan.frameRate, 30)
        XCTAssertEqual(plan.audioChannels, 2)
        XCTAssertFalse(plan.audioPassthrough)
        XCTAssertEqual(TestMedia.code { try TranscodeMath.parseSpec("{\"short_side\":0}") }, "unsupported")
    }

    // MARK: Thumbnails

    func testThumbnailOfAGeneratedImage() throws {
        let source = directory.appendingPathComponent("photo.png")
        TestMedia.write(TestMedia.image(width: 800, height: 600), to: source, type: .png)
        let output = directory.appendingPathComponent("out/thumb-sm.jpg")
        let result = TestMedia.json(try tools.thumbnail(source: source.path, output: output.path, maxSide: 256,
                                                        quality: 65, format: "jpeg"))
        XCTAssertEqual(result["width"] as? Int, 256)
        XCTAssertEqual(result["height"] as? Int, 192)
        XCTAssertFalse((result["thumbhash"] as? String ?? "").isEmpty)
        let bytes = try Data(contentsOf: output)
        XCTAssertEqual(Array(bytes.prefix(2)), [0xFF, 0xD8], "a JPEG")
        XCTAssertFalse(FileManager.default.fileExists(atPath: temporarySibling(of: output).path))
    }

    func testPreviewsCarryNoThumbHashAndSmallImagesAreNotUpscaled() throws {
        let source = directory.appendingPathComponent("small.jpg")
        TestMedia.write(TestMedia.image(width: 320, height: 200), to: source)
        let output = directory.appendingPathComponent("preview.jpg")
        let result = TestMedia.json(try tools.thumbnail(source: source.path, output: output.path, maxSide: 1600,
                                                        quality: 78, format: "jpeg"))
        XCTAssertEqual(result["width"] as? Int, 320)
        XCTAssertEqual(result["height"] as? Int, 200)
        XCTAssertTrue(result["thumbhash"] is NSNull)
    }

    func testThumbnailsApplyTheExifOrientation() throws {
        let source = directory.appendingPathComponent("rotated.jpg")
        TestMedia.write(TestMedia.image(width: 400, height: 300), to: source,
                        properties: [kCGImagePropertyOrientation: 6])
        let result = TestMedia.json(try tools.thumbnail(source: source.path,
                                                        output: directory.appendingPathComponent("t.jpg").path,
                                                        maxSide: 256, quality: 65, format: "jpeg"))
        XCTAssertEqual(result["width"] as? Int, 192)
        XCTAssertEqual(result["height"] as? Int, 256)
    }

    func testWebPRequestsWriteAnImageTheEngineCanSniff() throws {
        let source = directory.appendingPathComponent("alpha.png")
        TestMedia.write(TestMedia.image(width: 300, height: 300, alpha: true), to: source, type: .png)
        let output = directory.appendingPathComponent("thumb-sm.webp")
        _ = try tools.thumbnail(source: source.path, output: output.path, maxSide: 256, quality: 65, format: "webp")
        let bytes = Array(try Data(contentsOf: output).prefix(12))
        let isJPEG = Array(bytes.prefix(2)) == [0xFF, 0xD8]
        let isWebP = Array(bytes.prefix(4)) == Array("RIFF".utf8) && Array(bytes.suffix(4)) == Array("WEBP".utf8)
        XCTAssertTrue(isJPEG || isWebP)
        XCTAssertEqual(isWebP, ImageRendering.canEncodeWebP)
    }

    func testThumbnailsReadCallerDescriptorsWithoutClosingThem() throws {
        let source = directory.appendingPathComponent("fd.jpg")
        TestMedia.write(TestMedia.image(width: 64, height: 48), to: source)
        let fd = open(source.path, O_RDONLY)
        defer { close(fd) }
        let result = TestMedia.json(try tools.thumbnail(source: "fd:\(fd)",
                                                        output: directory.appendingPathComponent("o.jpg").path,
                                                        maxSide: 256, quality: 65, format: "jpeg"))
        XCTAssertEqual(result["width"] as? Int, 64)
        XCTAssertNotEqual(fcntl(fd, F_GETFD), -1, "the descriptor stays open")
    }

    func testThumbnailErrorCodes() throws {
        let output = directory.appendingPathComponent("x.jpg").path
        XCTAssertEqual(TestMedia.code {
            try self.tools.thumbnail(source: "/no/such/file.jpg", output: output, maxSide: 256, quality: 65,
                                     format: "jpeg")
        }, "not_found")
        XCTAssertEqual(TestMedia.code {
            try self.tools.thumbnail(source: "relative.jpg", output: output, maxSide: 256, quality: 65, format: "jpeg")
        }, "unsupported")
        let garbage = directory.appendingPathComponent("garbage.heic")
        try Data("not an image".utf8).write(to: garbage)
        XCTAssertEqual(TestMedia.code {
            try self.tools.thumbnail(source: garbage.path, output: output, maxSide: 256, quality: 65, format: "jpeg")
        }, "unsupported")
        let source = directory.appendingPathComponent("ok.jpg")
        TestMedia.write(TestMedia.image(width: 10, height: 10), to: source)
        XCTAssertEqual(TestMedia.code {
            try self.tools.thumbnail(source: source.path, output: output, maxSide: 256, quality: 65, format: "gif")
        }, "unsupported")
        XCTAssertEqual(TestMedia.code {
            try self.tools.thumbnail(source: "fd:abc", output: output, maxSide: 256, quality: 65, format: "jpeg")
        }, "unsupported")
    }

    // MARK: Metadata

    func testImageMetadataKeysAndValues() throws {
        let source = directory.appendingPathComponent("exif.jpg")
        TestMedia.write(TestMedia.image(width: 400, height: 300), to: source, properties: [
            kCGImagePropertyOrientation: 6,
            kCGImagePropertyExifDictionary: [
                kCGImagePropertyExifDateTimeOriginal: "2024:03:05 10:11:12",
                kCGImagePropertyExifOffsetTimeOriginal: "+01:00",
                kCGImagePropertyExifFNumber: 1.8,
                kCGImagePropertyExifExposureTime: 0.01,
                kCGImagePropertyExifISOSpeedRatings: [100],
                kCGImagePropertyExifFocalLength: 5.1,
                kCGImagePropertyExifLensModel: "Test Lens 26mm",
            ] as [CFString: Any],
            kCGImagePropertyTIFFDictionary: [
                kCGImagePropertyTIFFMake: "Apple",
                kCGImagePropertyTIFFModel: "iPhone 15",
            ] as [CFString: Any],
            kCGImagePropertyGPSDictionary: [
                kCGImagePropertyGPSLatitude: 40.4,
                kCGImagePropertyGPSLatitudeRef: "N",
                kCGImagePropertyGPSLongitude: 3.7,
                kCGImagePropertyGPSLongitudeRef: "W",
            ] as [CFString: Any],
        ])
        let result = TestMedia.json(try tools.metadata(source: source.path, mime: "image/jpeg"))
        XCTAssertEqual(Set(result.keys), ["width", "height", "duration_ms", "taken_at", "orientation", "exif"])
        XCTAssertEqual(result["width"] as? Int, 300)
        XCTAssertEqual(result["height"] as? Int, 400)
        XCTAssertEqual(result["orientation"] as? Int, 6)
        XCTAssertTrue(result["duration_ms"] is NSNull)
        XCTAssertEqual(result["taken_at"] as? String, "2024-03-05T10:11:12+01:00")
        let exif = try XCTUnwrap(result["exif"] as? [String: Any])
        XCTAssertEqual(Set(exif.keys),
                       ["make", "model", "lens", "f_number", "exposure_time", "iso", "focal_length", "gps"])
        XCTAssertEqual(exif["make"] as? String, "Apple")
        XCTAssertEqual(exif["model"] as? String, "iPhone 15")
        XCTAssertEqual(exif["lens"] as? String, "Test Lens 26mm")
        XCTAssertEqual(try XCTUnwrap(exif["f_number"] as? Double), 1.8, accuracy: 0.01)
        XCTAssertEqual(try XCTUnwrap(exif["exposure_time"] as? Double), 0.01, accuracy: 0.0001)
        XCTAssertEqual(exif["iso"] as? Int, 100)
        XCTAssertEqual(try XCTUnwrap(exif["focal_length"] as? Double), 5.1, accuracy: 0.01)
        let gps = try XCTUnwrap(exif["gps"] as? [String: Double])
        XCTAssertEqual(try XCTUnwrap(gps["lat"]), 40.4, accuracy: 0.0001)
        XCTAssertEqual(try XCTUnwrap(gps["lon"]), -3.7, accuracy: 0.0001)
    }

    func testMetadataOfAnImageWithoutExifHasNulls() throws {
        let source = directory.appendingPathComponent("plain.png")
        TestMedia.write(TestMedia.image(width: 40, height: 20), to: source, type: .png)
        let result = TestMedia.json(try tools.metadata(source: source.path, mime: "image/png"))
        XCTAssertEqual(result["width"] as? Int, 40)
        XCTAssertTrue(result["taken_at"] is NSNull)
        XCTAssertTrue(result["orientation"] is NSNull)
        XCTAssertTrue((result["exif"] as? [String: Any])?["gps"] is NSNull)
        XCTAssertEqual(TestMedia.code { try self.tools.metadata(source: "/missing.jpg", mime: "image/jpeg") },
                       "not_found")
    }

    // MARK: PDF

    func testPdfPagesAndPageCount() throws {
        let source = directory.appendingPathComponent("doc.pdf")
        TestMedia.pdf(to: source, pages: 3)
        let output = directory.appendingPathComponent("pdf-thumb.jpg")
        let result = TestMedia.json(try tools.pdfPage(source: source.path, output: output.path, page: 1, maxSide: 256))
        XCTAssertEqual(result["page_count"] as? Int, 3)
        XCTAssertEqual(result["height"] as? Int, 256)
        XCTAssertEqual(result["width"] as? Int, 198)
        XCTAssertFalse((result["thumbhash"] as? String ?? "").isEmpty)
        let large = TestMedia.json(try tools.pdfPage(source: source.path, output: output.path, page: 0,
                                                     maxSide: 2000))
        XCTAssertEqual(large["height"] as? Int, 1584, "twice the page size in points, under the limit")
        XCTAssertEqual(TestMedia.code {
            try self.tools.pdfPage(source: source.path, output: output.path, page: 3, maxSide: 256)
        }, "not_found")
        let garbage = directory.appendingPathComponent("bad.pdf")
        try Data("%PDF-nope".utf8).write(to: garbage)
        XCTAssertEqual(TestMedia.code {
            try self.tools.pdfPage(source: garbage.path, output: output.path, page: 0, maxSide: 256)
        }, "unsupported")
    }

    // MARK: Video

    func testVideoFrameMetadataAndPlaybackCopy() throws {
        let source = directory.appendingPathComponent("clip.mp4")
        try TestMedia.video(to: source, width: 1440, height: 1080, frames: 60, fps: 60)

        let frame = TestMedia.json(try tools.videoFrame(source: source.path,
                                                        output: directory.appendingPathComponent("v.jpg").path,
                                                        maxSide: 256, quality: 65, atMs: 1000))
        XCTAssertEqual(frame["width"] as? Int, 256)
        XCTAssertEqual(frame["height"] as? Int, 192)
        XCTAssertEqual(try XCTUnwrap(frame["duration_ms"] as? Int), 1000, accuracy: 50)
        XCTAssertFalse((frame["thumbhash"] as? String ?? "").isEmpty)

        let metadata = TestMedia.json(try tools.metadata(source: source.path, mime: "video/mp4"))
        XCTAssertEqual(metadata["width"] as? Int, 1440)
        XCTAssertEqual(metadata["height"] as? Int, 1080)
        XCTAssertTrue(metadata["orientation"] is NSNull)

        let output = directory.appendingPathComponent("clip.playback.mp4")
        let spec = #"{"short_side":720,"max_fps":30,"video_bitrate":2500000,"audio_bitrate":128000,"#
            + #""max_audio_passthrough":320000}"#
        let copy = TestMedia.json(try tools.transcodeVideo(source: source.path, output: output.path, spec: spec,
                                                           timeoutMs: 120_000))
        XCTAssertEqual(copy["width"] as? Int, 960)
        XCTAssertEqual(copy["height"] as? Int, 720)
        XCTAssertEqual(try XCTUnwrap(copy["duration_ms"] as? Int), 1000, accuracy: 100)
        XCTAssertGreaterThan(copy["size_bytes"] as? Int ?? 0, 0)
        let boxes = try TestMedia.topLevelBoxes(output)
        let moov = try XCTUnwrap(boxes.firstIndex(of: "moov"))
        let mdat = try XCTUnwrap(boxes.firstIndex(of: "mdat"))
        XCTAssertLessThan(moov, mdat, "fast start")
    }

    func testVideoErrorCodes() throws {
        let output = directory.appendingPathComponent("v.jpg").path
        XCTAssertEqual(TestMedia.code {
            try self.tools.videoFrame(source: "/missing.mp4", output: output, maxSide: 256, quality: 65, atMs: 0)
        }, "not_found")
        let garbage = directory.appendingPathComponent("garbage.mp4")
        try Data(repeating: 7, count: 4096).write(to: garbage)
        let copy = directory.appendingPathComponent("p.mp4").path
        let spec = #"{"short_side":720,"max_fps":30,"video_bitrate":2500000,"audio_bitrate":128000,"#
            + #""max_audio_passthrough":320000}"#
        XCTAssertEqual(TestMedia.code {
            try self.tools.transcodeVideo(source: garbage.path, output: copy, spec: spec, timeoutMs: 30_000)
        }, "transcode_unsupported")
        XCTAssertEqual(TestMedia.code {
            try self.tools.transcodeVideo(source: garbage.path, output: output, spec: "{}", timeoutMs: 30_000)
        }, "unsupported")
        XCTAssertEqual(TestMedia.code {
            try self.tools.transcodeVideo(source: "content://media/external/video/media/1", output: output,
                                          spec: "{}", timeoutMs: 30_000)
        }, "unsupported", "a bad spec fails before the library is asked")
    }
}
