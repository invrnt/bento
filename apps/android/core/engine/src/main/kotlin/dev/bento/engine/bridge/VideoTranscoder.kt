package dev.bento.engine.bridge

import android.content.Context
import android.media.MediaExtractor
import android.media.MediaFormat
import android.media.MediaMetadataRetriever
import android.net.Uri
import android.os.Handler
import android.os.HandlerThread
import androidx.annotation.OptIn
import androidx.media3.common.Effect
import androidx.media3.common.MediaItem
import androidx.media3.common.MimeTypes
import androidx.media3.common.audio.AudioProcessor
import androidx.media3.common.audio.ChannelMixingAudioProcessor
import androidx.media3.common.audio.ChannelMixingMatrix
import androidx.media3.common.util.UnstableApi
import androidx.media3.effect.FrameDropEffect
import androidx.media3.effect.Presentation
import androidx.media3.transformer.AudioEncoderSettings
import androidx.media3.transformer.Composition
import androidx.media3.transformer.DefaultEncoderFactory
import androidx.media3.transformer.EditedMediaItem
import androidx.media3.transformer.EditedMediaItemSequence
import androidx.media3.transformer.Effects
import androidx.media3.transformer.ExportException
import androidx.media3.transformer.ExportResult
import androidx.media3.transformer.InAppMp4Muxer
import androidx.media3.transformer.Transformer
import androidx.media3.transformer.VideoEncoderSettings
import java.io.File
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.SerializationException

/** `PlaybackSpec` JSON of the engine (architecture/video-playback-copies.md §2). */
@Serializable
data class TranscodeSpec(
    @SerialName("short_side") val shortSide: Int,
    @SerialName("max_fps") val maxFps: Int,
    @SerialName("video_bitrate") val videoBitrate: Int,
    @SerialName("audio_bitrate") val audioBitrate: Int,
    @SerialName("max_audio_passthrough") val maxAudioPassthrough: Int
)

/** `transcode_video` result: the written copy as read back from the file. */
@Serializable
data class TranscodeResult(
    val width: Int,
    val height: Int,
    @SerialName("duration_ms") val durationMs: Long,
    @SerialName("size_bytes") val sizeBytes: Long
)

/** What the source holds, read before the export (frame rate in frames per second, bitrate in bits per second). */
data class SourceProbe(
    val width: Int,
    val height: Int,
    val frameRate: Float?,
    val durationMs: Long?,
    val audioMime: String?,
    val audioBitrate: Int?,
    val audioChannels: Int?
)

/**
 * How to export one video: [targetShortSide] null keeps the size, [frameRateCap] null keeps every frame,
 * [hasAudio] keeps an audio track, [audioPassthrough] copies the AAC track, [downmixFrom] is the channel count to mix
 * down to stereo.
 */
data class TranscodePlan(
    val targetShortSide: Int?,
    val frameRateCap: Int?,
    val hasAudio: Boolean,
    val audioPassthrough: Boolean,
    val downmixFrom: Int?
)

/** Pure decisions for playback copies (JVM tested). */
object TranscodeMath {
    /** Frame rates up to this much over the cap count as the cap (29.97/30.02 fps phone clips are not touched). */
    private const val FRAME_RATE_TOLERANCE = 0.5f
    private const val MAX_DOWNMIX_CHANNELS = 6

    fun parseSpec(json: String): TranscodeSpec {
        val spec = try {
            BridgeJson.decodeFromString(TranscodeSpec.serializer(), json)
        } catch (bad: SerializationException) {
            throw BridgeException(BridgeException.UNSUPPORTED, "bad transcode spec", bad)
        } catch (bad: IllegalArgumentException) {
            throw BridgeException(BridgeException.UNSUPPORTED, "bad transcode spec", bad)
        }
        val positive = listOf(spec.shortSide, spec.maxFps, spec.videoBitrate, spec.audioBitrate).all { it > 0 }
        if (!positive) {
            throw BridgeException(BridgeException.UNSUPPORTED, "bad transcode spec")
        }
        return spec
    }

