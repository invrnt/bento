package dev.bento.api

import dev.bento.api.generated.AssetResponse
import java.io.InputStream
import okhttp3.MediaType
import okhttp3.MediaType.Companion.toMediaTypeOrNull
import okhttp3.MultipartBody
import okhttp3.RequestBody
import okhttp3.RequestBody.Companion.toRequestBody
import okio.BufferedSink
import okio.source

/** Bytes to upload, streamed (never buffered whole in memory). */
class UploadSource(
    val fileName: String,
    val mimeType: String,
    /** -1 when unknown (chunked transfer). */
    val length: Long,
    val open: () -> InputStream
)

/** Thumbnail sizes the backend stores (api/android-endpoints.md §5). */
enum class ThumbnailSize(val px: Int) {
    SMALL(256),
    MEDIUM(512),
    LARGE(1024)
    ;

    companion object {
        /** Nearest stored size not smaller than [px] (or the largest). */
        fun atLeast(px: Int): ThumbnailSize = entries.firstOrNull { it.px >= px } ?: LARGE
    }
}

/** Operations excluded from generation (multipart, binary bodies). */
class BinaryEndpoints(private val http: BentoHttp) {
    /** `POST /api/assets/upload` (multipart `file`, optional `folder_id`, `mode`, `space_id`: null is personal). */
    suspend fun uploadAsset(
        source: UploadSource,
        folderId: String? = null,
        mode: String? = null,
        spaceId: String? = null
    ): AssetResponse {
        val body = MultipartBody.Builder().setType(MultipartBody.FORM)
            .addFormDataPart(
                "file",
                source.fileName,
                StreamingBody(source.mimeType.toMediaTypeOrNull(), source.length, source.open)
            )
            .apply {
                folderId?.let { addFormDataPart("folder_id", it) }
                mode?.let { addFormDataPart("mode", it) }
                spaceId?.let { addFormDataPart("space_id", it) }
            }
            .build()
        val text = http.execute("POST", "/api/assets/upload", body = body) { it.body.string() }
        return BentoJson.decodeFromString(AssetResponse.serializer(), text)
    }

    /**
     * `POST /api/photos/{id}/edited-copy` (multipart `file`): stores an edited photo as a new photo next to
     * [originalId] (same capture time, space and manual folder). The original is never changed.
     */
    suspend fun saveEditedCopy(
        originalId: String,
        fileName: String,
        mimeType: String,
        bytes: ByteArray
    ): AssetResponse {
        val body = MultipartBody.Builder().setType(MultipartBody.FORM)
            .addFormDataPart("file", fileName, bytes.toRequestBody(mimeType.toMediaTypeOrNull()))
            .build()
        val path = "/api/photos/${http.encodePath(originalId)}/edited-copy"
        val text = http.execute("POST", path, body = body) { it.body.string() }
        return BentoJson.decodeFromString(AssetResponse.serializer(), text)
    }

    /** The original file's bytes (`/download`), e.g. to edit a photo at full quality. */
    suspend fun downloadBytes(assetId: String): ByteArray =
        http.execute("GET", AssetPaths.download(assetId)) { it.body.bytes() }

    /** The preview JPEG's bytes (at most 1600 px). */
    suspend fun previewBytes(assetId: String): ByteArray =
        http.execute("GET", AssetPaths.preview(assetId)) { it.body.bytes() }

    /** Raw bytes of a thumbnail (tests and widgets; the UI uses Coil). */
    suspend fun thumbnailBytes(assetId: String, size: ThumbnailSize = ThumbnailSize.SMALL): ByteArray =
        http.execute("GET", AssetPaths.thumbnail(assetId), listOf("size" to size.px.toString())) { it.body.bytes() }

    /** A shared-space member's Telegram photo (small JPEG), or null when they have none. */
    suspend fun spaceMemberAvatar(spaceId: String, userId: Long): ByteArray? = try {
        http.execute("GET", "/api/spaces/${http.encodePath(spaceId)}/members/$userId/avatar") { it.body.bytes() }
    } catch (error: ApiException.Http) {
        if (error.kind == ApiErrorKind.NOT_FOUND) null else throw error
    }
}

/** Paths of the binary asset routes (one place; Coil and Media3 use these too). */
object AssetPaths {
    fun thumbnail(assetId: String) = "/api/assets/${segment(assetId)}/thumbnail"

    fun preview(assetId: String) = "/api/assets/${segment(assetId)}/preview"

    fun content(assetId: String) = "/api/assets/${segment(assetId)}/content"

    /** A video's 720p playback copy (`video/mp4`, Range; 404 `playback_unavailable` without one). */
    fun playback(assetId: String) = "/api/assets/${segment(assetId)}/playback"

    fun download(assetId: String) = "/api/assets/${segment(assetId)}/download"

    /** Motion Photo's embedded MP4 (`video/mp4`, Range supported; 404 when the asset is not a Motion Photo). */
    fun motionUrl(assetId: String) = "/api/assets/${segment(assetId)}/motion"

    private fun segment(value: String): String {
        require(
            value.isNotEmpty() && value.none {
                it == '/' || it == '?' || it == '#' || it.isWhitespace()
            }
        ) { "bad asset id" }
        return value
    }
}

private class StreamingBody(
    private val type: MediaType?,
    private val length: Long,
    private val open: () -> InputStream
) : RequestBody() {
    override fun contentType(): MediaType? = type

    override fun contentLength(): Long = length

    override fun isOneShot(): Boolean = false

    override fun writeTo(sink: BufferedSink) {
        open().source().use { sink.writeAll(it) }
    }
}
