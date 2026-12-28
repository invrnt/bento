package dev.bento.feature.viewer.editor

import kotlin.math.abs
import kotlin.math.hypot
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

/*
 * The photo editor's document (docs/design/photo-editor.md), the same model as the desktop editor
 * (apps/web/src/features/photos/editor/editorModel.ts): a working image (the source turned in quarter turns and maybe
 * mirrored), a crop rectangle and annotation layers, all in working-image pixels. Every edit returns a new document.
 */

data class Pt(val x: Float, val y: Float) {
    operator fun plus(other: Pt) = Pt(x + other.x, y + other.y)

    operator fun minus(other: Pt) = Pt(x - other.x, y - other.y)

    fun distanceTo(other: Pt): Float = hypot(x - other.x, y - other.y)
}

data class Box(val x: Float, val y: Float, val width: Float, val height: Float) {
    val right: Float get() = x + width
    val bottom: Float get() = y + height

    fun contains(point: Pt, slack: Float = 0f): Boolean =
        point.x >= x - slack && point.x <= right + slack && point.y >= y - slack && point.y <= bottom + slack

    companion object {
        fun of(a: Pt, b: Pt) = Box(min(a.x, b.x), min(a.y, b.y), abs(b.x - a.x), abs(b.y - a.y))
    }
}

data class ImageSize(val width: Int, val height: Int)

enum class Tool { SELECT, CROP, ARROW, LINE, RECT, ELLIPSE, PEN, HIGHLIGHTER, TEXT, MARKER, REDACT }

enum class RedactStyle { SOLID, PIXELATE }

enum class Aspect { FREE, ORIGINAL, SQUARE, FOUR_THREE, SIXTEEN_NINE }

/** Annotation colours (ARGB): user content, the same in both themes and on desktop. */
val EditorColors: List<Long> =
    listOf(0xFFE5484D, 0xFFF76B15, 0xFFFFC53D, 0xFF30A46C, 0xFF3E63DD, 0xFFFFFFFF, 0xFF1C1917)

const val MIN_CROP = 16f

sealed interface Layer {
    val id: String
    val color: Long

    /** Thickness step: 0 thin, 1 medium, 2 thick. */
    val size: Int

    fun map(transform: (Pt) -> Pt): Layer

    fun restyle(color: Long = this.color, size: Int = this.size): Layer
}

/** Arrow, line, rectangle, ellipse and redaction: two corners or ends. */
data class TwoPoint(
    override val id: String,
    val kind: Tool,
    val from: Pt,
    val to: Pt,
    override val color: Long,
    override val size: Int,
    val filled: Boolean = false,
    val redact: RedactStyle = RedactStyle.SOLID
) : Layer {
    override fun map(transform: (Pt) -> Pt) = copy(from = transform(from), to = transform(to))

    override fun restyle(color: Long, size: Int) = copy(color = color, size = size)
}

/** Freehand and highlighter. */
data class Stroke(
    override val id: String,
    val highlighter: Boolean,
    val points: List<Pt>,
    override val color: Long,
    override val size: Int
) : Layer {
    override fun map(transform: (Pt) -> Pt) = copy(points = points.map(transform))

    override fun restyle(color: Long, size: Int) = copy(color = color, size = size)
}

data class TextLayer(
    override val id: String,
    val at: Pt,
    val text: String,
    override val color: Long,
    override val size: Int
) : Layer {
    override fun map(transform: (Pt) -> Pt) = copy(at = transform(at))

    override fun restyle(color: Long, size: Int) = copy(color = color, size = size)
}

data class Marker(
    override val id: String,
    val at: Pt,
    val number: Int,
    override val color: Long,
    override val size: Int
) : Layer {
    override fun map(transform: (Pt) -> Pt) = copy(at = transform(at))

    override fun restyle(color: Long, size: Int) = copy(color = color, size = size)
}

