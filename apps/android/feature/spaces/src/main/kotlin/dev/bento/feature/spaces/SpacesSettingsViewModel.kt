package dev.bento.feature.spaces

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import dagger.hilt.android.lifecycle.HiltViewModel
import dev.bento.api.generated.SpaceJoinResponse
import dev.bento.data.Outcome
import dev.bento.data.SpacesRepository
import javax.inject.Inject
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

/** What the person is doing in Ajustes › Espacios; the lists themselves come from [SpacesRepository]. */
data class SpacesSettingsState(
    /** The request whose `Cancelar solicitud` is open. */
    val cancelling: SpaceJoinResponse? = null,
    val busy: Boolean = false,
    /** Of the open dialog. */
    val problem: SpaceProblem? = null,
    /** The name of a space whose request was cancelled too late: they had been let in. */
    val late: String? = null,
    /** The list could not be read and there is nothing to show. */
    val unreadable: Boolean = false,
    /** Spaces being taken off the list. */
    val dismissing: Set<String> = emptySet(),
    val dismissFailed: Boolean = false
)

@HiltViewModel
class SpacesSettingsViewModel @Inject constructor(private val repository: SpacesRepository) : ViewModel() {
    private val _state = MutableStateFlow(SpacesSettingsState())
    val state: StateFlow<SpacesSettingsState> = _state.asStateFlow()
    val spaces = repository.state

    fun refresh() {
        viewModelScope.launch {
            _state.update { it.copy(unreadable = false) }
            val read = repository.refresh()
            _state.update { it.copy(unreadable = read is Outcome.Err) }
        }
    }

    fun askCancel(join: SpaceJoinResponse?) {
        if (!_state.value.busy) _state.update { it.copy(cancelling = join, problem = null, late = null) }
    }

    /** When they were let in first there is nothing left to cancel, and one that is gone needs no cancelling. */
    fun cancelJoin() {
        val join = _state.value.cancelling ?: return
        if (_state.value.busy) return
        _state.update { it.copy(busy = true, problem = null) }
        viewModelScope.launch {
            val problem = (trySpace { repository.cancelJoin(join.id) } as? SpaceResult.Failed)?.problem
            val late = problem?.code == SpaceCodes.ALREADY_MEMBER
            if (problem != null) repository.refresh()
            val over = problem == null || late || problem.code == SpaceCodes.NOT_FOUND
            _state.update {
                it.copy(
                    busy = false,
                    cancelling = if (over) null else join,
                    problem = if (over) null else problem,
                    late = join.space.name.takeIf { late }
                )
            }
        }
    }

    /** `Entendido`: takes an ended space off the list. */
    fun dismiss(spaceId: String) {
        if (spaceId in _state.value.dismissing) return
        _state.update { it.copy(dismissing = it.dismissing + spaceId, dismissFailed = false) }
        viewModelScope.launch {
            val problem = (trySpace { repository.dismiss(spaceId) } as? SpaceResult.Failed)?.problem
            if (problem != null) repository.refresh()
            _state.update {
                it.copy(
                    dismissing = it.dismissing - spaceId,
                    dismissFailed = problem != null && problem.code != SpaceCodes.NOT_FOUND
                )
            }
        }
    }
}
