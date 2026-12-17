package dev.bento.engine.bridge

import dev.bento.engine.ffi.HostBridgeException
import java.io.IOException
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test

class RustBridgesTest {
    private val calls = mutableListOf<String>()

    private val mediaTools = object : MediaTools {
        override fun thumbnail(source: String, output: String, maxSide: Int, quality: Int, format: String): String {
            calls += "thumbnail:$source:$output:$maxSide:$quality:$format"
            return """{"width":256,"height":192}"""
        }

        override fun videoFrame(source: String, output: String, maxSide: Int, quality: Int, atMs: Long): String {
            calls += "videoFrame:$source:$atMs"
            return "{}"
        }

        override fun pdfPage(source: String, output: String, page: Int, maxSide: Int): String =
            throw BridgeException(BridgeException.UNSUPPORTED, "no pdf renderer for /secret/file.pdf")

        override fun metadata(source: String, mime: String): String = throw IOException("disk on fire at /secret")

        override fun transcodeVideo(source: String, output: String, spec: String, timeoutMs: Long): String {
            calls += "transcodeVideo:$source:$output:$spec:$timeoutMs"
            return """{"width":1280,"height":720,"duration_ms":2000,"size_bytes":10}"""
        }
    }

    private val ocr = object : Ocr {
        override fun available() = true

        override fun recognize(source: String, maxSide: Int): String = """{"text":"$source:$maxSide"}"""
    }

    private val mediaStore = object : MediaStoreSource {
        override fun access() = """{"full":true}"""

        override fun buckets() = "[]"

        override fun scan(bucketId: String, afterMediaId: Long, limit: Int) = "scan:$bucketId:$afterMediaId:$limit"

        override fun changes(sinceGeneration: Long, limit: Int) = "changes:$sinceGeneration:$limit"

        @Suppress("ktlint:standard:function-naming")
        override fun media_changes(sinceGeneration: Long) = "media_changes:$sinceGeneration"

        override fun exists(mediaIds: String) = mediaIds

        override fun openFd(uri: String, requireOriginal: Boolean): Int =
            throw BridgeException(BridgeException.PERMISSION_DENIED, "denied $uri")
    }

    private val conditions = object : DeviceConditions {
        override fun snapshot() = """{"charging":true}"""

        @Suppress("ktlint:standard:function-naming")
        override fun time_zone_id() = "America/Bogota"
    }

    private val notifier = object : Notifier {
        override fun emit(event: String, payloadJson: String) {
            calls += "emit:$event:$payloadJson"
        }
    }

    private val contentImports = object : ContentImports {
        override fun describe(handle: Long) = "describe:$handle"

        override fun adopt(handle: Long): Int = throw IllegalStateException("handle $handle already adopted")
    }

    private val set = BridgeSet(mediaTools, ocr, mediaStore, conditions, notifier, contentImports)

    private fun failure(block: () -> Unit): HostBridgeException.Failed {
        try {
            block()
        } catch (failed: HostBridgeException.Failed) {
            return failed
        }
        throw AssertionError("expected HostBridgeException.Failed")
    }

    @Test
    fun `every bridge of the set is handed to rust`() {
        val host = set.toHostBridges()
        assertNotNull(host.mediaTools)
        assertNotNull(host.ocr)
        assertNotNull(host.mediaStore)
        assertNotNull(host.conditions)
        assertNotNull(host.notifier)
        assertNotNull(host.contentImports)
    }