data class EditorDoc(
    /** The source image's size, before turns. */
    val source: ImageSize,
    /** Clockwise quarter turns applied to the source (0 to 3). */
    val turns: Int = 0,
    /** Mirrored left to right, after the turns. */
    val flipped: Boolean = false,
    val crop: Box = Box(0f, 0f, source.width.toFloat(), source.height.toFloat()),
    val layers: List<Layer> = emptyList()
) {
    /** The working image's size: the source with its quarter turns. */
    val working: ImageSize get() = if (turns % 2 == 0) source else ImageSize(source.height, source.width)

    fun isEdited(initialTurns: Int = 0): Boolean {
        val size = working
        val fullCrop = crop == Box(0f, 0f, size.width.toFloat(), size.height.toFloat())
        return layers.isNotEmpty() || flipped || turns != Math.floorMod(initialTurns, 4) || !fullCrop
    }

    fun add(layer: Layer) = copy(layers = layers + layer)

    fun replace(layer: Layer) = copy(layers = layers.map { if (it.id == layer.id) layer else it })

    fun remove(id: String) = copy(layers = layers.filterNot { it.id == id })

    /** A quarter turn (1 clockwise, -1 counter-clockwise); layers and the crop turn with the image. */
    fun rotate(direction: Int): EditorDoc {
        val (width, height) = working
        val transform: (Pt) -> Pt =
            if (direction > 0) {
                { Pt(height - it.y, it.x) }
            } else {
                { Pt(it.y, width - it.x) }
            }
        // A mirrored image turned clockwise is the unmirrored one turned the other way, then mirrored.
        val step = if (flipped) -direction.coerceIn(-1, 1) else direction.coerceIn(-1, 1)
        return copy(
            turns = Math.floorMod(turns + step, 4),
            crop = crop.mapped(transform),
            layers = layers.map { it.map(transform) }
        )
    }

    /** Mirrors left to right, layers and crop included. */
    fun flip(): EditorDoc {
        val width = working.width
        val transform: (Pt) -> Pt = { Pt(width - it.x, it.y) }
        return copy(flipped = !flipped, crop = crop.mapped(transform), layers = layers.map { it.map(transform) })
    }

    /** Width / height of [aspect] for this photo (following its orientation), or null for free. */
    fun aspectValue(aspect: Aspect): Float? {
        val size = working
        val portrait = size.height > size.width
        return when (aspect) {
            Aspect.FREE -> null
            Aspect.ORIGINAL -> size.width.toFloat() / size.height
            Aspect.SQUARE -> 1f
            Aspect.FOUR_THREE -> if (portrait) 3f / 4f else 4f / 3f
            Aspect.SIXTEEN_NINE -> if (portrait) 9f / 16f else 16f / 9f
        }
    }

    /** The largest centred crop of [ratio] (width / height), or the whole image for null. */
    fun cropFor(ratio: Float?): Box {
        val w = working.width.toFloat()
        val h = working.height.toFloat()
        if (ratio == null) return Box(0f, 0f, w, h)
        var cw = w
        var ch = cw / ratio
        if (ch > h) {
            ch = h
            cw = ch * ratio
        }
        return Box((w - cw) / 2, (h - ch) / 2, cw, ch)
    }

    companion object {
        fun start(source: ImageSize, turns: Int = 0): EditorDoc {
            var doc = EditorDoc(source)
            repeat(Math.floorMod(turns, 4)) { doc = doc.rotate(1) }
            return doc
        }
    }
}

private fun Box.mapped(transform: (Pt) -> Pt) = Box.of(transform(Pt(x, y)), transform(Pt(right, bottom)))

enum class CropHandle { N, S, E, W, NE, NW, SE, SW, MOVE }

private val CropHandle.west get() = this == CropHandle.W || this == CropHandle.NW || this == CropHandle.SW
private val CropHandle.east get() = this == CropHandle.E || this == CropHandle.NE || this == CropHandle.SE
private val CropHandle.north get() = this == CropHandle.N || this == CropHandle.NE || this == CropHandle.NW
private val CropHandle.south get() = this == CropHandle.S || this == CropHandle.SE || this == CropHandle.SW

fun cropHandles(crop: Box): List<Pair<CropHandle, Pt>> = listOf(
    CropHandle.NW to Pt(crop.x, crop.y),
    CropHandle.N to Pt(crop.x + crop.width / 2, crop.y),
    CropHandle.NE to Pt(crop.right, crop.y),
    CropHandle.E to Pt(crop.right, crop.y + crop.height / 2),
    CropHandle.SE to Pt(crop.right, crop.bottom),
    CropHandle.S to Pt(crop.x + crop.width / 2, crop.bottom),
    CropHandle.SW to Pt(crop.x, crop.bottom),
    CropHandle.W to Pt(crop.x, crop.y + crop.height / 2)
)

