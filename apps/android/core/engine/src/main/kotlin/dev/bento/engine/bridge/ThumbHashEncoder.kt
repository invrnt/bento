package dev.bento.engine.bridge

import android.graphics.Bitmap
import java.util.Base64
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.cos
import kotlin.math.floor
import kotlin.math.max

/**
 * Pure-Kotlin port of `rgbaToThumbHash` from https://github.com/evanw/thumbhash (Copyright (c) 2023 Evan Wallace,
 * MIT License), matching `bento/adapters/media/thumbhash.py` bit-for-bit. Runs on the already-decoded Bitmap inside
 * [AndroidMediaTools] so Android does not need to re-open WebP files through Pillow.
 */
object ThumbHashEncoder {
    const val MAX_SIDE = 100

    fun encodeRgba(w: Int, h: Int, rgba: ByteArray): ByteArray {
        require(w in 1..MAX_SIDE && h in 1..MAX_SIDE) { "${w}x$h doesn't fit in ${MAX_SIDE}x$MAX_SIDE" }
        require(rgba.size == w * h * 4) { "rgba must hold w * h * 4 bytes" }
        val pixels = w * h
        val (avgR, avgG, avgB, hasAlpha) = averageColor(rgba, pixels)
        val lLimit = if (hasAlpha) 5 else 7
        val maxDim = max(w, h)
        val lx = max(1, jsRound(lLimit * w.toDouble() / maxDim))
        val ly = max(1, jsRound(lLimit * h.toDouble() / maxDim))

        val (lum, p, q, a) = toLpqa(rgba, pixels, avgR, avgG, avgB)
        val l = encodeChannel(lum, w, h, max(3, lx), max(3, ly))
        val pCh = encodeChannel(p, w, h, 3, 3)
        val qCh = encodeChannel(q, w, h, 3, 3)
        val aCh = if (hasAlpha) encodeChannel(a, w, h, 5, 5) else ChannelResult(0.0, DoubleArray(0), 0.0)
        return packHeaderAndAc(w > h, hasAlpha, lx, ly, l, pCh, qCh, aCh)
    }

    fun encodeRgbaBase64(w: Int, h: Int, rgba: ByteArray): String =
        Base64.getEncoder().encodeToString(encodeRgba(w, h, rgba))

    /** Computes base64 ThumbHash from an in-memory [Bitmap]; returns null on any error (placeholders are optional). */
    fun encodeBitmap(bitmap: Bitmap): String? = runCatching {
        val target = MediaMath.fit(bitmap.width, bitmap.height, MAX_SIDE)
        val scaled = if (target.width == bitmap.width && target.height == bitmap.height) {
            bitmap
        } else {
            Bitmap.createScaledBitmap(bitmap, target.width, target.height, true)
        }
        try {
            val w = scaled.width
            val h = scaled.height
            val pixels = IntArray(w * h)
            scaled.getPixels(pixels, 0, w, 0, 0, w, h)
            val rgba = ByteArray(w * h * 4)
            var offset = 0
            for (argb in pixels) {
                rgba[offset] = ((argb shr 16) and 0xFF).toByte()
                rgba[offset + 1] = ((argb shr 8) and 0xFF).toByte()
                rgba[offset + 2] = (argb and 0xFF).toByte()
                rgba[offset + 3] = ((argb ushr 24) and 0xFF).toByte()
                offset += 4
            }
            encodeRgbaBase64(w, h, rgba)
        } finally {
            if (scaled !== bitmap) scaled.recycle()
        }
    }.getOrNull()

    private data class AvgColor(val r: Double, val g: Double, val b: Double, val hasAlpha: Boolean)

    private data class Lpqa(val l: DoubleArray, val p: DoubleArray, val q: DoubleArray, val a: DoubleArray)

    private data class ChannelResult(val dc: Double, val ac: DoubleArray, val scale: Double)

    private fun averageColor(rgba: ByteArray, pixels: Int): AvgColor {
        var avgR = 0.0
        var avgG = 0.0
        var avgB = 0.0
        var avgA = 0.0
        var j = 0
        while (j < pixels * 4) {
            val alpha = (rgba[j + 3].toInt() and 0xFF) / 255.0
            avgR += (alpha / 255.0) * (rgba[j].toInt() and 0xFF)
            avgG += (alpha / 255.0) * (rgba[j + 1].toInt() and 0xFF)
            avgB += (alpha / 255.0) * (rgba[j + 2].toInt() and 0xFF)
            avgA += alpha
            j += 4
        }
        if (avgA > 0.0) {
            avgR /= avgA
            avgG /= avgA
            avgB /= avgA
        }
        return AvgColor(avgR, avgG, avgB, avgA < pixels)
    }