    /** The short side to scale to, rounded down to even, or null when the source is not larger (never upscales). */
    fun targetShortSide(width: Int, height: Int, shortSide: Int): Int? {
        val sourceShort = minOf(width, height)
        if (sourceShort <= 0 || sourceShort <= shortSide) return null
        return (shortSide / 2 * 2).coerceAtLeast(2)
    }

    /** The output size [targetShortSide] leads to: aspect kept, both sides even. */
    fun outputSize(width: Int, height: Int, shortSide: Int): ImageSize {
        val target = targetShortSide(width, height, shortSide) ?: return ImageSize(width, height)
        val long = maxOf(width, height).toLong() * target / minOf(width, height)
        val even = ((long + 1) / 2 * 2).toInt()
        return if (width <= height) ImageSize(target, even) else ImageSize(even, target)
    }

    /** The frame rate cap to apply, or null when the source is not faster than [maxFps] (or its rate is unknown). */
    fun frameRateCap(sourceFps: Float?, maxFps: Int): Int? =
        if (sourceFps != null && sourceFps.isFinite() && sourceFps > maxFps + FRAME_RATE_TOLERANCE) maxFps else null

    /**
     * AAC sources up to [TranscodeSpec.maxAudioPassthrough] are copied as they are; an AAC track whose bitrate the
     * container does not state is copied too (phone cameras record 96–320 kbps). No audio track: nothing to encode.
     */
    fun audioPassthrough(mime: String?, bitrate: Int?, spec: TranscodeSpec): Boolean = when {
        mime == null -> true
        mime != MimeTypes.AUDIO_AAC -> false
        bitrate == null || bitrate <= 0 -> true
        else -> bitrate <= spec.maxAudioPassthrough
    }

    fun plan(probe: SourceProbe, spec: TranscodeSpec): TranscodePlan {
        val passthrough = audioPassthrough(probe.audioMime, probe.audioBitrate, spec)
        val channels = probe.audioChannels
        return TranscodePlan(
            targetShortSide = targetShortSide(probe.width, probe.height, spec.shortSide),
            frameRateCap = frameRateCap(probe.frameRate, spec.maxFps),
            hasAudio = probe.audioMime != null,
            audioPassthrough = passthrough,
            downmixFrom = channels?.takeIf { !passthrough && it in 3..MAX_DOWNMIX_CHANNELS }
        )
    }

    /** Average frame rate from `METADATA_KEY_VIDEO_FRAME_COUNT` and the duration; null when either is missing. */
    fun averageFrameRate(frameCount: Int?, durationMs: Long?): Float? {
        val frames = frameCount?.takeIf { it > 0 } ?: return null
        val duration = durationMs?.takeIf { it > 0 } ?: return null
        return frames * 1000f / duration
    }

    /** Bridge error code for a Media3 [ExportException.errorCode]. */
    @OptIn(UnstableApi::class)
    fun errorCode(exportErrorCode: Int): String = when (exportErrorCode) {
        ExportException.ERROR_CODE_DECODING_FORMAT_UNSUPPORTED,
        ExportException.ERROR_CODE_ENCODING_FORMAT_UNSUPPORTED -> BridgeException.TRANSCODE_UNSUPPORTED

        ExportException.ERROR_CODE_IO_FILE_NOT_FOUND -> BridgeException.NOT_FOUND

        ExportException.ERROR_CODE_IO_NO_PERMISSION -> BridgeException.PERMISSION_DENIED

        else -> BridgeException.IO
    }

    /** Width and height as displayed: swapped for 90/270 degree rotation. */
    fun displaySize(width: Int, height: Int, rotation: Int): ImageSize =
        if (rotation % 180 != 0) ImageSize(height, width) else ImageSize(width, height)
}