/** Drags one crop handle by [delta], kept inside [bounds], at least [MIN_CROP] px, and at [ratio] when set. */
@Suppress("CyclomaticComplexMethod")
fun dragCrop(start: Box, handle: CropHandle, delta: Pt, bounds: ImageSize, ratio: Float?): Box {
    val bw = bounds.width.toFloat()
    val bh = bounds.height.toFloat()
    if (handle == CropHandle.MOVE) {
        return start.copy(
            x = (start.x + delta.x).coerceIn(0f, bw - start.width),
            y = (start.y + delta.y).coerceIn(0f, bh - start.height)
        )
    }
    var left = start.x
    var top = start.y
    var right = start.right
    var bottom = start.bottom
    if (handle.west) left = (left + delta.x).coerceIn(0f, right - MIN_CROP)
    if (handle.east) right = (right + delta.x).coerceIn(left + MIN_CROP, bw)
    if (handle.north) top = (top + delta.y).coerceIn(0f, bottom - MIN_CROP)
    if (handle.south) bottom = (bottom + delta.y).coerceIn(top + MIN_CROP, bh)
    if (ratio == null) return Box(left, top, right - left, bottom - top)
    val horizontal = handle.east || handle.west
    val vertical = handle.north || handle.south
    var width = right - left
    var height = bottom - top
    if (horizontal && (!vertical || width / ratio >= height)) height = width / ratio else width = height * ratio
    val anchorX = if (handle.west) {
        start.right
    } else if (handle.east) {
        start.x
    } else {
        start.x + start.width / 2
    }
    val anchorY = if (handle.north) {
        start.bottom
    } else if (handle.south) {
        start.y
    } else {
        start.y + start.height / 2
    }
    val maxWidth = if (handle.west) {
        anchorX
    } else if (handle.east) {
        bw - anchorX
    } else {
        2 * min(anchorX, bw - anchorX)
    }
    val maxHeight = if (handle.north) {
        anchorY
    } else if (handle.south) {
        bh - anchorY
    } else {
        2 * min(anchorY, bh - anchorY)
    }
    val scale = minOf(1f, maxWidth / width, maxHeight / height)
    width *= scale
    height *= scale
    val x = if (handle.west) {
        anchorX - width
    } else if (handle.east) {
        anchorX
    } else {
        anchorX - width / 2
    }
    val y = if (handle.north) {
        anchorY - height
    } else if (handle.south) {
        anchorY
    } else {
        anchorY - height / 2
    }
    return Box(x, y, width, height)
}

// Sizes -----------------------------------------------------------------------------------------------------------

private fun longSide(image: ImageSize) = max(image.width, image.height).toFloat()

/** Stroke width in working pixels, so a thick arrow looks the same on a phone photo and a screenshot. */
fun strokeWidth(size: Int, image: ImageSize): Float =
    max(2f, (longSide(image) * floatArrayOf(0.004f, 0.007f, 0.012f)[size.coerceIn(0, 2)]).roundToInt().toFloat())

fun fontSize(size: Int, image: ImageSize): Float =
    max(12f, (longSide(image) * floatArrayOf(0.028f, 0.042f, 0.064f)[size.coerceIn(0, 2)]).roundToInt().toFloat())

fun markerRadius(size: Int, image: ImageSize): Float = (fontSize(size, image) * 0.62f).roundToInt().toFloat()

/** Pixelation block: about 1/40 of the longer side, at least 8 px. */
fun pixelBlock(image: ImageSize): Int = max(8, (longSide(image) / 40).roundToInt())

fun nextMarkerNumber(layers: List<Layer>): Int = (layers.filterIsInstance<Marker>().maxOfOrNull { it.number } ?: 0) + 1

/** Too small to keep: a tap with a drawing tool, not a drag. */
fun isDegenerate(layer: Layer): Boolean = when (layer) {
    is TwoPoint -> layer.from.distanceTo(layer.to) < 4f
    is Stroke -> layer.points.size < 2
    is TextLayer -> layer.text.isBlank()
    is Marker -> false
}

fun Layer.moved(delta: Pt): Layer = map { it + delta }

/** A box around a text layer; [measure] gives a line's width at a font size (the renderer's real one on device). */
fun textBox(layer: TextLayer, image: ImageSize, measure: (String, Float) -> Float): Box {
    val size = fontSize(layer.size, image)
    val lines = layer.text.split("\n")
    val width = lines.maxOf { measure(it, size) }
    val padding = size * 0.35f
    return Box(layer.at.x - padding, layer.at.y - padding, width + padding * 2, lines.size * size * 1.2f + padding * 2)
}

fun approximateTextWidth(text: String, size: Float): Float = text.length * size * 0.56f

