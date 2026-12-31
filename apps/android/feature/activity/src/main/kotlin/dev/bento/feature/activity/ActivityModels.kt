package dev.bento.feature.activity

import dev.bento.api.BentoJson
import dev.bento.data.upload.ImportFailure
import dev.bento.designsystem.component.AvatarStatus
import dev.bento.engine.EngineState
import dev.bento.feature.settings.BackupPolicy
import dev.bento.feature.settings.BackupStatus
import dev.bento.feature.settings.WaitReason
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.longOrNull

/*
 * `GET /api/activity` declares no response model in the OpenAPI schema, so no DTO is generated; these mirror
 * `routes_activity.py` (read leniently) until it does (listed in the handoff).
 */

@Serializable
data class TransferStatsDto(
    val active: Int = 0,
    val queued: Int = 0,
    @SerialName("bytes_total") val bytesTotal: Long = 0,
    @SerialName("bytes_done") val bytesDone: Long = 0,
    @SerialName("eta_seconds") val etaSeconds: Long? = null,
    /** Live upload speed (embedded backend `upload_meter`); null when unknown, 0 when nothing moved lately. */
    @SerialName("bytes_per_second") val bytesPerSecond: Long? = null
) {
    val count: Int get() = active + queued
    val fraction: Float? get() = if (bytesTotal > 0) (bytesDone.toFloat() / bytesTotal).coerceIn(0f, 1f) else null
}

@Serializable
data class AttentionDto(
    val id: String,
    val kind: String,
    @SerialName("title_key") val titleKey: String? = null,
    val params: JsonObject = JsonObject(emptyMap()),
    val action: String = "none"
) {
    fun string(
        key: String
    ): String? = (params[key] as? JsonPrimitive)?.takeIf { it.isString || it.content != "null" }?.content

    fun int(key: String): Int? = (params[key] as? JsonPrimitive)?.intOrNull

    fun long(key: String): Long? = (params[key] as? JsonPrimitive)?.longOrNull
}

/**
 * A file going out to a Telegram chat for the first time (later sends reuse Telegram's copy and are instant).
 * [state] is `preparing`, `sending` or `failed`; a failed one stays listed for a few minutes.
 */
@Serializable
data class TelegramSendDto(
    val id: String,
    val filename: String,
    val state: String = "preparing",
    @SerialName("bytes_done") val bytesDone: Long = 0,
    @SerialName("bytes_total") val bytesTotal: Long = 0,
    @SerialName("error_code") val errorCode: String? = null
) {
    val failed: Boolean get() = state == "failed"
    val fraction: Float? get() = if (bytesTotal > 0) (bytesDone.toFloat() / bytesTotal).coerceIn(0f, 1f) else null
}

@Serializable
data class ActivityDto(
    val summary: String = "up_to_date",
    val uploads: TransferStatsDto = TransferStatsDto(),
    val downloads: TransferStatsDto = TransferStatsDto(),
    val attention: List<AttentionDto> = emptyList(),
    @SerialName("telegram_sends") val telegramSends: List<TelegramSendDto> = emptyList()
) {
    /** Sends still on their way; failed ones no longer move. */
    val activeTelegramSends: Int get() = telegramSends.count { !it.failed }

    companion object {
        fun parse(
            json: JsonObject
        ): ActivityDto = runCatching { BentoJson.decodeFromJsonElement(serializer(), json) }.getOrDefault(ActivityDto())
    }
}

/** One thing that needs the person, with at most one action (product/android.md §7). */
sealed interface AttentionEntry {
    val key: String

    /** [spaceName] is how the space of a `space_*` notice is called here; null when it is about none or not known. */
    data class Backend(val item: AttentionDto, val action: AttentionAction, val spaceName: String? = null) :
        AttentionEntry {
        override val key = "backend:${item.id}"
    }

    /**
     * Every file whose upload ran out of attempts, as one notice: the engine reports one item per file, and a
     * backlog of failures must not become a list to scroll. [jobIds] are what "Reintentar" retries.
     */
    data class UploadsFailed(val count: Int, val jobIds: List<String>) : AttentionEntry {
        override val key = "uploads_failed"
    }

    /** Everything the Inbox could not import, as one notice (the engine reports one item per message). */
    data class InboxFailed(val count: Int) : AttentionEntry {
        override val key = "inbox_failed"
    }

