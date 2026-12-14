package dev.bento.engine.bridge

import androidx.media3.common.MimeTypes
import androidx.media3.transformer.ExportException
import java.io.ByteArrayOutputStream
import java.io.File
import java.nio.ByteBuffer
import java.nio.file.Files
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

class TranscodeMathTest {
    private val spec = TranscodeMath.parseSpec(
        """{"short_side":720,"max_fps":30,"video_bitrate":2500000,"audio_bitrate":128000,""" +
            """"max_audio_passthrough":320000}"""
    )

    @Test
    fun `the engine spec parses`() {
        assertEquals(TranscodeSpec(720, 30, 2_500_000, 128_000, 320_000), spec)
    }

    @Test
    fun `a malformed or empty spec is unsupported`() {
        val zeroSide = """{"short_side":0,"max_fps":30,"video_bitrate":1,"audio_bitrate":1,"max_audio_passthrough":1}"""
        for (bad in listOf("{}", "not json", zeroSide)) {
            try {
                TranscodeMath.parseSpec(bad)
                fail("expected unsupported for $bad")
            } catch (expected: BridgeException) {
                assertEquals(BridgeException.UNSUPPORTED, expected.code)
            }
        }
    }

    @Test
    fun `only sources larger than the short side are scaled, to an even size`() {
        assertEquals(720, TranscodeMath.targetShortSide(3840, 2160, 720))
        assertEquals(720, TranscodeMath.targetShortSide(1080, 1920, 720))
        assertNull(TranscodeMath.targetShortSide(1280, 720, 720))
        assertNull(TranscodeMath.targetShortSide(640, 480, 720))
        assertNull(TranscodeMath.targetShortSide(0, 0, 720))
        assertEquals(720, TranscodeMath.targetShortSide(1920, 1080, 721))
    }

    @Test
    fun `output size keeps the aspect ratio with even sides and never upscales`() {
        assertEquals(ImageSize(1280, 720), TranscodeMath.outputSize(1920, 1080, 720))
        assertEquals(ImageSize(720, 1280), TranscodeMath.outputSize(2160, 3840, 720))
        assertEquals(ImageSize(960, 720), TranscodeMath.outputSize(4032, 3024, 720))
        assertEquals(ImageSize(640, 480), TranscodeMath.outputSize(640, 480, 720))
        val odd = TranscodeMath.outputSize(1000, 1001, 720)
        assertEquals(0, odd.width % 2)
        assertEquals(0, odd.height % 2)
    }

    @Test
    fun `frame rate is capped only when the source is faster`() {
        assertEquals(30, TranscodeMath.frameRateCap(60f, 30))
        assertEquals(30, TranscodeMath.frameRateCap(240f, 30))
        assertNull(TranscodeMath.frameRateCap(30f, 30))
        assertNull(TranscodeMath.frameRateCap(30.2f, 30))
        assertNull(TranscodeMath.frameRateCap(24f, 30))
        assertNull(TranscodeMath.frameRateCap(null, 30))
        assertNull(TranscodeMath.frameRateCap(Float.NaN, 30))
    }

    @Test
    fun `average frame rate comes from frame count and duration`() {
        assertEquals(60f, TranscodeMath.averageFrameRate(600, 10_000)!!, 0.01f)
        assertNull(TranscodeMath.averageFrameRate(null, 10_000))
        assertNull(TranscodeMath.averageFrameRate(600, 0))
    }

    @Test
    fun `aac up to the passthrough bitrate is copied, anything else is encoded`() {
        assertTrue(TranscodeMath.audioPassthrough(MimeTypes.AUDIO_AAC, 256_000, spec))
        assertTrue(TranscodeMath.audioPassthrough(MimeTypes.AUDIO_AAC, 320_000, spec))
        assertTrue(TranscodeMath.audioPassthrough(MimeTypes.AUDIO_AAC, null, spec))
        assertFalse(TranscodeMath.audioPassthrough(MimeTypes.AUDIO_AAC, 512_000, spec))
        assertFalse(TranscodeMath.audioPassthrough(MimeTypes.AUDIO_OPUS, 96_000, spec))
        assertFalse(TranscodeMath.audioPassthrough(MimeTypes.AUDIO_AMR_WB, null, spec))
        assertTrue(TranscodeMath.audioPassthrough(null, null, spec))
    }

