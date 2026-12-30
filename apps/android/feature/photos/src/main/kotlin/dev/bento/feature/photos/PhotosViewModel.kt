package dev.bento.feature.photos

import android.net.Uri
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import androidx.paging.PagingData
import androidx.paging.cachedIn
import coil3.ImageLoader
import dagger.hilt.android.lifecycle.HiltViewModel
import dev.bento.api.generated.AssetResponse
import dev.bento.api.generated.PhotoMemoryResponse
import dev.bento.api.generated.VaultStatusResponse
import dev.bento.data.BackupLiveProgress
import dev.bento.data.MemoriesPreferences
import dev.bento.data.PhoneFoldersRepository
import dev.bento.data.SessionRepository
import dev.bento.data.TimelineFilter
import dev.bento.data.TimelineLayout
import dev.bento.data.TimelineRepository
import dev.bento.data.Topic
import dev.bento.data.upload.PickedContent
import dev.bento.data.upload.UploadCoordinator
import dev.bento.data.upload.UploadStatus
import dev.bento.data.upload.UploadTarget
import dev.bento.designsystem.component.AvatarStatus
import dev.bento.strings.R as StringsR
import java.time.LocalDate
import javax.inject.Inject
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.debounce
import kotlinx.coroutines.flow.filter
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.launchIn
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.onEach
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** The single card shown at the top of Fotos (product/android.md §4.3), most important first. */
sealed interface PhotosCard {
    /** "Probar sin cuenta": [files] photos and files live only on this phone until the Telegram backup is on. */
    data class NoCloud(val files: Int) : PhotosCard

    data object SignInNeeded : PhotosCard

    data object KitPending : PhotosCard

    data class PartialAccess(val visible: Int) : PhotosCard

    data object BackupOff : PhotosCard
}

private data class CardInputs(
    val signedIn: Boolean?,
    val kitSaved: Boolean?,
    val partial: Int?,
    val backupOn: Boolean?,
    val backupDismissedAt: Long?
)

/** Avatar + status line source for the top bar (the full Cuenta y actividad sheet is feature/activity). */
data class AccountSummary(val name: String?, val status: AvatarStatus)

/**
 * Pure card priority: no cloud yet > sign-in > kit > partial access > backup off. "Ahora no" hides the no-cloud and
 * backup-off cards for 7 days; while there is no cloud, the sign-in card never shows (nothing was disconnected).
 */
object PhotosCards {
    private const val BACKUP_SNOOZE_MS = 7L * 24 * 60 * 60 * 1000

    @Suppress("LongParameterList")
    fun pick(
        signedIn: Boolean?,
        kitSaved: Boolean?,
        partialVisible: Int?,
        backupOn: Boolean?,
        backupDismissedAt: Long?,
        nowMs: Long,
        noCloudFiles: Int? = null,
        noCloudDismissedAt: Long? = null
    ): PhotosCard? = when {
        noCloudFiles != null -> if (snoozed(noCloudDismissedAt, nowMs)) null else PhotosCard.NoCloud(noCloudFiles)
        signedIn == false -> PhotosCard.SignInNeeded
        kitSaved == false -> PhotosCard.KitPending
        partialVisible != null -> PhotosCard.PartialAccess(partialVisible)
        backupOn == false && !snoozed(backupDismissedAt, nowMs) -> PhotosCard.BackupOff
        else -> null
    }

    private fun snoozed(dismissedAt: Long?, nowMs: Long) =
        dismissedAt != null && nowMs - dismissedAt <= BACKUP_SNOOZE_MS
}

/** The library has no cloud copy: "Probar sin cuenta" (a phone that lost its session reconnects instead). */
fun needsBackup(vault: VaultStatusResponse): Boolean = when (vault.state) {
    "local_only", "no_vault" -> true
    "signed_out" -> vault.reason == null
    else -> false
}

