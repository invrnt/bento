package dev.bento.feature.settings

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.OpenableColumns
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import dagger.hilt.android.lifecycle.HiltViewModel
import dagger.hilt.android.qualifiers.ApplicationContext
import javax.inject.Inject
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** A Takeout zip the person picked: its `content://` URI and what the provider says about it. */
data class TakeoutFile(val uri: String, val name: String, val sizeBytes: Long? = null)

/**
 * The picked documents' grants (faked in JVM tests). The engine reads each zip again on every batch and after a
 * process restart (api/takeout-import-contract.md, "Android"), so the app keeps a persisted read grant on each one
 * until its import ends.
 */
interface TakeoutDocuments {
    /** Takes a persisted read grant on each document and describes it. */
    fun keep(uris: List<String>): List<TakeoutFile>

    /** Gives the grants back (the selection was dropped or its import ended). Unknown URIs are ignored. */
    fun release(uris: List<String>)
}

class AndroidTakeoutDocuments @Inject constructor(@ApplicationContext private val context: Context) :
    TakeoutDocuments {
    private val resolver get() = context.contentResolver

    override fun keep(uris: List<String>): List<TakeoutFile> = uris.map { raw ->
        val uri = Uri.parse(raw)
        // The picker (ACTION_OPEN_DOCUMENT) offers a persistable grant; without it the engine refuses the document.
        try {
            resolver.takePersistableUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION)
        } catch (_: SecurityException) {
            // Not persistable: the preview reports the document as not found.
        }
        describe(uri, raw)
    }

    override fun release(uris: List<String>) {
        val held = resolver.persistedUriPermissions.map { it.uri.toString() }.toSet()
        for (raw in uris.filter { it in held }) {
            try {
                resolver.releasePersistableUriPermission(Uri.parse(raw), Intent.FLAG_GRANT_READ_URI_PERMISSION)
            } catch (_: SecurityException) {
                // Already gone.
            }
        }
    }

    private fun describe(uri: Uri, raw: String): TakeoutFile {
        var name: String? = null
        var size: Long? = null
        try {
            resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null)
                ?.use { cursor ->
                    if (cursor.moveToFirst()) {
                        val nameColumn = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                        if (nameColumn >= 0 && !cursor.isNull(nameColumn)) name = cursor.getString(nameColumn)
                        val sizeColumn = cursor.getColumnIndex(OpenableColumns.SIZE)
                        if (sizeColumn >= 0 && !cursor.isNull(sizeColumn)) size = cursor.getLong(sizeColumn)
                    }
                }
        } catch (_: RuntimeException) {
            // A provider that cannot be queried: the URI's last segment names the file.
        }
        return TakeoutFile(raw, name ?: uri.lastPathSegment ?: raw, size)
    }
}

/**
 * Ajustes › Respaldo › Importar desde Google Fotos. Steps follow from the fields: [progress] set → progress or
 * summary; [preview] set → preview; [checking] → checking the picked files; otherwise the explanation and the picker.
 */
data class TakeoutUiState(
    val loading: Boolean = true,
    val files: List<TakeoutFile> = emptyList(),
    val checking: Boolean = false,
    val preview: TakeoutPreview? = null,
    val progress: TakeoutProgress? = null,
    /** A start, pause, resume or cancel is in flight. */
    val busy: Boolean = false,
    val error: TakeoutError? = null
)