private fun distanceToSegment(point: Pt, a: Pt, b: Pt): Float {
    val dx = b.x - a.x
    val dy = b.y - a.y
    val lengthSquared = dx * dx + dy * dy
    val t = if (lengthSquared ==
        0f
    ) {
        0f
    } else {
        (((point.x - a.x) * dx + (point.y - a.y) * dy) / lengthSquared).coerceIn(0f, 1f)
    }
    return hypot(point.x - (a.x + t * dx), point.y - (a.y + t * dy))
}

/** Whether [point] touches [layer], with [slack] working pixels of tolerance. */
fun hits(
    layer: Layer,
    point: Pt,
    image: ImageSize,
    slack: Float,
    measure: (String, Float) -> Float = ::approximateTextWidth
): Boolean {
    val reach = strokeWidth(layer.size, image) / 2 + slack
    return when (layer) {
        is TwoPoint -> when (layer.kind) {
            Tool.ARROW, Tool.LINE -> distanceToSegment(point, layer.from, layer.to) <= reach

            Tool.ELLIPSE -> {
                val box = Box.of(layer.from, layer.to)
                val rx = max(box.width / 2, 1f)
                val ry = max(box.height / 2, 1f)
                val radial = hypot((point.x - (box.x + rx)) / rx, (point.y - (box.y + ry)) / ry)
                if (layer.filled) radial <= 1 + reach / min(rx, ry) else abs(radial - 1) * min(rx, ry) <= reach
            }

            else -> {
                val box = Box.of(layer.from, layer.to)
                if (layer.kind == Tool.REDACT || layer.filled) {
                    box.contains(point, slack)
                } else {
                    box.contains(point, reach) &&
                        !Box(
                            box.x + reach,
                            box.y + reach,
                            box.width - 2 * reach,
                            box.height - 2 * reach
                        ).contains(point)
                }
            }
        }

        is Stroke -> {
            val width = if (layer.highlighter) reach * 3 else reach
            layer.points.zipWithNext().any { (a, b) -> distanceToSegment(point, a, b) <= width }
        }

        is TextLayer -> textBox(layer, image, measure).contains(point, slack)

        is Marker -> point.distanceTo(layer.at) <= markerRadius(layer.size, image) + slack
    }
}

/** The topmost layer under [point], or null. */
fun layerAt(
    layers: List<Layer>,
    point: Pt,
    image: ImageSize,
    slack: Float,
    measure: (String, Float) -> Float = ::approximateTextWidth
): Layer? = layers.lastOrNull { hits(it, point, image, slack, measure) }

fun layerBounds(layer: Layer, image: ImageSize, measure: (String, Float) -> Float = ::approximateTextWidth): Box =
    when (layer) {
        is TwoPoint -> Box.of(layer.from, layer.to)

        is Stroke -> Box(
            layer.points.minOf { it.x },
            layer.points.minOf { it.y },
            layer.points.maxOf { it.x } - layer.points.minOf { it.x },
            layer.points.maxOf { it.y } - layer.points.minOf { it.y }
        )

        is TextLayer -> textBox(layer, image, measure)

        is Marker -> markerRadius(layer.size, image).let { r -> Box(layer.at.x - r, layer.at.y - r, 2 * r, 2 * r) }
    }

// History ---------------------------------------------------------------------------------------------------------

data class History(val past: List<EditorDoc>, val present: EditorDoc, val future: List<EditorDoc>) {
    val canUndo: Boolean get() = past.isNotEmpty()
    val canRedo: Boolean get() = future.isNotEmpty()

    /** Records [next] as a step; the same document is not a step. */
    fun commit(next: EditorDoc): History =
        if (next == present) this else History((past + present).takeLast(LIMIT), next, emptyList())

    fun undo(): History = past.lastOrNull()?.let { History(past.dropLast(1), it, listOf(present) + future) } ?: this

    fun redo(): History = future.firstOrNull()?.let { History(past + present, it, future.drop(1)) } ?: this

    companion object {
        private const val LIMIT = 100

        fun of(doc: EditorDoc) = History(emptyList(), doc, emptyList())
    }
}

// Saving ----------------------------------------------------------------------------------------------------------

/** PNG stays PNG (screenshots keep sharp text); everything else is saved as JPEG. */
fun outputMime(sourceMime: String): String = if (sourceMime == "image/png") "image/png" else "image/jpeg"

/** `IMG_0042.HEIC` → `IMG_0042 (editada).jpg`. */
fun editedFilename(filename: String, suffix: String, mime: String): String {
    val dot = filename.lastIndexOf('.')
    val stem = (if (dot > 0) filename.substring(0, dot) else filename).trim().ifEmpty { "foto" }
    return "$stem ($suffix).${if (mime == "image/png") "png" else "jpg"}"
}
