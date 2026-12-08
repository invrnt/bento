package dev.bento.feature.viewer

import androidx.compose.runtime.Immutable
import dev.bento.api.generated.AssetResponse

/** Chrome and gesture state of the viewer (product/android.md §4.4). Pure; JVM tested. */
@Immutable
data class ViewerChrome(
    val chromeVisible: Boolean = true,
    val infoOpen: Boolean = false,
    val zoomed: Boolean = false,
    /** Swipe-down progress 0..1 while the finger drags (the photo shrinks, the background fades). */
    val dismissProgress: Float = 0f,
    val dismissed: Boolean = false
) {
    /** Paging is locked while zoomed or dismissing, so pans never flip pages. */
    val pagingEnabled: Boolean get() = !zoomed && dismissProgress == 0f && !dismissed

    /** Swipe gestures (down: dismiss, up: info) only at fit zoom. */
    val verticalGesturesEnabled: Boolean get() = !zoomed && !infoOpen && !dismissed
}

sealed interface ViewerIntent {
    data object Tap : ViewerIntent

    data object SwipeUp : ViewerIntent

    data object CloseInfo : ViewerIntent

    data class Zoom(val zoomed: Boolean) : ViewerIntent

    data class DismissDrag(val progress: Float) : ViewerIntent

    /** Finger lifted: [commit] when past the threshold or flung down. */
    data class DismissRelease(val commit: Boolean) : ViewerIntent

    /** Page changed: zoom resets on the new page. */
    data object PageChanged : ViewerIntent
}

object ViewerReducer {
    /** Distance fraction of the screen height (or a fling) that commits a swipe-down dismiss. */
    const val DISMISS_THRESHOLD = 0.18f

    fun reduce(state: ViewerChrome, intent: ViewerIntent): ViewerChrome = when (intent) {
        ViewerIntent.Tap -> if (state.infoOpen) {
            state.copy(
                infoOpen = false
            )
        } else {
            state.copy(chromeVisible = !state.chromeVisible)
        }

        ViewerIntent.SwipeUp -> if (state.verticalGesturesEnabled) {
            state.copy(
                infoOpen = true,
                chromeVisible = true
            )
        } else {
            state
        }

        ViewerIntent.CloseInfo -> state.copy(infoOpen = false)

        is ViewerIntent.Zoom -> state.copy(
            zoomed = intent.zoomed,
            chromeVisible = if (intent.zoomed) false else state.chromeVisible
        )

        is ViewerIntent.DismissDrag -> if (state.verticalGesturesEnabled) {
            state.copy(
                dismissProgress = intent.progress.coerceIn(0f, 1f)
            )
        } else {
            state
        }

        is ViewerIntent.DismissRelease -> if (intent.commit) {
            state.copy(
                dismissed = true
            )
        } else {
            state.copy(dismissProgress = 0f)
        }

        ViewerIntent.PageChanged -> state.copy(zoomed = false, dismissProgress = 0f)
    }

    fun shouldCommitDismiss(dragFraction: Float, velocityPxPerSec: Float, flingThreshold: Float = 1_400f): Boolean =
        dragFraction > DISMISS_THRESHOLD || velocityPxPerSec > flingThreshold
}

/** Which image layer is on top: thumbnail (instant, shared element) → preview → original (≤ 40 MP). */
enum class ImageStage { Thumbnail, Preview, Original }

/** Progressive quality for one photo page (pure; JVM tested). */
object ProgressiveQuality {
    const val MAX_ORIGINAL_MEGAPIXELS = 40.0

    fun wantsOriginal(width: Long?, height: Long?, mimeType: String): Boolean {
        val decodable = mimeType.startsWith("image/") && mimeType != "image/gif" && mimeType != "image/svg+xml"
        val megapixels = if (width != null && height != null) width * height / 1_000_000.0 else 0.0
        return decodable && megapixels <= MAX_ORIGINAL_MEGAPIXELS
    }