    @Test
    fun `calls are forwarded with their arguments and results`() {
        val host = set.toHostBridges()
        assertEquals(
            """{"width":256,"height":192}""",
            host.mediaTools!!.thumbnail("fd:7", "/cache/t.webp", 256, 80, "webp")
        )
        host.mediaTools!!.videoFrame("/v.mp4", "/cache/f.jpg", 512, 70, 1_500L)
        assertEquals(listOf("thumbnail:fd:7:/cache/t.webp:256:80:webp", "videoFrame:/v.mp4:1500"), calls.take(2))
        assertTrue(host.ocr!!.available())
        assertEquals("""{"text":"fd:3:2048"}""", host.ocr!!.recognize("fd:3", 2048))
        assertEquals("scan:42:7:100", host.mediaStore!!.scan("42", 7L, 100))
        assertEquals("changes:3:50", host.mediaStore!!.changes(3L, 50))
        assertEquals("media_changes:9", host.mediaStore!!.mediaChanges(9L))
        assertEquals("""["1"]""", host.mediaStore!!.exists("""["1"]"""))
        assertEquals("""{"full":true}""", host.mediaStore!!.access())
        assertEquals("America/Bogota", host.conditions!!.timeZoneId())
        assertEquals("""{"charging":true}""", host.conditions!!.snapshot())
        host.notifier!!.emit("attention", "{}")
        assertEquals("emit:attention:{}", calls.last())
        assertEquals("describe:5", host.contentImports!!.describe(5L))
    }

    @Test
    fun `transcode video is forwarded and keeps the unsupported code`() {
        val host = set.toHostBridges()
        assertEquals(
            """{"width":1280,"height":720,"duration_ms":2000,"size_bytes":10}""",
            host.mediaTools!!.transcodeVideo("content://media/external/video/media/7", "/out.mp4", "{}", 120_000L)
        )
        assertEquals("transcodeVideo:content://media/external/video/media/7:/out.mp4:{}:120000", calls.last())
        val noTranscoder = object : MediaTools by mediaTools {
            override fun transcodeVideo(source: String, output: String, spec: String, timeoutMs: Long): String =
                throw BridgeException(BridgeException.TRANSCODE_UNSUPPORTED, "no encoder for /secret.mp4")
        }
        val unsupported = failure {
            BridgeSet(noTranscoder, ocr, mediaStore, conditions, notifier, contentImports).toHostBridges()
                .mediaTools!!.transcodeVideo("/a.mp4", "/b.mp4", "{}", 1L)
        }
        assertEquals("transcode_unsupported", unsupported.code)
    }

    @Test
    fun `bridges without a transcoder report it as unsupported`() {
        val bare = object : MediaTools {
            override fun thumbnail(source: String, output: String, maxSide: Int, quality: Int, format: String) = "{}"

            override fun videoFrame(source: String, output: String, maxSide: Int, quality: Int, atMs: Long) = "{}"

            override fun pdfPage(source: String, output: String, page: Int, maxSide: Int) = "{}"

            override fun metadata(source: String, mime: String) = "{}"
        }
        val failed = failure { RustMediaTools(bare).transcodeVideo("/a.mp4", "/b.mp4", "{}", 1L) }
        assertEquals(BridgeException.TRANSCODE_UNSUPPORTED, failed.code)
    }

    @Test
    fun `bridge exceptions keep their code`() {
        val host = set.toHostBridges()
        val pdf = failure { host.mediaTools!!.pdfPage("/a.pdf", "/out.jpg", 0, 1024) }
        assertEquals(BridgeException.UNSUPPORTED, pdf.code)
        val fd = failure { host.mediaStore!!.openFd("content://media/1", true) }
        assertEquals(BridgeException.PERMISSION_DENIED, fd.code)
        // ContentImports without document support (the interface default).
        val document = failure { host.contentImports!!.openDocument("content://docs/takeout.zip") }
        assertEquals(BridgeException.UNSUPPORTED, document.code)
    }

    @Test
    fun `other exceptions become io without a reason`() {
        val host = set.toHostBridges()
        val metadata = failure { host.mediaTools!!.metadata("/a.jpg", "image/jpeg") }
        assertEquals(BridgeException.IO, metadata.code)
        assertEquals("", metadata.reason)
        val adopt = failure { host.contentImports!!.adopt(3L) }
        assertEquals(BridgeException.IO, adopt.code)
        assertEquals("", adopt.reason)
    }

    @Test
    fun `interruption is cancelled and keeps the interrupt flag`() {
        val interrupted = failure { hostCall { throw InterruptedException() } }
        assertEquals(BridgeException.CANCELLED, interrupted.code)
        assertTrue(Thread.interrupted()) // also clears the flag for the next test
    }
}
