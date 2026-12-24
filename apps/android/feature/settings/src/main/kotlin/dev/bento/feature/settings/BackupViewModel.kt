package dev.bento.feature.settings

import android.content.Context
import android.net.Uri
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import dagger.hilt.android.lifecycle.HiltViewModel
import dagger.hilt.android.qualifiers.ApplicationContext
import dev.bento.api.generated.BackupSourceResponse
import dev.bento.api.generated.FreeUpSpaceItemResponse
import dev.bento.api.generated.FreeUpSpacePreviewResponse
import dev.bento.background.BackupPrefsMirror
import dev.bento.background.TransferScheduler
import dev.bento.data.ApiProblem
import dev.bento.data.Invalidations
import dev.bento.data.Outcome
import dev.bento.data.attempt
import dev.bento.designsystem.component.SpaceBackupAnswer
import dev.bento.designsystem.component.SpaceBackupFolder
import dev.bento.engine.BentoEngine
import javax.inject.Inject
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.debounce
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.getAndUpdate
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** Android reads behind the backup screens (permissions, MediaStore, transfers); faked in JVM tests. */
interface PhoneMedia {
    fun access(): MediaAccess

    fun location(): Boolean

    fun visibleCount(): Int

    /** The newest items of a folder for its thumbnail strip (at most [CameraRoll.STRIP]). */
    fun newestIn(bucketId: String): List<Uri>

    fun urisFor(mediaIds: List<String>): Map<String, Uri>

    fun deleted(mediaIds: List<String>): List<String>

    /** Starts the user-initiated transfer (initial backup, `Respaldar ahora`); only while the app is visible. */
    fun startTransfer()

    /** Tells the engine the media access changed (it rescans or stops reading). */
    fun accessChanged()

    /** On Wi-Fi or another unmetered network ("Empezará cuando haya Wi-Fi" only shows without one). */
    fun unmetered(): Boolean

    /** The worker's policy mirror (`BackupPrefsMirror`), written on every load and after every change. */
    suspend fun mirror(enabled: Boolean, sourceCount: Int)
}

class AndroidPhoneMedia @Inject constructor(
    @ApplicationContext private val context: Context,
    private val engine: BentoEngine
) : PhoneMedia {
    override fun access() = MediaPermissions.current(context)

    override fun location() = MediaPermissions.location(context)

    override fun visibleCount() = CameraRoll.visibleCount(context)

    override fun newestIn(bucketId: String) = CameraRoll.newestIn(context, bucketId)

    override fun urisFor(mediaIds: List<String>) = CameraRoll.urisFor(context, mediaIds)

    override fun deleted(mediaIds: List<String>) = CameraRoll.deleted(context, mediaIds)

    override fun startTransfer() = TransferScheduler.start(context)

    override fun accessChanged() = engine.onEvent("access_changed", "{}")

    override fun unmetered(): Boolean = runCatching {
        val connectivity =
            context.getSystemService(android.net.ConnectivityManager::class.java) ?: return@runCatching true
        connectivity.activeNetwork != null && !connectivity.isActiveNetworkMetered
    }.getOrDefault(true)

    override suspend fun mirror(enabled: Boolean, sourceCount: Int) = BackupPrefsMirror.write(
        context,
        enabled,
        sourceCount
    )
}

/** Free-up-space flow: preview → system delete request → confirmation reported to the backend. */
sealed interface FreeUpState {
    data object Loading : FreeUpState

    data class Preview(val preview: FreeUpSpacePreviewResponse) : FreeUpState

    data object Deleting : FreeUpState

    data class Done(val count: Int, val bytes: Long) : FreeUpState

    /** The system request was cancelled: nothing was deleted. */
    data object Cancelled : FreeUpState

    data object Failed : FreeUpState
}

