import Foundation
import SwiftUI

/// ThumbHash decoder: a Swift port of `thumbHashToRGBA` and `thumbHashToApproximateAspectRatio` from
/// https://github.com/evanw/thumbhash (Copyright (c) 2023 Evan Wallace, MIT License), line for line with Android's
/// `ThumbHash.kt`. The engine encodes the hash from the 256 px thumbnail; tiles draw it as a blurred placeholder.
public enum ThumbHash {
    /// A decoded placeholder: both sides ≤ 32 px, unpremultiplied RGBA8888.
    public struct Pixels: Sendable, Equatable {
        public let width: Int
        public let height: Int
        public let rgba: [UInt8]
    }

    /// Decodes a hash; nil when it is too short.
    public static func decode(_ hash: [UInt8]) -> Pixels? {
        guard hash.count >= 5 else { return nil }
        let header = Header(hash)
        var reader = AcReader(hash: hash, start: header.hasAlpha ? 6 : 5)
        let lAc = reader.channel(nx: header.lx, ny: header.ly, scale: header.lScale)
        let pAc = reader.channel(nx: 3, ny: 3, scale: header.pScale * 1.25)
        let qAc = reader.channel(nx: 3, ny: 3, scale: header.qScale * 1.25)
        let aAc = header.hasAlpha ? reader.channel(nx: 5, ny: 5, scale: header.aScale) : []

        let ratio = aspectRatio(hash)
        let width = min(max(Int((ratio > 1 ? 32 : 32 * ratio).rounded()), 1), 32)
        let height = min(max(Int((ratio > 1 ? 32 / ratio : 32).rounded()), 1), 32)
        var rgba = [UInt8](repeating: 0, count: width * height * 4)
        var fx = [Double](repeating: 0, count: max(header.lx, header.hasAlpha ? 5 : 3))
        var fy = [Double](repeating: 0, count: max(header.ly, header.hasAlpha ? 5 : 3))
        var index = 0
        for y in 0..<height {
            for x in 0..<width {
                for cx in fx.indices { fx[cx] = cos(Double.pi / Double(width) * (Double(x) + 0.5) * Double(cx)) }
                for cy in fy.indices { fy[cy] = cos(Double.pi / Double(height) * (Double(y) + 0.5) * Double(cy)) }
                let l = sumAc(header.lDc, lAc, header.lx, header.ly, fx, fy)
                var p = header.pDc
                var q = header.qDc
                var j = 0
                for cy in 0..<3 {
                    let fy2 = fy[cy] * 2
                    var cx = cy > 0 ? 0 : 1
                    while cx < 3 - cy {
                        let f = fx[cx] * fy2
                        p += pAc[j] * f
                        q += qAc[j] * f
                        j += 1
                        cx += 1
                    }
                }
                let a = header.hasAlpha ? sumAc(header.aDc, aAc, 5, 5, fx, fy) : header.aDc
                let b = l - 2.0 / 3.0 * p
                let r = (3 * l - b + q) / 2
                let g = r - q
                rgba[index] = channel(r)
                rgba[index + 1] = channel(g)
                rgba[index + 2] = channel(b)
                rgba[index + 3] = channel(a)
                index += 4
            }
        }
        return Pixels(width: width, height: height, rgba: rgba)
    }

    /// Approximate width / height of the original image, read from the header alone.
    public static func aspectRatio(_ hash: [UInt8]) -> Double {
        guard hash.count >= 5 else { return 1 }
        let header = Int(hash[3])
        let hasAlpha = hash[2] & 0x80 != 0
        let isLandscape = hash[4] & 0x80 != 0
        let lx = isLandscape ? (hasAlpha ? 5 : 7) : header & 7
        let ly = isLandscape ? header & 7 : (hasAlpha ? 5 : 7)
        // A malformed header can carry 0 here; fall back to square instead of 0 or infinity.
        guard lx > 0, ly > 0 else { return 1 }
        return Double(lx) / Double(ly)
    }

    /// Standard or URL-safe base64, padding optional; nil for blank or invalid input.
    public static func bytes(fromBase64 value: String) -> [UInt8]? {
        var clean = value.trimmingCharacters(in: .whitespacesAndNewlines)
            .replacingOccurrences(of: "-", with: "+")
            .replacingOccurrences(of: "_", with: "/")
        while clean.hasSuffix("=") { clean.removeLast() }
        guard !clean.isEmpty else { return nil }
        clean += String(repeating: "=", count: (4 - clean.count % 4) % 4)
        guard let data = Data(base64Encoded: clean), data.count >= 5 else { return nil }
        return [UInt8](data)
    }