    private fun toLpqa(rgba: ByteArray, pixels: Int, avgR: Double, avgG: Double, avgB: Double): Lpqa {
        val lum = DoubleArray(pixels)
        val p = DoubleArray(pixels)
        val q = DoubleArray(pixels)
        val a = DoubleArray(pixels)
        var idx = 0
        var j = 0
        while (j < pixels * 4) {
            val alpha = (rgba[j + 3].toInt() and 0xFF) / 255.0
            val r = avgR * (1.0 - alpha) + (alpha / 255.0) * (rgba[j].toInt() and 0xFF)
            val g = avgG * (1.0 - alpha) + (alpha / 255.0) * (rgba[j + 1].toInt() and 0xFF)
            val b = avgB * (1.0 - alpha) + (alpha / 255.0) * (rgba[j + 2].toInt() and 0xFF)
            lum[idx] = (r + g + b) / 3.0
            p[idx] = (r + g) / 2.0 - b
            q[idx] = r - g
            a[idx] = alpha
            idx += 1
            j += 4
        }
        return Lpqa(lum, p, q, a)
    }

    @Suppress("LongParameterList")
    private fun packHeaderAndAc(
        isLandscape: Boolean,
        hasAlpha: Boolean,
        lx: Int,
        ly: Int,
        l: ChannelResult,
        p: ChannelResult,
        q: ChannelResult,
        a: ChannelResult
    ): ByteArray {
        val header24 =
            jsRound(63.0 * l.dc) or
                (jsRound(31.5 + 31.5 * p.dc) shl 6) or
                (jsRound(31.5 + 31.5 * q.dc) shl 12) or
                (jsRound(31.0 * l.scale) shl 18) or
                ((if (hasAlpha) 1 else 0) shl 23)
        val header16 =
            (if (isLandscape) ly else lx) or
                (jsRound(63.0 * p.scale) shl 3) or
                (jsRound(63.0 * q.scale) shl 9) or
                ((if (isLandscape) 1 else 0) shl 15)

        val acCount = l.ac.size + p.ac.size + q.ac.size + if (hasAlpha) a.ac.size else 0
        val acStart = if (hasAlpha) 6 else 5
        val out = ByteArray(acStart + ((acCount + 1) shr 1))
        out[0] = (header24 and 0xFF).toByte()
        out[1] = ((header24 shr 8) and 0xFF).toByte()
        out[2] = ((header24 shr 16) and 0xFF).toByte()
        out[3] = (header16 and 0xFF).toByte()
        out[4] = ((header16 shr 8) and 0xFF).toByte()
        if (hasAlpha) {
            out[5] = (jsRound(15.0 * a.dc) or (jsRound(15.0 * a.scale) shl 4)).toByte()
        }

        val channels = if (hasAlpha) arrayOf(l.ac, p.ac, q.ac, a.ac) else arrayOf(l.ac, p.ac, q.ac)
        var acIndex = 0
        for (channelAc in channels) {
            for (value in channelAc) {
                val position = acStart + (acIndex shr 1)
                val nibble = jsRound(15.0 * value) shl ((acIndex and 1) shl 2)
                out[position] = ((out[position].toInt() and 0xFF) or nibble).toByte()
                acIndex += 1
            }
        }
        return out
    }

    private fun encodeChannel(channel: DoubleArray, w: Int, h: Int, nx: Int, ny: Int): ChannelResult {
        var dc = 0.0
        val ac = ArrayList<Double>(nx * ny)
        var scale = 0.0
        val pixels = (w * h).toDouble()
        val fx = DoubleArray(w)
        for (cy in 0 until ny) {
            var cx = 0
            while (cx * ny < nx * (ny - cy)) {
                for (x in 0 until w) {
                    fx[x] = cos(PI / w * cx * (x + 0.5))
                }
                var f = 0.0
                for (y in 0 until h) {
                    val fy = cos(PI / h * cy * (y + 0.5))
                    val rowStart = y * w
                    var rowDot = 0.0
                    for (x in 0 until w) {
                        rowDot += channel[rowStart + x] * fx[x]
                    }
                    f += fy * rowDot
                }
                f /= pixels
                if (cx != 0 || cy != 0) {
                    ac.add(f)
                    scale = max(scale, abs(f))
                } else {
                    dc = f
                }
                cx += 1
            }
        }
        val acArray = DoubleArray(ac.size)
        if (scale > 0.0) {
            val inv = 0.5 / scale
            for (i in ac.indices) {
                acArray[i] = 0.5 + inv * ac[i]
            }
        }
        return ChannelResult(dc, acArray, scale)
    }

    private fun jsRound(value: Double): Int = floor(value + 0.5).toInt()
}