/**
 * Makes playback copies with Media3 Transformer (architecture/video-playback-copies.md §2, §3): hardware H.264 at the
 * spec bitrate, short side scaled down to 720, frame rate capped, HDR tone-mapped to SDR with OpenGL, AAC passed
 * through or encoded, MP4 with `moov` first. The Transformer lives on its own [HandlerThread]; the calling engine
 * thread blocks until the export ends or the timeout cancels it. Never logs the source or output path.
 */
@OptIn(UnstableApi::class)
class Media3VideoTranscoder(private val context: Context) {
    fun transcode(source: String, output: File, spec: TranscodeSpec, timeoutMs: Long): TranscodeResult {
        val uri = sourceUri(source)
        val probe = probe(uri)
        val plan = TranscodeMath.plan(probe, spec)
        output.parentFile?.mkdirs()
        val tmp = File(output.parentFile, ".${output.name}.tmp")
        val moved = File(output.parentFile, ".${output.name}.faststart.tmp")
        tmp.delete()
        moved.delete()
        try {
            val result = export(uri, tmp, plan, spec, timeoutMs.coerceAtLeast(1))
            if (result.videoMimeType != null && result.videoMimeType != MimeTypes.VIDEO_H264) {
                throw BridgeException(BridgeException.TRANSCODE_UNSUPPORTED, "encoder fell back from H.264")
            }
            if (!tmp.isFile || tmp.length() == 0L) throw BridgeException(BridgeException.IO, "empty output")
            val finished = if (!Mp4Boxes.moovBeforeMdat(tmp) && Mp4Boxes.relocateMoov(tmp, moved)) moved else tmp
            val written = readBack(finished)
            if (!finished.renameTo(output)) throw BridgeException(BridgeException.IO, "cannot write output")
            return written
        } finally {
            tmp.delete()
            moved.delete()
        }
    }

    private fun sourceUri(source: String): Uri = when {
        source.startsWith("content://") -> Uri.parse(source)
        source.startsWith("/") -> Uri.fromFile(File(source))
        else -> throw BridgeException(BridgeException.UNSUPPORTED, "source must be an absolute path or content uri")
    }

    private fun probe(uri: Uri): SourceProbe {
        val tracks = probeTracks(uri)
        if (tracks.width <= 0 || tracks.height <= 0) {
            throw BridgeException(BridgeException.TRANSCODE_UNSUPPORTED, "no video track")
        }
        val timing = probeTiming(uri)
        return tracks.copy(frameRate = timing.frameRate ?: tracks.frameRate, durationMs = timing.durationMs)
    }

    /** The first video and first audio track as the system extractor reads them (no duration). */
    private fun probeTracks(uri: Uri): SourceProbe {
        var probe = SourceProbe(0, 0, null, null, null, null, null)
        val extractor = MediaExtractor()
        try {
            extractor.setDataSource(context, uri, null)
            for (index in 0 until extractor.trackCount) {
                probe = withTrack(probe, extractor.getTrackFormat(index))
            }
        } catch (missing: java.io.FileNotFoundException) {
            throw BridgeException(BridgeException.NOT_FOUND, "source not found", missing)
        } catch (io: java.io.IOException) {
            // The system extractor cannot parse it: no container this phone can read.
            throw BridgeException(BridgeException.TRANSCODE_UNSUPPORTED, "source not readable as video", io)
        } finally {
            extractor.release()
        }
        return probe
    }

    /** [probe] with [format] taken in when it is the first video (with a width) or first audio track. */
    private fun withTrack(probe: SourceProbe, format: MediaFormat): SourceProbe {
        val mime = format.getString(MediaFormat.KEY_MIME) ?: return probe
        return when {
            mime.startsWith("video/") && probe.width == 0 -> probe.copy(
                width = format.intOrNull(MediaFormat.KEY_WIDTH) ?: 0,
                height = format.intOrNull(MediaFormat.KEY_HEIGHT) ?: 0,
                frameRate = format.getNumber(MediaFormat.KEY_FRAME_RATE)?.toFloat()
            )

            mime.startsWith("audio/") && probe.audioMime == null -> probe.copy(
                audioMime = mime,
                audioBitrate = format.intOrNull(MediaFormat.KEY_BIT_RATE),
                audioChannels = format.intOrNull(MediaFormat.KEY_CHANNEL_COUNT)
            )

            else -> probe
        }
    }

