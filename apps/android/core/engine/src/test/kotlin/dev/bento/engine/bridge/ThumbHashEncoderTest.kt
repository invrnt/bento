package dev.bento.engine.bridge

import org.junit.Assert.assertEquals
import org.junit.Test

class ThumbHashEncoderTest {
    @Test
    fun `matches Python reference encoder on opaque gradient`() {
        val rgba = ByteArray(4 * 3 * 4)
        var i = 0
        for (y in 0 until 3) {
            for (x in 0 until 4) {
                rgba[i++] = (x * 80).toByte()
                rgba[i++] = (y * 100).toByte()
                rgba[i++] = 180.toByte()
                rgba[i++] = 255.toByte()
            }
        }
        assertEquals("4SUORaBwd3hxh3iHeIiHh4BxCOeH", ThumbHashEncoder.encodeRgbaBase64(4, 3, rgba))
    }

    @Test
    fun `matches Python reference encoder on transparent image`() {
        val rgba = ByteArray(3 * 4 * 4)
        var i = 0
        for (y in 0 until 4) {
            for (x in 0 until 3) {
                rgba[i++] = 220.toByte()
                rgba[i++] = (x * 90).toByte()
                rgba[i++] = (y * 70).toByte()
                rgba[i++] = (if ((x + y) % 2 == 0) 128 else 255).toByte()
            }
        }
        assertEquals("YgmLVBQbkAiIh5iXR/Z4f3iHh0cXd3hwBw==", ThumbHashEncoder.encodeRgbaBase64(3, 4, rgba))
    }
}
