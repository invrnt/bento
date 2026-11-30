package dev.bento.designsystem.component

import android.graphics.Bitmap
import android.util.LruCache
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

/**
 * ThumbHash decoder: a Kotlin port of `thumbHashToRGBA` and `thumbHashToApproximateAspectRatio` from
 * https://github.com/evanw/thumbhash (Copyright (c) 2023 Evan Wallace, MIT License). The backend encodes the hash
 * from the 256 px thumbnail (photo-backup-contract.md §3.1); tiles draw it as a blurred placeholder.
 */
public object ThumbHash {

    /** Decodes [hash] into `(width, height, rgba)`; both sides are ≤ 32 px and `rgba` is unpremultiplied RGBA8888. */
    public fun toRgba(hash: ByteArray): Triple<Int, Int, ByteArray> {
        require(hash.size >= 5) { "ThumbHash too short" }
        val header = Header(hash)
        val reader = AcReader(hash, start = if (header.hasAlpha) 6 else 5)
        val channels = Channels(
            header = header,
            lAc = reader.channel(header.lx, header.ly, header.lScale),
            pAc = reader.channel(3, 3, header.pScale * 1.25),
            qAc = reader.channel(3, 3, header.qScale * 1.25),
            aAc = if (header.hasAlpha) reader.channel(5, 5, header.aScale) else DoubleArray(0)
        )

        val ratio = aspectRatio(hash)
        val w = (if (ratio > 1f) 32.0 else 32.0 * ratio).roundToInt().coerceIn(1, 32)
        val h = (if (ratio > 1f) 32.0 / ratio else 32.0).roundToInt().coerceIn(1, 32)
        val rgba = ByteArray(w * h * 4)
        val fx = DoubleArray(max(header.lx, if (header.hasAlpha) 5 else 3))
        val fy = DoubleArray(max(header.ly, if (header.hasAlpha) 5 else 3))
        var i = 0
        for (y in 0 until h) {
            for (x in 0 until w) {
                for (cx in fx.indices) fx[cx] = cos(PI / w * (x + 0.5) * cx)
                for (cy in fy.indices) fy[cy] = cos(PI / h * (y + 0.5) * cy)
                channels.pixel(fx, fy, rgba, i)
                i += 4
            }
        }
        return Triple(w, h, rgba)
    }

    /** The reference decoder's header fields (DC terms, AC scales and the luminance grid size). */
    private class Header(hash: ByteArray) {
        private val header24 = u(hash, 0) or (u(hash, 1) shl 8) or (u(hash, 2) shl 16)
        private val header16 = u(hash, 3) or (u(hash, 4) shl 8)
        val lDc = (header24 and 63) / 63.0
        val pDc = ((header24 shr 6) and 63) / 31.5 - 1.0
        val qDc = ((header24 shr 12) and 63) / 31.5 - 1.0
        val lScale = ((header24 shr 18) and 31) / 31.0
        val hasAlpha = (header24 shr 23) != 0
        val pScale = ((header16 shr 3) and 63) / 63.0
        val qScale = ((header16 shr 9) and 63) / 63.0
        private val isLandscape = (header16 shr 15) != 0
        private val longSide = if (hasAlpha) 5 else 7
        val lx = max(3, if (isLandscape) longSide else header16 and 7)
        val ly = max(3, if (isLandscape) header16 and 7 else longSide)
        val aDc = if (hasAlpha) (u(hash, 5) and 15) / 15.0 else 1.0
        val aScale = (u(hash, 5) shr 4) / 15.0
    }

    /** Reads the AC nibbles in order; channels share one running index, as in the reference. */
    private class AcReader(private val hash: ByteArray, private val start: Int) {
        private var acIndex = 0

        fun channel(nx: Int, ny: Int, scale: Double): DoubleArray {
            val ac = ArrayList<Double>()
            for (cy in 0 until ny) {
                var cx = if (cy > 0) 0 else 1
                while (cx * ny < nx * (ny - cy)) {
                    val nibble = (u(hash, start + (acIndex shr 1)) shr ((acIndex and 1) shl 2)) and 15
                    ac.add((nibble / 7.5 - 1.0) * scale)
                    acIndex++
                    cx++
                }
            }
            return ac.toDoubleArray()
        }
    }