    /** Shares/uploads that never made it in (core/data `ImportFailureLog`), as one notice; the newest first. */
    data class ImportsFailed(val failures: List<ImportFailure>) : AttentionEntry {
        override val key = "imports_failed"
    }
}

internal val AttentionEntry.isNews: Boolean get() = this is AttentionEntry.Backend && item.isNews

/**
 * The attention list as people read it: each kind the engine reports per file or per message becomes one entry, in
 * the place of its first item, so many failures read as one notice with one action instead of a wall of
 * identical rows. Everything else keeps one entry per item. Telegram waits are left out: they are the status line.
 */
internal fun attentionEntries(
    items: List<AttentionDto>,
    imports: List<ImportFailure>,
    spaceNames: Map<String, String>
): List<AttentionEntry> {
    val shown = items.filter { it.kind != "flood_wait" }
    val uploads = shown.filter { it.isFileUploadFailure }
    val inbox = shown.count { it.kind == "inbox_failed" }
    val entries = mutableListOf<AttentionEntry>()
    shown.forEach { item ->
        when {
            item.isFileUploadFailure -> if (entries.none { it is AttentionEntry.UploadsFailed }) {
                entries += AttentionEntry.UploadsFailed(uploads.size, uploads.mapNotNull { it.string("job_id") })
            }

            item.kind == "inbox_failed" -> if (entries.none { it is AttentionEntry.InboxFailed }) {
                entries += AttentionEntry.InboxFailed(inbox)
            }

            else -> entries += AttentionEntry.Backend(item, AttentionActions.of(item), spaceNames[item.spaceId])
        }
    }
    if (imports.isNotEmpty()) entries += AttentionEntry.ImportsFailed(imports.sortedByDescending { it.atMs })
    return entries
}

/** One file's upload (`upload_failed` with a job), as opposed to a backup source's failures (it carries `label`). */
private val AttentionDto.isFileUploadFailure: Boolean get() = kind == "upload_failed" && string("label") == null

/** The single action of an attention item. */
enum class AttentionAction {
    Retry,
    RetrySync,
    Reconnect,
    SaveKit,
    ReviewDevice,
    ReviewRemoved,
    OpenSpace,
    OpenSpacePeople,
    OpenSpaceTrash,
    DismissSpace,
    Dismiss,
    None
}

object AttentionActions {
    private val SIGNED_OUT =
        setOf(
            "telegram_session_revoked",
            "session_revoked",
            "telegram_signed_out",
            "signed_out",
            "telegram_auth_required"
        )

    fun of(item: AttentionDto): AttentionAction = when (item.kind) {
        "upload_failed" -> if (item.string("job_id") != null) AttentionAction.Retry else AttentionAction.None
        "sync_error" -> if (item.string("code") in SIGNED_OUT) AttentionAction.Reconnect else AttentionAction.RetrySync
        "recovery_kit" -> AttentionAction.SaveKit
        "new_device" -> if (item.string("device_id") != null) AttentionAction.ReviewDevice else AttentionAction.None
        "device_removed" -> AttentionAction.ReviewRemoved
        else -> spaceActionOf(item)
    }
}

/**
 * The status line of the sheet and the TalkBack text of the avatar ("Todo al día ✓", "Subiendo 12 archivos · 3 min"…).
 */
sealed interface StatusLine {
    data object UpToDate : StatusLine

    data class Uploading(val count: Int, val etaSeconds: Long?) : StatusLine

    data class Downloading(val count: Int) : StatusLine

    data class SendingToTelegram(val count: Int) : StatusLine

    data object Syncing : StatusLine

    data object Offline : StatusLine

    data class FloodWait(val minutes: Int) : StatusLine

    data class Paused(val lowBattery: Boolean) : StatusLine

    data class Waiting(val pending: Int, val reason: WaitReason) : StatusLine

    data class Attention(val count: Int) : StatusLine

    data object Starting : StatusLine
}

/**
 * Everything the avatar, the sheet, the tile and Activity show, derived from the backend answers (pure; JVM tested).
 */