    @Test
    fun `plan combines scaling, frame drop and audio`() {
        val plan = TranscodeMath.plan(
            SourceProbe(3840, 2160, 60f, 10_000, MimeTypes.AUDIO_RAW, null, 6),
            spec
        )
        assertEquals(TranscodePlan(720, 30, hasAudio = true, audioPassthrough = false, downmixFrom = 6), plan)
        val light = TranscodeMath.plan(SourceProbe(1280, 720, 30f, 10_000, null, null, null), spec)
        assertEquals(TranscodePlan(null, null, hasAudio = false, audioPassthrough = true, downmixFrom = null), light)
        val stereoAac = TranscodeMath.plan(SourceProbe(1920, 1080, 30f, 1_000, MimeTypes.AUDIO_AAC, 192_000, 2), spec)
        assertTrue(stereoAac.audioPassthrough)
        assertNull(stereoAac.downmixFrom)
    }

    @Test
    fun `export errors map to bridge codes`() {
        assertEquals(
            BridgeException.TRANSCODE_UNSUPPORTED,
            TranscodeMath.errorCode(ExportException.ERROR_CODE_DECODING_FORMAT_UNSUPPORTED)
        )
        assertEquals(
            BridgeException.TRANSCODE_UNSUPPORTED,
            TranscodeMath.errorCode(ExportException.ERROR_CODE_ENCODING_FORMAT_UNSUPPORTED)
        )
        assertEquals(BridgeException.NOT_FOUND, TranscodeMath.errorCode(ExportException.ERROR_CODE_IO_FILE_NOT_FOUND))
        assertEquals(
            BridgeException.PERMISSION_DENIED,
            TranscodeMath.errorCode(ExportException.ERROR_CODE_IO_NO_PERMISSION)
        )
        assertEquals(BridgeException.IO, TranscodeMath.errorCode(ExportException.ERROR_CODE_ENCODING_FAILED))
        assertEquals(BridgeException.IO, TranscodeMath.errorCode(ExportException.ERROR_CODE_MUXING_FAILED))
    }

    @Test
    fun `display size swaps for quarter turns`() {
        assertEquals(ImageSize(720, 1280), TranscodeMath.displaySize(1280, 720, 90))
        assertEquals(ImageSize(1280, 720), TranscodeMath.displaySize(1280, 720, 180))
        assertEquals(ImageSize(720, 1280), TranscodeMath.displaySize(1280, 720, 270))
    }
}

class Mp4BoxesTest {
    private val dir = Files.createTempDirectory("mp4boxes").toFile()

    @After
    fun cleanUp() {
        dir.deleteRecursively()
    }

    private fun box(type: String, body: ByteArray): ByteArray {
        val out = ByteBuffer.allocate(8 + body.size)
        out.putInt(8 + body.size)
        out.put(type.toByteArray(Charsets.ISO_8859_1))
        out.put(body)
        return out.array()
    }

    private fun stco(vararg offsets: Long): ByteArray {
        val out = ByteBuffer.allocate(8 + offsets.size * 4)
        out.putInt(0)
        out.putInt(offsets.size)
        offsets.forEach { out.putInt(it.toInt()) }
        return box("stco", out.array())
    }

    private fun moov(vararg offsets: Long): ByteArray =
        box("moov", box("trak", box("mdia", box("minf", box("stbl", stco(*offsets))))))

    private fun concat(vararg parts: ByteArray): ByteArray =
        ByteArrayOutputStream().apply { parts.forEach { write(it) } }.toByteArray()

