package dev.bento.feature.pairing

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import dagger.hilt.android.lifecycle.HiltViewModel
import dev.bento.api.generated.PairingResponse
import dev.bento.data.Outcome
import dev.bento.data.attempt
import dev.bento.designsystem.component.CrockfordCode
import dev.bento.engine.di.ApplicationScope
import dev.bento.trust.PairingRepository
import javax.inject.Inject
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch

/** Phases of "Añadir dispositivo" with this phone as host (apps/web `AddDeviceDialog`). */
enum class HostPhase {
    Loading,
    RelayUnavailable,
    StartFailed,
    Code,

    /** "Escanear código del otro equipo": camera or typed code shown by the new device (reverse relay flow). */
    Scan,

    /** The scanned code was accepted; waiting for the new device's `join_request`. */
    Connecting,
    Approve,
    Approving,
    GuestLogin,
    Completed,
    Rejected,
    Expired,
    Failed
}

/** State of the scan mode (reverse relay flow, telegram-first.md § Reverse relay flow). */
data class HostScan(
    val entryMode: EntryMode = EntryMode.Scan,
    val prefill: String? = null,
    val adding: Boolean = false,
    val problem: PairingProblem? = null
)

data class HostState(
    val pairing: PairingResponse? = null,
    val starting: Boolean = true,
    val startProblem: PairingProblem? = null,
    val acting: Boolean = false,
    val actionFailed: Boolean = false,
    val secondsLeft: Long? = null,
    /** Non-null while the scan mode is open (no code of this phone is live then). */
    val scan: HostScan? = null,
    /** [pairing] came from `/pairing/add-device`: it never has a code to show. */
    val reverse: Boolean = false
) {
    val phase: HostPhase
        get() = when {
            starting -> HostPhase.Loading

            scan != null -> HostPhase.Scan

            startProblem == PairingProblem.RelayUnavailable -> HostPhase.RelayUnavailable

            startProblem != null || pairing == null -> HostPhase.StartFailed

            else -> when (pairing.state) {
                "awaiting_approval" -> HostPhase.Approve

                "approving", "bootstrapping" -> HostPhase.Approving

                "needs_telegram_login" -> HostPhase.GuestLogin

                "completed" -> HostPhase.Completed

                "rejected", "cancelled" -> HostPhase.Rejected

                "expired" -> HostPhase.Expired

                "failed" -> if (pairingProblem(pairing.error?.code) ==
                    PairingProblem.RelayUnavailable
                ) {
                    HostPhase.RelayUnavailable
                } else {
                    HostPhase.Failed
                }

                else -> when {
                    secondsLeft == 0L -> HostPhase.Expired
                    reverse -> HostPhase.Connecting
                    else -> HostPhase.Code
                }
            }
        }
}

