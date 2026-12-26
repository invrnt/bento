package dev.bento.engine.bridge

import android.graphics.ImageDecoder
import android.os.SystemClock
import com.google.android.gms.tasks.Tasks
import com.google.mlkit.vision.common.InputImage
import com.google.mlkit.vision.text.Text
import com.google.mlkit.vision.text.TextRecognition
import com.google.mlkit.vision.text.latin.TextRecognizerOptions
import java.util.concurrent.TimeUnit
import kotlinx.serialization.Serializable

@Serializable
data class OcrLine(val text: String, val box: List<Int>, val confidence: Double?)

@Serializable
data class OcrResult(val text: String, val language: String?, val lines: List<OcrLine>)

/** Maps ML Kit's recognition result to the RapidOCR-compatible shape (JVM tested through [OcrMapping]). */
object OcrMapping {
    data class RawLine(
        val text: String,
        val left: Int,
        val top: Int,
        val right: Int,
        val bottom: Int,
        val confidence: Float?,
        val language: String?
    )

    fun map(fullText: String, lines: List<RawLine>): OcrResult {
        val language = lines.mapNotNull { it.language?.takeIf { lang -> lang.isNotBlank() && lang != "und" } }
            .groupingBy { it }.eachCount().maxByOrNull { it.value }?.key
        return OcrResult(
            text = fullText,
            language = language,
            lines = lines.map { line ->
                OcrLine(
                    text = line.text,
                    box = listOf(
                        line.left,
                        line.top,
                        (line.right - line.left).coerceAtLeast(0),
                        (line.bottom - line.top).coerceAtLeast(0)
                    ),
                    confidence = line.confidence?.toDouble()?.takeIf { it in 0.0..1.0 }
                )
            }
        )
    }
}

/**
 * Whether text recognition can run now. Without Play services (or its module) OCR reports itself unavailable and the
 * engine finishes the jobs without text. While the module is still downloading, jobs fail at once: a job holds the
 * asset it read and saves it afterwards, so waiting inside one would undo what the user does to the photo meanwhile.
 * Only [prepare], which runs before any job, waits.
 */
internal class OcrGate(
    private val playServices: PlayServices,
    private val now: () -> Long = SystemClock::elapsedRealtime
) {
    @Volatile private var module: ModuleState? = null

    @Volatile private var requestedAt: Long? = null

    fun available(): Boolean {
        if (!playServices.available) return false
        val state = module ?: playServices.textRecognition().also { module = it }
        return state != ModuleState.Unsupported
    }

    fun prepare() {
        if (available() && module != ModuleState.Ready) request(WAIT_MS)
    }

    fun requireReady() {
        if (!available()) throw BridgeException(BridgeException.UNSUPPORTED, "text recognition is not available")
        val last = requestedAt
        if (module != ModuleState.Ready && (last == null || now() - last >= RECHECK_MS)) request(waitMs = 0)
        if (module != ModuleState.Ready) {
            throw BridgeException(BridgeException.UNSUPPORTED, "the text recognition module is not installed")
        }
    }

    private fun request(waitMs: Long) {
        module = playServices.requestTextRecognition(waitMs)
        requestedAt = now()
    }

    companion object {
        const val WAIT_MS = 60_000L
        const val RECHECK_MS = 10_000L
    }
}

/** ML Kit Text Recognition v2 (Play Services dynamic Latin model): on-device, compact APK. */
class MlKitOcr(playServices: PlayServices) : Ocr {
    private val gate = OcrGate(playServices)
    private val recognizer by lazy { TextRecognition.getClient(TextRecognizerOptions.DEFAULT_OPTIONS) }

    override fun available(): Boolean = gate.available()

    override fun prepare() = gate.prepare()

    override fun recognize(source: String, maxSide: Int): String = bridgeCall {
        gate.requireReady()
        val parsed = BridgeSource.parse(source)
        val bitmap = parsed.openPfd().use { pfd ->
            val imageSource = ImageDecoder.createSource {
                android.content.res.AssetFileDescriptor(
                    android.os.ParcelFileDescriptor.dup(pfd.fileDescriptor),
                    0,
                    android.content.res.AssetFileDescriptor.UNKNOWN_LENGTH
                )
            }
            ImageDecoder.decodeBitmap(imageSource) { decoder, info, _ ->
                val target = MediaMath.fit(info.size.width, info.size.height, maxSide)
                decoder.setTargetSize(target.width, target.height)
                decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
            }
        }
        try {
            val text: Text = Tasks.await(
                recognizer.process(InputImage.fromBitmap(bitmap, 0)),
                TIMEOUT_S,
                TimeUnit.SECONDS
            )
            val lines = text.textBlocks.flatMap { block ->
                block.lines.map { line ->
                    val box = line.boundingBox
                    OcrMapping.RawLine(
                        text = line.text,
                        left = box?.left ?: 0,
                        top = box?.top ?: 0,
                        right = box?.right ?: 0,
                        bottom = box?.bottom ?: 0,
                        confidence = line.confidence,
                        language = line.recognizedLanguage
                    )
                }
            }
            BridgeJson.encodeToString(OcrResult.serializer(), OcrMapping.map(text.text, lines))
        } catch (timeout: java.util.concurrent.TimeoutException) {
            throw BridgeException(BridgeException.CANCELLED, "ocr timed out", timeout)
        } catch (failure: java.util.concurrent.ExecutionException) {
            throw BridgeException(BridgeException.IO, failure.cause?.message ?: "ocr failed", failure)
        } finally {
            bitmap.recycle()
        }
    }

    private companion object {
        const val TIMEOUT_S = 60L
    }
}
