package dev.bento.feature.settings

import android.net.Uri
import dev.bento.api.generated.BackupSourceResponse
import dev.bento.api.generated.BackupSuggestionResponse
import dev.bento.data.SpaceRef
import dev.bento.designsystem.component.SpaceBackupFolder
import java.time.Instant
import java.time.ZoneId

/** `domain/media_buckets.py` `BucketKind` (classification by path, done by the backend). */
enum class BucketKind(val wire: String) {
    Camera("camera"),
    Screenshots("screenshots"),
    ScreenRecordings("screen_recordings"),
    Messaging("messaging"),
    Downloads("downloads"),
    Apps("apps"),
    Other("other");

    companion object {
        fun of(wire: String?): BucketKind = entries.firstOrNull { it.wire == wire } ?: Other
    }
}

/** Per-folder start point (`BackupSource.since_ms`): `Todo lo que hay` / `Solo lo nuevo desde hoy`. */
enum class BackupSince { All, NewFromToday }

/**
 * One camera-roll folder of "Elige qué respaldar" and of the per-folder status list: the backend's suggestion, its
 * source (when added) and the newest items as thumbnails. [bucketId] null is the `Cámara` placeholder of an empty
 * camera roll (its switch is the policy's `camera_auto`).
 */
data class BucketRow(
    val key: String,
    val bucketId: String?,
    val name: String,
    val kind: BucketKind,
    val count: Int,
    val sizeBytes: Long = 0,
    val recommended: Boolean = false,
    val isNew: Boolean = false,
    val sourceId: String? = null,
    val enabled: Boolean = false,
    val sinceMs: Long? = null,
    val pending: Int = 0,
    val scanned: Boolean = true,
    val error: String? = null,
    val thumbnails: List<Uri> = emptyList(),
    /** Where its photos are saved. */
    val spaceId: String = SpaceRef.PERSONAL_ID,
    /** Photos a space that ended left without a copy; they wait until the person chooses again. */
    val spaceEndedFiles: Long = 0
) {
    val placeholder: Boolean get() = bucketId == null

    /** Saved start point; `0` is how "everything again" is stored (see [BackupRepository.updateSource]). */
    val since: BackupSince get() = if ((sinceMs ?: 0L) > 0L) BackupSince.NewFromToday else BackupSince.All

    /** Backed up right now (an enabled source). */
    val active: Boolean get() = sourceId != null && enabled

    /** For its "Guardar en" row: a folder that is backed up, or one an ended space left waiting for an answer. */
    val destination: SpaceBackupFolder?
        get() {
            val waiting = spaceEndedFiles > 0 || error == SPACE_ENDED
            if (sourceId == null || !(enabled || waiting)) return null
            return SpaceBackupFolder(sourceId, name, spaceId, error, spaceEndedFiles, sinceMs)
        }

    /** The same folder with what the engine says now about its source. */
    fun with(source: BackupSourceResponse): BucketRow = copy(
        sourceId = source.id,
        enabled = source.enabled,
        sinceMs = source.sinceMs,
        error = source.error,
        spaceId = source.spaceId,
        spaceEndedFiles = source.spaceEndedFiles
    )

    companion object {
        const val CAMERA_KEY = "camera:placeholder"

        /** `BackupSource.error`: the shared space it was saved in is gone. */
        const val SPACE_ENDED = "space_ended"
    }
}

data class FolderChoice(val on: Boolean, val since: BackupSince = BackupSince.All)

/** The person's pending choice on "Elige qué respaldar"; applied by `Respaldar N elementos`. */
data class ChooserDraft(
    val choices: Map<String, FolderChoice>,
    val expanded: Boolean = false,
    /** Folders that were new when the chooser opened ("Revisar"); they stay visible after the acknowledgement. */
    val highlight: Set<String> = emptySet()
) {
    fun choice(row: BucketRow): FolderChoice = choices[row.key] ?: FolderChoice(on = false, since = row.since)

    fun on(row: BucketRow): Boolean = choice(row).on
}

data class ChooserSections(val recommended: List<BucketRow>, val others: List<BucketRow>, val hidden: Int)

data class ChooserSummary(val count: Int, val bytes: Long, val folders: Int)

/** What applying a draft sends to the backend, in order. */
sealed interface ChooserOp {
    data class Add(val bucketId: String, val label: String, val sinceMs: Long?) : ChooserOp