data class BackupUiState(
    val loading: Boolean = true,
    val loadFailed: Boolean = false,
    val access: MediaAccess = MediaAccess.Denied,
    val location: Boolean = false,
    val visibleCount: Int = 0,
    val buckets: List<BucketRow> = emptyList(),
    val settings: PhoneSettings? = null,
    val status: BackupStatus? = null,
    val policy: BackupPolicy? = null,
    /** The system will not ask again (denied twice / "Don't allow"): the action opens the app's settings. */
    val permanentlyDenied: Boolean = false,
    /** Asked and denied in this session: never asked twice in a session (§6). */
    val deniedThisSession: Boolean = false,
    val showRationale: Boolean = false,
    val showLocationNotice: Boolean = false,
    val stalled: Boolean = false,
    val runningNow: Boolean = false,
    val saving: Boolean = false,
    val freeUp: FreeUpState? = null,
    val failed: Boolean = false,
    val unmetered: Boolean = true,
    /** "Elige qué respaldar" is open with this pending choice (setup and Ajustes › Respaldo › Carpetas). */
    val chooser: ChooserDraft? = null,
    /** Row key whose switch-off waits for the "Lo que ya está en tu nube se queda" confirmation. */
    val confirmOff: String? = null,
    /** Row key of a large folder being turned on: "Todo lo que hay / Solo lo nuevo desde hoy" first. */
    val askSince: String? = null,
    val todayStartMs: Long = 0
) {
    /** Backup is on with an enabled phone folder, or with the camera intent waiting for the first photo. */
    val configuredOn: Boolean get() = BackupChooser.mirror(buckets, policy, access).first

    /** Folders that appeared since the last "Revisar" (never enabled on their own). */
    val newFolders: List<BucketRow> get() = buckets.filter { it.isNew }

    val chooserChanged: Boolean get() = chooser?.let { BackupChooser.changed(buckets, it, policy, todayStartMs) }
        ?: false

    fun row(key: String?): BucketRow? = key?.let { k -> buckets.firstOrNull { it.key == k } }

    /** Enabled folders that can no longer be read (permission revoked later). */
    val revoked: Boolean get() = configuredOn && access == MediaAccess.Denied

    val header: BackupHeader get() = BackupHeader.of(configuredOn, access, status, policy)
}

sealed interface BackupEffect {
    data class RequestMedia(val permissions: List<String>) : BackupEffect

    data object RequestLocation : BackupEffect

    data object OpenAppSettings : BackupEffect

    /** Android 11+: the system delete request for [uris]; Android 10: per-item consent senders. */
    data class DeleteRequest(val uris: List<Uri>) : BackupEffect

    /** Onboarding: the backup step is finished (on, or deliberately left off). */
    data object Finished : BackupEffect
}

/**
 * Phone backup setup and Ajustes › Respaldo (product/android.md §4.1 step 4, §5, §6). Permission results come back
 * through [onMediaResult]/[onLocationResult]; the composable owns the launchers.
 */
