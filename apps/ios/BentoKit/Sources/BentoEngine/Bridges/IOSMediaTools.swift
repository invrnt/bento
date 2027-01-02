import AVFoundation
import BentoFFI
import CoreGraphics
import Foundation
import ImageIO

/// Bridge `media_tools` over the system decoders (`architecture/android-runtime.md` §5.1, the Swift twin of Kotlin's
/// `AndroidMediaTools`): ImageIO thumbnails (HEIC/AVIF/DNG/animated, EXIF orientation applied), AVFoundation poster
/// frames and metadata, CoreGraphics PDF pages, and playback copies with `IOSVideoTranscoder`. One coarse call per
/// file; outputs are written atomically. Results keep Kotlin's JSON shapes, nulls included.
///
/// iOS cannot encode WebP: outputs the engine asks for as WebP are JPEG bytes (at the path the engine chose).
public final class IOSMediaTools: BentoFFI.MediaTools, @unchecked Sendable {
    /// Resolves the `content://media/external/video/media/<id>` sources of playback copies (PhotoKit videos).
    private let photoLibrary: IOSPhotoLibrary?
    private let scratchDirectory: URL
    private let transcoder = IOSVideoTranscoder()
    /// Time allowed for reading a video's properties or one frame.
    private let probeTimeout: TimeInterval = 60

    public init(photoLibrary: IOSPhotoLibrary? = nil, scratchDirectory: URL? = nil) {
        self.photoLibrary = photoLibrary
        self.scratchDirectory = scratchDirectory
            ?? FileManager.default.temporaryDirectory.appendingPathComponent("bento-media", isDirectory: true)
    }

    // MARK: Images

    public func thumbnail(source: String, output: String, maxSide: Int32, quality: Int32, format: String) throws
        -> String {
        try bridgeCall {
            let requested = try MediaMath.outputFormat(format)
            let target = try outputURL(output)
            let imageSource = try ImageDecoding.imageSource(BridgeSource.parse(source))
            let image = try ImageDecoding.thumbnail(imageSource, maxSide: Int(maxSide))
            let hash = Int(maxSide) <= MediaMath.microThumbMaxSide ? ThumbHash.base64(of: image) : nil
            try ImageRendering.write(image, to: target, format: requested, quality: Int(quality))
            return try BridgeJSON.encode([
                "width": image.width,
                "height": image.height,
                "thumbhash": BridgeJSON.value(hash),
            ])
        }
    }

    // MARK: Video frames

    public func videoFrame(source: String, output: String, maxSide: Int32, quality: Int32, atMs: Int64) throws
        -> String {
        try bridgeCall {
            guard maxSide > 0 else { throw BridgeFailure.error(BridgeCode.unsupported) }
            let target = try outputURL(output)
            return try withVideoAsset(source) { asset in
                let boxed = Unchecked(asset)
                let side = Int(maxSide)
                let frame: Unchecked<(CGImage, Int64?)> = try Blocking.wait(timeout: probeTimeout) {
                    let asset = boxed.value
                    let tracks = try await asset.loadTracks(withMediaType: .video)
                    guard !tracks.isEmpty else { throw BridgeFailure.error(BridgeCode.unsupported) }
                    let duration = try await asset.load(.duration)
                    let durationMs = duration.isNumeric ? Int64((duration.seconds * 1000).rounded()) : nil
                    var at = max(0, atMs)
                    if let durationMs, durationMs > 0, at >= durationMs { at = durationMs / 2 }
                    let generator = AVAssetImageGenerator(asset: asset)
                    generator.appliesPreferredTrackTransform = true
                    generator.maximumSize = CGSize(width: side, height: side)
                    do {
                        let (image, _) = try await generator.image(at: CMTime(value: at, timescale: 1000))
                        return Unchecked((image, durationMs))
                    } catch {
                        throw BridgeFailure.error(Self.code(for: error, fallback: BridgeCode.unsupported))
                    }
                }
                let (image, durationMs) = frame.value
                let hash = side <= MediaMath.microThumbMaxSide ? ThumbHash.base64(of: image) : nil
                try ImageRendering.write(image, to: target, format: MediaMath.format(forOutput: output),
                                         quality: Int(quality))
                return try BridgeJSON.encode([
                    "width": image.width,
                    "height": image.height,
                    "duration_ms": BridgeJSON.value(durationMs),
                    "thumbhash": BridgeJSON.value(hash),
                ])
            }
        }
    }

    // MARK: PDF pages

