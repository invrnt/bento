package dev.bento.feature.settings

import dev.bento.api.generated.BackupPolicyPatchRequest
import dev.bento.api.generated.BackupPolicyResponse
import dev.bento.api.generated.BackupSourceCreateRequest
import dev.bento.api.generated.BackupSourcePatchRequest
import dev.bento.api.generated.BackupSourceResponse
import dev.bento.api.generated.BackupStatusResponse
import dev.bento.api.generated.BackupSuggestionResponse
import dev.bento.api.generated.BentoEndpoints
import dev.bento.api.generated.FreeUpSpaceConfirmRequest
import dev.bento.api.generated.FreeUpSpacePreviewResponse
import dev.bento.data.Invalidations
import dev.bento.data.Topic
import javax.inject.Inject
import javax.inject.Singleton

/** `GET /api/backup/status` as the screens read it (api/android-endpoints.md §3). */
data class BackupStatus(
    val pending: Int = 0,
    val waiting: Map<String, Int> = emptyMap(),
    val uploadedToday: Int = 0,
    val lastBackupAt: String? = null,
    val partialAccess: Boolean = false,
    val locationAccess: Boolean = true
) {
    /** The first reason the backlog waits for, in the order the person can act on it. */
    val waitReason: WaitReason? get() = WaitReason.entries.firstOrNull { (waiting[it.key] ?: 0) > 0 }

    companion object {
        fun of(r: BackupStatusResponse) = BackupStatus(
            pending = r.pending.toInt(),
            waiting = r.waiting.mapValues { it.value.toInt() },
            uploadedToday = r.uploadedToday.toInt(),
            lastBackupAt = r.lastBackupAt,
            partialAccess = r.partialAccess,
            locationAccess = r.locationAccess
        )
    }
}

/** Deferral reasons (`domain/device.py` `WaitReason`), most actionable first. */
enum class WaitReason(
    val key: String
) {
    Offline("offline"),
    Wifi("wifi"),
    Charging("charging"),
    Battery("battery"),
    Thermal("thermal")
}

/** `GET /api/backup/policy`: pause state plus the camera intent ([cameraAuto]) and [includeVideos]. */
data class BackupPolicy(
    val paused: Boolean = false,
    val pauseOnBattery: Boolean = true,
    val onBattery: Boolean = false,
    val effectivePaused: Boolean = false,
    val cameraAuto: Boolean = true,
    val includeVideos: Boolean = true
) {
    companion object {
        fun of(r: BackupPolicyResponse) = BackupPolicy(
            paused = r.paused,
            pauseOnBattery = r.pauseOnBattery,
            onBattery = r.onBattery,
            effectivePaused = r.effectivePaused,
            cameraAuto = r.cameraAuto,
            includeVideos = r.includeVideos
        )
    }
}

/** Phone backup: sources (MediaStore buckets), suggestions, policy, status, `Respaldar ahora` and `Liberar espacio`. */
@Singleton
class BackupRepository @Inject constructor(private val api: BentoEndpoints, private val invalidations: Invalidations) {
    suspend fun status(): BackupStatus = BackupStatus.of(api.backupStatus())

    suspend fun sources(): List<BackupSourceResponse> = api.listBackupSources().items

    /**
     * MediaStore buckets (desktop folder suggestions are filtered out). With no camera bucket the backend lists a
     * `Cámara` placeholder without `bucket_id`: turning it on is the policy's `camera_auto`.
     */
    suspend fun buckets(): List<BackupSuggestionResponse> = api.backupSuggestions().items.filter {
        it.kind ==
            MEDIA_STORE
    }

    /** "Revisar": every folder listed so far stops being new. */
    suspend fun acknowledgeNewFolders(): Long = api.acknowledgeBackupSuggestions().acknowledged.also { changed() }

    suspend fun addBucket(
        bucketId: String,
        label: String,
        sinceMs: Long? = null
    ): BackupSourceResponse = api.addBackupSource(
        BackupSourceCreateRequest(kind = MEDIA_STORE, bucketId = bucketId, label = label, sinceMs = sinceMs)
    ).also { changed() }

    /**
     * [sinceMs] null leaves the start point unchanged. The JSON encoder drops nulls, so "everything again" is sent as
     * `0` (nothing is older than the epoch); [BucketRow.since] reads `0` as [BackupSince.All].
     */
    suspend fun updateSource(sourceId: String, enabled: Boolean? = null, sinceMs: Long? = null): BackupSourceResponse =
        api.updateBackupSource(sourceId, BackupSourcePatchRequest(enabled = enabled, sinceMs = sinceMs)).also {
            changed()
        }

    /**
     * `Guardar en`: where new photos of the folder go from now on (`personal` or a shared space). With [everything],
     * also what the folder had before its start point (sent as `0`, see [updateSource]).
     */
    suspend fun setDestination(sourceId: String, spaceId: String, everything: Boolean = false): BackupSourceResponse =
        api.updateBackupSource(
            sourceId,
            BackupSourcePatchRequest(spaceId = spaceId, sinceMs = if (everything) 0L else null)
        ).also { changed() }

    suspend fun setEnabled(sourceId: String, enabled: Boolean): BackupSourceResponse = updateSource(
        sourceId,
        enabled = enabled
    )

    suspend fun policy(): BackupPolicy = BackupPolicy.of(api.getBackupPolicy())

    suspend fun setPaused(paused: Boolean): BackupPolicy = patchPolicy(BackupPolicyPatchRequest(paused = paused))

    suspend fun setCameraAuto(on: Boolean): BackupPolicy = patchPolicy(BackupPolicyPatchRequest(cameraAuto = on))

    suspend fun setIncludeVideos(on: Boolean): BackupPolicy = patchPolicy(BackupPolicyPatchRequest(includeVideos = on))

    private suspend fun patchPolicy(body: BackupPolicyPatchRequest): BackupPolicy =
        BackupPolicy.of(api.updateBackupPolicy(body)).also { changed() }

    /** `Respaldar ahora`: lifts the Wi-Fi rule once for the current backlog; returns what is pending. */
    suspend fun runNow(): Int = api.backupRunNow().pending.toInt().also { changed() }

    suspend fun freeUpPreview(): FreeUpSpacePreviewResponse = api.freeUpSpacePreview()

    /** Reports the MediaStore ids the system actually deleted; assets and thumbnails stay. */
    suspend fun freeUpConfirm(mediaIds: List<String>): Int =
        api.freeUpSpaceConfirm(FreeUpSpaceConfirmRequest(mediaIds)).freed.toInt().also { changed() }

    private fun changed() = invalidations.invalidate(Topic.ACTIVITY, Topic.SETTINGS)

    companion object {
        const val MEDIA_STORE = "media_store"
    }
}