@HiltViewModel
class BackupViewModel internal constructor(
    private val backup: BackupRepository,
    private val phoneSettings: PhoneSettingsRepository,
    private val media: PhoneMedia,
    private val local: LocalSettings,
    private val clock: Clock,
    /** MediaStore and permission reads; tests pass their virtual-time dispatcher. */
    private val io: CoroutineDispatcher,
    /** Server events (jobs/sync stream) keep the status header live while the screen is open; null in tests. */
    invalidations: Invalidations? = null
) : ViewModel() {
    @Inject
    constructor(
        backup: BackupRepository,
        phoneSettings: PhoneSettingsRepository,
        media: PhoneMedia,
        local: LocalSettings,
        clock: Clock,
        invalidations: Invalidations
    ) : this(backup, phoneSettings, media, local, clock, Dispatchers.IO, invalidations)

    private val _state = MutableStateFlow(BackupUiState())
    val state: StateFlow<BackupUiState> = _state.asStateFlow()
    private val _effects = Channel<BackupEffect>(Channel.BUFFERED)
    val effects: Flow<BackupEffect> = _effects.receiveAsFlow()

    /** Pending free-up ids for the request in flight. */
    private var deleting: List<FreeUpSpaceItemResponse> = emptyList()

    init {
        refresh()
        invalidations?.let { events ->
            viewModelScope.launch {
                @OptIn(kotlinx.coroutines.FlowPreview::class)
                events.topics.debounce(LIVE_DEBOUNCE_MS).collect { refreshLive() }
            }
            viewModelScope.launch {
                while (true) {
                    kotlinx.coroutines.delay(LIVE_TICK_MS)
                    refreshLive()
                }
            }
        }
    }

    /** Status and policy only (cheap); folders reload on resume and after changes. */
    private suspend fun refreshLive() {
        if (_state.value.loading) return
        val status = (attempt { backup.status() } as? Outcome.Ok)?.value ?: return
        val policy = (attempt { backup.policy() } as? Outcome.Ok)?.value
        _state.update { it.copy(status = status, policy = policy ?: it.policy) }
    }

    /** On start and every resume: permissions may have changed in system settings meanwhile ("revoked later"). */
    fun refresh() {
        viewModelScope.launch {
            val access = withContext(io) { media.access() }
            val location = withContext(io) { media.location() }
            val visible = if (access == MediaAccess.Partial) withContext(io) { media.visibleCount() } else 0
            val unmetered = withContext(io) { media.unmetered() }
            _state.update { it.copy(location = location, unmetered = unmetered) }
            storeAccess(access, visible)
            load()
        }
    }

    /** Keeps the access just read; a change after the first load is told to the engine. */
    private fun storeAccess(access: MediaAccess, visibleCount: Int) {
        val before = _state.getAndUpdate { it.copy(access = access, visibleCount = visibleCount) }
        if (!before.loading && before.access != access) media.accessChanged()
    }

    private suspend fun load() {
        val sources = attempt { backup.sources() }
        val buckets = attempt { backup.buckets() }
        val status = (attempt { backup.status() } as? Outcome.Ok)?.value
        val policy = (attempt { backup.policy() } as? Outcome.Ok)?.value
        val settings = (attempt { phoneSettings.load() } as? Outcome.Ok)?.value
        if (sources !is Outcome.Ok || buckets !is Outcome.Ok) {
            _state.update { it.copy(loading = false, loadFailed = it.buckets.isEmpty()) }
            return
        }
        val rows = withContext(io) { BackupChooser.rows(buckets.value, sources.value, media::newestIn) }
        val stored = local.prefs.first()
        val prefs = StallDetector.track(stored, status?.pending ?: 0, clock.now())
        if (prefs != stored) local.update { prefs }
        val effectivePolicy = policy ?: _state.value.policy
        val (on, watched) = BackupChooser.mirror(rows, effectivePolicy, _state.value.access)
        media.mirror(on, watched)
        _state.update {
            it.copy(
                loading = false,
                loadFailed = false,
                buckets = rows,
                status = status,
                policy = effectivePolicy,
                settings = settings ?: it.settings,
                todayStartMs = BackupChooser.todayStart(clock.now()),
                stalled = StallDetector.stalled(status, policy, on, prefs, clock.now()),
                showLocationNotice = on && !it.location && it.access != MediaAccess.Denied && !prefs.locationNoticeShown
            )
        }
    }

    // Turning backup on -----------------------------------------------------------------------------------------

    /**
     * `Respaldar fotos` / the on switch: one-line rationale first, then the system permission (never at launch).
     * Reads the access itself: a tap can come before [refresh] ends, when the state still has the old or initial one.
     */
    fun turnOn() {
        val access = media.access()
        if (access != _state.value.access) {
            storeAccess(access, if (access == MediaAccess.Partial) media.visibleCount() else 0)
        }
        val s = _state.value
        when {
            s.access != MediaAccess.Denied -> openChooser()
            s.permanentlyDenied -> _effects.trySend(BackupEffect.OpenAppSettings)
            else -> _state.update { it.copy(showRationale = true) }
        }
    }

    fun rationaleAccepted() {
        _state.update { it.copy(showRationale = false) }
        _effects.trySend(BackupEffect.RequestMedia(MediaPermissions.media()))
    }

    fun rationaleDismissed() = _state.update { it.copy(showRationale = false) }

    /**
     * [canAskAgain] = `shouldShowRequestPermissionRationale` after the result (false + denied = permanently
     * denied).
     */
    fun onMediaResult(canAskAgain: Boolean) {
        val access = media.access()
        _state.update {
            it.copy(
                access = access,
                deniedThisSession = access == MediaAccess.Denied,
                permanentlyDenied = access == MediaAccess.Denied && !canAskAgain,
                visibleCount = if (access == MediaAccess.Partial) media.visibleCount() else 0
            )
        }
        media.accessChanged()
        if (access == MediaAccess.Denied) return
        if (!media.location()) _effects.trySend(BackupEffect.RequestLocation) else openChooser()
    }

    fun onLocationResult() {
        _state.update { it.copy(location = media.location()) }
        openChooser()
    }

    fun dismissLocationNotice() {
        _state.update { it.copy(showLocationNotice = false) }
        viewModelScope.launch { local.update { it.copy(locationNoticeShown = true) } }
    }

    /** The off switch: every phone folder off and no camera intent (nothing already backed up is touched). */
    fun turnOff() = mutate {
        _state.value.buckets.filter { it.active }.forEach { backup.setEnabled(it.sourceId!!, false) }
        if (_state.value.policy?.cameraAuto != false) backup.setCameraAuto(false)
    }

    // Elige qué respaldar ---------------------------------------------------------------------------------------

    /** Opens the chooser on fresh folders (setup: after the permission; Ajustes: `Carpetas`, `Revisar`). */
    fun openChooser(highlight: Set<String> = emptySet()) {
        viewModelScope.launch {
            // The first load may have run before the engine answered (onboarding opens this right after sign-in).
            load()
            val s = _state.value
            _state.update {
                it.copy(
                    chooser = BackupChooser.initial(s.buckets, s.policy, highlight),
                    confirmOff = null,
                    askSince = null,
                    failed = false
                )
            }
        }
    }

    /** Ajustes › Carpetas: the chooser, or first the permission when photos cannot be read. */
    fun openFolders() = turnOn()

    /** "Hay 1 carpeta nueva: Snapseed · Revisar": opens the chooser with the new folders in view, then acknowledges. */
    fun reviewNewFolders() {
        val keys = _state.value.newFolders.map { it.key }.toSet()
        viewModelScope.launch {
            val s = _state.value
            _state.update { it.copy(chooser = BackupChooser.initial(s.buckets, s.policy, keys)) }
            attempt { backup.acknowledgeNewFolders() }
            load()
        }
    }

    fun closeChooser() = _state.update { it.copy(chooser = null, confirmOff = null, askSince = null) }

    fun chooserToggle(row: BucketRow, on: Boolean) {
        val draft = _state.value.chooser ?: return
        when {
            !on && BackupChooser.confirmsOff(row) -> _state.update { it.copy(confirmOff = row.key) }
            on && BackupChooser.asksSince(row) -> _state.update { it.copy(askSince = row.key) }
            else -> _state.update { it.copy(chooser = BackupChooser.toggle(draft, row, on)) }
        }
    }

    fun confirmFolderOff() = _state.update { s ->
        val row = s.row(s.confirmOff)
        val draft = s.chooser
        if (row == null || draft == null) {
            s.copy(confirmOff = null)
        } else {
            s.copy(chooser = BackupChooser.toggle(draft, row, false), confirmOff = null)
        }
    }

    fun cancelFolderOff() = _state.update { it.copy(confirmOff = null) }

    /** The answer to the large-folder prompt: on, from [since]. */
    fun answerSince(since: BackupSince) = _state.update { s ->
        val row = s.row(s.askSince)
        val draft = s.chooser
        if (row == null || draft == null) {
            s.copy(askSince = null)
        } else {
            s.copy(chooser = BackupChooser.toggle(draft, row, true, since), askSince = null)
        }
    }

    fun dismissSince() = _state.update { it.copy(askSince = null) }

    /** Row overflow: `Todo lo que hay` / `Solo lo nuevo desde hoy`. */
    fun chooserSince(row: BucketRow, since: BackupSince) = _state.update { s ->
        s.chooser?.let { s.copy(chooser = BackupChooser.setSince(it, row, since)) } ?: s
    }

    fun expandChooser() = _state.update { s -> s.chooser?.let { s.copy(chooser = it.copy(expanded = true)) } ?: s }

    /** `Respaldar N elementos`: saves the choice, starts the initial backup as a user-initiated transfer. */
    fun applyChooser() {
        val s = _state.value
        val draft = s.chooser ?: return
        val todayStart = BackupChooser.todayStart(clock.now())
        val ops = BackupChooser.plan(s.buckets, draft, s.policy, todayStart)
        val summary = BackupChooser.summary(s.buckets, draft)
        viewModelScope.launch {
            _state.update { it.copy(saving = true, failed = false) }
            var result = attempt { ops.forEach { execute(it) } }
            load()
            if (result is Outcome.Err) {
                // The folders may have changed under the open chooser (with `camera_auto` the engine adds the camera
                // folder as its first photo lands, so the `Add` is a duplicate): plan again on what is saved now.
                val fresh = _state.value
                val current = BackupChooser.keepUnlisted(draft, fresh.buckets)
                val again = BackupChooser.plan(fresh.buckets, current, fresh.policy, todayStart)
                if (again != ops) {
                    result = attempt { again.forEach { execute(it) } }
                    if (again.isNotEmpty()) load()
                }
            }
            if (result is Outcome.Err) {
                _state.update { it.copy(saving = false, failed = true) }
                return@launch
            }
            _state.update { it.copy(saving = false, chooser = null) }
            // Right after enabling, the backlog may not be counted yet (the scan is queued): the folders' counts
            // decide.
            if (summary.count > 0 || (_state.value.status?.pending ?: 0) > 0) media.startTransfer()
            _effects.trySend(BackupEffect.Finished)
        }
    }

    private suspend fun execute(op: ChooserOp) {
        when (op) {
            is ChooserOp.Add -> backup.addBucket(op.bucketId, op.label, op.sinceMs)
            is ChooserOp.Update -> backup.updateSource(op.sourceId, op.enabled, op.sinceMs)
            is ChooserOp.CameraAuto -> backup.setCameraAuto(op.on)
        }
    }

    // Policy ----------------------------------------------------------------------------------------------------

    fun setWifiOnly(value: Boolean) = setting(PhoneSettings.WIFI_ONLY, value) { it.copy(wifiOnly = value) }

    /** "Videos solo con Wi-Fi" is the inverse of `backup_videos_on_metered`. */
    fun setVideosWifiOnly(
        value: Boolean
    ) = setting(PhoneSettings.VIDEOS_ON_METERED, !value) { it.copy(videosOnMetered = !value) }

    fun setOnlyCharging(value: Boolean) = setting(PhoneSettings.ONLY_CHARGING, value) { it.copy(onlyCharging = value) }

    /** `Incluir videos` (backup policy): off records phone videos as skipped; turning it on picks them up again. */
    fun setIncludeVideos(value: Boolean) {
        val before = _state.value.policy
        _state.update { s -> s.copy(policy = (s.policy ?: BackupPolicy()).copy(includeVideos = value)) }
        viewModelScope.launch {
            when (val result = attempt { backup.setIncludeVideos(value) }) {
                is Outcome.Ok -> _state.update { it.copy(policy = result.value) }
                is Outcome.Err -> _state.update { it.copy(policy = before, failed = true) }
            }
        }
    }

    private fun setting(key: String, value: Boolean, optimistic: (PhoneSettings) -> PhoneSettings) {
        val before = _state.value.settings
        _state.update { s -> s.copy(settings = s.settings?.let(optimistic)) }
        viewModelScope.launch {
            when (val result = attempt { phoneSettings.set(key, value) }) {
                is Outcome.Ok -> _state.update { it.copy(settings = result.value) }
                is Outcome.Err -> _state.update { it.copy(settings = before, failed = true) }
            }
            refreshStatus()
        }
    }

    fun setPaused(paused: Boolean) = mutate {
        backup.setPaused(paused)
        if (!paused && (_state.value.status?.pending ?: 0) > 0) media.startTransfer()
    }

    /**
     * `Respaldar ahora`: lifts the Wi-Fi rule once (battery and heat rules still apply) as a user-initiated
     * transfer.
     */
    fun runNow() {
        viewModelScope.launch {
            _state.update { it.copy(runningNow = true, failed = false) }
            val result = attempt { backup.runNow() }
            if (result is Outcome.Ok) media.startTransfer()
            _state.update { it.copy(runningNow = false, failed = result is Outcome.Err) }
            refreshStatus()
        }
    }

    fun dismissStall() {
        _state.update { it.copy(stalled = false) }
        viewModelScope.launch { local.update { it.copy(stallDismissedAt = clock.now()) } }
    }

    private suspend fun refreshStatus() {
        (attempt { backup.status() } as? Outcome.Ok)?.let { ok -> _state.update { it.copy(status = ok.value) } }
    }

    /**
     * `Guardar en`: sent also when it is the space the folder already had (that answers for an ended one), with
     * nothing else but, if the person asks for it, what the folder already had ([everything]). Runs in the caller's
     * scope, so leaving Ajustes never loses the answer; the caller says what came of it.
     */
    suspend fun setDestination(row: BucketRow, spaceId: String, everything: Boolean): SpaceBackupAnswer {
        val sourceId = row.sourceId ?: return SpaceBackupAnswer.Refused(ApiProblem.UNKNOWN)
        _state.update { it.copy(saving = true, failed = false) }
        val result = attempt { backup.setDestination(sourceId, spaceId, everything) }
        _state.update { it.copy(saving = false) }
        load()
        return when (result) {
            is Outcome.Ok -> SpaceBackupAnswer.Saved(row.with(result.value).destinationNow(result.value))
            is Outcome.Err -> SpaceBackupAnswer.Refused(result.problem.code)
        }
    }

    /** Also for a folder whose backup is off: it has no "Guardar en" row of its own. */
    private fun BucketRow.destinationNow(source: BackupSourceResponse): SpaceBackupFolder = destination
        ?: SpaceBackupFolder(source.id, name, source.spaceId, source.error, source.spaceEndedFiles, source.sinceMs)

    /** [row]'s destination read again from the engine, just before asking about its waiting photos; null on failure. */
    suspend fun reloadDestination(row: BucketRow): SpaceBackupFolder? {
        val sources = (attempt { backup.sources() } as? Outcome.Ok)?.value.orEmpty()
        return sources.firstOrNull { it.id == row.sourceId }?.let { row.with(it).destination }
    }

    private fun mutate(block: suspend () -> Unit) {
        viewModelScope.launch {
            _state.update { it.copy(saving = true, failed = false) }
            val result = attempt { block() }
            _state.update { it.copy(saving = false, failed = result is Outcome.Err) }
            load()
        }
    }

    // Liberar espacio -------------------------------------------------------------------------------------------

    fun openFreeUp() {
        _state.update { it.copy(freeUp = FreeUpState.Loading) }
        viewModelScope.launch {
            _state.update {
                it.copy(
                    freeUp = when (val result = attempt { backup.freeUpPreview() }) {
                        is Outcome.Ok -> FreeUpState.Preview(result.value)
                        is Outcome.Err -> FreeUpState.Failed
                    }
                )
            }
        }
    }

    /** `Liberar X GB`: only verified items (the preview lists blob-confirmed, hash-matched originals). */
    fun confirmFreeUp() {
        val preview = (_state.value.freeUp as? FreeUpState.Preview)?.preview ?: return
        viewModelScope.launch {
            val uris = withContext(io) { media.urisFor(preview.items.map { it.mediaId }) }
            deleting = preview.items.filter { it.mediaId in uris }
            if (deleting.isEmpty()) {
                report()
                return@launch
            }
            _state.update { it.copy(freeUp = FreeUpState.Deleting) }
            _effects.trySend(BackupEffect.DeleteRequest(deleting.mapNotNull { uris[it.mediaId] }))
        }
    }

    /** After the system request (approved or not): report exactly what is gone. */
    fun onDeleteResult(approved: Boolean) {
        viewModelScope.launch {
            if (!approved && withContext(io) { media.deleted(deleting.map { it.mediaId }) }.isEmpty()) {
                _state.update { it.copy(freeUp = FreeUpState.Cancelled) }
                return@launch
            }
            report()
        }
    }

    private suspend fun report() {
        val gone = withContext(io) { media.deleted(deleting.map { it.mediaId }) }.toSet()
        val removed = deleting.filter { it.mediaId in gone }
        if (removed.isEmpty()) {
            _state.update { it.copy(freeUp = FreeUpState.Cancelled) }
            return
        }
        val result = attempt { backup.freeUpConfirm(removed.map { it.mediaId }) }
        _state.update {
            it.copy(
                freeUp = if (result is Outcome.Ok) {
                    FreeUpState.Done(
                        removed.size,
                        removed.sumOf { item ->
                            item.sizeBytes
                        }
                    )
                } else {
                    FreeUpState.Failed
                }
            )
        }
        deleting = emptyList()
        load()
    }

    fun closeFreeUp() = _state.update { it.copy(freeUp = null) }

    // Onboarding ------------------------------------------------------------------------------------------------

    /** `Ahora no`: backup stays off; Fotos keeps a dismissible card for 7 days. */
    fun notNow() {
        viewModelScope.launch {
            local.update { it.copy(backupPromptDismissedAt = clock.now()) }
            // `camera_auto` defaults on: without a choice no camera folder may start backing up by itself.
            if (_state.value.buckets.none { it.sourceId != null }) attempt { backup.setCameraAuto(false) }
            _effects.trySend(BackupEffect.Finished)
        }
    }

    /** Denied in onboarding: continue without backup (the photo picker still uploads). */
    fun continueWithoutBackup() {
        _effects.trySend(BackupEffect.Finished)
    }
}

private const val LIVE_DEBOUNCE_MS = 500L
private const val LIVE_TICK_MS = 10_000L

/** Injectable time source (tests pass a fixed clock). */
fun interface Clock {
    fun now(): Long
}
