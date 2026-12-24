package dev.bento.feature.spaces

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import dagger.hilt.android.lifecycle.HiltViewModel
import dev.bento.api.generated.SyncSpaceStatusResponse
import dev.bento.data.ActivityRepository
import dev.bento.data.Outcome
import dev.bento.data.SpacesRepository
import dev.bento.data.SpacesState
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

data class SpacesSyncState(
    /** Mi espacio first, then the shared spaces this phone has open. */
    val statuses: List<SyncSpaceStatusResponse> = emptyList(),
    val unreadable: Boolean = false
)

/** The sync state of each space, read while Ajustes › Avanzado is on screen. */
@HiltViewModel
class SpacesSyncViewModel @Inject constructor(
    private val repository: SpacesRepository,
    private val activity: ActivityRepository
) : ViewModel() {
    val spaces: StateFlow<SpacesState> = repository.state

    private val _state = MutableStateFlow(SpacesSyncState())
    val state: StateFlow<SpacesSyncState> = _state.asStateFlow()
    private var following: Job? = null

    fun follow() {
        following?.cancel()
        following = viewModelScope.launch {
            // Without shared spaces there is nothing to say, now or later: the flag is read when the engine starts.
            if (!repository.offered()) return@launch
            while (isActive) {
                read()
                delay(EVERY_MS)
            }
        }
    }

    fun rest() {
        following?.cancel()
        following = null
    }

    private suspend fun read() {
        when (val answer = attempt { activity.syncStatus() }) {
            is Outcome.Ok -> _state.value = SpacesSyncState(answer.value.spaces)
            is Outcome.Err -> _state.update { it.copy(unreadable = true) }
        }
    }

    private companion object {
        const val EVERY_MS = 5_000L
    }
}
