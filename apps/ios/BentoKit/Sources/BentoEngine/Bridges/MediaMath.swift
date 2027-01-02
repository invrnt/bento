import Foundation

struct PixelSize: Equatable, Sendable {
    var width: Int
    var height: Int
}

enum ImageOutputFormat: String, Equatable, Sendable {
    case jpeg
    case webp
}

/// Pure geometry, format and date helpers of the media bridge (the Swift twin of Kotlin's `MediaMath`).
enum MediaMath {
    /// Outputs up to this side are micro-thumbnails and carry a ThumbHash.
    static let microThumbMaxSide = 256

    /// The size that fits `maxSide` keeping the aspect ratio; never upscales. Nil for non-positive input.
    static func fit(width: Int, height: Int, maxSide: Int) -> PixelSize? {
        guard width > 0, height > 0, maxSide > 0 else { return nil }
        let scale = Double(maxSide) / Double(max(width, height))
        if scale >= 1 { return PixelSize(width: width, height: height) }
        return PixelSize(
            width: max(1, Int((Double(width) * scale).rounded())),
            height: max(1, Int((Double(height) * scale).rounded()))
        )
    }

    /// `jpeg` or `webp` (normalized); anything else is `unsupported`.
    static func outputFormat(_ format: String) throws -> ImageOutputFormat {
        switch format.lowercased() {
        case "jpeg", "jpg": .jpeg
        case "webp": .webp
        default: throw BridgeFailure.error(BridgeCode.unsupported)
        }
    }

    /// The engine names what it wants by the output extension for video frames and PDF pages.
    static func format(forOutput path: String) -> ImageOutputFormat {
        path.lowercased().hasSuffix(".webp") ? .webp : .jpeg
    }

    /// Width and height as displayed: swapped for EXIF orientations 5–8 (rotated 90/270).
    static func displaySize(width: Int, height: Int, orientation: Int?) -> PixelSize {
        if let orientation, (5...8).contains(orientation) { return PixelSize(width: height, height: width) }
        return PixelSize(width: width, height: height)
    }

    /// EXIF `DateTimeOriginal` (`yyyy:MM:dd HH:mm:ss`) plus an optional `OffsetTimeOriginal` (`±hh:mm`) → ISO-8601
    /// local or offset time, as Kotlin writes it. Nil when missing, malformed, or the zero date.
    static func exifDateToISO(_ value: String?, offset: String?) -> String? {
        guard let value else { return nil }
        let chars = Array(value.trimmingCharacters(in: .whitespaces).utf8)
        guard chars.count >= 19 else { return nil }
        let layout: [(Int, UInt8?)] = [(4, UInt8(ascii: ":")), (2, UInt8(ascii: ":")), (2, UInt8(ascii: " ")),
                                       (2, UInt8(ascii: ":")), (2, UInt8(ascii: ":")), (2, nil)]
        var parts: [String] = []
        var index = 0
        for (length, separator) in layout {
            let digits = chars[index..<index + length]
            guard digits.allSatisfy({ $0 >= UInt8(ascii: "0") && $0 <= UInt8(ascii: "9") }) else { return nil }
            parts.append(String(decoding: digits, as: UTF8.self))
            index += length
            if let separator {
                guard chars[index] == separator else { return nil }
                index += 1
            }
        }
        guard parts[0] != "0000" else { return nil }
        let suffix = offset.map { $0.trimmingCharacters(in: .whitespaces) }.flatMap { isOffset($0) ? $0 : nil } ?? ""
        return "\(parts[0])-\(parts[1])-\(parts[2])T\(parts[3]):\(parts[4]):\(parts[5])\(suffix)"
    }

    private static func isOffset(_ text: String) -> Bool {
        let chars = Array(text.utf8)
        guard chars.count == 6, chars[0] == UInt8(ascii: "+") || chars[0] == UInt8(ascii: "-"),
              chars[3] == UInt8(ascii: ":") else { return false }
        return [1, 2, 4, 5].allSatisfy { chars[$0] >= UInt8(ascii: "0") && chars[$0] <= UInt8(ascii: "9") }
    }

    /// `yyyy-MM-ddTHH:mm:ssZ` in UTC (video creation dates, like Kotlin's `videoDateToIso`); nil for the QuickTime
    /// epoch (1904) and year 0.
    static func isoUTC(_ date: Date) -> String? {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: "UTC") ?? .current
        let parts = calendar.dateComponents([.year, .month, .day, .hour, .minute, .second], from: date)
        guard let year = parts.year, year > 1904 else { return nil }
        func two(_ value: Int?) -> String { String(format: "%02d", value ?? 0) }
        return String(format: "%04d", year) + "-\(two(parts.month))-\(two(parts.day))T"
            + "\(two(parts.hour)):\(two(parts.minute)):\(two(parts.second))Z"
    }
}