    /** Duration and average frame rate from the metadata retriever; null where it cannot tell. */
    private class SourceTiming(val durationMs: Long?, val frameRate: Float?)

    private fun probeTiming(uri: Uri): SourceTiming {
        val retriever = MediaMetadataRetriever()
        var durationMs: Long? = null
        var frameRate: Float? = null
        try {
            retriever.setDataSource(context, uri)
            durationMs = retriever.extractMetadata(MediaMetadataRetriever.METADATA_KEY_DURATION)?.toLongOrNull()
            // The container's nominal rate is often missing or the capture rate; frames over time is what plays.
            val frameCount = retriever.extractMetadata(MediaMetadataRetriever.METADATA_KEY_VIDEO_FRAME_COUNT)
                ?.toIntOrNull()
            frameRate = TranscodeMath.averageFrameRate(frameCount, durationMs)
        } catch (_: RuntimeException) {
            // Keep the extractor's values.
        } finally {
            retriever.release()
        }
        return SourceTiming(durationMs, frameRate)
    }

    private fun export(uri: Uri, tmp: File, plan: TranscodePlan, spec: TranscodeSpec, timeoutMs: Long): ExportResult {
        val thread = HandlerThread("bento-transcode").apply { start() }
        val handler = Handler(thread.looper)
        val done = CountDownLatch(1)
        val outcome = AtomicReference<Result<ExportResult>>()
        val transformer = AtomicReference<Transformer>()
        try {
            handler.post {
                try {
                    val built = buildTransformer(thread, plan, spec, outcome, done)
                    transformer.set(built)
                    built.start(composition(uri, plan), tmp.absolutePath)
                } catch (failed: Exception) {
                    outcome.compareAndSet(null, Result.failure(failed))
                    done.countDown()
                }
            }
            val finished = try {
                done.await(timeoutMs, TimeUnit.MILLISECONDS)
            } catch (interrupted: InterruptedException) {
                cancel(handler, transformer)
                throw interrupted
            }
            if (!finished) {
                cancel(handler, transformer)
                throw BridgeException(BridgeException.IO, "transcode timed out")
            }
            val result = outcome.get() ?: throw BridgeException(BridgeException.IO, "transcode ended without result")
            return result.getOrElse { failure ->
                throw when (failure) {
                    is BridgeException -> failure
                    is ExportException -> BridgeException(TranscodeMath.errorCode(failure.errorCode), "export failed")
                    else -> BridgeException(BridgeException.IO, "export failed")
                }
            }
        } finally {
            thread.quitSafely()
        }
    }

    private fun buildTransformer(
        thread: HandlerThread,
        plan: TranscodePlan,
        spec: TranscodeSpec,
        outcome: AtomicReference<Result<ExportResult>>,
        done: CountDownLatch
    ): Transformer {
        val videoSettings = VideoEncoderSettings.Builder().setBitrate(spec.videoBitrate).build()
        // Requesting audio settings forces the audio to be encoded; the defaults let Transformer pass AAC through.
        val audioSettings = if (plan.audioPassthrough) {
            AudioEncoderSettings.DEFAULT
        } else {
            AudioEncoderSettings.Builder().setBitrate(spec.audioBitrate).build()
        }
        val encoders = DefaultEncoderFactory.Builder(context)
            .setRequestedVideoEncoderSettings(videoSettings)
            .setRequestedAudioEncoderSettings(audioSettings)
            .setEnableFallback(true)
            .build()
        return Transformer.Builder(context)
            .setLooper(thread.looper)
            .setVideoMimeType(MimeTypes.VIDEO_H264)
            .setAudioMimeType(MimeTypes.AUDIO_AAC)
            .setEncoderFactory(encoders)
            .setMuxerFactory(InAppMp4Muxer.Factory().setAttemptStreamableOutputEnabled(true))
            .addListener(
                object : Transformer.Listener {
                    override fun onCompleted(composition: Composition, exportResult: ExportResult) {
                        outcome.compareAndSet(null, Result.success(exportResult))
                        done.countDown()
                    }

                    override fun onError(
                        composition: Composition,
                        exportResult: ExportResult,
                        exportException: ExportException
                    ) {
                        outcome.compareAndSet(null, Result.failure(exportException))
                        done.countDown()
                    }
                }
            )
            .build()
    }

