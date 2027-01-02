import CoreGraphics
import Foundation

// The photo editor's document (docs/design/photo-editor.md), the same model as Android's `EditorModel.kt` and the
// desktop editor: a working image (the source turned in quarter turns and maybe mirrored), a crop rectangle and
// annotation layers, all in working-image pixels. Every edit returns a new document. Pure: no UIKit.

struct EditorPoint: Hashable, Sendable {
    var x: CGFloat
    var y: CGFloat

    static func + (lhs: EditorPoint, rhs: EditorPoint) -> EditorPoint { EditorPoint(x: lhs.x + rhs.x, y: lhs.y + rhs.y) }
    static func - (lhs: EditorPoint, rhs: EditorPoint) -> EditorPoint { EditorPoint(x: lhs.x - rhs.x, y: lhs.y - rhs.y) }

    func distance(to other: EditorPoint) -> CGFloat { hypot(x - other.x, y - other.y) }

    var cgPoint: CGPoint { CGPoint(x: x, y: y) }
}

struct EditorBox: Hashable, Sendable {
    var x: CGFloat
    var y: CGFloat
    var width: CGFloat
    var height: CGFloat

    var right: CGFloat { x + width }
    var bottom: CGFloat { y + height }
    var rect: CGRect { CGRect(x: x, y: y, width: width, height: height) }

    func contains(_ point: EditorPoint, slack: CGFloat = 0) -> Bool {
        point.x >= x - slack && point.x <= right + slack && point.y >= y - slack && point.y <= bottom + slack
    }

    static func of(_ a: EditorPoint, _ b: EditorPoint) -> EditorBox {
        EditorBox(x: min(a.x, b.x), y: min(a.y, b.y), width: abs(b.x - a.x), height: abs(b.y - a.y))
    }

    func mapped(_ transform: (EditorPoint) -> EditorPoint) -> EditorBox {
        EditorBox.of(transform(EditorPoint(x: x, y: y)), transform(EditorPoint(x: right, y: bottom)))
    }
}

struct EditorSize: Hashable, Sendable {
    var width: Int
    var height: Int
}

enum EditorTool: CaseIterable, Sendable {
    case select, crop, arrow, line, rect, ellipse, pen, highlighter, text, marker, redact
}

enum EditorRedact: Sendable { case solid, pixelate }

enum EditorAspect: CaseIterable, Sendable { case free, original, square, fourThree, sixteenNine }

/// Annotation colours (ARGB): user content, the same in both themes and on every platform.
let editorColors: [UInt32] = [0xFFE5_484D, 0xFFF7_6B15, 0xFFFF_C53D, 0xFF30_A46C, 0xFF3E_63DD, 0xFFFF_FFFF, 0xFF1C_1917]

let editorMinCrop: CGFloat = 16

/// One annotation. `size` is the thickness step: 0 thin, 1 medium, 2 thick.
enum EditorLayer: Hashable, Identifiable, Sendable {
    /// Arrow, line, rectangle, ellipse and redaction: two corners or ends.
    case twoPoint(TwoPoint)
    /// Freehand and highlighter.
    case stroke(Stroke)
    case text(TextLayer)
    case marker(Marker)

    struct TwoPoint: Hashable, Sendable {
        var id: String
        var kind: EditorTool
        var from: EditorPoint
        var to: EditorPoint
        var color: UInt32
        var size: Int
        var filled = false
        var redact: EditorRedact = .solid
    }

    struct Stroke: Hashable, Sendable {
        var id: String
        var highlighter: Bool
        var points: [EditorPoint]
        var color: UInt32
        var size: Int
    }

    struct TextLayer: Hashable, Sendable {
        var id: String
        var at: EditorPoint
        var text: String
        var color: UInt32
        var size: Int
    }

    struct Marker: Hashable, Sendable {
        var id: String
        var at: EditorPoint
        var number: Int
        var color: UInt32
        var size: Int
    }

    var id: String {
        switch self {
        case let .twoPoint(layer): layer.id
        case let .stroke(layer): layer.id
        case let .text(layer): layer.id
        case let .marker(layer): layer.id
        }
    }

    var color: UInt32 {
        switch self {
        case let .twoPoint(layer): layer.color
        case let .stroke(layer): layer.color
        case let .text(layer): layer.color
        case let .marker(layer): layer.color
        }
    }

