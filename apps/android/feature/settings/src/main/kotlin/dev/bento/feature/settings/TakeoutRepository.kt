package dev.bento.feature.settings

import dev.bento.api.ApiErrorKind
import dev.bento.api.ApiException
import dev.bento.api.generated.BentoEndpoints
import dev.bento.api.generated.TakeoutImportResponse
import dev.bento.api.generated.TakeoutPathsRequest
import dev.bento.api.generated.TakeoutPreviewResponse
import dev.bento.data.Invalidations
import dev.bento.data.Topic
import javax.inject.Inject
import javax.inject.Singleton
import kotlinx.serialization.json.JsonPrimitive

/** Status of a Google Takeout import (api/takeout-import-contract.md). */
enum class TakeoutStatus(val wire: String) {
    Planning("planning"),
    Importing("importing"),
    Paused("paused"),
    SourceMissing("source_missing"),
    Done("done"),
    Cancelled("cancelled"),
    Failed("failed");

    /** A batch runs or is queued: the screen polls. */
    val running: Boolean get() = this == Planning || this == Importing

    val finished: Boolean get() = this == Done || this == Cancelled || this == Failed

    companion object {
        fun of(wire: String): TakeoutStatus = entries.firstOrNull { it.wire == wire } ?: Failed
    }
}

/** `POST /api/imports/takeout/preview` as the screen shows it. */
data class TakeoutPreview(
    val photos: Int,
    val videos: Int,
    val albums: Int,
    val favorites: Int,
    val withLocation: Int,
    val totalBytes: Long,
    val skippedTrash: Int
) {
    val media: Int get() = photos + videos

    companion object {
        fun of(r: TakeoutPreviewResponse) = TakeoutPreview(
            photos = r.photos.toInt(),
            videos = r.videos.toInt(),
            albums = r.albums.size,
            favorites = r.favorites.toInt(),
            withLocation = r.withLocation.toInt(),
            totalBytes = r.totalBytes,
            skippedTrash = r.skippedTrash.toInt()
        )
    }
}

/** One import (`GET /api/imports/takeout/{id}`). [sources] are the `content://` URIs of the picked zips. */
data class TakeoutProgress(
    val id: String,
    val status: TakeoutStatus,
    val total: Int,
    val imported: Int = 0,
    val duplicates: Int = 0,
    val failed: Int = 0,
    val skipped: Int = 0,
    val albums: Int = 0,
    val current: String? = null,
    val sources: List<String> = emptyList(),
    /** Why the engine stopped it: `paused` with `storage_full`/`storage_unavailable`, `failed` planning reasons. */
    val reason: String? = null
) {
    val settled: Int get() = imported + duplicates + failed + skipped

    /** The engine's [reason] as the screen explains it, or null when the person stopped it (or nothing did). */
    val stopError: TakeoutError?
        get() = when (status) {
            TakeoutStatus.Paused, TakeoutStatus.Failed -> reason?.let(TakeoutError::ofReason)
            else -> null
        }

    /** Failed files can be imported again (`POST …/retry-failed`). */
    val canRetryFailed: Boolean
        get() = failed > 0 &&
            status in setOf(TakeoutStatus.Done, TakeoutStatus.Paused, TakeoutStatus.SourceMissing)

    /** Done share, or null while the total is unknown (indeterminate bar). */
    val fraction: Float? get() = if (total > 0) (settled.toFloat() / total).coerceIn(0f, 1f) else null

    /** The file name of [current] (the path inside the Google Photos folder). */
    val currentName: String? get() = current?.substringAfterLast('/')?.takeIf { it.isNotEmpty() }

    companion object {
        fun of(r: TakeoutImportResponse) = TakeoutProgress(
            id = r.id,
            status = TakeoutStatus.of(r.status),
            total = r.total.toInt(),
            imported = r.imported.toInt(),
            duplicates = r.duplicates.toInt(),
            failed = r.failed.toInt(),
            skipped = r.skipped.toInt(),
            albums = r.albums.toInt(),
            current = r.current,
            sources = r.sources.map { it.path },
            reason = r.reason
        )
    }
}

/** Why a Takeout call failed, as the screen explains it (`details.reason` of the contract's errors). */
enum class TakeoutError {
    NotATakeout,
    Unreadable,
    NotFound,
    TooLarge,
    StorageFull,
    AlreadyRunning,
    InvalidState,
    Network,
    Generic;

    companion object {
        fun of(error: Throwable): TakeoutError = when (error) {
            is ApiException.Http -> {
                val reason = (error.details?.get("reason") as? JsonPrimitive)?.content
                when {
                    error.kind == ApiErrorKind.CONFLICT && reason == "import_running" -> AlreadyRunning
                    error.kind == ApiErrorKind.CONFLICT -> InvalidState
                    else -> reason?.let(::ofReason) ?: Generic
                }
            }

            is ApiException.Network, is ApiException.Stalled, is ApiException.EngineUnavailable -> Network

            else -> Generic
        }

        /** A `details.reason` of a refused preview, or the `reason` of an import the engine stopped. */
        fun ofReason(reason: String): TakeoutError = when (reason) {
            "not_a_takeout" -> NotATakeout
            "unreadable_zip" -> Unreadable
            "too_many_entries" -> TooLarge
            "storage_full", "storage_unavailable" -> StorageFull
            "not_found", "not_absolute", "unsupported_source", "inside_data_dir" -> NotFound
            else -> Generic
        }
    }
}

/** Google Takeout imports (api/takeout-import-contract.md): the same engine routes as desktop, with document URIs. */
@Singleton
class TakeoutRepository @Inject constructor(
    private val api: BentoEndpoints,
    private val invalidations: Invalidations
) {
    suspend fun preview(uris: List<String>): TakeoutPreview =
        TakeoutPreview.of(api.previewTakeout(TakeoutPathsRequest(uris)))

    suspend fun start(uris: List<String>): TakeoutProgress =
        TakeoutProgress.of(api.startTakeoutImport(TakeoutPathsRequest(uris))).also { changed() }

    /** Newest first. */
    suspend fun list(): List<TakeoutProgress> = api.listTakeoutImports().imports.map(TakeoutProgress::of)

    suspend fun get(id: String): TakeoutProgress = TakeoutProgress.of(api.getTakeoutImport(id))

    suspend fun pause(id: String): TakeoutProgress = TakeoutProgress.of(api.pauseTakeoutImport(id)).also { changed() }

    suspend fun resume(id: String): TakeoutProgress = TakeoutProgress.of(api.resumeTakeoutImport(id)).also { changed() }

    /** Failed files back to pending, then on like a resume. */
    suspend fun retryFailed(id: String): TakeoutProgress =
        TakeoutProgress.of(api.retryFailedTakeoutImport(id)).also { changed() }

    suspend fun cancel(id: String): TakeoutProgress = TakeoutProgress.of(api.cancelTakeoutImport(id)).also { changed() }

    /** The import ended: Fotos and Álbumes show what it brought. */
    fun finished() = invalidations.invalidate(Topic.ACTIVITY, Topic.TIMELINE, Topic.ALBUMS)

    private fun changed() = invalidations.invalidate(Topic.ACTIVITY)
}