@HiltViewModel
class HostPairingViewModel @Inject constructor(
    private val repo: PairingRepository,
    @ApplicationScope private val appScope: CoroutineScope
) : ViewModel() {
    private val _state = MutableStateFlow(HostState())
    val state: StateFlow<HostState> = _state.asStateFlow()
    private var polling: Job? = null
    private var countdown: Job? = null
    private var closed = false

    init {
        // Default: scan the code the new device shows (reverse flow). "Mostrar mi código" opens the classic flow.
        _state.value = HostState(starting = false, scan = HostScan())
    }

    /** Retry after a failure: scan again after a scanned code, else a fresh code of this phone. */
    fun retry() = if (_state.value.reverse) scanAgain() else start()

    private fun scanAgain() {
        stop()
        closed = false
        _state.value = HostState(starting = false, scan = HostScan())
    }

    fun start() {
        stop()
        closed = false
        _state.value = HostState()
        viewModelScope.launch {
            when (val result = attempt { repo.host() }) {
                is Outcome.Ok -> {
                    _state.update { it.copy(starting = false, pairing = result.value) }
                    follow()
                }

                is Outcome.Err -> _state.update {
                    it.copy(starting = false, startProblem = pairingProblem(result.problem.code))
                }
            }
        }
    }

    fun decide(approve: Boolean) {
        val current = _state.value.pairing ?: return
        if (_state.value.acting) return
        _state.update { it.copy(acting = true, actionFailed = false) }
        viewModelScope.launch {
            when (val result = attempt { if (approve) repo.approve(current.id) else repo.reject(current.id) }) {
                is Outcome.Ok -> _state.update { it.copy(acting = false, pairing = result.value) }
                is Outcome.Err -> _state.update { it.copy(acting = false, actionFailed = true) }
            }
        }
    }

    /**
     * Opens the scan mode. The code this phone shows is cancelled right away: nobody sees it any more, and a session
     * left open could otherwise be approved without the person looking at it.
     */
    fun openScan() {
        if (_state.value.phase != HostPhase.Code) return
        val current = _state.value.pairing
        stop()
        _state.update {
            it.copy(pairing = null, secondsLeft = null, acting = false, actionFailed = false, scan = HostScan())
        }
        cancelInEngine(current)
    }

    fun setScanMode(mode: EntryMode) = updateScan { it.copy(entryMode = mode, problem = null) }

    fun clearScanProblem() = updateScan { if (it.problem == null) it else it.copy(problem = null) }

    /**
     * Joins the room of the new device that shows [raw] (scanned `bento://add` link or typed code). Only reachable
     * from the in-app scanner/field. On success the usual phases follow (Approve with the emojis, …).
     */
    fun addDevice(raw: String) {
        val scan = _state.value.scan ?: return
        if (scan.adding) return
        val code = if ("://" in raw) {
            PairingCodes.forAddDevice(raw)
        } else {
            CrockfordCode.normalize(raw).takeIf { it.length == PairingCodes.LENGTH }
        }
        if (code == null) {
            updateScan { it.copy(problem = PairingProblem.WrongCode) }
            return
        }
        // A scan switches to the field with the code in it, so a failure can be retried or edited (like JoinScreen).
        updateScan { it.copy(entryMode = EntryMode.Type, prefill = code, adding = true, problem = null) }
        viewModelScope.launch {
            when (val result = attempt { repo.addDevice(PairingCodes.format(code)) }) {
                is Outcome.Ok -> {
                    if (closed || _state.value.scan == null) {
                        // The person left the scan mode (or the screen) meanwhile: do not keep a session nobody
                        // follows.
                        cancelInEngine(result.value)
                        return@launch
                    }
                    _state.update { it.copy(scan = null, reverse = true, pairing = result.value, secondsLeft = null) }
                    follow()
                }

                is Outcome.Err -> updateScan { it.copy(adding = false, problem = pairingProblem(result.problem.code)) }
            }
        }
    }

    /** "Volver a mostrar mi código": back to the normal host flow with a fresh code. */
    fun showMyCode() = start()

    private fun updateScan(change: (HostScan) -> HostScan) = _state.update { s ->
        s.scan?.let { s.copy(scan = change(it)) }
            ?: s
    }

    private fun cancelInEngine(pairing: PairingResponse?) {
        if (pairing != null && !PairingRepository.isTerminal(pairing)) {
            // Survives this screen's scope: the session must still end in the engine.
            appScope.launch { attempt { repo.cancel(pairing.id) } }
        }
    }

    /** Leaving the screen cancels a session that is still open. */
    fun close() {
        val current = _state.value.pairing
        stop()
        if (closed) return
        closed = true
        cancelInEngine(current)
    }

    private fun follow() {
        startCountdown()
        val id = _state.value.pairing?.id ?: return
        polling = viewModelScope.launch {
            repo.follow(id, current = {
                _state.value.pairing
            }, onUpdate = { next -> _state.update { it.copy(pairing = next) } })
        }
    }

    private fun startCountdown() {
        countdown?.cancel()
        val expires =
            _state.value.pairing?.expiresAt?.let {
                runCatching { java.time.OffsetDateTime.parse(it).toInstant().toEpochMilli() }.getOrNull()
            }
                ?: return
        countdown = viewModelScope.launch {
            var left = ((expires - System.currentTimeMillis()) / TICK_MS).coerceAtLeast(0)
            while (isActive) {
                _state.update { it.copy(secondsLeft = left) }
                if (left == 0L) break
                delay(TICK_MS)
                left--
            }
        }
    }

    private fun stop() {
        polling?.cancel()
        countdown?.cancel()
    }

    override fun onCleared() = close()

    private companion object {
        const val TICK_MS = 1_000L
    }
}