    public func pdfPage(source: String, output: String, page: Int32, maxSide: Int32) throws -> String {
        try bridgeCall {
            guard maxSide > 0 else { throw BridgeFailure.error(BridgeCode.unsupported) }
            let target = try outputURL(output)
            let parsed = try BridgeSource.parse(source)
            let document: CGPDFDocument?
            switch parsed {
            case let .path(url):
                try parsed.checkReadable()
                document = CGPDFDocument(url as CFURL)
            case .descriptor:
                document = CGDataProvider(data: try parsed.readData() as CFData).flatMap { CGPDFDocument($0) }
            }
            guard let document else { throw BridgeFailure.error(BridgeCode.unsupported) }
            if document.isEncrypted, !document.unlockWithPassword("") {
                throw BridgeFailure.error(BridgeCode.unsupported)
            }
            let count = document.numberOfPages
            guard page >= 0, Int(page) < count, let pdfPage = document.page(at: Int(page) + 1) else {
                throw BridgeFailure.error(BridgeCode.notFound)
            }
            let image = try Self.render(pdfPage, maxSide: Int(maxSide))
            let format = MediaMath.format(forOutput: output)
            let quality = switch format {
            case .jpeg: 85
            case .webp: Int(maxSide) <= MediaMath.microThumbMaxSide ? 65 : 78
            }
            let hash = Int(maxSide) <= MediaMath.microThumbMaxSide ? ThumbHash.base64(of: image) : nil
            try ImageRendering.write(image, to: target, format: format, quality: quality)
            return try BridgeJSON.encode([
                "width": image.width,
                "height": image.height,
                "page_count": count,
                "thumbhash": BridgeJSON.value(hash),
            ])
        }
    }

    /// The page at twice its point size (Kotlin's rule) fitted in `maxSide`, on white, `/Rotate` applied.
    static func render(_ page: CGPDFPage, maxSide: Int) throws -> CGImage {
        let box = page.getBoxRect(.cropBox)
        guard box.width > 0, box.height > 0 else { throw BridgeFailure.error(BridgeCode.unsupported) }
        let rotation = ((Int(page.rotationAngle) % 360) + 360) % 360
        let (width, height) = rotation % 180 == 0 ? (box.width, box.height) : (box.height, box.width)
        guard let size = MediaMath.fit(width: max(1, Int(width * 2)), height: max(1, Int(height * 2)),
                                       maxSide: maxSide),
              let space = CGColorSpace(name: CGColorSpace.sRGB),
              let context = CGContext(data: nil, width: size.width, height: size.height, bitsPerComponent: 8,
                                      bytesPerRow: 0, space: space,
                                      bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue) else {
            throw BridgeFailure.error(BridgeCode.io)
        }
        context.setFillColor(CGColor(srgbRed: 1, green: 1, blue: 1, alpha: 1))
        context.fill(CGRect(x: 0, y: 0, width: size.width, height: size.height))
        context.interpolationQuality = .high
        context.scaleBy(x: CGFloat(size.width) / width, y: CGFloat(size.height) / height)
        switch rotation {
        case 90:
            context.translateBy(x: 0, y: height)
            context.rotate(by: -.pi / 2)
        case 180:
            context.translateBy(x: width, y: height)
            context.rotate(by: .pi)
        case 270:
            context.translateBy(x: width, y: 0)
            context.rotate(by: .pi / 2)
        default:
            break
        }
        context.translateBy(x: -box.minX, y: -box.minY)
        context.clip(to: box)
        context.drawPDFPage(page)
        guard let image = context.makeImage() else { throw BridgeFailure.error(BridgeCode.io) }
        return image
    }

    // MARK: Metadata

    public func metadata(source: String, mime: String) throws -> String {
        try bridgeCall {
            let object = mime.lowercased().hasPrefix("video/") ? try videoMetadata(source) : try imageMetadata(source)
            return try BridgeJSON.encode(object)
        }
    }

    private func imageMetadata(_ source: String) throws -> [String: Any] {
        let parsed = try BridgeSource.parse(source)
        try parsed.checkReadable()
        guard let imageSource = try? ImageDecoding.imageSource(parsed) else {
            // Unknown format: no metadata, like Kotlin when ExifInterface and the decoder both give up.
            return Self.metadataObject(width: nil, height: nil, durationMs: nil, takenAt: nil, orientation: nil,
                                       exif: Self.exifObject([:]))
        }
        return Self.imageMetadata(properties: ImageDecoding.properties(imageSource))
    }