    /** Top-most stage that has loaded, never going backwards (no flicker). */
    fun stage(previewLoaded: Boolean, originalLoaded: Boolean): ImageStage = when {
        originalLoaded -> ImageStage.Original
        previewLoaded -> ImageStage.Preview
        else -> ImageStage.Thumbnail
    }

    /** "Necesitas conexión para ver el original": the original failed to load but something lower is on screen. */
    fun offline(originalFailed: Boolean, networkError: Boolean, stage: ImageStage): Boolean =
        originalFailed && networkError && stage != ImageStage.Original
}

/** Camera/exposure/location: the backend's `exif` summary, or the original's EXIF read on the phone. */
@Immutable
data class ExifSummary(
    val camera: String? = null,
    val lens: String? = null,
    val exposure: String? = null,
    val latitude: Double? = null,
    val longitude: Double? = null,
    val takenAt: String? = null
) {
    val hasLocation: Boolean get() = latitude != null && longitude != null

    companion object {
        /** From `AssetResponse.exif` (api/android-endpoints.md §11); null when it holds nothing to show. */
        fun from(exif: dev.bento.api.generated.ExifSummaryResponse, locale: java.util.Locale): ExifSummary? {
            val summary = ExifSummary(
                camera = cameraLine(exif.cameraMake, exif.cameraModel),
                lens = exif.lensModel?.trim()?.ifEmpty { null },
                exposure = exposureLine(
                    exif.exposureTimeS,
                    exif.fNumber,
                    exif.iso?.toInt(),
                    exif.focalLengthMm,
                    locale
                ),
                latitude = exif.latitude?.takeIf { exif.longitude != null },
                longitude = exif.longitude?.takeIf { exif.latitude != null }
            )
            return summary.takeIf { it.camera != null || it.lens != null || it.exposure != null || it.hasLocation }
        }

        /** "1/120 s · ƒ/1.8 · ISO 100 · 4,2 mm" from raw EXIF values (each part optional). */
        fun exposureLine(
            exposureSeconds: Double?,
            fNumber: Double?,
            iso: Int?,
            focalMm: Double?,
            locale: java.util.Locale
        ): String? {
            val parts = buildList {
                exposureSeconds?.takeIf { it > 0 }?.let { add(shutter(it, locale)) }
                fNumber?.takeIf { it > 0 }?.let { add("ƒ/" + decimal(it, locale)) }
                iso?.takeIf { it > 0 }?.let { add("ISO $it") }
                focalMm?.takeIf { it > 0 }?.let { add(decimal(it, locale) + " mm") }
            }
            return parts.takeIf { it.isNotEmpty() }?.joinToString(" · ")
        }

        fun cameraLine(make: String?, model: String?): String? {
            val m = model?.trim().orEmpty()
            val k = make?.trim().orEmpty()
            return when {
                m.isEmpty() && k.isEmpty() -> null
                k.isEmpty() || m.startsWith(k, ignoreCase = true) -> m.ifEmpty { k }
                else -> "$k $m"
            }
        }

        private fun shutter(seconds: Double, locale: java.util.Locale): String =
            if (seconds >= 1) decimal(seconds, locale) + " s" else "1/" + Math.round(1 / seconds) + " s"

        private fun decimal(value: Double, locale: java.util.Locale): String {
            val format = java.text.NumberFormat.getNumberInstance(locale).apply { maximumFractionDigits = 1 }
            return format.format(value)
        }
    }
}

/** Storage line in the info sheet (product/android.md §4.4). */
enum class StorageLine { Remote, LocalOnly, Uploading, Failed }

/** Whether the original opens without a connection (`offline_pinned`, `locally_available`). */
enum class Availability { Pinned, OnDevice, NeedsConnection }

fun availabilityOf(asset: AssetResponse, pinned: Boolean? = null): Availability = when {
    pinned ?: asset.offlinePinned -> Availability.Pinned
    asset.locallyAvailable -> Availability.OnDevice
    else -> Availability.NeedsConnection
}

