package dev.bento.feature.spaces

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import dagger.hilt.android.lifecycle.HiltViewModel
import dev.bento.api.SpaceError
import dev.bento.api.generated.SpaceResponse
import dev.bento.data.ApiProblem
import dev.bento.data.SpaceValues
import dev.bento.data.SpacesRepository
import dev.bento.data.SpacesState
import dev.bento.data.hasEnded
import dev.bento.data.isOwner
import javax.inject.Inject
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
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

    /** Nobody confirmed it. It may still appear, so name and color stay as they were sent. */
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
    /** The new space's id, once it is in the list. */
    val created: String? = null
)

/** "Un espacio para compartir". A lost answer never makes a second space: it looks for the first one before asking. */
@HiltViewModel
class SpaceCreateViewModel @Inject constructor(private val repository: SpacesRepository) : ViewModel() {
    private val _state = MutableStateFlow(SpaceCreateState())
    val state: StateFlow<SpaceCreateState> = _state.asStateFlow()

    /** Spaces there were before asking for the new one; null while nothing was asked. */
    private var known: Set<String>? = null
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
        // One that nobody confirmed may turn up much later, while the person reads the message.
        if (_state.value.step == SpaceCreateStep.Uncertain) arrived()?.let(::done)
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
        if (known == null) {
            val list = readList() ?: return editing(SpaceProblem(ApiProblem.ENGINE))
            known = list.shared.map { it.id }.toSet()
        } else {
            repository.refresh()
            arrived()?.let { return done(it) }
        }
        when (val result = trySpace { repository.create(name, _state.value.color) }) {
            is SpaceResult.Ok -> done(result.value.id)

            is SpaceResult.Failed ->
                if (result.problem.code in REFUSALS) refused(result.problem) else look(result.problem)
        }
    }

    private fun refused(problem: SpaceProblem) {
        known = null
        editing(problem)
    }

    private fun editing(problem: SpaceProblem) =
        _state.update { it.copy(step = SpaceCreateStep.Editing, problem = problem) }

    /** The answer was lost or the creation stopped halfway: it shows up in the list if it goes on. */
    private suspend fun look(problem: SpaceProblem) {
        repeat(LOOKS) {
            delay(LOOK_MS)
            repository.refresh()
            arrived()?.let { return done(it) }
        }
        _state.update { it.copy(step = SpaceCreateStep.Uncertain, problem = problem) }
    }

    private fun arrived(): String? {
        val before = known ?: return null
        val asked = _state.value
        val list = repository.state.value as? SpacesState.Ready ?: return null
        return list.shared.firstOrNull { it.id !in before && it.matches(asked) }?.id
    }

    private fun SpaceResponse.matches(asked: SpaceCreateState): Boolean =
        state == SpaceValues.ACTIVE && isOwner && name == asked.name && color == asked.color

    private fun done(spaceId: String) = _state.update { it.copy(created = spaceId, problem = null) }

    private companion object {
        const val LOOKS = 8
        const val LOOK_MS = 1_500L

        /** The engine said no: nothing was started. */
        val REFUSALS = setOf(
            SpaceCodes.LIMIT,
            SpaceCodes.VAULT,
            SpaceCodes.INVALID,
            SpaceError.DISABLED,
            "telegram_not_authorized",
            "telegram_not_configured"
        )
    }
}

/** 1 to 40 characters, counted as people see them (an emoji is one). */
internal fun isSpaceName(name: String): Boolean = name.trim().let { it.codePointCount(0, it.length) in 1..MAX_NAME }

private const val MAX_NAME = 40