    data class Update(val sourceId: String, val enabled: Boolean?, val sinceMs: Long?) : ChooserOp

    data class CameraAuto(val on: Boolean) : ChooserOp
}

/** Pure rules of "Elige qué respaldar" (docs/design/photo-backup.md §1); JVM tested. */
object BackupChooser {
    /** Other folders shown before "Ver todas (N)". */
    const val OTHERS_VISIBLE = 5

    /** Turning on a non-camera folder with more items than this first asks where to start. */
    const val SINCE_PROMPT_OVER = 500

    fun rows(
        suggestions: List<BackupSuggestionResponse>,
        sources: List<BackupSourceResponse>,
        thumbnails: (String) -> List<Uri> = { emptyList() }
    ): List<BucketRow> {
        val bySource = sources.filter {
            it.kind == BackupRepository.MEDIA_STORE && it.bucketId != null
        }.associateBy { it.bucketId }
        val rows = suggestions.map { s ->
            val source = s.bucketId?.let(bySource::get)
            BucketRow(
                key = s.bucketId ?: BucketRow.CAMERA_KEY,
                bucketId = s.bucketId,
                name = s.label,
                kind = BucketKind.of(s.bucketKind),
                count = (s.count ?: 0L).toInt(),
                sizeBytes = s.sizeBytes ?: 0L,
                recommended = s.recommended,
                isNew = s.isNew,
                sourceId = source?.id,
                enabled = source?.enabled == true,
                sinceMs = source?.sinceMs,
                pending = (source?.filesPending ?: 0L).toInt(),
                scanned = source == null || source.lastScanAt != null,
                error = source?.error,
                thumbnails = s.bucketId?.let(thumbnails).orEmpty(),
                spaceId = source?.spaceId ?: SpaceRef.PERSONAL_ID,
                spaceEndedFiles = source?.spaceEndedFiles ?: 0L
            )
        }
        return rows.sortedWith(order)
    }

    /** Recommended first, then Capturas de pantalla, then the rest by count (the long tail last). */
    private val order = compareBy<BucketRow>({
        if (it.recommended) {
            0
        } else if (it.kind == BucketKind.Screenshots) {
            1
        } else {
            2
        }
    })
        .thenByDescending { it.count }
        .thenBy { it.name.lowercase() }

    /**
     * The starting draft. Once backup was set up (any phone source exists) the saved state shows; otherwise only the
     * recommended (camera) folders are on (D3). The placeholder follows `camera_auto` once set up.
     */
    fun initial(rows: List<BucketRow>, policy: BackupPolicy?, highlight: Set<String> = emptySet()): ChooserDraft {
        val configured = rows.any { it.sourceId != null }
        val choices = rows.associate { row ->
            val on = when {
                row.placeholder -> if (configured) policy?.cameraAuto ?: true else true
                configured -> row.active
                else -> row.recommended
            }
            row.key to FolderChoice(on, row.since)
        }
        return ChooserDraft(choices, highlight = highlight)
    }

    fun sections(rows: List<BucketRow>, draft: ChooserDraft): ChooserSections {
        val recommended = rows.filter { it.recommended }
        val others = rows.filterNot { it.recommended }
        if (draft.expanded || others.size <= OTHERS_VISIBLE) return ChooserSections(recommended, others, 0)
        val head = others.take(OTHERS_VISIBLE)
        val pinned = others.drop(OTHERS_VISIBLE).filter { draft.on(it) || it.isNew || it.key in draft.highlight }
        val visible = head + pinned
        return ChooserSections(recommended, visible, others.size - visible.size)
    }

    /** "Se respaldarán {count} elementos · {size}": a folder that starts from today adds nothing yet. */
    fun summary(rows: List<BucketRow>, draft: ChooserDraft): ChooserSummary {
        val chosen = rows.filter { draft.on(it) }
        val counted = chosen.filter { draft.choice(it).since == BackupSince.All }
        return ChooserSummary(counted.sumOf { it.count }, counted.sumOf { it.sizeBytes }, chosen.size)
    }

    fun toggle(draft: ChooserDraft, row: BucketRow, on: Boolean, since: BackupSince? = null): ChooserDraft {
        val current = draft.choice(row)
        return draft.copy(choices = draft.choices + (row.key to FolderChoice(on, since ?: current.since)))
    }