    var size: Int {
        switch self {
        case let .twoPoint(layer): layer.size
        case let .stroke(layer): layer.size
        case let .text(layer): layer.size
        case let .marker(layer): layer.size
        }
    }

    func map(_ transform: (EditorPoint) -> EditorPoint) -> EditorLayer {
        switch self {
        case var .twoPoint(layer):
            layer.from = transform(layer.from)
            layer.to = transform(layer.to)
            return .twoPoint(layer)
        case var .stroke(layer):
            layer.points = layer.points.map(transform)
            return .stroke(layer)
        case var .text(layer):
            layer.at = transform(layer.at)
            return .text(layer)
        case var .marker(layer):
            layer.at = transform(layer.at)
            return .marker(layer)
        }
    }

    func restyled(color: UInt32? = nil, size: Int? = nil) -> EditorLayer {
        switch self {
        case var .twoPoint(layer):
            layer.color = color ?? layer.color
            layer.size = size ?? layer.size
            return .twoPoint(layer)
        case var .stroke(layer):
            layer.color = color ?? layer.color
            layer.size = size ?? layer.size
            return .stroke(layer)
        case var .text(layer):
            layer.color = color ?? layer.color
            layer.size = size ?? layer.size
            return .text(layer)
        case var .marker(layer):
            layer.color = color ?? layer.color
            layer.size = size ?? layer.size
            return .marker(layer)
        }
    }

    func moved(_ delta: EditorPoint) -> EditorLayer { map { $0 + delta } }
}

struct EditorDoc: Hashable, Sendable {
    /// The source image's size, before turns.
    let source: EditorSize
    /// Clockwise quarter turns applied to the source (0 to 3).
    var turns = 0
    /// Mirrored left to right, after the turns.
    var flipped = false
    var crop: EditorBox
    var layers: [EditorLayer] = []

    init(source: EditorSize, turns: Int = 0, flipped: Bool = false, crop: EditorBox? = nil, layers: [EditorLayer] = []) {
        self.source = source
        self.turns = turns
        self.flipped = flipped
        self.crop = crop ?? EditorBox(x: 0, y: 0, width: CGFloat(source.width), height: CGFloat(source.height))
        self.layers = layers
    }

    /// The working image's size: the source with its quarter turns.
    var working: EditorSize { turns % 2 == 0 ? source : EditorSize(width: source.height, height: source.width) }

    func isEdited(initialTurns: Int = 0) -> Bool {
        let size = working
        let fullCrop = crop == EditorBox(x: 0, y: 0, width: CGFloat(size.width), height: CGFloat(size.height))
        return !layers.isEmpty || flipped || turns != editorFloorMod(initialTurns, 4) || !fullCrop
    }

    func adding(_ layer: EditorLayer) -> EditorDoc {
        var next = self
        next.layers.append(layer)
        return next
    }

    func replacing(_ layer: EditorLayer) -> EditorDoc {
        var next = self
        next.layers = layers.map { $0.id == layer.id ? layer : $0 }
        return next
    }

    func removing(_ id: String) -> EditorDoc {
        var next = self
        next.layers.removeAll { $0.id == id }
        return next
    }

    /// A quarter turn (1 clockwise, -1 counter-clockwise); layers and the crop turn with the image.
    func rotate(_ direction: Int) -> EditorDoc {
        let width = CGFloat(working.width)
        let height = CGFloat(working.height)
        let transform: (EditorPoint) -> EditorPoint = direction > 0 ? { EditorPoint(x: height - $0.y, y: $0.x) } : { EditorPoint(x: $0.y, y: width - $0.x) }
        // A mirrored image turned clockwise is the unmirrored one turned the other way, then mirrored.
        let clamped = max(-1, min(1, direction))
        let step = flipped ? -clamped : clamped
        var next = self
        next.turns = editorFloorMod(turns + step, 4)
        next.crop = crop.mapped(transform)
        next.layers = layers.map { $0.map(transform) }
        return next
    }

    /// Mirrors left to right, layers and crop included.
    func flip() -> EditorDoc {
        let width = CGFloat(working.width)
        let transform: (EditorPoint) -> EditorPoint = { EditorPoint(x: width - $0.x, y: $0.y) }
        var next = self
        next.flipped.toggle()
        next.crop = crop.mapped(transform)
        next.layers = layers.map { $0.map(transform) }
        return next
    }

