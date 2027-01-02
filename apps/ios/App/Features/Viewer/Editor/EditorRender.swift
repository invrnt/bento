import CoreGraphics
import ImageIO
import UIKit

/// One renderer for the screen and the saved file (docs/design/photo-editor.md), in working-image pixels, with UIKit
/// drawing on a y-down `CGContext` (the SwiftUI canvas's and `UIGraphicsImageRenderer`'s).
enum EditorRender {
    static func color(_ argb: UInt32) -> UIColor {
        UIColor(red: CGFloat((argb >> 16) & 0xFF) / 255, green: CGFloat((argb >> 8) & 0xFF) / 255,
                blue: CGFloat(argb & 0xFF) / 255, alpha: CGFloat((argb >> 24) & 0xFF) / 255)
    }

    /// Dark ink on light colours, white on dark ones.
    static func contrast(_ argb: UInt32) -> UIColor {
        func channel(_ shift: UInt32) -> Double {
            let value = Double((argb >> shift) & 0xFF) / 255
            return value <= 0.03928 ? value / 12.92 : pow((value + 0.055) / 1.055, 2.4)
        }
        let luminance = 0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
        return luminance > 0.45 ? color(0xFF1C_1917) : .white
    }

    static func font(_ size: CGFloat) -> UIFont { .systemFont(ofSize: size, weight: .bold) }

    static func measure(_ text: String, _ size: CGFloat) -> CGFloat {
        (text as NSString).size(withAttributes: [.font: font(size)]).width
    }