/// The engine's `PlaybackSpec` JSON (`architecture/video-playback-copies.md` §2).
struct TranscodeSpec: Codable, Equatable, Sendable {
    var shortSide: Int
    var maxFps: Int
    var videoBitrate: Int
    var audioBitrate: Int
    var maxAudioPassthrough: Int

    enum CodingKeys: String, CodingKey {
        case shortSide = "short_side"
        case maxFps = "max_fps"
        case videoBitrate = "video_bitrate"
        case audioBitrate = "audio_bitrate"
        case maxAudioPassthrough = "max_audio_passthrough"
    }
}

/// How one video is exported (the Swift twin of Kotlin's `TranscodePlan`).
struct TranscodePlan: Equatable, Sendable {
    /// The written size, display orientation (rotation is applied to the pixels), both sides even.
    var output: PixelSize
    /// Frames per second to render at.
    var frameRate: Int
    var hasAudio: Bool
    var audioPassthrough: Bool
    /// Channels of the encoded audio (1 or 2; 3–6 channel sources are mixed down to stereo).
    var audioChannels: Int
}

/// Pure decisions for playback copies, following Kotlin's `TranscodeMath` (JVM tested there, XCTest here).
enum TranscodeMath {
    /// Frame rates up to this much over the cap count as the cap (29.97/30.02 fps clips are not touched).
    static let frameRateTolerance: Float = 0.5

    static func parseSpec(_ json: String) throws -> TranscodeSpec {
        guard let spec = try? JSONDecoder().decode(TranscodeSpec.self, from: Data(json.utf8)),
              spec.shortSide > 0, spec.maxFps > 0, spec.videoBitrate > 0, spec.audioBitrate > 0 else {
            throw BridgeFailure.error(BridgeCode.unsupported)
        }
        return spec
    }

    /// The short side to scale to, rounded down to even, or nil when the source is not larger (never upscales).
    static func targetShortSide(width: Int, height: Int, shortSide: Int) -> Int? {
        let sourceShort = min(width, height)
        guard sourceShort > 0, sourceShort > shortSide else { return nil }
        return max(2, shortSide / 2 * 2)
    }

    /// The output size: aspect kept, both sides even (an odd source side loses one pixel).
    static func outputSize(width: Int, height: Int, shortSide: Int) -> PixelSize {
        guard let target = targetShortSide(width: width, height: height, shortSide: shortSide) else {
            return PixelSize(width: max(2, width / 2 * 2), height: max(2, height / 2 * 2))
        }
        let long = Int64(max(width, height)) * Int64(target) / Int64(min(width, height))
        let even = Int((long + 1) / 2 * 2)
        return width <= height ? PixelSize(width: target, height: even) : PixelSize(width: even, height: target)
    }

    /// The cap to apply, or nil when the source is not faster than `maxFps` (or its rate is unknown).
    static func frameRateCap(sourceFps: Float?, maxFps: Int) -> Int? {
        guard let sourceFps, sourceFps.isFinite, sourceFps > Float(maxFps) + frameRateTolerance else { return nil }
        return maxFps
    }

    /// AAC up to `maxAudioPassthrough` is copied; an AAC track whose bitrate is unknown is copied too.
    static func audioPassthrough(isAAC: Bool, bitrate: Int?, spec: TranscodeSpec) -> Bool {
        guard isAAC else { return false }
        guard let bitrate, bitrate > 0 else { return true }
        return bitrate <= spec.maxAudioPassthrough
    }

    static func plan(
        displayWidth: Int,
        displayHeight: Int,
        sourceFps: Float?,
        audio: (isAAC: Bool, bitrate: Int?, channels: Int)?,
        canPassAudioThrough: Bool,
        spec: TranscodeSpec
    ) -> TranscodePlan {
        let cap = frameRateCap(sourceFps: sourceFps, maxFps: spec.maxFps)
        let sourceRate = sourceFps.flatMap { $0.isFinite && $0 > 0 ? Int($0.rounded()) : nil }
        let passthrough = audio.map {
            canPassAudioThrough && audioPassthrough(isAAC: $0.isAAC, bitrate: $0.bitrate, spec: spec)
        } ?? false
        return TranscodePlan(
            output: outputSize(width: displayWidth, height: displayHeight, shortSide: spec.shortSide),
            frameRate: cap ?? min(sourceRate ?? spec.maxFps, spec.maxFps * 2),
            hasAudio: audio != nil,
            audioPassthrough: passthrough,
            audioChannels: min(2, max(1, audio?.channels ?? 2))
        )
    }

    /// Width and height as displayed for a track rotated by `degrees`.
    static func displaySize(width: Int, height: Int, rotation degrees: Int) -> PixelSize {
        degrees % 180 != 0 ? PixelSize(width: height, height: width) : PixelSize(width: width, height: height)
    }
}