    /// Width / height of `aspect` for this photo (following its orientation), or nil for free.
    func aspectValue(_ aspect: EditorAspect) -> CGFloat? {
        let size = working
        let portrait = size.height > size.width
        switch aspect {
        case .free: return nil
        case .original: return CGFloat(size.width) / CGFloat(max(1, size.height))
        case .square: return 1
        case .fourThree: return portrait ? 3.0 / 4.0 : 4.0 / 3.0
        case .sixteenNine: return portrait ? 9.0 / 16.0 : 16.0 / 9.0
        }
    }

    /// The largest centred crop of `ratio` (width / height), or the whole image for nil.
    func cropFor(_ ratio: CGFloat?) -> EditorBox {
        let w = CGFloat(working.width)
        let h = CGFloat(working.height)
        guard let ratio else { return EditorBox(x: 0, y: 0, width: w, height: h) }
        var cw = w
        var ch = cw / ratio
        if ch > h {
            ch = h
            cw = ch * ratio
        }
        return EditorBox(x: (w - cw) / 2, y: (h - ch) / 2, width: cw, height: ch)
    }

    static func start(_ source: EditorSize, turns: Int = 0) -> EditorDoc {
        var doc = EditorDoc(source: source)
        for _ in 0..<editorFloorMod(turns, 4) { doc = doc.rotate(1) }
        return doc
    }
}

func editorFloorMod(_ value: Int, _ modulus: Int) -> Int { ((value % modulus) + modulus) % modulus }

// MARK: - Crop handles

enum EditorCropHandle: CaseIterable, Sendable {
    case n, s, e, w, ne, nw, se, sw, move

    var west: Bool { self == .w || self == .nw || self == .sw }
    var east: Bool { self == .e || self == .ne || self == .se }
    var north: Bool { self == .n || self == .ne || self == .nw }
    var south: Bool { self == .s || self == .se || self == .sw }
}

func editorCropHandles(_ crop: EditorBox) -> [(EditorCropHandle, EditorPoint)] {
    [
        (.nw, EditorPoint(x: crop.x, y: crop.y)),
        (.n, EditorPoint(x: crop.x + crop.width / 2, y: crop.y)),
        (.ne, EditorPoint(x: crop.right, y: crop.y)),
        (.e, EditorPoint(x: crop.right, y: crop.y + crop.height / 2)),
        (.se, EditorPoint(x: crop.right, y: crop.bottom)),
        (.s, EditorPoint(x: crop.x + crop.width / 2, y: crop.bottom)),
        (.sw, EditorPoint(x: crop.x, y: crop.bottom)),
        (.w, EditorPoint(x: crop.x, y: crop.y + crop.height / 2)),
    ]
}

private func editorClamp(_ value: CGFloat, _ low: CGFloat, _ high: CGFloat) -> CGFloat { min(max(value, low), max(low, high)) }

/// Drags one crop handle by `delta`, kept inside `bounds`, at least `editorMinCrop` px, and at `ratio` when set.
func editorDragCrop(_ start: EditorBox, handle: EditorCropHandle, delta: EditorPoint, bounds: EditorSize, ratio: CGFloat?) -> EditorBox {
    let bw = CGFloat(bounds.width)
    let bh = CGFloat(bounds.height)
    if handle == .move {
        var moved = start
        moved.x = editorClamp(start.x + delta.x, 0, bw - start.width)
        moved.y = editorClamp(start.y + delta.y, 0, bh - start.height)
        return moved
    }
    var left = start.x
    var top = start.y
    var right = start.right
    var bottom = start.bottom
    if handle.west { left = editorClamp(left + delta.x, 0, right - editorMinCrop) }
    if handle.east { right = editorClamp(right + delta.x, left + editorMinCrop, bw) }
    if handle.north { top = editorClamp(top + delta.y, 0, bottom - editorMinCrop) }
    if handle.south { bottom = editorClamp(bottom + delta.y, top + editorMinCrop, bh) }
    guard let ratio else { return EditorBox(x: left, y: top, width: right - left, height: bottom - top) }
    let horizontal = handle.east || handle.west
    let vertical = handle.north || handle.south
    var width = right - left
    var height = bottom - top
    if horizontal && (!vertical || width / ratio >= height) { height = width / ratio } else { width = height * ratio }
    let anchorX = handle.west ? start.right : handle.east ? start.x : start.x + start.width / 2
    let anchorY = handle.north ? start.bottom : handle.south ? start.y : start.y + start.height / 2
    let maxWidth = handle.west ? anchorX : handle.east ? bw - anchorX : 2 * min(anchorX, bw - anchorX)
    let maxHeight = handle.north ? anchorY : handle.south ? bh - anchorY : 2 * min(anchorY, bh - anchorY)
    let scale = min(1, maxWidth / width, maxHeight / height)
    width *= scale
    height *= scale
    let x = handle.west ? anchorX - width : handle.east ? anchorX : anchorX - width / 2
    let y = handle.north ? anchorY - height : handle.south ? anchorY : anchorY - height / 2
    return EditorBox(x: x, y: y, width: width, height: height)
}

