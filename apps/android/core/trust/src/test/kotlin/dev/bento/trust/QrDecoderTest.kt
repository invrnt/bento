package dev.bento.trust

import com.google.zxing.BarcodeFormat
import com.google.zxing.qrcode.QRCodeWriter
import java.nio.ByteBuffer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class QrDecoderTest {
    private val link = "bento://join?v=1&c=K7Q2-MXR9-T4WA"
    private val decoder = QrDecoder()

    /** A camera frame with a QR code of [side] px in it; rows are padded to [stride], the last one is not. */
    private fun frame(text: String, turned: Boolean = false, side: Int = 300): ByteBuffer {
        val matrix = QRCodeWriter().encode(text, BarcodeFormat.QR_CODE, side, side)
        val bytes = ByteArray(STRIDE * (HEIGHT - 1) + WIDTH) { 0xC0.toByte() }
        for (y in 0 until side) {
            for (x in 0 until side) {
                val dark = if (turned) matrix[y, side - 1 - x] else matrix[x, y]
                bytes[(y + 90) * STRIDE + x + 170] = if (dark) 0x20 else 0xE0.toByte()
            }
        }
        return ByteBuffer.wrap(bytes)
    }

    private fun decode(frame: ByteBuffer) = decoder.decode(frame, STRIDE, WIDTH, HEIGHT)

    @Test
    fun readsACodeInsideAPaddedFrame() = assertEquals(link, decode(frame(link)))

    @Test
    fun readsACodeTurnedLikeAPortraitPhone() = assertEquals(link, decode(frame(link, turned = true)))

    @Test
    fun aFrameWithoutACodeIsNullAndTheNextOneStillReads() {
        assertNull(decode(ByteBuffer.wrap(ByteArray(STRIDE * HEIGHT) { 0x7F })))
        assertNull(decode(ByteBuffer.wrap(ByteArray(STRIDE * HEIGHT) { (it * 31 % 251).toByte() })))
        assertEquals(link, decode(frame(link)))
    }

    private companion object {
        const val WIDTH = 640
        const val HEIGHT = 480
        const val STRIDE = 704
    }
}
