import CoreGraphics
import Foundation

/// Swift port of `rgbaToThumbHash` from https://github.com/evanw/thumbhash (Copyright (c) 2023 Evan Wallace, MIT
/// License), following Kotlin's `ThumbHashEncoder` operation for operation so both phones produce the same bytes
/// (shared test vectors in `MediaToolsTests`). The engine keeps the hash of micro-thumbnails as their placeholder.
enum ThumbHash {
    static let maxSide = 100

    /// Base64 ThumbHash of `image`, scaled to fit 100×100; nil on any failure (placeholders are optional).
    static func base64(of image: CGImage) -> String? {
        guard let size = MediaMath.fit(width: image.width, height: image.height, maxSide: maxSide),
              let rgba = ImageRendering.rgba(image, size: size),
              let hash = encode(width: size.width, height: size.height, rgba: rgba) else { return nil }
        return Data(hash).base64EncodedString()
    }

    /// `rgba` holds `width * height * 4` straight (not premultiplied) bytes.
    static func encode(width w: Int, height h: Int, rgba: [UInt8]) -> [UInt8]? {
        guard (1...maxSide).contains(w), (1...maxSide).contains(h), rgba.count == w * h * 4 else { return nil }
        let pixels = w * h
        var avgR = 0.0, avgG = 0.0, avgB = 0.0, avgA = 0.0
        var j = 0
        while j < pixels * 4 {
            let alpha = Double(rgba[j + 3]) / 255.0
            avgR += (alpha / 255.0) * Double(rgba[j])
            avgG += (alpha / 255.0) * Double(rgba[j + 1])
            avgB += (alpha / 255.0) * Double(rgba[j + 2])
            avgA += alpha
            j += 4
        }
        if avgA > 0 {
            avgR /= avgA
            avgG /= avgA
            avgB /= avgA
        }
        let hasAlpha = avgA < Double(pixels)
        let lLimit = hasAlpha ? 5 : 7
        let maxDim = max(w, h)
        let lx = max(1, jsRound(Double(lLimit) * Double(w) / Double(maxDim)))
        let ly = max(1, jsRound(Double(lLimit) * Double(h) / Double(maxDim)))

        var lum = [Double](repeating: 0, count: pixels)
        var p = [Double](repeating: 0, count: pixels)
        var q = [Double](repeating: 0, count: pixels)
        var a = [Double](repeating: 0, count: pixels)
        j = 0
        for index in 0..<pixels {
            let alpha = Double(rgba[j + 3]) / 255.0
            let r = avgR * (1.0 - alpha) + (alpha / 255.0) * Double(rgba[j])
            let g = avgG * (1.0 - alpha) + (alpha / 255.0) * Double(rgba[j + 1])
            let b = avgB * (1.0 - alpha) + (alpha / 255.0) * Double(rgba[j + 2])
            lum[index] = (r + g + b) / 3.0
            p[index] = (r + g) / 2.0 - b
            q[index] = r - g
            a[index] = alpha
            j += 4
        }

        let l = encodeChannel(lum, w, h, max(3, lx), max(3, ly))
        let pChannel = encodeChannel(p, w, h, 3, 3)
        let qChannel = encodeChannel(q, w, h, 3, 3)
        let aChannel = hasAlpha ? encodeChannel(a, w, h, 5, 5) : Channel(dc: 0, ac: [], scale: 0)

        let isLandscape = w > h
        let header24 = jsRound(63.0 * l.dc)
            | (jsRound(31.5 + 31.5 * pChannel.dc) << 6)
            | (jsRound(31.5 + 31.5 * qChannel.dc) << 12)
            | (jsRound(31.0 * l.scale) << 18)
            | ((hasAlpha ? 1 : 0) << 23)
        let header16 = (isLandscape ? ly : lx)
            | (jsRound(63.0 * pChannel.scale) << 3)
            | (jsRound(63.0 * qChannel.scale) << 9)
            | ((isLandscape ? 1 : 0) << 15)
        let acCount = l.ac.count + pChannel.ac.count + qChannel.ac.count + (hasAlpha ? aChannel.ac.count : 0)
        let acStart = hasAlpha ? 6 : 5
        var out = [UInt8](repeating: 0, count: acStart + ((acCount + 1) >> 1))
        out[0] = UInt8(truncatingIfNeeded: header24)
        out[1] = UInt8(truncatingIfNeeded: header24 >> 8)
        out[2] = UInt8(truncatingIfNeeded: header24 >> 16)
        out[3] = UInt8(truncatingIfNeeded: header16)
        out[4] = UInt8(truncatingIfNeeded: header16 >> 8)
        if hasAlpha {
            out[5] = UInt8(truncatingIfNeeded: jsRound(15.0 * aChannel.dc) | (jsRound(15.0 * aChannel.scale) << 4))
        }
        let channels = hasAlpha ? [l.ac, pChannel.ac, qChannel.ac, aChannel.ac] : [l.ac, pChannel.ac, qChannel.ac]
        var acIndex = 0
        for channel in channels {
            for value in channel {
                let position = acStart + (acIndex >> 1)
                let nibble = jsRound(15.0 * value) << ((acIndex & 1) << 2)
                out[position] = UInt8(truncatingIfNeeded: Int(out[position]) | nibble)
                acIndex += 1
            }
        }
        return out
    }

    private struct Channel {
        var dc: Double
        var ac: [Double]
        var scale: Double
    }

    private static func encodeChannel(_ channel: [Double], _ w: Int, _ h: Int, _ nx: Int, _ ny: Int) -> Channel {
        var dc = 0.0
        var ac: [Double] = []
        ac.reserveCapacity(nx * ny)
        var scale = 0.0
        let pixels = Double(w * h)
        var fx = [Double](repeating: 0, count: w)
        for cy in 0..<ny {
            var cx = 0
            while cx * ny < nx * (ny - cy) {
                for x in 0..<w {
                    fx[x] = cos(Double.pi / Double(w) * Double(cx) * (Double(x) + 0.5))
                }
                var f = 0.0
                for y in 0..<h {
                    let fy = cos(Double.pi / Double(h) * Double(cy) * (Double(y) + 0.5))
                    let rowStart = y * w
                    var rowDot = 0.0
                    for x in 0..<w {
                        rowDot += channel[rowStart + x] * fx[x]
                    }
                    f += fy * rowDot
                }
                f /= pixels
                if cx != 0 || cy != 0 {
                    ac.append(f)
                    scale = max(scale, abs(f))
                } else {
                    dc = f
                }
                cx += 1
            }
        }
        if scale > 0 {
            let inverse = 0.5 / scale
            ac = ac.map { 0.5 + inverse * $0 }
        } else {
            ac = [Double](repeating: 0, count: ac.count)
        }
        return Channel(dc: dc, ac: ac, scale: scale)
    }

    private static func jsRound(_ value: Double) -> Int { Int((value + 0.5).rounded(.down)) }
}
