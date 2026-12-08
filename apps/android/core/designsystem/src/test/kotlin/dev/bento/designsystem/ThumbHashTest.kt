package dev.bento.designsystem

import dev.bento.designsystem.component.ThumbHash
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * No Kotlin encoder exists, so hashes are built by hand following the reference bit layout
 * (github.com/evanw/thumbhash): header24 = L_dc | P_dc<<6 | Q_dc<<12 | L_scale<<18 | hasAlpha<<23,
 * header16 = lx-or-ly | P_scale<<3 | Q_scale<<9 | isLandscape<<15. Zero AC scales make the image flat (DC only).
 */
class ThumbHashTest {
    private fun hash(
        lDc: Int,
        pDc: Int,
        qDc: Int,
        count: Int,
        alpha: Int? = null,
        landscape: Boolean = false,
        lScale: Int = 0,
        acFill: Int = 0
    ): ByteArray {
        val h24 = lDc or (pDc shl 6) or (qDc shl 12) or (lScale shl 18) or ((if (alpha != null) 1 else 0) shl 23)
        val h16 = count or ((if (landscape) 1 else 0) shl 15)
        val bytes = ByteArray(40) { acFill.toByte() }
        bytes[0] = h24.toByte()
        bytes[1] = (h24 shr 8).toByte()
        bytes[2] = (h24 shr 16).toByte()
        bytes[3] = h16.toByte()
        bytes[4] = (h16 shr 8).toByte()
        if (alpha != null) bytes[5] = (alpha and 15).toByte() // a_scale = 0
        return bytes
    }

    private fun expectedRgb(lDc: Int, pDc: Int, qDc: Int): IntArray {
        val l = lDc / 63.0
        val p = pDc / 31.5 - 1
        val q = qDc / 31.5 - 1
        val b = l - 2.0 / 3.0 * p
        val r = (3 * l - b + q) / 2
        val g = r - q
        return doubleArrayOf(r, g, b).map { max(0.0, 255 * min(1.0, it)).toInt() }.toIntArray()
    }

    @Test
    fun flatColorDecodesToItsDcColor() {
        val (l, p, q) = Triple(40, 44, 20)
        val (w, h, rgba) = ThumbHash.toRgba(hash(l, p, q, count = 3))
        // Portrait, no alpha: lx = 3, ly = 7 -> ratio 3/7 -> 14 x 32.
        assertEquals(14, w)
        assertEquals(32, h)
        assertEquals(w * h * 4, rgba.size)
        val expected = expectedRgb(l, p, q)
        for (k in 0 until w * h) {
            for (ch in 0 until 3) {
                val actual = rgba[k * 4 + ch].toInt() and 0xFF
                assertTrue("pixel $k ch $ch: $actual vs ${expected[ch]}", abs(actual - expected[ch]) <= 1)
            }
            assertEquals(255, rgba[k * 4 + 3].toInt() and 0xFF)
        }
    }

    @Test
    fun neutralGreyStaysGrey() {
        val (_, _, rgba) = ThumbHash.toRgba(hash(32, 32, 32, count = 3))
        val r = rgba[0].toInt() and 0xFF
        val g = rgba[1].toInt() and 0xFF
        val b = rgba[2].toInt() and 0xFF
        assertTrue(abs(r - g) <= 6 && abs(g - b) <= 6)
        assertTrue(r in 120..140)
    }

    @Test
    fun alphaFlagDecodesAlphaDc() {
        val (w, h, rgba) = ThumbHash.toRgba(hash(63, 32, 32, count = 5, alpha = 0))
        assertEquals(32, w)
        assertEquals(32, h)
        for (k in 0 until w * h) assertEquals(0, rgba[k * 4 + 3].toInt() and 0xFF)

        val (_, _, opaque) = ThumbHash.toRgba(hash(63, 32, 32, count = 5, alpha = 15))
        for (k in 0 until 32 * 32) assertEquals(255, opaque[k * 4 + 3].toInt() and 0xFF)

        val (_, _, half) = ThumbHash.toRgba(hash(63, 32, 32, count = 5, alpha = 8))
        assertTrue(abs((half[3].toInt() and 0xFF) - 136) <= 1) // 255 * 8 / 15
    }

    @Test
    fun aspectRatioFollowsTheHeader() {
        assertEquals(3f / 7f, ThumbHash.aspectRatio(hash(0, 0, 0, count = 3)), 1e-6f)
        assertEquals(1f, ThumbHash.aspectRatio(hash(0, 0, 0, count = 7)), 1e-6f)
        assertEquals(7f / 4f, ThumbHash.aspectRatio(hash(0, 0, 0, count = 4, landscape = true)), 1e-6f)
        assertEquals(5f / 3f, ThumbHash.aspectRatio(hash(0, 0, 0, count = 3, alpha = 15, landscape = true)), 1e-6f)
        assertEquals(3f / 5f, ThumbHash.aspectRatio(hash(0, 0, 0, count = 3, alpha = 15)), 1e-6f)
    }

    @Test
    fun dimensionsNeverExceed32() {
        for (count in 0..7) {
            for (landscape in listOf(false, true)) {
                for (alpha in listOf(null, 15)) {
                    val (w, h, rgba) = ThumbHash.toRgba(
                        hash(30, 30, 30, count, alpha, landscape, lScale = 31, acFill = 0xA5)
                    )
                    assertTrue(w in 1..32 && h in 1..32)
                    assertTrue(w == 32 || h == 32)
                    assertEquals(w * h * 4, rgba.size)
                }
            }
        }
        // Landscape 7 x 4 -> 32 x round(32 / 1.75) = 18.
        val (w, h, _) = ThumbHash.toRgba(hash(0, 0, 0, count = 4, landscape = true))
        assertEquals(32, w)
        assertEquals(18, h)
    }

    @Test
    fun acTermsChangePixelsAcrossTheImage() {
        val (w, h, rgba) = ThumbHash.toRgba(hash(32, 32, 32, count = 7, lScale = 31, acFill = 0xF0))
        val first = rgba[0].toInt() and 0xFF
        val last = rgba[(w * h - 1) * 4].toInt() and 0xFF
        assertTrue(first != last)
    }

    @Test
    fun base64IsTolerant() {
        val bytes = byteArrayOf(1, 2, 3, 4, 5, 6, 0xFB.toByte())
        val padded = java.util.Base64.getEncoder().encodeToString(bytes)
        assertArrayEquals(bytes, ThumbHash.decodeBase64(padded))
        assertArrayEquals(bytes, ThumbHash.decodeBase64(padded.trimEnd('=')))
        assertArrayEquals(
            bytes,
            ThumbHash.decodeBase64(java.util.Base64.getUrlEncoder().withoutPadding().encodeToString(bytes))
        )
        assertNull(ThumbHash.decodeBase64(""))
        assertNull(ThumbHash.decodeBase64("***"))
        assertNull(ThumbHash.decodeBase64("AQID")) // valid base64, shorter than a header
    }
}
