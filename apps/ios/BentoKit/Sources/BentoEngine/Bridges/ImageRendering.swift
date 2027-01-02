import CoreGraphics
import Foundation
import ImageIO
import UniformTypeIdentifiers

/// ImageIO decoding for the media and OCR bridges: HEIC, AVIF, DNG/RAW, JPEG, PNG, GIF/animated (first frame),
/// WebP. EXIF orientation is applied to the pixels.
enum ImageDecoding {
    /// An image source over `source`; `not_found`/`permission_denied` for unreadable files, `unsupported` when ImageIO
    /// does not recognize the bytes.
    static func imageSource(_ source: BridgeSource) throws -> CGImageSource {
        let options = [kCGImageSourceShouldCache: false] as CFDictionary
        let created: CGImageSource?
        switch source {
        case let .path(url):
            try source.checkReadable()
            created = CGImageSourceCreateWithURL(url as CFURL, options)
        case .descriptor:
            created = CGImageSourceCreateWithData(try source.readData() as CFData, options)
        }
        guard let created, CGImageSourceGetCount(created) > 0 else {
            throw BridgeFailure.error(BridgeCode.unsupported)
        }
        return created
    }

    /// Properties of the primary image (the one Photos shows for HEIC bursts and multi-image files).
    static func properties(_ source: CGImageSource) -> [CFString: Any] {
        let index = CGImageSourceGetPrimaryImageIndex(source)
        return CGImageSourceCopyPropertiesAtIndex(source, index, nil) as? [CFString: Any] ?? [:]
    }

    /// The primary image scaled to fit `maxSide` (never upscaled), orientation applied.
    static func thumbnail(_ source: CGImageSource, maxSide: Int) throws -> CGImage {
        guard maxSide > 0 else { throw BridgeFailure.error(BridgeCode.unsupported) }
        let index = CGImageSourceGetPrimaryImageIndex(source)
        let properties = properties(source)
        let width = (properties[kCGImagePropertyPixelWidth] as? NSNumber)?.intValue ?? 0
        let height = (properties[kCGImagePropertyPixelHeight] as? NSNumber)?.intValue ?? 0
        let longest = max(width, height)
        let limit = longest > 0 ? min(maxSide, longest) : maxSide
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: limit,
            kCGImageSourceShouldCacheImmediately: true,
        ]
        guard let image = CGImageSourceCreateThumbnailAtIndex(source, index, options as CFDictionary) else {
            throw BridgeFailure.error(BridgeCode.unsupported)
        }
        return image
    }
}

/// Drawing and encoding of bridge outputs: everything is rendered into 8-bit sRGB (wide-gamut, 16-bit and HDR sources
/// included), JPEG outputs are flattened on white, and files are replaced atomically.
enum ImageRendering {
    static let webPType = "org.webmproject.webp"

    /// Whether ImageIO can encode WebP on this system. iOS has no WebP encoder today, so the engine's requested WebP
    /// outputs are written as JPEG (the engine sniffs generated files by content; see ios-runtime.md §5).
    static var canEncodeWebP: Bool {
        let types = CGImageDestinationCopyTypeIdentifiers() as? [String] ?? []
        return types.contains(webPType)
    }

    static func hasAlpha(_ image: CGImage) -> Bool {
        switch image.alphaInfo {
        case .none, .noneSkipFirst, .noneSkipLast: false
        default: true
        }
    }

    /// `image` drawn at `size` in sRGB, optionally over an opaque background.
    static func render(_ image: CGImage, size: PixelSize, background: CGColor? = nil) throws -> CGImage {
        guard let context = context(size: size, data: nil) else { throw BridgeFailure.error(BridgeCode.io) }
        let rect = CGRect(x: 0, y: 0, width: size.width, height: size.height)
        if let background {
            context.setFillColor(background)
            context.fill(rect)
        }
        context.interpolationQuality = .high
        context.draw(image, in: rect)
        guard let rendered = context.makeImage() else { throw BridgeFailure.error(BridgeCode.io) }
        return rendered
    }

    /// Straight (un-premultiplied) RGBA bytes of `image` scaled to `size`, top row first.
    static func rgba(_ image: CGImage, size: PixelSize) -> [UInt8]? {
        var bytes = [UInt8](repeating: 0, count: size.width * size.height * 4)
        let drawn: Bool = bytes.withUnsafeMutableBytes { buffer in
            guard let context = context(size: size, data: buffer.baseAddress) else { return false }
            context.interpolationQuality = .high
            context.draw(image, in: CGRect(x: 0, y: 0, width: size.width, height: size.height))
            return true
        }
        guard drawn else { return nil }
        var index = 0
        while index < bytes.count {
            let alpha = Int(bytes[index + 3])
            if alpha > 0, alpha < 255 {
                for channel in 0..<3 {
                    bytes[index + channel] = UInt8(min(255, (Int(bytes[index + channel]) * 255 + alpha / 2) / alpha))
                }
            }
            index += 4
        }
        return bytes
    }

    private static func context(size: PixelSize, data: UnsafeMutableRawPointer?) -> CGContext? {
        guard size.width > 0, size.height > 0, let space = CGColorSpace(name: CGColorSpace.sRGB) else { return nil }
        return CGContext(
            data: data,
            width: size.width,
            height: size.height,
            bitsPerComponent: 8,
            bytesPerRow: data == nil ? 0 : size.width * 4,
            space: space,
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        )
    }

    /// Encodes `image` at `output` (WebP when asked for and available, else JPEG) through a temporary sibling.
    /// Returns the format actually written.
    @discardableResult
    static func write(_ image: CGImage, to output: URL, format: ImageOutputFormat, quality: Int) throws
        -> ImageOutputFormat {
        let written: ImageOutputFormat = format == .webp && canEncodeWebP ? .webp : .jpeg
        let type = written == .webp ? webPType : UTType.jpeg.identifier
        let size = PixelSize(width: image.width, height: image.height)
        let white = CGColor(srgbRed: 1, green: 1, blue: 1, alpha: 1)
        let pixels = try render(image, size: size, background: written == .jpeg && hasAlpha(image) ? white : nil)
        let temporary = temporarySibling(of: output)
        try? FileManager.default.removeItem(at: temporary)
        guard let destination = CGImageDestinationCreateWithURL(temporary as CFURL, type as CFString, 1, nil) else {
            throw BridgeFailure.error(BridgeCode.io)
        }
        let options = [kCGImageDestinationLossyCompressionQuality: Double(min(100, max(1, quality))) / 100.0]
        CGImageDestinationAddImage(destination, pixels, options as CFDictionary)
        guard CGImageDestinationFinalize(destination) else {
            try? FileManager.default.removeItem(at: temporary)
            throw BridgeFailure.error(BridgeCode.io)
        }
        try replaceFile(output, with: temporary)
        return written
    }
}