@HiltViewModel
class PhotosViewModel @Inject constructor(
    private val timeline: TimelineRepository,
    private val session: SessionRepository,
    private val phoneFolders: PhoneFoldersRepository,
    private val prefs: MediaPreferences,
    private val memoriesPrefs: MemoriesPreferences,
    private val uploads: UploadCoordinator,
    private val invalidations: dev.bento.data.Invalidations,
    val actions: MediaActions,
    val imageLoader: ImageLoader,
    val sessions: ViewerSessions
) : ViewModel() {
    init {
        actions.bind(viewModelScope)
    }

    private val filter: TimelineFilter = TimelineFilter.All

    /** The space this screen was opened in: the navigation rebuilds the screen, with a new view model, on a switch. */
    private val space = timeline.currentSpace
    private val _cached = MutableStateFlow<List<AssetResponse>?>(null)

    /** The last first screen (UI cache), shown until live data arrives: the app never opens to a spinner. */
    val cached: StateFlow<List<AssetResponse>?> = _cached.asStateFlow()

    private val pages = timeline.sharedPositional(filter)
    val cells: Flow<PagingData<GridCell>> = pages.map {
        it.toGridCells(level = HeaderLevel.Day)
    }.cachedIn(viewModelScope)
    val monthCells: Flow<PagingData<GridCell>> = pages.map {
        it.toGridCells(level = HeaderLevel.Month)
    }.cachedIn(viewModelScope)
    val yearCells: Flow<PagingData<GridCell>> = pages.map {
        it.toGridCells(level = HeaderLevel.Year)
    }.cachedIn(viewModelScope)
    val layout: StateFlow<TimelineLayout> = timeline.layoutOf(filter)

    /** Day / month / everything that is not loaded becomes a server selection token (`POST /photos/selection`). */
    val resolver = SelectionResolver { span -> timeline.select(filter, span.fromLocal, span.toLocal) }

    val density: StateFlow<GridDensity> = prefs.density.stateIn(
        viewModelScope,
        SharingStarted.Eagerly,
        GridDensity.Comfortable
    )

    private val signedIn = MutableStateFlow<Boolean?>(null)
    private val kitSaved = MutableStateFlow<Boolean?>(null)
    private val partial = MutableStateFlow<Int?>(null)
    private val backupOn = MutableStateFlow<Boolean?>(null)

    /** Files in a library with no cloud yet; null once the backup is on (or before the first answer). */
    private val noCloudFiles = MutableStateFlow<Int?>(null)
    private val _account = MutableStateFlow(AccountSummary(null, AvatarStatus.Idle))
    val account: StateFlow<AccountSummary> = _account.asStateFlow()
    private val rawBackupProgress = MutableStateFlow<BackupLiveProgress?>(null)
    private var lastObservedDone = -1

    /** Live first-backup / ongoing upload progress shown on Photos (null when completely idle). */
    val backupProgress: StateFlow<BackupLiveProgress?> = combine(rawBackupProgress, uploads.state) {
            snap,
            uploadState
        ->
        val manualActive = uploadState.rows.count {
            it.status == UploadStatus.Queued ||
                it.status == UploadStatus.Copying
        }
        when {
            snap != null && (snap.active || manualActive > 0) -> snap.copy(
                uploadsActive = snap.uploadsActive + manualActive
            )

            manualActive > 0 -> BackupLiveProgress(uploadsActive = manualActive)

            else -> null
        }
    }.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), null)

    val card: StateFlow<PhotosCard?> = combine(
        combine(signedIn, kitSaved, partial, backupOn, prefs.backupCardDismissedAt) { s, k, p, b, d ->
            CardInputs(s, k, p, b, d)
        },
        noCloudFiles,
        prefs.noCloudCardDismissedAt
    ) { inputs, files, noCloudDismissed ->
        PhotosCards.pick(
            inputs.signedIn,
            inputs.kitSaved,
            inputs.partial,
            inputs.backupOn,
            inputs.backupDismissedAt,
            System.currentTimeMillis(),
            noCloudFiles = files,
            noCloudDismissedAt = noCloudDismissed
        )
    }.stateIn(viewModelScope, SharingStarted.Eagerly, null)

    private val memoryItems = MutableStateFlow<Pair<LocalDate, List<PhotoMemoryResponse>>?>(null)

    /** Today's Recuerdos card (at most one), or null: off, dismissed today, or no memories. */
    val memory: StateFlow<PhotoMemoryResponse?> = combine(
        memoryItems,
        memoriesPrefs.enabled,
        memoriesPrefs.dismissedDay
    ) { items, on, dismissed ->
        items?.let { (day, list) -> Memories.pick(list, on, dismissed, day) }
    }.stateIn(viewModelScope, SharingStarted.Eagerly, null)

    private val _pendingPosition = MutableStateFlow<Int?>(null)

    /** The photo position the grid should scroll to once its page is in (Recuerdos tap: the day's first photo). */
    val pendingPosition: StateFlow<Int?> = _pendingPosition.asStateFlow()

    init {
        viewModelScope.launch { _cached.value = withContext(Dispatchers.IO) { timeline.cachedFirstScreen() }.orEmpty() }
        refreshStatus()
        // Media access is reported by the platform bridge right after the engine starts: look once more.
        viewModelScope.launch {
            kotlinx.coroutines.delay(STATUS_SETTLE_MS)
            refreshStatus()
        }
        // Sign-in, kit and backup changes arrive as invalidations (server events): the card follows them.
        // Debounced: every server event invalidates all topics, and a busy backup sends many.
        @OptIn(kotlinx.coroutines.FlowPreview::class)
        invalidations.topics
            .filter { topics -> topics.any { it in STATUS_TOPICS } }
            .debounce(1_500)
            .onEach { refreshStatus() }
            .launchIn(viewModelScope)
        // While backup or manual uploads are active, poll live progress so counters & bars stay responsive.
        viewModelScope.launch {
            while (true) {
                kotlinx.coroutines.delay(PROGRESS_POLL_MS)
                val current = rawBackupProgress.value
                if (current != null && current.active) refreshBackupProgress()
            }
        }
    }

    private companion object {
        const val STATUS_SETTLE_MS = 4_000L
        val STATUS_TOPICS = setOf(Topic.ACCOUNT, Topic.SETTINGS, Topic.DEVICES, Topic.ACTIVITY, Topic.TIMELINE)
        const val PROGRESS_POLL_MS = 3_000L
    }

    fun refreshStatus() {
        viewModelScope.launch {
            runCatching {
                val account = session.account()
                signedIn.value = account.step == "authorized"
                _account.value = AccountSummary(
                    name = account.account?.displayName,
                    status = if (account.step == "authorized") AvatarStatus.Idle else AvatarStatus.Attention
                )
            }
            runCatching {
                val vault = session.vault()
                kitSaved.value = vault.state != "ready" || vault.recoveryKitSaved
                noCloudFiles.value = if (needsBackup(vault)) vault.usage.files.toInt() else null
            }
            runCatching {
                val folders = phoneFolders.folders().filter { it.kind == "media_store" }
                backupOn.value = folders.any { it.enabled }
                partial.value = phoneFolders.partialAccessVisible()
            }
            refreshBackupProgress()
        }
        refreshMemories()
    }

    private suspend fun refreshBackupProgress() {
        runCatching { phoneFolders.backupLiveProgress() }.onSuccess { snap ->
            rawBackupProgress.value = snap
            val progressMark = snap.filesDone + snap.uploadedToday
            if (lastObservedDone >= 0 && progressMark > lastObservedDone) {
                invalidations.invalidate(Topic.TIMELINE)
            }
            lastObservedDone = progressMark
        }
    }

    /** Recuerdos are per local day: fetched once per day (on open and on resume after midnight). */
    private fun refreshMemories() {
        val today = MediaFormat.today()
        if (memoryItems.value?.first == today) return
        viewModelScope.launch {
            runCatching { timeline.memories(today) }.onSuccess { memoryItems.value = today to it }
        }
    }

    fun setDensity(density: GridDensity) {
        viewModelScope.launch { prefs.setDensity(density) }
    }

    fun dismissBackupCard() {
        viewModelScope.launch { prefs.dismissBackupCard() }
    }

    fun dismissNoCloudCard() {
        viewModelScope.launch { prefs.dismissNoCloudCard() }
    }

    fun dismissMemory() {
        viewModelScope.launch { memoriesPrefs.dismiss(MediaFormat.today()) }
    }

    /**
     * Recuerdos tap: reload the timeline exactly at that day's first photo and let the grid scroll there
     * ([pendingPosition]).
     */
    fun openMemory(memory: PhotoMemoryResponse) {
        viewModelScope.launch {
            runCatching { timeline.jumpToCursor(memory.cursor, memory.day.take(10), filter) }
                .onSuccess { position -> _pendingPosition.value = position }
                .onFailure { _messages.value = UiText(StringsR.string.common_error_generic) }
        }
    }

    fun positionShown() {
        _pendingPosition.value = null
    }

    /** Fast scroller / fling landed in placeholders: reload from that photo (one request from the month cursor). */
    fun jumpTo(position: Int) = timeline.jumpTo(position, filter)

    /**
     * `Subir fotos` from the system photo picker (no media permission needed): handed to [UploadCoordinator], which
     * keeps going in background after Fotos closes. No folder: photos land in the date layout at their capture day.
     */
    fun upload(uris: List<Uri>) {
        if (uris.isEmpty()) return
        if (timeline.currentSpace.id != space.id) {
            _messages.value = UiText(StringsR.string.spaces_upload_switched)
            return
        }
        val target = UploadTarget(folderId = null, space = space)
        val rows = uploads.submit(uris.map { PickedContent(it.toString()) }, target)
        val failed = rows.count { it.status == UploadStatus.Failed }
        _messages.value =
            when {
                failed == rows.size -> UiText(StringsR.string.common_error_generic)
                space.isPersonal -> UiText(StringsR.string.photos_upload_started)
                else -> UiText(StringsR.string.spaces_upload_started, listOf(space.name.orEmpty()))
            }
        val keys = rows.filter { it.status != UploadStatus.Failed }.map { it.key }.toSet()
        if (keys.isEmpty()) return
        viewModelScope.launch {
            val done = uploads.state.first { state ->
                state.rows.none {
                    it.key in keys &&
                        (it.status == UploadStatus.Queued || it.status == UploadStatus.Copying)
                }
            }
            val duplicates = done.rows.count { it.key in keys && it.status == UploadStatus.Duplicate }
            if (duplicates > 0) {
                _messages.value =
                    UiText(
                        StringsR.plurals.photos_upload_duplicates,
                        listOf(duplicates),
                        plural = true,
                        quantity = duplicates
                    )
            }
        }
    }

    private val _messages = MutableStateFlow<UiText?>(null)
    val messages: StateFlow<UiText?> = _messages.asStateFlow()

    fun messageShown() {
        _messages.value = null
    }
}