    /// The metadata JSON object of an image's ImageIO properties (pure; tested with written EXIF).
    static func imageMetadata(properties: [CFString: Any]) -> [String: Any] {
        let exif = properties[kCGImagePropertyExifDictionary] as? [CFString: Any] ?? [:]
        let orientation = ((properties[kCGImagePropertyOrientation] as? NSNumber)?.intValue)
            .flatMap { (1...8).contains($0) ? $0 : nil }
        let width = ((properties[kCGImagePropertyPixelWidth] as? NSNumber)?.intValue).flatMap { $0 > 0 ? $0 : nil }
        let height = ((properties[kCGImagePropertyPixelHeight] as? NSNumber)?.intValue).flatMap { $0 > 0 ? $0 : nil }
        let display = width.flatMap { w in
            height.map { MediaMath.displaySize(width: w, height: $0, orientation: orientation) }
        }
        let takenAt = MediaMath.exifDateToISO(exif[kCGImagePropertyExifDateTimeOriginal] as? String,
                                              offset: exif[kCGImagePropertyExifOffsetTimeOriginal] as? String)
        return metadataObject(width: display?.width, height: display?.height, durationMs: nil, takenAt: takenAt,
                              orientation: orientation, exif: exifObject(properties))
    }

    /// `{make, model, lens, f_number, exposure_time, iso, focal_length, gps:{lat,lon}?}`, every key present.
    static func exifObject(_ properties: [CFString: Any]) -> [String: Any] {
        let exif = properties[kCGImagePropertyExifDictionary] as? [CFString: Any] ?? [:]
        let tiff = properties[kCGImagePropertyTIFFDictionary] as? [CFString: Any] ?? [:]
        let gps = properties[kCGImagePropertyGPSDictionary] as? [CFString: Any] ?? [:]
        func text(_ value: Any?) -> String? {
            (value as? String)?.trimmingCharacters(in: .whitespacesAndNewlines).nonEmpty
        }
        func number(_ value: Any?) -> Double? {
            (value as? NSNumber)?.doubleValue.nonNegativeFinite
        }
        let iso = ((exif[kCGImagePropertyExifISOSpeedRatings] as? [NSNumber])?.first?.intValue).flatMap {
            $0 > 0 ? $0 : nil
        }
        var point: Any = NSNull()
        if let latitude = number(gps[kCGImagePropertyGPSLatitude]),
           let longitude = number(gps[kCGImagePropertyGPSLongitude]) {
            let south = text(gps[kCGImagePropertyGPSLatitudeRef])?.uppercased() == "S"
            let west = text(gps[kCGImagePropertyGPSLongitudeRef])?.uppercased() == "W"
            point = ["lat": south ? -latitude : latitude, "lon": west ? -longitude : longitude]
        }
        return [
            "make": BridgeJSON.value(text(tiff[kCGImagePropertyTIFFMake])),
            "model": BridgeJSON.value(text(tiff[kCGImagePropertyTIFFModel])),
            "lens": BridgeJSON.value(text(exif[kCGImagePropertyExifLensModel])),
            "f_number": BridgeJSON.value(number(exif[kCGImagePropertyExifFNumber])),
            "exposure_time": BridgeJSON.value(number(exif[kCGImagePropertyExifExposureTime])),
            "iso": BridgeJSON.value(iso),
            "focal_length": BridgeJSON.value(number(exif[kCGImagePropertyExifFocalLength])),
            "gps": point,
        ]
    }

    static func metadataObject(width: Int?, height: Int?, durationMs: Int64?, takenAt: String?, orientation: Int?,
                               exif: [String: Any]) -> [String: Any] {
        [
            "width": BridgeJSON.value(width),
            "height": BridgeJSON.value(height),
            "duration_ms": BridgeJSON.value(durationMs),
            "taken_at": BridgeJSON.value(takenAt),
            "orientation": BridgeJSON.value(orientation),
            "exif": exif,
        ]
    }

    private struct VideoFacts: Sendable {
        var width: Int?
        var height: Int?
        var durationMs: Int64?
        var takenAt: String?
    }