    /// Decodes at most `maxPixels` on the long side, upright (EXIF orientation applied).
    static func decode(_ data: Data, maxPixels: Int = 3072) -> CGImage? {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil) else { return nil }
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: maxPixels,
            kCGImageSourceShouldCacheImmediately: true,
        ]
        return CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary)
    }

    /// The source turned and mirrored into an image of the working size (what the screen shows and redactions
    /// sample).
    static func working(_ source: CGImage, _ doc: EditorDoc) -> CGImage {
        guard doc.turns != 0 || doc.flipped else { return source }
        let size = CGSize(width: doc.working.width, height: doc.working.height)
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        format.opaque = source.alphaInfo == .none || source.alphaInfo == .noneSkipLast || source.alphaInfo == .noneSkipFirst
        let image = UIGraphicsImageRenderer(size: size, format: format).image { context in
            let cg = context.cgContext
            cg.translateBy(x: size.width / 2, y: size.height / 2)
            if doc.flipped { cg.scaleBy(x: -1, y: 1) }
            cg.rotate(by: CGFloat(doc.turns) * .pi / 2)
            let sw = CGFloat(source.width)
            let sh = CGFloat(source.height)
            UIImage(cgImage: source).draw(in: CGRect(x: -sw / 2, y: -sh / 2, width: sw, height: sh))
        }
        return image.cgImage ?? source
    }

    /// The whole working image in blocks of `editorPixelBlock` px, drawn under each pixelate redaction's clip.
    static func pixelated(_ base: CGImage, _ image: EditorSize) -> CGImage? {
        let block = editorPixelBlock(image)
        let cols = max(1, Int(ceil(Double(image.width) / Double(block))))
        let rows = max(1, Int(ceil(Double(image.height) / Double(block))))
        guard let small = CGContext(data: nil, width: cols, height: rows, bitsPerComponent: 8, bytesPerRow: 0,
                                    space: CGColorSpaceCreateDeviceRGB(),
                                    bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return nil }
        small.interpolationQuality = .medium
        small.draw(base, in: CGRect(x: 0, y: 0, width: cols, height: rows))
        guard let tiny = small.makeImage() else { return nil }
        let width = cols * block
        let height = rows * block
        guard let big = CGContext(data: nil, width: width, height: height, bitsPerComponent: 8, bytesPerRow: 0,
                                  space: CGColorSpaceCreateDeviceRGB(),
                                  bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return nil }
        big.interpolationQuality = .none
        big.draw(tiny, in: CGRect(x: 0, y: 0, width: width, height: height))
        return big.makeImage()
    }

    /// Every layer (not the base) in working pixels; the caller sets any view transform first.
    static func drawLayers(_ layers: [EditorLayer], in cg: CGContext, image: EditorSize, pixelated: CGImage?) {
        UIGraphicsPushContext(cg)
        defer { UIGraphicsPopContext() }
        for layer in layers { draw(layer, in: cg, image: image, pixelated: pixelated) }
    }

    private static func draw(_ layer: EditorLayer, in cg: CGContext, image: EditorSize, pixelated: CGImage?) {
        let width = editorStrokeWidth(layer.size, image)
        let ink = color(layer.color)
        switch layer {
        case let .twoPoint(shape):
            let box = EditorBox.of(shape.from, shape.to).rect
            switch shape.kind {
            case .arrow:
                drawArrow(from: shape.from, to: shape.to, width: width, color: ink)
            case .line:
                let path = UIBezierPath()
                path.move(to: shape.from.cgPoint)
                path.addLine(to: shape.to.cgPoint)
                stroke(path, width: width, color: ink)
            case .rect:
                let path = UIBezierPath(roundedRect: box, cornerRadius: width * 1.5)
                if shape.filled { ink.setFill(); path.fill() } else { stroke(path, width: width, color: ink) }
            case .ellipse:
                let path = UIBezierPath(ovalIn: box)
                if shape.filled { ink.setFill(); path.fill() } else { stroke(path, width: width, color: ink) }
            case .redact:
                guard box.width >= 1, box.height >= 1 else { return }
                if shape.redact == .pixelate, let pixelated {
                    cg.saveGState()
                    cg.clip(to: box)
                    cg.interpolationQuality = .none
                    UIImage(cgImage: pixelated).draw(in: CGRect(x: 0, y: 0, width: pixelated.width,
                                                                height: pixelated.height))
                    cg.restoreGState()
                } else {
                    color(0xFF11_1111).setFill()
                    UIRectFill(box)
                }
            default:
                break
            }
        case let .stroke(stroke):
            guard stroke.points.count > 1 else { return }
            let path = smoothPath(stroke.points)
            if stroke.highlighter {
                path.lineCapStyle = .butt
                self.stroke(path, width: width * 3.5, color: ink.withAlphaComponent(0.38), cap: .butt)
            } else {
                self.stroke(path, width: width, color: ink)
            }
        case let .text(text):
            let size = editorFontSize(text.size, image)
            let typeface = font(size)
            for (index, line) in text.text.components(separatedBy: "\n").enumerated() {
                // Placed by its top, like the other editors' `textBaseline = "top"`.
                let origin = CGPoint(x: text.at.x, y: text.at.y + CGFloat(index) * size * 1.2)
                let outline: [NSAttributedString.Key: Any] = [
                    .font: typeface, .strokeColor: contrast(text.color), .strokeWidth: max(2, size * 0.16) / size * 100,
                ]
                (line as NSString).draw(at: origin, withAttributes: outline)
                (line as NSString).draw(at: origin, withAttributes: [.font: typeface, .foregroundColor: ink])
            }
        case let .marker(marker):
            let radius = editorMarkerRadius(marker.size, image)
            let circle = CGRect(x: marker.at.x - radius, y: marker.at.y - radius, width: radius * 2, height: radius * 2)
            ink.setFill()
            UIBezierPath(ovalIn: circle).fill()
            stroke(UIBezierPath(ovalIn: circle), width: max(2, radius * 0.14), color: .white)
            let label = "\(marker.number)" as NSString
            let attributes: [NSAttributedString.Key: Any] = [.font: font(radius * 1.15),
                                                             .foregroundColor: contrast(marker.color)]
            let size = label.size(withAttributes: attributes)
            label.draw(at: CGPoint(x: marker.at.x - size.width / 2, y: marker.at.y - size.height / 2),
                       withAttributes: attributes)
        }
    }

    private static func stroke(_ path: UIBezierPath, width: CGFloat, color: UIColor, cap: CGLineCap = .round) {
        path.lineWidth = width
        path.lineCapStyle = cap
        path.lineJoinStyle = .round
        color.setStroke()
        path.stroke()
    }

    private static func drawArrow(from: EditorPoint, to: EditorPoint, width: CGFloat, color: UIColor) {
        let angle = atan2(to.y - from.y, to.x - from.x)
        let length = from.distance(to: to)
        let inset = min(width * 2.5, length * 0.4)
        let shaft = UIBezierPath()
        shaft.move(to: from.cgPoint)
        shaft.addLine(to: CGPoint(x: to.x - inset * cos(angle), y: to.y - inset * sin(angle)))
        stroke(shaft, width: width, color: color)
        let head = min(width * 4.2, length * 0.6)
        let spread = CGFloat.pi / 7
        let tip = UIBezierPath()
        tip.move(to: to.cgPoint)
        tip.addLine(to: CGPoint(x: to.x - head * cos(angle - spread), y: to.y - head * sin(angle - spread)))
        tip.addLine(to: CGPoint(x: to.x - head * cos(angle + spread), y: to.y - head * sin(angle + spread)))
        tip.close()
        color.setFill()
        tip.fill()
        tip.lineWidth = width * 0.5
        tip.lineJoinStyle = .round
        color.setStroke()
        tip.stroke()
    }

    /// Midpoint quadratic smoothing: a freehand stroke without the jitter of raw touch samples.
    private static func smoothPath(_ points: [EditorPoint]) -> UIBezierPath {
        let path = UIBezierPath()
        path.move(to: points[0].cgPoint)
        if points.count > 2 {
            for index in 1..<(points.count - 1) {
                let mid = CGPoint(x: (points[index].x + points[index + 1].x) / 2,
                                  y: (points[index].y + points[index + 1].y) / 2)
                path.addQuadCurve(to: mid, controlPoint: points[index].cgPoint)
            }
        }
        path.addLine(to: points[points.count - 1].cgPoint)
        return path
    }

    /// The saved image: the crop of the working image with the layers burned in, encoded as `mime` (JPEG at 0.92
    /// on white, or PNG).
    static func export(_ source: CGImage, _ doc: EditorDoc, mime: String) -> Data? {
        let base = working(source, doc)
        let image = doc.working
        let pixelated = doc.layers.contains(where: {
            if case let .twoPoint(shape) = $0 { return shape.kind == .redact && shape.redact == .pixelate }
            return false
        }) ? pixelated(base, image) : nil
        let crop = doc.crop
        let size = CGSize(width: max(1, crop.width.rounded()), height: max(1, crop.height.rounded()))
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        format.opaque = mime == "image/jpeg"
        let renderer = UIGraphicsImageRenderer(size: size, format: format)
        let draw: (UIGraphicsImageRendererContext) -> Void = { context in
            let cg = context.cgContext
            if mime == "image/jpeg" {
                UIColor.white.setFill()
                context.fill(CGRect(origin: .zero, size: size))
            }
            cg.translateBy(x: -crop.x.rounded(), y: -crop.y.rounded())
            UIImage(cgImage: base).draw(in: CGRect(x: 0, y: 0, width: image.width, height: image.height))
            drawLayers(doc.layers, in: cg, image: image, pixelated: pixelated)
        }
        return mime == "image/png" ? renderer.pngData(actions: draw)
            : renderer.jpegData(withCompressionQuality: 0.92, actions: draw)
    }
}