@HiltViewModel
class TakeoutImportViewModel internal constructor(
    private val repo: TakeoutRepository,
    private val documents: TakeoutDocuments,
    /** Content provider calls; tests pass their virtual-time dispatcher. */
    private val io: CoroutineDispatcher,
    private val pollMs: Long = POLL_MS
) : ViewModel() {
    @Inject
    constructor(repo: TakeoutRepository, documents: TakeoutDocuments) : this(repo, documents, Dispatchers.IO)

    private val _state = MutableStateFlow(TakeoutUiState())
    val state: StateFlow<TakeoutUiState> = _state.asStateFlow()
    private var polling: Job? = null

    init {
        load()
    }

    /**
     * Shows the import that has not ended (also one a killed process left running: the engine resumed it), and gives
     * back the grants of imports that ended while the screen was closed.
     */
    fun load() {
        viewModelScope.launch {
            _state.update { it.copy(loading = true, error = null) }
            try {
                val imports = repo.list()
                val open = imports.firstOrNull { !it.status.finished }
                val ended = imports.filter { it.status.finished }.flatMap { it.sources }
                releaseQuietly(ended - open?.sources.orEmpty().toSet())
                _state.update { it.copy(loading = false, progress = open) }
                if (open?.status?.running == true) poll(open.id)
            } catch (cancel: CancellationException) {
                throw cancel
            } catch (error: Exception) {
                _state.update { it.copy(loading = false, error = TakeoutError.of(error)) }
            }
        }
    }

    /** The picker's result: keeps the grants and previews the files. An empty pick (back) changes nothing. */
    fun onPicked(uris: List<String>) {
        if (uris.isEmpty()) return
        viewModelScope.launch {
            val previous = _state.value.files.map { it.uri }
            val files = withContext(io) {
                documents.release(previous - uris.toSet())
                documents.keep(uris.distinct())
            }
            _state.update { it.copy(files = files, checking = true, preview = null, error = null) }
            try {
                val preview = repo.preview(files.map { it.uri })
                _state.update { it.copy(checking = false, preview = preview) }
            } catch (cancel: CancellationException) {
                throw cancel
            } catch (error: Exception) {
                releaseQuietly(files.map { it.uri })
                _state.update {
                    it.copy(checking = false, files = emptyList(), error = TakeoutError.of(error))
                }
            }
        }
    }

    fun start() {
        val files = _state.value.files.takeIf { it.isNotEmpty() } ?: return
        if (_state.value.busy) return
        viewModelScope.launch {
            _state.update { it.copy(busy = true, error = null) }
            try {
                val progress = repo.start(files.map { it.uri })
                _state.update { it.copy(busy = false, preview = null, progress = progress) }
                settle(progress)
            } catch (cancel: CancellationException) {
                throw cancel
            } catch (error: Exception) {
                _state.update { it.copy(busy = false, error = TakeoutError.of(error)) }
            }
        }
    }

    /** "Elegir otros archivos": drops the selection and its grants. */
    fun chooseOther() {
        val files = _state.value.files.map { it.uri }
        releaseQuietly(files)
        _state.value = TakeoutUiState(loading = false)
    }

    fun pause() = act(repo::pause)

    fun resume() = act(repo::resume)

    fun retryFailed() = act(repo::retryFailed)

    fun cancel() = act(repo::cancel)

    /** "Listo" on the summary: back to the explanation, ready for another export. */
    fun finish() {
        polling?.cancel()
        _state.value = TakeoutUiState(loading = false)
    }

    private fun act(call: suspend (String) -> TakeoutProgress) {
        val id = _state.value.progress?.id ?: return
        if (_state.value.busy) return
        viewModelScope.launch {
            _state.update { it.copy(busy = true, error = null) }
            try {
                val progress = call(id)
                _state.update { it.copy(busy = false, progress = progress) }
                settle(progress)
            } catch (cancel: CancellationException) {
                throw cancel
            } catch (error: Exception) {
                _state.update { it.copy(busy = false, error = TakeoutError.of(error)) }
                // The import may have moved on meanwhile (a batch finished it): show where it is now.
                refreshQuietly(id)
            }
        }
    }

    /** Polls while a batch runs (the contract's 2 s), gives the grants back once the import ends. */
    private fun settle(progress: TakeoutProgress) {
        when {
            progress.status.running -> poll(progress.id)

            progress.status.finished -> {
                polling?.cancel()
                releaseQuietly(progress.sources)
                repo.finished()
            }

            else -> polling?.cancel()
        }
    }

    private fun poll(id: String) {
        if (polling?.isActive == true) return
        polling = viewModelScope.launch {
            while (true) {
                delay(pollMs)
                val progress = runCatching { repo.get(id) }.getOrNull() ?: continue
                if (_state.value.progress?.id != id) return@launch
                _state.update { it.copy(progress = progress) }
                if (!progress.status.running) {
                    polling = null
                    settle(progress)
                    return@launch
                }
            }
        }
    }

    private suspend fun refreshQuietly(id: String) {
        val progress = runCatching { repo.get(id) }.getOrNull() ?: return
        _state.update { it.copy(progress = progress) }
        settle(progress)
    }

    private fun releaseQuietly(uris: List<String>) {
        if (uris.isEmpty()) return
        viewModelScope.launch(io) {
            try {
                documents.release(uris)
            } catch (_: RuntimeException) {
                // Grants are housekeeping: a failure only leaves one held.
            }
        }
    }

    companion object {
        const val POLL_MS = 2_000L
    }
}
