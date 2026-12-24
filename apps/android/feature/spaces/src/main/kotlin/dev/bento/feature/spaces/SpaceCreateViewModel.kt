package dev.bento.feature.spaces

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import dagger.hilt.android.lifecycle.HiltViewModel
import dev.bento.api.SpaceError
import dev.bento.data.ApiProblem
import dev.bento.data.SpaceValues
import dev.bento.data.SpacesRepository
import dev.bento.data.SpacesState
import dev.bento.data.hasEnded
import java.util.UUID
import javax.inject.Inject
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

enum class SpaceCreateStep {
    /** The list is not known yet: it decides the suggestions and whether there is room. */
    Loading,
    Editing,
    Creating,

    /** Nobody confirmed it. It may be under way, so name and color stay as they were sent. */
    Uncertain
}

/** Why a space cannot be created now. */
enum class SpaceCreateBlock { Full, NotReady }

data class SpaceCreateState(
    val step: SpaceCreateStep = SpaceCreateStep.Loading,
    val block: SpaceCreateBlock? = null,
    val limit: Int = 0,
    val suggestName: Boolean = false,
    val color: String = SpaceValues.COLORS.first(),
    val name: String = "",
    val problem: SpaceProblem? = null,
    /** The new space's id. */
    val created: String? = null
)

/**
 * "Un espacio para compartir". Every retry carries the same [creationId], so a lost answer never makes a second space:
 * asking again answers with the first one.
 */
@HiltViewModel
class SpaceCreateViewModel @Inject constructor(private val repository: SpacesRepository) : ViewModel() {
    private val _state = MutableStateFlow(SpaceCreateState())
    val state: StateFlow<SpaceCreateState> = _state.asStateFlow()

    /** Of this form. Only a space that was made with it and dismissed since makes it useless. */
    private var creationId = newId()
    private var job: Job? = null

    init {
        viewModelScope.launch { repository.state.collect(::onList) }
        load()
    }

    /** Reads the list; `Reintentar` when it could not be read. */
    fun load() {
        if (job?.isActive == true) return
        _state.update { it.copy(problem = null) }
        job = viewModelScope.launch {
            if (readList() == null) _state.update { it.copy(problem = SpaceProblem(ApiProblem.ENGINE)) }
        }
    }

    private suspend fun readList(): SpacesState.Ready? {
        repository.refresh()
        return repository.state.value as? SpacesState.Ready
    }

    private fun onList(list: SpacesState) {
        val ready = list as? SpacesState.Ready ?: return
        val mounted = ready.shared.filterNot { it.hasEnded }
        val block = when {
            ready.canCreate -> null
            mounted.size + ready.pendingJoins.size >= ready.limit -> SpaceCreateBlock.Full
            else -> SpaceCreateBlock.NotReady
        }
        _state.update {
            val next = it.copy(block = block, limit = ready.limit)
            if (it.step != SpaceCreateStep.Loading) {
                next
            } else {
                next.copy(
                    step = SpaceCreateStep.Editing,
                    suggestName = mounted.isEmpty(),
                    color = SpaceValues.COLORS.firstOrNull { color -> mounted.none { space -> space.color == color } }
                        ?: SpaceValues.COLORS.first()
                )
            }
        }
    }

    fun pickColor(color: String) {
        if (_state.value.step == SpaceCreateStep.Editing) _state.update { it.copy(color = color) }
    }

    /** `Crear espacio` and `Reintentar`. A name that is not valid must not get here ([isSpaceName]). */
    fun create(typed: String) {
        val name = typed.trim()
        if (job?.isActive == true || _state.value.created != null || !isSpaceName(name)) return
        _state.update { it.copy(step = SpaceCreateStep.Creating, name = name, problem = null) }
        job = viewModelScope.launch { ask(name) }
    }

    private suspend fun ask(name: String) {
        val problem = when (val result = trySpace { repository.create(name, _state.value.color, creationId) }) {
            is SpaceResult.Ok -> return _state.update { it.copy(created = result.value.id, problem = null) }
            is SpaceResult.Failed -> result.problem
        }
        if (problem.code == SpaceCodes.NOT_FOUND) creationId = newId()
        // Anything else may have started: name and color stay as they were sent.
        val step = if (problem.code in REFUSALS) SpaceCreateStep.Editing else SpaceCreateStep.Uncertain
        _state.update { it.copy(step = step, problem = problem) }
    }

    private companion object {
        fun newId(): String = UUID.randomUUID().toString()

        /** The engine said no: nothing is under way. */
        val REFUSALS = setOf(
            SpaceCodes.LIMIT,
            SpaceCodes.VAULT,
            SpaceCodes.INVALID,
            SpaceCodes.NOT_FOUND,
            SpaceError.DISABLED,
            "telegram_not_authorized",
            "telegram_not_configured"
        )
    }
}

/** 1 to 40 characters, counted as people see them (an emoji is one). */
internal fun isSpaceName(name: String): Boolean = name.trim().let { it.codePointCount(0, it.length) in 1..MAX_NAME }

private const val MAX_NAME = 40