    private class Channels(
        val header: Header,
        val lAc: DoubleArray,
        val pAc: DoubleArray,
        val qAc: DoubleArray,
        val aAc: DoubleArray
    ) {
        /** Writes one pixel at [i] from the cosine bases [fx] / [fy] (same summation order as the reference). */
        fun pixel(fx: DoubleArray, fy: DoubleArray, rgba: ByteArray, i: Int) {
            val l = sumAc(header.lDc, lAc, header.lx, header.ly, fx, fy)
            var p = header.pDc
            var q = header.qDc
            var j = 0
            for (cy in 0 until 3) {
                val fy2 = fy[cy] * 2
                var cx = if (cy > 0) 0 else 1
                while (cx < 3 - cy) {
                    val f = fx[cx] * fy2
                    p += pAc[j] * f
                    q += qAc[j] * f
                    j++
                    cx++
                }
            }
            val a = if (header.hasAlpha) sumAc(header.aDc, aAc, 5, 5, fx, fy) else header.aDc

            val b = l - 2.0 / 3.0 * p
            val r = (3 * l - b + q) / 2
            val g = r - q
            rgba[i] = channel(r)
            rgba[i + 1] = channel(g)
            rgba[i + 2] = channel(b)
            rgba[i + 3] = channel(a)
        }

        /** `dc + Σ ac · fx · 2fy` over the reference's triangular `nx × ny` coefficient grid. */
        private fun sumAc(dc: Double, ac: DoubleArray, nx: Int, ny: Int, fx: DoubleArray, fy: DoubleArray): Double {
            var acc = dc
            var j = 0
            for (cy in 0 until ny) {
                val fy2 = fy[cy] * 2
                var cx = if (cy > 0) 0 else 1
                while (cx * ny < nx * (ny - cy)) {
                    acc += ac[j] * fx[cx] * fy2
                    j++
                    cx++
                }
            }
            return acc
        }
    }

    /** Approximate width / height of the original image, read from the header alone. */
    public fun aspectRatio(hash: ByteArray): Float {
        require(hash.size >= 5) { "ThumbHash too short" }
        val header = hash[3].toInt() and 0xFF
        val hasAlpha = (hash[2].toInt() and 0x80) != 0
        val isLandscape = (hash[4].toInt() and 0x80) != 0
        val lx = if (isLandscape) (if (hasAlpha) 5 else 7) else header and 7
        val ly = if (isLandscape) header and 7 else (if (hasAlpha) 5 else 7)
        // A malformed header can carry 0 here; fall back to square instead of 0 or infinity.
        if (lx == 0 || ly == 0) return 1f
        return lx.toFloat() / ly.toFloat()
    }

    /** Decodes [hash] into a small ARGB_8888 bitmap meant to be stretched under the real image. */
    public fun toBitmap(hash: ByteArray): ImageBitmap {
        val (w, h, rgba) = toRgba(hash)
        val pixels = IntArray(w * h) { k ->
            val o = k * 4
            ((rgba[o + 3].toInt() and 0xFF) shl 24) or
                ((rgba[o].toInt() and 0xFF) shl 16) or
                ((rgba[o + 1].toInt() and 0xFF) shl 8) or
                (rgba[o + 2].toInt() and 0xFF)
        }
        return Bitmap.createBitmap(pixels, w, h, Bitmap.Config.ARGB_8888).asImageBitmap()
    }

    /** Standard (or URL-safe) base64, padding optional; `null` for blank or invalid input. */
    public fun decodeBase64(value: String): ByteArray? {
        val clean = value.trim().trimEnd('=').replace('-', '+').replace('_', '/')
        if (clean.isEmpty()) return null
        val padded = clean + "=".repeat((4 - clean.length % 4) % 4)
        return try {
            java.util.Base64.getDecoder().decode(padded).takeIf { it.size >= 5 }
        } catch (_: IllegalArgumentException) {
            null
        }
    }

    private fun u(hash: ByteArray, i: Int): Int = if (i < hash.size) hash[i].toInt() and 0xFF else 0

    // Uint8Array assignment in the reference truncates toward zero after clamping to [0, 255].
    private fun channel(v: Double): Byte = max(0.0, 255.0 * min(1.0, v)).toInt().toByte()
}

/** Decoded placeholders keyed by the base64 string (≈ 4 KB each), shared by every tile. */
internal object ThumbHashCache {
    private val cache = LruCache<String, ImageBitmap>(256)
    private val invalid = LruCache<String, Boolean>(64)

    fun peek(key: String): ImageBitmap? = cache.get(key)

    /** Decodes and caches; `null` (remembered) for malformed hashes. Safe to call off the main thread. */
    fun decode(key: String): ImageBitmap? {
        cache.get(key)?.let { return it }
        if (invalid.get(key) != null) return null
        val bitmap = ThumbHash.decodeBase64(key)?.let { runCatching { ThumbHash.toBitmap(it) }.getOrNull() }
        if (bitmap == null) invalid.put(key, true) else cache.put(key, bitmap)
        return bitmap
    }
}