// MARK: - Sizes

private func editorLongSide(_ image: EditorSize) -> CGFloat { CGFloat(max(image.width, image.height)) }

/// Stroke width in working pixels, so a thick arrow looks the same on a phone photo and a screenshot.
func editorStrokeWidth(_ size: Int, _ image: EditorSize) -> CGFloat {
    max(2, (editorLongSide(image) * [0.004, 0.007, 0.012][max(0, min(2, size))]).rounded())
}

func editorFontSize(_ size: Int, _ image: EditorSize) -> CGFloat {
    max(12, (editorLongSide(image) * [0.028, 0.042, 0.064][max(0, min(2, size))]).rounded())
}

func editorMarkerRadius(_ size: Int, _ image: EditorSize) -> CGFloat { (editorFontSize(size, image) * 0.62).rounded() }

/// Pixelation block: about 1/40 of the longer side, at least 8 px.
func editorPixelBlock(_ image: EditorSize) -> Int { max(8, Int((editorLongSide(image) / 40).rounded())) }

func editorNextMarker(_ layers: [EditorLayer]) -> Int {
    let numbers = layers.compactMap { layer -> Int? in
        if case let .marker(marker) = layer { return marker.number }
        return nil
    }
    return (numbers.max() ?? 0) + 1
}

/// Too small to keep: a tap with a drawing tool, not a drag.
func editorIsDegenerate(_ layer: EditorLayer) -> Bool {
    switch layer {
    case let .twoPoint(layer): layer.from.distance(to: layer.to) < 4
    case let .stroke(layer): layer.points.count < 2
    case let .text(layer): layer.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    case .marker: false
    }
}

typealias EditorTextMeasure = (String, CGFloat) -> CGFloat

func editorApproximateTextWidth(_ text: String, _ size: CGFloat) -> CGFloat { CGFloat(text.count) * size * 0.56 }

/// A box around a text layer; `measure` gives a line's width at a font size (the renderer's real one on device).
func editorTextBox(_ layer: EditorLayer.TextLayer, _ image: EditorSize, measure: EditorTextMeasure) -> EditorBox {
    let size = editorFontSize(layer.size, image)
    let lines = layer.text.components(separatedBy: "\n")
    let width = lines.map { measure($0, size) }.max() ?? 0
    let padding = size * 0.35
    return EditorBox(x: layer.at.x - padding, y: layer.at.y - padding, width: width + padding * 2,
               height: CGFloat(lines.count) * size * 1.2 + padding * 2)
}

private func editorDistanceToSegment(_ point: EditorPoint, _ a: EditorPoint, _ b: EditorPoint) -> CGFloat {
    let dx = b.x - a.x
    let dy = b.y - a.y
    let lengthSquared = dx * dx + dy * dy
    let t = lengthSquared == 0 ? 0 : max(0, min(1, ((point.x - a.x) * dx + (point.y - a.y) * dy) / lengthSquared))
    return hypot(point.x - (a.x + t * dx), point.y - (a.y + t * dy))
}