    private func videoMetadata(_ source: String) throws -> [String: Any] {
        try withVideoAsset(source) { asset in
            let boxed = Unchecked(asset)
            let facts: VideoFacts = try Blocking.wait(timeout: probeTimeout) {
                let asset = boxed.value
                let duration = try await asset.load(.duration)
                var facts = VideoFacts()
                if duration.isNumeric, duration.seconds > 0 {
                    facts.durationMs = Int64((duration.seconds * 1000).rounded())
                }
                if let track = try await asset.loadTracks(withMediaType: .video).first {
                    let (size, transform) = try await track.load(.naturalSize, .preferredTransform)
                    let display = size.applying(transform)
                    facts.width = Int(abs(display.width).rounded())
                    facts.height = Int(abs(display.height).rounded())
                }
                if let item = try await asset.load(.creationDate), let date = try await item.load(.dateValue) {
                    facts.takenAt = MediaMath.isoUTC(date)
                }
                return facts
            }
            return Self.metadataObject(width: facts.width, height: facts.height, durationMs: facts.durationMs,
                                       takenAt: facts.takenAt, orientation: nil, exif: Self.exifObject([:]))
        }
    }

    // MARK: Playback copies

    public func transcodeVideo(source: String, output: String, spec: String, timeoutMs: Int64) throws -> String {
        try bridgeCall {
            let deadline = Date().addingTimeInterval(Double(max(1, timeoutMs)) / 1000)
            let parsedSpec = try TranscodeMath.parseSpec(spec)
            let target = try outputURL(output)
            let result = try withVideoAsset(source, playbackCopy: true) { asset in
                // AVFoundation can spend the whole deadline on a file it cannot parse; a header it would never read is
                // unsupported at once, like Media3 failing fast on Android.
                if let url = (asset as? AVURLAsset)?.url, url.isFileURL, !Self.hasMovieHeader(url) {
                    throw BridgeFailure.error(BridgeCode.transcodeUnsupported)
                }
                return try transcoder.transcode(asset: asset, output: target, spec: parsedSpec, deadline: deadline)
            }
            return try BridgeJSON.encode([
                "width": result.width,
                "height": result.height,
                "duration_ms": result.durationMs,
                "size_bytes": result.sizeBytes,
            ])
        }
    }

    /// True for an ISO base media file (MP4, MOV, M4V, 3GP): a known top-level box type at offset 4.
    static func hasMovieHeader(_ url: URL) -> Bool {
        guard let handle = try? FileHandle(forReadingFrom: url) else { return true }
        defer { try? handle.close() }
        guard let head = try? handle.read(upToCount: 8), head.count == 8 else { return false }
        let type = String(decoding: head[4..<8], as: UTF8.self)
        return ["ftyp", "moov", "mdat", "wide", "free", "skip", "pnot", "uuid"].contains(type)
    }

    // MARK: Sources

    /// An asset over `source`: an absolute path, `fd:<n>` (copied to a private file), or a PhotoKit video named by
    /// its engine URI (`content://media/external/video/media/<id>`). A library video that is only in iCloud is
    /// `not_found` for a playback copy: copies are made from local originals only (video-playback-copies.md §3).
    private func withVideoAsset<T>(_ source: String, playbackCopy: Bool = false, _ body: (AVAsset) throws -> T)
        throws -> T {
        if PhotoLibraryMapping.mediaID(fromURI: source) != nil {
            guard let photoLibrary else { throw BridgeFailure.error(BridgeCode.unsupported) }
            let asset = try photoLibrary.videoAsset(uri: source, timeout: probeTimeout)
            return try body(asset)
        }
        guard !source.hasPrefix("content://") else { throw BridgeFailure.error(BridgeCode.unsupported) }
        let parsed = try BridgeSource.parse(source)
        return try parsed.withFileURL(scratch: scratchDirectory, pathExtension: "mp4") { url in
            try body(AVURLAsset(url: url))
        }
    }

    /// The bridge code for an AVFoundation failure: formats the system cannot read are `fallback`.
    static func code(for error: Error, fallback: String) -> String {
        if let code = BridgeFailure.code(of: error) { return code }
        if error is CancellationError { return BridgeCode.cancelled }
        guard let error = error as? AVError else { return BridgeCode.io }
        switch error.code {
        case .fileFormatNotRecognized, .fileFailedToParse, .decoderNotFound, .operationNotSupportedForAsset,
             .noSourceTrack, .decodeFailed, .invalidVideoComposition, .noLongerPlayable:
            return fallback
        case .contentIsNotAuthorized, .applicationIsNotAuthorized:
            return BridgeCode.permissionDenied
        default:
            return BridgeCode.io
        }
    }
}

private extension Double {
    var nonNegativeFinite: Double? { isFinite && self >= 0 ? self : nil }
}
