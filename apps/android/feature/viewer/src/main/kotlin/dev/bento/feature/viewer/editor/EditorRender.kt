package dev.bento.feature.viewer.editor

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Matrix
import android.graphics.Paint
import android.graphics.Path
import android.graphics.Rect
import android.graphics.RectF
import android.graphics.Typeface
import java.io.ByteArrayOutputStream
import kotlin.math.atan2
import kotlin.math.ceil
import kotlin.math.cos
import kotlin.math.min
import kotlin.math.pow
import kotlin.math.roundToInt
import kotlin.math.sin

/** One renderer for the screen and the saved file (docs/design/photo-editor.md), in working-image pixels. */
object EditorRender {
    private val typeface: Typeface = Typeface.create(Typeface.DEFAULT, Typeface.BOLD)

    /** Dark ink on light colours, white on dark ones. */
    fun contrast(color: Long): Int {
        fun channel(shift: Int): Double {
            val c = ((color shr shift) and 0xFF) / 255.0
            return if (c <= 0.03928) c / 12.92 else ((c + 0.055) / 1.055).pow(2.4)
        }
        val luminance = 0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
        return if (luminance > 0.45) 0xFF1C1917.toInt() else Color.WHITE
    }

    fun textPaint(size: Float): Paint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        this.typeface = EditorRender.typeface
        textSize = size
    }

    fun measure(text: String, size: Float): Float = textPaint(size).measureText(text)

    /** The source turned and mirrored into a bitmap of the working size (what redactions sample). */
    fun working(source: Bitmap, doc: EditorDoc): Bitmap {
        if (doc.turns == 0 && !doc.flipped) return source
        val matrix = Matrix().apply {
            postRotate(doc.turns * 90f)
            if (doc.flipped) postScale(-1f, 1f)
        }
        return Bitmap.createBitmap(source, 0, 0, source.width, source.height, matrix, true)
    }

    /** The base and every layer, in working-image pixels (the caller sets any view transform first). */
    fun draw(canvas: Canvas, base: Bitmap, doc: EditorDoc, layers: List<Layer> = doc.layers) {
        val image = doc.working
        canvas.drawBitmap(base, null, RectF(0f, 0f, image.width.toFloat(), image.height.toFloat()), bitmapPaint)
        layers.forEach { drawLayer(canvas, it, base, image) }
    }

    private val bitmapPaint = Paint(Paint.FILTER_BITMAP_FLAG)

    @Suppress("LongMethod", "CyclomaticComplexMethod")
    fun drawLayer(canvas: Canvas, layer: Layer, base: Bitmap, image: ImageSize) {
        val width = strokeWidth(layer.size, image)
        val paint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            color = layer.color.toInt()
            strokeWidth = width
            strokeCap = Paint.Cap.ROUND
            strokeJoin = Paint.Join.ROUND
            style = Paint.Style.STROKE
        }
        when (layer) {
            is TwoPoint -> when (layer.kind) {
                Tool.ARROW -> drawArrow(canvas, layer.from, layer.to, width, paint)

                Tool.LINE -> canvas.drawLine(layer.from.x, layer.from.y, layer.to.x, layer.to.y, paint)

                Tool.RECT -> {
                    if (layer.filled) paint.style = Paint.Style.FILL
                    canvas.drawRoundRect(Box.of(layer.from, layer.to).rectF(), width * 1.5f, width * 1.5f, paint)
                }

                Tool.ELLIPSE -> {
                    if (layer.filled) paint.style = Paint.Style.FILL
                    canvas.drawOval(Box.of(layer.from, layer.to).rectF(), paint)
                }

                Tool.REDACT -> drawRedaction(canvas, layer, base, image)

                else -> Unit
            }

            is Stroke -> if (layer.points.size > 1) {
                if (layer.highlighter) {
                    paint.alpha = (255 * 0.38f).roundToInt()
                    paint.strokeCap = Paint.Cap.BUTT
                    paint.strokeWidth = width * 3.5f
                }
                canvas.drawPath(smoothPath(layer.points), paint)
            }

            is TextLayer -> {
                val size = fontSize(layer.size, image)
                val fill = textPaint(size).apply { color = layer.color.toInt() }
                val outline = textPaint(size).apply {
                    color = contrast(layer.color)
                    style = Paint.Style.STROKE
                    strokeWidth = maxOf(2f, size * 0.16f)
                    strokeJoin = Paint.Join.ROUND
                }
                layer.text.split("\n").forEachIndexed { index, line ->
                    // Text is placed by its top, like the desktop editor's `textBaseline = "top"`.
                    val baseline = layer.at.y + index * size * 1.2f - fill.fontMetrics.ascent
                    canvas.drawText(line, layer.at.x, baseline, outline)
                    canvas.drawText(line, layer.at.x, baseline, fill)
                }
            }

            is Marker -> {
                val radius = markerRadius(layer.size, image)
                paint.style = Paint.Style.FILL
                canvas.drawCircle(layer.at.x, layer.at.y, radius, paint)
                val ring = Paint(Paint.ANTI_ALIAS_FLAG).apply {
                    color = Color.WHITE
                    style = Paint.Style.STROKE
                    strokeWidth = maxOf(2f, radius * 0.14f)
                }
                canvas.drawCircle(layer.at.x, layer.at.y, radius, ring)
                val label = textPaint(radius * 1.15f).apply {
                    color = contrast(layer.color)
                    textAlign = Paint.Align.CENTER
                }
                val metrics = label.fontMetrics
                canvas.drawText(
                    layer.number.toString(),
                    layer.at.x,
                    layer.at.y - (metrics.ascent + metrics.descent) / 2,
                    label
                )
            }
        }
    }

    private fun Box.rectF() = RectF(x, y, right, bottom)

    private fun drawArrow(canvas: Canvas, from: Pt, to: Pt, width: Float, paint: Paint) {
        val angle = atan2(to.y - from.y, to.x - from.x)
        val length = from.distanceTo(to)
        val inset = min(width * 2.5f, length * 0.4f)
        canvas.drawLine(from.x, from.y, to.x - inset * cos(angle), to.y - inset * sin(angle), paint)
        val head = min(width * 4.2f, length * 0.6f)
        val spread = (Math.PI / 7).toFloat()
        val path = Path().apply {
            moveTo(to.x, to.y)
            lineTo(to.x - head * cos(angle - spread), to.y - head * sin(angle - spread))
            lineTo(to.x - head * cos(angle + spread), to.y - head * sin(angle + spread))
            close()
        }
        canvas.drawPath(path, Paint(paint).apply { style = Paint.Style.FILL })
    }

    /** Midpoint quadratic smoothing: a freehand stroke without the jitter of raw touch samples. */
    private fun smoothPath(points: List<Pt>): Path = Path().apply {
        moveTo(points[0].x, points[0].y)
        for (index in 1 until points.size - 1) {
            val mid = Pt((points[index].x + points[index + 1].x) / 2, (points[index].y + points[index + 1].y) / 2)
            quadTo(points[index].x, points[index].y, mid.x, mid.y)
        }
        lineTo(points.last().x, points.last().y)
    }

    private fun drawRedaction(canvas: Canvas, layer: TwoPoint, base: Bitmap, image: ImageSize) {
        val box = Box.of(layer.from, layer.to)
        if (box.width < 1 || box.height < 1) return
        if (layer.redact == RedactStyle.SOLID) {
            canvas.drawRect(box.rectF(), Paint().apply { color = 0xFF111111.toInt() })
            return
        }
        // Sample the photo itself, never the marks drawn over it.
        val scaleX = base.width / image.width.toFloat()
        val scaleY = base.height / image.height.toFloat()
        val left = (box.x * scaleX).roundToInt().coerceIn(0, base.width - 1)
        val top = (box.y * scaleY).roundToInt().coerceIn(0, base.height - 1)
        val right = (box.right * scaleX).roundToInt().coerceIn(left + 1, base.width)
        val bottom = (box.bottom * scaleY).roundToInt().coerceIn(top + 1, base.height)
        val block = pixelBlock(image)
        val cols = ceil(box.width / block).toInt().coerceAtLeast(1)
        val rows = ceil(box.height / block).toInt().coerceAtLeast(1)
        val region = Bitmap.createBitmap(base, left, top, right - left, bottom - top)
        val small = Bitmap.createScaledBitmap(region, cols, rows, true)
        canvas.save()
        canvas.clipRect(box.rectF())
        canvas.drawBitmap(
            small,
            Rect(0, 0, cols, rows),
            RectF(box.x, box.y, box.x + cols * block, box.y + rows * block),
            Paint().apply { isFilterBitmap = false }
        )
        canvas.restore()
        if (region !== base) region.recycle()
        small.recycle()
    }

    /** The saved image: the crop of the working image with the layers burned in, encoded as [mime]. */
    fun export(source: Bitmap, doc: EditorDoc, mime: String): ByteArray {
        val base = working(source, doc)
        val crop = doc.crop
        val width = crop.width.roundToInt().coerceAtLeast(1)
        val height = crop.height.roundToInt().coerceAtLeast(1)
        val out = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
        val canvas = Canvas(out)
        if (mime == "image/jpeg") canvas.drawColor(Color.WHITE)
        canvas.save()
        canvas.clipRect(0f, 0f, width.toFloat(), height.toFloat())
        canvas.translate(-crop.x.roundToInt().toFloat(), -crop.y.roundToInt().toFloat())
        draw(canvas, base, doc)
        canvas.restore()
        val bytes = ByteArrayOutputStream()
        val format = if (mime == "image/png") Bitmap.CompressFormat.PNG else Bitmap.CompressFormat.JPEG
        out.compress(format, JPEG_QUALITY, bytes)
        out.recycle()
        if (base !== source) base.recycle()
        return bytes.toByteArray()
    }

    private const val JPEG_QUALITY = 92
}
