package dev.bento.engine.bridge

import android.media.MediaExtractor
import android.media.MediaFormat
import android.media.MediaMetadataRetriever
import android.os.SystemClock
import android.util.Log
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import kotlin.math.abs
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.long
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Real playback copies of real phone videos on a device (architecture/video-playback-copies.md). Skipped unless the
 * instrumentation argument `transcodeSamples=1` is passed, so emulator CI never runs it. Push `*.mp4` files to
 * `/sdcard/Android/data/dev.bento.engine.test/files/samples/`; copies go to `.../files/out/` and one line per video
 * is logged with tag `BentoTranscodeTest`. Never loads the Rust engine: only [AndroidMediaTools] is used.
 */
@RunWith(AndroidJUnit4::class)
class TranscodeDeviceTest {
    /** The engine's `PLAYBACK_SPEC` (architecture/video-playback-copies.md §2). */
    private val spec =
        """{"short_side":720,"max_fps":30,"video_bitrate":2500000,"audio_bitrate":128000,""" +
            """"max_audio_passthrough":320000}"""

    @Test
    fun transcodesEverySample() {
        val args = InstrumentationRegistry.getArguments()
        assumeTrue("pass -e transcodeSamples 1 to run", args.getString("transcodeSamples") == "1")
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val samples = context.getExternalFilesDir("samples")
        val outDir = context.getExternalFilesDir("out")!!
        val videos = samples?.listFiles { file -> file.isFile && file.name.endsWith(".mp4", ignoreCase = true) }
            ?.sortedBy { it.name }
            .orEmpty()
        assumeTrue("no *.mp4 in ${samples?.absolutePath}", videos.isNotEmpty())
        val tools = AndroidMediaTools(context)
        val failures = mutableListOf<String>()
        for (video in videos) {
            val source = describe(video)
            val output = File(outDir, video.nameWithoutExtension + ".playback.mp4")
            output.delete()
            val timeoutMs = maxOf(120_000L, 3 * (source.durationMs ?: 0L))
            val started = SystemClock.elapsedRealtime()
            val json = try {
                tools.transcodeVideo(video.absolutePath, output.absolutePath, spec, timeoutMs)
            } catch (failed: BridgeException) {
                Log.i(TAG, "${video.name}: FAILED code=${failed.code} source=$source")
                failures += "${video.name}: ${failed.code}"
                continue
            }
            val wallMs = SystemClock.elapsedRealtime() - started
            val result = Json.parseToJsonElement(json).jsonObject
            val copy = describe(output)
            val moovFirst = Mp4Boxes.moovBeforeMdat(output)
            val ratio = output.length().toDouble() / video.length()
            Log.i(
                TAG,
                "${video.name}: source=$source copy=$copy ratio=${"%.3f".format(ratio)} wall_ms=$wallMs " +
                    "moov_first=$moovFirst codec=${copy.videoMime} result=$json"
            )
            assertTrue("${video.name}: output exists", output.isFile && output.length() > 0)
            assertEquals("${video.name}: size_bytes", output.length(), result["size_bytes"]!!.jsonPrimitive.long)
            assertTrue("${video.name}: short side ${copy.shortSide}", copy.shortSide in 1..720)
            assertEquals("${video.name}: codec", "video/avc", copy.videoMime)
            assertTrue("${video.name}: moov before mdat", moovFirst)
            val sourceDuration = source.durationMs
            val copyDuration = copy.durationMs
            if (sourceDuration != null && copyDuration != null) {
                assertTrue(
                    "${video.name}: duration $copyDuration vs $sourceDuration",
                    abs(copyDuration - sourceDuration) <= 1_000
                )
            }
        }
        // Report every unsupported or failed video at once instead of stopping at the first.
        assertTrue("failed: $failures", failures.isEmpty())
    }

    private data class Described(
        val bytes: Long,
        val width: Int?,
        val height: Int?,
        val durationMs: Long?,
        val fps: Float?,
        val videoMime: String?
    ) {
        val shortSide: Int get() = minOf(width ?: 0, height ?: 0)

        override fun toString(): String =
            "${bytes}B ${width}x$height ${durationMs}ms ${fps?.let { "%.2f".format(it) }}fps $videoMime"
    }

    private fun describe(file: File): Described {
        val retriever = MediaMetadataRetriever()
        var width: Int? = null
        var height: Int? = null
        var durationMs: Long? = null
        var frames: Int? = null
        try {
            retriever.setDataSource(file.absolutePath)
            val rotation =
                retriever.extractMetadata(MediaMetadataRetriever.METADATA_KEY_VIDEO_ROTATION)?.toIntOrNull() ?: 0
            val w = retriever.extractMetadata(MediaMetadataRetriever.METADATA_KEY_VIDEO_WIDTH)?.toIntOrNull()
            val h = retriever.extractMetadata(MediaMetadataRetriever.METADATA_KEY_VIDEO_HEIGHT)?.toIntOrNull()
            width = if (rotation % 180 != 0) h else w
            height = if (rotation % 180 != 0) w else h
            durationMs = retriever.extractMetadata(MediaMetadataRetriever.METADATA_KEY_DURATION)?.toLongOrNull()
            frames = retriever.extractMetadata(MediaMetadataRetriever.METADATA_KEY_VIDEO_FRAME_COUNT)?.toIntOrNull()
        } finally {
            retriever.release()
        }
        var videoMime: String? = null
        val extractor = MediaExtractor()
        try {
            extractor.setDataSource(file.absolutePath)
            for (index in 0 until extractor.trackCount) {
                val mime = extractor.getTrackFormat(index).getString(MediaFormat.KEY_MIME) ?: continue
                if (mime.startsWith("video/")) {
                    videoMime = mime
                    break
                }
            }
        } finally {
            extractor.release()
        }
        return Described(
            file.length(),
            width,
            height,
            durationMs,
            TranscodeMath.averageFrameRate(frames, durationMs),
            videoMime
        )
    }

    private companion object {
        const val TAG = "BentoTranscodeTest"
    }
}