    fun setSince(draft: ChooserDraft, row: BucketRow, since: BackupSince): ChooserDraft =
        draft.copy(choices = draft.choices + (row.key to draft.choice(row).copy(since = since)))

    /**
     * [draft] over folders that appeared after it was made: they keep their saved state, except a camera folder that
     * replaced the `Cámara` placeholder, which takes the placeholder's choice.
     */
    fun keepUnlisted(draft: ChooserDraft, rows: List<BucketRow>): ChooserDraft {
        val camera = draft.choices[BucketRow.CAMERA_KEY]
        val added = rows.filter { it.key !in draft.choices }.associate { row ->
            val saved = FolderChoice(row.active, row.since)
            row.key to if (row.kind == BucketKind.Camera && camera != null) camera else saved
        }
        return if (added.isEmpty()) draft else draft.copy(choices = added + draft.choices)
    }

    /** Turning off a folder that is backed up right now asks first (what is already in the cloud stays). */
    fun confirmsOff(row: BucketRow): Boolean = row.active

    /** Turning on a large non-camera folder that is not backed up yet asks "Todo lo que hay / Solo lo nuevo". */
    fun asksSince(row: BucketRow): Boolean =
        row.kind != BucketKind.Camera && !row.placeholder && !row.active && row.count > SINCE_PROMPT_OVER

    /** Whether applying [draft] would change anything (Ajustes keeps the button disabled otherwise). */
    fun changed(rows: List<BucketRow>, draft: ChooserDraft, policy: BackupPolicy?, todayStartMs: Long): Boolean =
        plan(rows, draft, policy, todayStartMs).isNotEmpty()

    /**
     * The backend calls that make the saved state match [draft]: new folders are added, existing sources are patched
     * (never removed, so their history and status stay), and `camera_auto` follows whether any camera row is on.
     */
    fun plan(rows: List<BucketRow>, draft: ChooserDraft, policy: BackupPolicy?, todayStartMs: Long): List<ChooserOp> {
        val ops = mutableListOf<ChooserOp>()
        rows.filterNot { it.placeholder }.forEach { row ->
            rowOp(row, draft.choice(row), todayStartMs)?.let { ops += it }
        }
        val cameraWanted = rows.any { it.kind == BucketKind.Camera && draft.on(it) }
        if (policy == null || policy.cameraAuto != cameraWanted) ops += ChooserOp.CameraAuto(cameraWanted)
        return ops
    }

    private fun rowOp(row: BucketRow, choice: FolderChoice, todayStartMs: Long): ChooserOp? {
        val wantSince = when (choice.since) {
            BackupSince.All -> null
            BackupSince.NewFromToday -> if (row.since == BackupSince.NewFromToday) row.sinceMs else todayStartMs
        }
        val sinceChanged = choice.since != row.since
        return when {
            choice.on && row.sourceId == null -> ChooserOp.Add(row.bucketId!!, row.name, wantSince)

            choice.on -> if (!row.enabled || sinceChanged) {
                ChooserOp.Update(
                    row.sourceId!!,
                    enabled = if (!row.enabled) true else null,
                    sinceMs = if (sinceChanged) wantSince ?: 0L else null
                )
            } else {
                null
            }

            row.active -> ChooserOp.Update(row.sourceId!!, enabled = false, sinceMs = null)

            else -> null
        }
    }

    /** Local midnight of [now] in [zone]: "Solo lo nuevo desde hoy". */
    fun todayStart(now: Long, zone: ZoneId = ZoneId.systemDefault()): Long =
        Instant.ofEpochMilli(now).atZone(zone).toLocalDate().atStartOfDay(zone).toInstant().toEpochMilli()

    /**
     * The worker's DataStore mirror (photo-backup-contract §4.2): on with at least one enabled phone source, or with
     * the camera intent waiting for the first camera folder (which then counts as one source to watch).
     */
    fun mirror(rows: List<BucketRow>, policy: BackupPolicy?, access: MediaAccess): Pair<Boolean, Int> {
        val active = rows.count { it.active }
        val waitingCamera = policy?.cameraAuto == true && access != MediaAccess.Denied &&
            rows.none { it.kind == BucketKind.Camera && it.sourceId != null } && rows.any { it.placeholder }
        val count = active + if (waitingCamera) 1 else 0
        return (count > 0) to count
    }
}