    /** ftyp + free + mdat(two 4-byte samples) + moov whose stco points at the samples. */
    private fun moovLast(): Triple<File, ByteArray, ByteArray> {
        val ftyp = box("ftyp", "isom\u0000\u0000\u0000\u0000".toByteArray(Charsets.ISO_8859_1))
        val free = box("free", ByteArray(4))
        val sampleA = byteArrayOf(1, 2, 3, 4)
        val sampleB = byteArrayOf(5, 6, 7, 8)
        val mdatStart = (ftyp.size + free.size).toLong()
        val mdat = box("mdat", concat(sampleA, sampleB))
        val file = File(dir, "last.mp4")
        file.writeBytes(concat(ftyp, free, mdat, moov(mdatStart + 8, mdatStart + 12)))
        return Triple(file, sampleA, sampleB)
    }

    @Test
    fun `top level boxes are listed in order with their sizes`() {
        val (file) = moovLast()
        val boxes = Mp4Boxes.topLevel(file)
        assertEquals(listOf("ftyp", "free", "mdat", "moov"), boxes.map { it.type })
        assertEquals(file.length(), boxes.sumOf { it.size })
        assertFalse(Mp4Boxes.moovBeforeMdat(boxes))
    }

    @Test
    fun `64-bit box sizes are read`() {
        val large = ByteBuffer.allocate(16 + 4).apply {
            putInt(1)
            put("mdat".toByteArray(Charsets.ISO_8859_1))
            putLong(20)
            putInt(42)
        }.array()
        val file = File(dir, "large.mp4")
        file.writeBytes(concat(moov(), large))
        val boxes = Mp4Boxes.topLevel(file)
        assertEquals(listOf("moov", "mdat"), boxes.map { it.type })
        assertEquals(20L, boxes[1].size)
        assertTrue(Mp4Boxes.moovBeforeMdat(file))
    }

    @Test
    fun `moov is moved to the front and chunk offsets still point at the samples`() {
        val (file, sampleA, sampleB) = moovLast()
        val out = File(dir, "fast.mp4")
        assertTrue(Mp4Boxes.relocateMoov(file, out))
        assertEquals(file.length(), out.length())
        val boxes = Mp4Boxes.topLevel(out)
        assertEquals(listOf("ftyp", "free", "moov", "mdat"), boxes.map { it.type })
        assertTrue(Mp4Boxes.moovBeforeMdat(out))

        val bytes = out.readBytes()
        val moov = boxes.first { it.type == "moov" }
        // stco entries sit at the end of the moov box (moov > trak > mdia > minf > stbl > stco).
        val entries = ByteBuffer.wrap(bytes, (moov.offset + moov.size - 8).toInt(), 8)
        val first = entries.int
        val second = entries.int
        assertArrayEquals(sampleA, bytes.copyOfRange(first, first + 4))
        assertArrayEquals(sampleB, bytes.copyOfRange(second, second + 4))
    }

    @Test
    fun `a file that already starts with moov is left alone`() {
        val file = File(dir, "first.mp4")
        file.writeBytes(concat(box("ftyp", ByteArray(8)), moov(), box("mdat", ByteArray(4))))
        val out = File(dir, "unused.mp4")
        assertFalse(Mp4Boxes.relocateMoov(file, out))
        assertFalse(out.exists())
    }

    @Test
    fun `offsets that would overflow 32 bits abort the move`() {
        val moov = moov(0xFFFF_FFF0L)
        assertFalse(Mp4Boxes.shiftChunkOffsets(moov, 0, Long.MAX_VALUE, 0x100))
        val ok = moov(100)
        assertTrue(Mp4Boxes.shiftChunkOffsets(ok, 0, 1_000, 50))
        assertEquals(150, ByteBuffer.wrap(ok, ok.size - 4, 4).int)
    }
}
