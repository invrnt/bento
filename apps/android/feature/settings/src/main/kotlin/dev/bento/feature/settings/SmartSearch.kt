package dev.bento.feature.settings

import android.content.Context
import android.net.ConnectivityManager
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import dagger.hilt.android.lifecycle.HiltViewModel
import dagger.hilt.android.qualifiers.ApplicationContext
import dev.bento.api.generated.BentoEndpoints
import dev.bento.api.generated.SmartSearchActivateRequest
import dev.bento.api.generated.SmartSearchStatusResponse
import dev.bento.data.Outcome
import dev.bento.data.attempt
import javax.inject.Inject
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch

/**
 * Ajustes › Búsqueda › Buscar por significado (docs/design/smart-search.md §Android). The phone downloads the same
 * model as the desktop and only embeds search queries with it; `GET /api/smart-search` drives every state.
 */
data class SmartSearchUiState(
    val status: SmartSearchStatusResponse? = null,
    val busy: Boolean = false,
    val confirmActivate: Boolean = false,
    val confirmRemove: Boolean = false,
    /** On mobile data when the activation sheet opened (the sheet says so; the download is the person's call). */
    val metered: Boolean = false,
    val failed: Boolean = false
) {
    val phase: SmartSearchPhase get() = SmartSearchPhase.of(status)
}

/** What the section shows, from the status. */
enum class SmartSearchPhase {
    /** No status yet (engine starting). */
    Unknown,

    /** This phone cannot run the query model. */
    Unsupported,
    Off,
    Downloading,
    Waiting,
    Paused,
    Verifying,
    Preparing,
    Ready,
    Error;

    val on: Boolean get() = this != Unknown && this != Unsupported && this != Off

    /** The status moves on its own: poll it. */
    val moving: Boolean get() = this == Downloading || this == Waiting || this == Verifying || this == Preparing

    companion object {
        fun of(status: SmartSearchStatusResponse?): SmartSearchPhase = when {
            status == null -> Unknown

            status.state == "off" && !status.deviceSupported -> Unsupported

            else -> when (status.state) {
                "off" -> Off
                "downloading" -> if (status.waitingNetwork) Waiting else Downloading
                "paused" -> Paused
                "verifying" -> Verifying
                "starting", "indexing" -> Preparing
                "ready" -> Ready
                "error" -> Error
                else -> Unknown
            }
        }
    }
}

/** Free space the activation needs: the model plus 10 %, as the engine checks it. */
fun smartSearchRequiredBytes(status: SmartSearchStatusResponse): Long =
    status.model.sizeBytes + (status.model.sizeBytes + 9) / 10

data class SmartSearchActions(
    val onToggle: (Boolean) -> Unit = {},
    val onConfirmActivate: () -> Unit = {},
    val onDismissActivate: () -> Unit = {},
    val onConfirmRemove: () -> Unit = {},
    val onDismissRemove: () -> Unit = {},
    val onPause: () -> Unit = {},
    val onResume: () -> Unit = {},
    val onRetry: () -> Unit = {},
    val onCancel: () -> Unit = {}
)

@HiltViewModel
class SmartSearchViewModel internal constructor(
    private val api: BentoEndpoints,
    private val isMetered: () -> Boolean,
    private val pollMs: Long
) : ViewModel() {
    @Inject
    constructor(@ApplicationContext context: Context, api: BentoEndpoints) : this(
        api,
        { context.getSystemService(ConnectivityManager::class.java)?.isActiveNetworkMetered ?: false },
        POLL_MS
    )

    private val _state = MutableStateFlow(SmartSearchUiState())
    val state: StateFlow<SmartSearchUiState> = _state.asStateFlow()
    private var poller: Job? = null

    val actions = SmartSearchActions(
        onToggle = ::toggle,
        onConfirmActivate = ::activate,
        onDismissActivate = { _state.update { it.copy(confirmActivate = false) } },
        onConfirmRemove = ::remove,
        onDismissRemove = { _state.update { it.copy(confirmRemove = false) } },
        onPause = { act { api.pauseSmartSearch() } },
        onResume = { act { api.resumeSmartSearch() } },
        onRetry = { act { api.retrySmartSearch() } },
        onCancel = { act { api.cancelSmartSearch() } }
    )

    init {
        refresh()
    }

    fun refresh() {
        viewModelScope.launch {
            val result = attempt { api.smartSearchStatus() }
            if (result is Outcome.Ok) show(result.value)
        }
    }

    private fun toggle(on: Boolean) {
        val phase = _state.value.phase
        when {
            on && phase == SmartSearchPhase.Off ->
                _state.update { it.copy(confirmActivate = true, metered = isMetered(), failed = false) }

            // Still downloading: cancel drops the partial file, nothing to confirm.
            !on && (
                phase == SmartSearchPhase.Downloading || phase == SmartSearchPhase.Waiting ||
                    phase == SmartSearchPhase.Paused
                ) -> act { api.cancelSmartSearch() }

            !on && phase.on -> _state.update { it.copy(confirmRemove = true, failed = false) }
        }
    }

    private fun activate() {
        _state.update { it.copy(confirmActivate = false) }
        act { api.activateSmartSearch(SmartSearchActivateRequest()) }
    }

    private fun remove() {
        _state.update { it.copy(confirmRemove = false) }
        act { api.removeSmartSearchModel() }
    }

    private fun act(call: suspend () -> SmartSearchStatusResponse) {
        if (_state.value.busy) return
        _state.update { it.copy(busy = true, failed = false) }
        viewModelScope.launch {
            when (val result = attempt { call() }) {
                is Outcome.Ok -> show(result.value)

                is Outcome.Err -> {
                    _state.update { it.copy(failed = true) }
                    // A 409 means the status moved meanwhile (or the phone cannot run it): show the current one.
                    attempt { api.smartSearchStatus() }.let { if (it is Outcome.Ok) show(it.value) }
                }
            }
            _state.update { it.copy(busy = false) }
        }
    }

    private fun show(status: SmartSearchStatusResponse) {
        _state.update { it.copy(status = status) }
        if (SmartSearchPhase.of(status).moving) poll()
    }

    private fun poll() {
        if (poller?.isActive == true) return
        poller = viewModelScope.launch {
            var moving = true
            while (isActive && moving) {
                delay(pollMs)
                val result = attempt { api.smartSearchStatus() }
                if (result is Outcome.Ok) {
                    _state.update { it.copy(status = result.value) }
                    moving = SmartSearchPhase.of(result.value).moving
                }
            }
        }
    }

    private companion object {
        const val POLL_MS = 1_000L
    }
}