data class ActivityOverview(
    val loaded: Boolean = false,
    val accountName: String? = null,
    val usageBytes: Long? = null,
    val devices: Int? = null,
    val activity: ActivityDto = ActivityDto(),
    val backup: BackupStatus? = null,
    val policy: BackupPolicy? = null,
    val backupOn: Boolean = false,
    val engine: EngineState = EngineState.Stopped,
    val importFailures: List<ImportFailure> = emptyList(),
    /** OEM background killer suspected (feature/settings `StallDetector`). */
    val stalled: Boolean = false,
    /** Names of the shared spaces by id, for the notices about them. */
    val spaceNames: Map<String, String> = emptyMap(),
    /** The last `Entendido` on a space that ended did not go through. */
    val dismissSpaceFailed: Boolean = false
) {
    private val entries: List<AttentionEntry>
        get() = attentionEntries(activity.attention, importFailures, spaceNames)

    /** What needs the person: it marks the avatar and is counted in the status line. */
    val attention: List<AttentionEntry> get() = entries.filterNot { it.isNews }

    /** What happened in the shared spaces and only has to be known. */
    val news: List<AttentionEntry> get() = entries.filter { it.isNews }

    val paused: Boolean get() = policy?.paused == true

    /** Something is (or should be) moving: worth following live while a screen shows it. */
    val transferring: Boolean
        get() = activity.uploads.count > 0 ||
            activity.downloads.count > 0 ||
            activity.activeTelegramSends > 0 ||
            (backupOn && (backup?.pending ?: 0) > 0)

    val offline: Boolean get() = activity.summary == "offline" || engine is EngineState.Degraded

    val status: StatusLine get() = StatusLines.of(this)

    val avatar: AvatarStatus get() = StatusLines.avatar(this)

    /** Determinate ring while uploading with known bytes. */
    val progress: Float? get() = if (avatar ==
        AvatarStatus.Syncing
    ) {
        activity.uploads.fraction ?: activity.downloads.fraction
    } else {
        null
    }
}

object StatusLines {
    // The status-line precedence of product/android.md §7, one branch per line so it reads against the spec.
    @Suppress("CyclomaticComplexMethod")
    fun of(o: ActivityOverview): StatusLine {
        val a = o.activity
        val flood = a.attention.firstOrNull { it.kind == "flood_wait" }
        return when {
            !o.loaded && o.engine !is EngineState.Ready -> StatusLine.Starting

            o.offline -> StatusLine.Offline

            flood != null -> StatusLine.FloodWait(
                flood.int("retry_after_minutes") ?: ((flood.long("retry_after_seconds") ?: 60) / 60).toInt()
            )

            o.paused -> StatusLine.Paused(lowBattery = false)

            a.uploads.count > 0 -> StatusLine.Uploading(a.uploads.count, a.uploads.etaSeconds)

            a.downloads.count > 0 -> StatusLine.Downloading(a.downloads.count)

            a.activeTelegramSends > 0 -> StatusLine.SendingToTelegram(a.activeTelegramSends)

            o.policy?.effectivePaused == true -> StatusLine.Paused(lowBattery = true)

            o.backupOn && (o.backup?.pending ?: 0) > 0 && o.backup?.waitReason != null ->
                if (o.backup.waitReason ==
                    WaitReason.Battery
                ) {
                    StatusLine.Paused(true)
                } else {
                    StatusLine.Waiting(o.backup.pending, o.backup.waitReason!!)
                }

            o.backupOn && (o.backup?.pending ?: 0) > 0 -> StatusLine.Uploading(o.backup!!.pending, a.uploads.etaSeconds)

            a.summary == "syncing" -> StatusLine.Syncing

            o.attention.isNotEmpty() -> StatusLine.Attention(o.attention.size)

            else -> StatusLine.UpToDate
        }
    }

    /** Ring states of product/android.md §7: offline > attention > paused > syncing > none. */
    fun avatar(o: ActivityOverview): AvatarStatus = when {
        o.offline -> AvatarStatus.Offline

        o.attention.isNotEmpty() -> AvatarStatus.Attention

        o.paused || o.policy?.effectivePaused == true || backupWaiting(o) == WaitReason.Battery -> AvatarStatus.Paused

        o.activity.uploads.count > 0 || o.activity.downloads.count > 0 || backupRunning(o) ||
            o.activity.summary in BUSY_SUMMARIES -> AvatarStatus.Syncing

        else -> AvatarStatus.Idle
    }

    private val BUSY_SUMMARIES = setOf("uploading", "downloading", "syncing")

    private fun backupPending(o: ActivityOverview): Boolean = o.backupOn && (o.backup?.pending ?: 0) > 0

    /** Why the phone backup waits while it has pending files, or null. */
    private fun backupWaiting(o: ActivityOverview): WaitReason? = if (backupPending(o)) o.backup?.waitReason else null

    private fun backupRunning(o: ActivityOverview): Boolean = backupPending(o) && o.backup?.waitReason == null
}
