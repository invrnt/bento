package dev.bento.engine.bridge

/**
 * Host bridges called from the Rust engine (`bento-ffi` foreign traits, adapted in RustBridges.kt).
 * Signatures are binding: architecture/android-runtime.md §5.1. Arguments are primitives/strings,
 * structured results are JSON strings with snake_case keys, failures throw [BridgeException].
 * `source` arguments are an absolute path or `fd:<n>` (a descriptor owned by the caller).
 */
open class BridgeException(
    val code: String,
    message: String,
    cause: Throwable? = null
) : RuntimeException(message, cause) {
    companion object {
        const val UNSUPPORTED = "unsupported"
        const val NOT_FOUND = "not_found"
        const val PERMISSION_DENIED = "permission_denied"
        const val IO = "io"
        const val CANCELLED = "cancelled"
        const val KEY_LOST = "key_lost"

        /** This phone cannot make a playback copy of this video (architecture/video-playback-copies.md §3). */
        const val TRANSCODE_UNSUPPORTED = "transcode_unsupported"
    }
}

/**
 * `wrapping.bin` exists but can no longer be unwrapped: the AndroidKeystore key is gone or was replaced (OEM keystore
 * reset, data restored without keys) or the file is corrupt. Permanent: the engine stops retrying and the app offers
 * "reset this phone" (SEC-11).
 */
class DeviceKeyLostException(message: String, cause: Throwable? = null) : BridgeException(KEY_LOST, message, cause)

/** Device wrapping key for `WrappedFileKeyStore`; passed to `configure` in memory (not a bridge). */
interface KeyWrapping {
    /**
     * The unwrapped 32-byte `BENTO_DEVICE_WRAPPING_KEY`; the caller zeroes it after use. Throws
     * [DeviceKeyLostException].
     */
    fun deviceWrappingKey(): ByteArray

    /**
     * Forget the wrapped key and its Keystore key (reset after [DeviceKeyLostException]); the next call creates new
     * ones.
     */
    fun reset() = Unit
}

/** Bridge key `media_tools`. */
interface MediaTools {
    /** → `{width,height}`; [format] is `jpeg` or `webp`. */
    fun thumbnail(source: String, output: String, maxSide: Int, quality: Int, format: String): String

    /** → `{width,height,duration_ms}`. */
    fun videoFrame(source: String, output: String, maxSide: Int, quality: Int, atMs: Long): String

    /** → `{width,height,page_count}`. */
    fun pdfPage(source: String, output: String, page: Int, maxSide: Int): String

    /**
     * → `{width,height,duration_ms,taken_at,orientation,
     *    exif:{make,model,lens,f_number,exposure_time,iso,focal_length,gps:{lat,lon}?}}`.
     */
    fun metadata(source: String, mime: String): String

    /**
     * → `{width,height,duration_ms,size_bytes}`: writes the playback copy of a video to [output]
     * (architecture/video-playback-copies.md). [source] is an absolute path or a `content://` URI, [spec] the
     * `PlaybackSpec` JSON. Blocks until the file is written, the export fails, or [timeoutMs] passes (then it
     * cancels). Code [BridgeException.TRANSCODE_UNSUPPORTED] when this phone cannot make the copy (the default).
     */
    fun transcodeVideo(source: String, output: String, spec: String, timeoutMs: Long): String =
        throw BridgeException(BridgeException.TRANSCODE_UNSUPPORTED, "no transcoder")
}

/** Bridge key `ocr`. */
interface Ocr {
    fun available(): Boolean

    /**
     * Gets what [recognize] needs (a module download), waiting up to a minute for it. Called before a batch of jobs,
     * never from one; not part of the Rust bridge.
     */
    fun prepare() = Unit

    /** → `{text, language, lines:[{text, box:[x,y,w,h], confidence}]}`. */
    fun recognize(source: String, maxSide: Int): String
}

/** Bridge key `media_store`. */
interface MediaStoreSource {
    /** → `{full, partial, location}`. */
    fun access(): String

    /**
     * → `[{bucket_id, name, relative_path, count, video_count, size_bytes}]` (MediaStore cannot list empty buckets).
     */
    fun buckets(): String

    /** → `{items:[MediaItem], next_after: Long?}`. */
    fun scan(bucketId: String, afterMediaId: Long, limit: Int): String

    /** → `{items:[MediaItem], max_generation}`. */
    fun changes(sinceGeneration: Long, limit: Int): String

    /**
     * → `{generation, volume_version, items:[MediaItem], deleted_ids:[String]}`: one page of rows changed after
     * [sinceGeneration] (never split inside one generation), `generation` = the cursor for the next call.
     * Hard deletes leave no MediaStore row, so `deleted_ids` is always empty: deletions are found by the full
     * reconcile (`exists`). A changed `volume_version` invalidates every stored generation (full rescan).
     */
    @Suppress("FunctionName", "ktlint:standard:function-naming")
    fun media_changes(sinceGeneration: Long): String

    /** [mediaIds] is a JSON list; → JSON list of the ids still present. */
    fun exists(mediaIds: String): String

    /** Detached descriptor; the engine owns and closes it. */
    fun openFd(uri: String, requireOriginal: Boolean): Int
}

/** Bridge key `conditions`. */
interface DeviceConditions {
    /** → `DeviceConditions` JSON (api/android-endpoints.md §2). */
    fun snapshot(): String

    /** → the device's IANA zone id (`java.util.TimeZone.getDefault().id`), e.g. `America/Bogota`. */
    @Suppress("FunctionName", "ktlint:standard:function-naming")
    fun time_zone_id(): String
}

/** Bridge key `notifier`. */
interface Notifier {
    /** Semantic events of api/android-endpoints.md §7; no user strings cross the bridge. */
    fun emit(event: String, payloadJson: String)
}

/** Bridge key `content_imports`. */
interface ContentImports {
    /** → `{display_name, mime_type, size_bytes?}`. */
    fun describe(handle: Long): String

    /** One-time detached descriptor; the engine owns and closes it. */
    fun adopt(handle: Long): Int

    /**
     * A new detached read-only descriptor on a `content://` document the app holds a persisted read grant for (Google
     * Takeout zips, api/takeout-import-contract.md); the engine owns and closes it. Called again after a process
     * restart, so the import resumes without the picker.
     */
    fun openDocument(uri: String): Int = throw BridgeException(BridgeException.UNSUPPORTED, "documents not supported")
}

/** The bridge instances passed in `configure(config)["bridges"]`, keyed as in §5.1. */
data class BridgeSet(
    val mediaTools: MediaTools,
    val ocr: Ocr,
    val mediaStore: MediaStoreSource,
    val conditions: DeviceConditions,
    val notifier: Notifier,
    val contentImports: ContentImports
) {
    fun asMap(): Map<String, Any> = linkedMapOf(
        "media_tools" to mediaTools,
        "ocr" to ocr,
        "media_store" to mediaStore,
        "conditions" to conditions,
        "notifier" to notifier,
        "content_imports" to contentImports
    )
}
