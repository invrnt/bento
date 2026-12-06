package dev.bento.engine.bridge

import org.junit.Assert.assertEquals
import org.junit.Test

class ThumbHashEncoderTest {
    @Test
    fun `matches Python reference encoder on opaque image`() {
        val rgba = intArrayOf(
            240, 30, 15, 255, 200, 90, 40, 255, 110, 140, 80, 255, 20, 60, 190, 255,
            180, 70, 50, 255, 150, 180, 90, 255, 60, 200, 140, 255, 30, 120, 230, 255,
            90, 40, 110, 255, 70, 110, 170, 255, 45, 160, 210, 255, 15, 85, 245, 255
        ).map(Int::toByte).toByteArray()
        assertEquals("HPcFdZoDd/ileYiCl4h3fU+d9sup", ThumbHashEncoder.encodeRgbaBase64(4, 3, rgba))
    }

    @Test
    fun `matches Python reference encoder on transparent image`() {
        val rgba = intArrayOf(
            250, 40, 20, 255, 210, 100, 60, 200, 90, 170, 110, 140,
            190, 80, 45, 180, 120, 210, 130, 255, 50, 150, 220, 160,
            100, 60, 150, 120, 65, 130, 195, 220, 30, 95, 240, 255,
            40, 30, 80, 90, 85, 115, 160, 175, 15, 215, 185, 240
        ).map(Int::toByte).toByteArray()
        assertEquals("XueFTBgbIIhpR5aU5/bJj51KhKt/Z6loBw==", ThumbHashEncoder.encodeRgbaBase64(3, 4, rgba))
    }
}