    private fun composition(uri: Uri, plan: TranscodePlan): Composition {
        val videoEffects = buildList<Effect> {
            // Drop frames before scaling so the GPU scales fewer of them.
            plan.frameRateCap?.let { add(FrameDropEffect.createDefaultFrameDropEffect(it.toFloat())) }
            plan.targetShortSide?.let { add(Presentation.createForShortSide(it).copyWithUnsetSideRoundedTo(2)) }
        }
        val audioProcessors = buildList<AudioProcessor> {
            plan.downmixFrom?.let { channels ->
                add(
                    ChannelMixingAudioProcessor().apply {
                        putChannelMixingMatrix(ChannelMixingMatrix.createForConstantPower(channels, 2))
                    }
                )
            }
        }
        val item = EditedMediaItem.Builder(MediaItem.fromUri(uri))
            .setEffects(Effects(audioProcessors, videoEffects))
            .build()
        // Only the tracks the source has: an audio-less clip must not get a generated silent track.
        val sequence = if (plan.hasAudio) {
            EditedMediaItemSequence.withAudioAndVideoFrom(listOf(item))
        } else {
            EditedMediaItemSequence.withVideoFrom(listOf(item))
        }
        return Composition.Builder(sequence)
            .setHdrMode(Composition.HDR_MODE_TONE_MAP_HDR_TO_SDR_USING_OPEN_GL)
            .build()
    }

    /** Cancels on the Transformer's thread (its methods are thread-confined) and waits briefly for it. */
    private fun cancel(handler: Handler, transformer: AtomicReference<Transformer>) {
        val cancelled = CountDownLatch(1)
        val posted = handler.post {
            try {
                transformer.get()?.cancel()
            } catch (_: RuntimeException) {
                // Already finished or failed.
            } finally {
                cancelled.countDown()
            }
        }
        if (posted) {
            try {
                cancelled.await(CANCEL_WAIT_MS, TimeUnit.MILLISECONDS)
            } catch (_: InterruptedException) {
                Thread.currentThread().interrupt()
            }
        }
    }

    private fun readBack(file: File): TranscodeResult {
        val retriever = MediaMetadataRetriever()
        try {
            retriever.setDataSource(file.absolutePath)
            val width = retriever.extractMetadata(MediaMetadataRetriever.METADATA_KEY_VIDEO_WIDTH)?.toIntOrNull()
            val height = retriever.extractMetadata(MediaMetadataRetriever.METADATA_KEY_VIDEO_HEIGHT)?.toIntOrNull()
            val rotation =
                retriever.extractMetadata(MediaMetadataRetriever.METADATA_KEY_VIDEO_ROTATION)?.toIntOrNull() ?: 0
            val duration = retriever.extractMetadata(MediaMetadataRetriever.METADATA_KEY_DURATION)?.toLongOrNull()
            if (width == null || height == null || duration == null) {
                throw BridgeException(BridgeException.IO, "output has no readable video track")
            }
            val display = TranscodeMath.displaySize(width, height, rotation)
            return TranscodeResult(display.width, display.height, duration, file.length())
        } catch (bad: RuntimeException) {
            if (bad is BridgeException) throw bad
            throw BridgeException(BridgeException.IO, "output not readable", bad)
        } finally {
            retriever.release()
        }
    }

    private fun MediaFormat.intOrNull(key: String): Int? = if (containsKey(key)) getNumber(key)?.toInt() else null

    private companion object {
        const val CANCEL_WAIT_MS = 10_000L
    }
}