    private struct Header {
        let lDc, pDc, qDc, lScale, pScale, qScale, aDc, aScale: Double
        let hasAlpha: Bool
        let lx, ly: Int

        init(_ hash: [UInt8]) {
            func u(_ i: Int) -> Int { i < hash.count ? Int(hash[i]) : 0 }
            let header24 = u(0) | (u(1) << 8) | (u(2) << 16)
            let header16 = u(3) | (u(4) << 8)
            lDc = Double(header24 & 63) / 63
            pDc = Double((header24 >> 6) & 63) / 31.5 - 1
            qDc = Double((header24 >> 12) & 63) / 31.5 - 1
            lScale = Double((header24 >> 18) & 31) / 31
            hasAlpha = (header24 >> 23) != 0
            pScale = Double((header16 >> 3) & 63) / 63
            qScale = Double((header16 >> 9) & 63) / 63
            let isLandscape = (header16 >> 15) != 0
            let longSide = hasAlpha ? 5 : 7
            lx = max(3, isLandscape ? longSide : header16 & 7)
            ly = max(3, isLandscape ? header16 & 7 : longSide)
            aDc = hasAlpha ? Double(u(5) & 15) / 15 : 1
            aScale = Double(u(5) >> 4) / 15
        }
    }

    /// Reads the AC nibbles in order; channels share one running index, as in the reference.
    private struct AcReader {
        let hash: [UInt8]
        let start: Int
        var acIndex = 0

        mutating func channel(nx: Int, ny: Int, scale: Double) -> [Double] {
            var ac: [Double] = []
            for cy in 0..<ny {
                var cx = cy > 0 ? 0 : 1
                while cx * ny < nx * (ny - cy) {
                    let position = start + (acIndex >> 1)
                    let byte = position < hash.count ? Int(hash[position]) : 0
                    let nibble = (byte >> ((acIndex & 1) << 2)) & 15
                    ac.append((Double(nibble) / 7.5 - 1) * scale)
                    acIndex += 1
                    cx += 1
                }
            }
            return ac
        }
    }

    /// `dc + Σ ac · fx · 2fy` over the reference's triangular `nx × ny` coefficient grid.
    private static func sumAc(_ dc: Double, _ ac: [Double], _ nx: Int, _ ny: Int, _ fx: [Double],
                              _ fy: [Double]) -> Double {
        var acc = dc
        var j = 0
        for cy in 0..<ny {
            let fy2 = fy[cy] * 2
            var cx = cy > 0 ? 0 : 1
            while cx * ny < nx * (ny - cy) {
                if j < ac.count { acc += ac[j] * fx[cx] * fy2 }
                j += 1
                cx += 1
            }
        }
        return acc
    }

    /// Uint8Array assignment in the reference truncates toward zero after clamping to [0, 255].
    private static func channel(_ value: Double) -> UInt8 {
        UInt8(max(0, 255 * min(1, value)))
    }
}

/// Decoded placeholders keyed by their base64 string, shared by every tile. Decoding runs off the main thread; the
/// small `CGImage` is built and cached on the main actor.
@MainActor
final class ThumbHashImageCache {
    static let shared = ThumbHashImageCache()
    private var images: [String: Image] = [:]
    private var invalid: Set<String> = []

    func peek(_ key: String) -> Image? { images[key] }

    func image(for key: String) async -> Image? {
        if let cached = images[key] { return cached }
        if invalid.contains(key) { return nil }
        let pixels = await Task.detached(priority: .utility) { () -> ThumbHash.Pixels? in
            guard let bytes = ThumbHash.bytes(fromBase64: key) else { return nil }
            return ThumbHash.decode(bytes)
        }.value
        guard let pixels, let image = Self.makeImage(pixels) else {
            invalid.insert(key)
            return nil
        }
        if images.count >= 256 { images.removeAll(keepingCapacity: true) }
        images[key] = image
        return image
    }

    private static func makeImage(_ pixels: ThumbHash.Pixels) -> Image? {
        guard let provider = CGDataProvider(data: Data(pixels.rgba) as CFData),
              let space = CGColorSpace(name: CGColorSpace.sRGB),
              let cgImage = CGImage(
                  width: pixels.width, height: pixels.height, bitsPerComponent: 8, bitsPerPixel: 32,
                  bytesPerRow: pixels.width * 4, space: space,
                  bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.last.rawValue), provider: provider,
                  decode: nil, shouldInterpolate: true, intent: .defaultIntent
              )
        else { return nil }
        return Image(decorative: cgImage, scale: 1)
    }
}