fun storageLine(remoteState: String?): StorageLine = when (remoteState) {
    "local_only" -> StorageLine.LocalOnly
    "uploading" -> StorageLine.Uploading
    "failed" -> StorageLine.Failed
    else -> StorageLine.Remote
}

/** The capture moment as the info sheet shows it: "12 mar. 2024, 21:30 · GMT-5" (pure; JVM tested). */
object CaptureLine {
    /** "GMT-5", "GMT+5:30", "GMT" for UTC; null when the zone is unknown. */
    fun zone(offsetMin: Int?): String? {
        if (offsetMin == null) return null
        if (offsetMin == 0) return "GMT"
        val sign = if (offsetMin < 0) "-" else "+"
        val abs = kotlin.math.abs(offsetMin)
        val minutes = abs % 60
        return "GMT$sign${abs / 60}" + if (minutes != 0) ":" + minutes.toString().padStart(2, '0') else ""
    }

    /** [takenLocal] is the naive wall time the person lived; [pattern] is the locale's best "yMMMdjm" pattern. */
    fun format(takenLocal: String, offsetMin: Int?, pattern: String, locale: java.util.Locale): String? {
        val local = parseLocal(takenLocal) ?: return null
        val text = java.time.format.DateTimeFormatter.ofPattern(pattern, locale).format(local)
        return zone(offsetMin)?.let { "$text · $it" } ?: text
    }

    fun parseLocal(takenLocal: String): java.time.LocalDateTime? = runCatching {
        java.time.LocalDateTime.parse(takenLocal)
    }.getOrNull()

    /** Fixed-width wire form of a local wall time ("YYYY-MM-DDTHH:MM:SS.ffffff"). */
    fun wire(local: java.time.LocalDateTime): String = WIRE.format(local)

    /** A relative edit ("3 h antes") applied to one photo's wall time. */
    fun shift(
        takenLocal: String,
        deltaMinutes: Int
    ): String? = parseLocal(takenLocal)?.plusMinutes(deltaMinutes.toLong())?.let(::wire)

    private val WIRE = java.time.format.DateTimeFormatter.ofPattern("yyyy-MM-dd'T'HH:mm:ss.SSSSSS")
}

/** Why a date is only an estimate (`taken_source` of an estimated date). */
enum class EstimatedSource { Filename, FileMtime, Upload, Unknown }

fun estimatedSource(takenSource: String?): EstimatedSource = when (takenSource) {
    "filename" -> EstimatedSource.Filename
    "file_mtime" -> EstimatedSource.FileMtime
    "upload" -> EstimatedSource.Upload
    else -> EstimatedSource.Unknown
}

/** The person's orientation override (metadata only), in 90° steps. */
object Rotation {
    const val STEP = 90

    fun normalize(degrees: Long): Int = (((degrees % 360) + 360) % 360).toInt() / STEP * STEP

    fun next(current: Int): Int = normalize(current.toLong() + STEP)

    fun swapsAxes(degrees: Int): Boolean = normalize(degrees.toLong()) % 180 != 0
}

/** Aspect ratio as displayed, after the rotation override. */
fun displayAspect(
    asset: AssetResponse,
    rotation: Int
): Float = aspectOf(asset).let {
    if (Rotation.swapsAxes(rotation)) {
        1f /
            it
    } else {
        it
    }
}

/** "Pixel de Ana" / "Pixel de Ana, Portátil": the devices that added the asset, first one first (info sheet only). */
fun addedFrom(sources: List<dev.bento.api.generated.AssetSourceResponse>?): String? = sources.orEmpty()
    .sortedBy { it.addedAt }
    .mapNotNull { it.deviceName?.trim()?.ifEmpty { null } }
    .distinct()
    .takeIf { it.isNotEmpty() }
    ?.joinToString(", ")