/// Whether `point` touches `layer`, with `slack` working pixels of tolerance.
func editorHits(_ layer: EditorLayer, _ point: EditorPoint, _ image: EditorSize, slack: CGFloat,
          measure: EditorTextMeasure = editorApproximateTextWidth) -> Bool {
    let reach = editorStrokeWidth(layer.size, image) / 2 + slack
    switch layer {
    case let .twoPoint(shape):
        switch shape.kind {
        case .arrow, .line:
            return editorDistanceToSegment(point, shape.from, shape.to) <= reach
        case .ellipse:
            let box = EditorBox.of(shape.from, shape.to)
            let rx = max(box.width / 2, 1)
            let ry = max(box.height / 2, 1)
            let radial = hypot((point.x - (box.x + rx)) / rx, (point.y - (box.y + ry)) / ry)
            return shape.filled ? radial <= 1 + reach / min(rx, ry) : abs(radial - 1) * min(rx, ry) <= reach
        default:
            let box = EditorBox.of(shape.from, shape.to)
            if shape.kind == .redact || shape.filled { return box.contains(point, slack: slack) }
            let inner = EditorBox(x: box.x + reach, y: box.y + reach, width: box.width - 2 * reach,
                            height: box.height - 2 * reach)
            return box.contains(point, slack: reach) && !inner.contains(point)
        }
    case let .stroke(stroke):
        let width = stroke.highlighter ? reach * 3 : reach
        return zip(stroke.points, stroke.points.dropFirst()).contains { editorDistanceToSegment(point, $0, $1) <= width }
    case let .text(text):
        return editorTextBox(text, image, measure: measure).contains(point, slack: slack)
    case let .marker(marker):
        return point.distance(to: marker.at) <= editorMarkerRadius(marker.size, image) + slack
    }
}

/// The topmost layer under `point`, or nil.
func editorLayerAt(_ layers: [EditorLayer], _ point: EditorPoint, _ image: EditorSize, slack: CGFloat,
             measure: EditorTextMeasure = editorApproximateTextWidth) -> EditorLayer? {
    layers.last { editorHits($0, point, image, slack: slack, measure: measure) }
}

func editorLayerBounds(_ layer: EditorLayer, _ image: EditorSize, measure: EditorTextMeasure = editorApproximateTextWidth) -> EditorBox {
    switch layer {
    case let .twoPoint(shape):
        return EditorBox.of(shape.from, shape.to)
    case let .stroke(stroke):
        let xs = stroke.points.map(\.x)
        let ys = stroke.points.map(\.y)
        let minX = xs.min() ?? 0
        let minY = ys.min() ?? 0
        return EditorBox(x: minX, y: minY, width: (xs.max() ?? 0) - minX, height: (ys.max() ?? 0) - minY)
    case let .text(text):
        return editorTextBox(text, image, measure: measure)
    case let .marker(marker):
        let r = editorMarkerRadius(marker.size, image)
        return EditorBox(x: marker.at.x - r, y: marker.at.y - r, width: 2 * r, height: 2 * r)
    }
}

// MARK: - EditorHistory

struct EditorHistory: Equatable, Sendable {
    static let limit = 100

    private(set) var past: [EditorDoc]
    private(set) var present: EditorDoc
    private(set) var future: [EditorDoc]

    init(_ doc: EditorDoc) {
        past = []
        present = doc
        future = []
    }

    var canUndo: Bool { !past.isEmpty }
    var canRedo: Bool { !future.isEmpty }

    /// Records `next` as a step; the same document is not a step.
    func commit(_ next: EditorDoc) -> EditorHistory {
        guard next != present else { return self }
        var history = self
        history.past = Array((past + [present]).suffix(Self.limit))
        history.present = next
        history.future = []
        return history
    }

    func undo() -> EditorHistory {
        guard let last = past.last else { return self }
        var history = self
        history.past.removeLast()
        history.future.insert(present, at: 0)
        history.present = last
        return history
    }

    func redo() -> EditorHistory {
        guard let first = future.first else { return self }
        var history = self
        history.future.removeFirst()
        history.past.append(present)
        history.present = first
        return history
    }
}

// MARK: - Saving

/// PNG stays PNG (screenshots keep sharp text); everything else is saved as JPEG.
func editorOutputMime(_ sourceMime: String) -> String { sourceMime == "image/png" ? "image/png" : "image/jpeg" }

/// `IMG_0042.HEIC` → `IMG_0042 (editada).jpg`.
func editorFilename(_ filename: String, suffix: String, mime: String) -> String {
    let stem: String
    if let dot = filename.lastIndex(of: "."), dot > filename.startIndex {
        stem = String(filename[..<dot])
    } else {
        stem = filename
    }
    let trimmed = stem.trimmingCharacters(in: .whitespaces)
    return "\(trimmed.isEmpty ? "foto" : trimmed) (\(suffix)).\(mime == "image/png" ? "png" : "jpg")"
}
