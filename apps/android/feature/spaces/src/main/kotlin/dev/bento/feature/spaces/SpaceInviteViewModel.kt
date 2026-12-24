package dev.bento.feature.spaces

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import dagger.hilt.android.lifecycle.HiltViewModel
import dev.bento.api.generated.SpaceInviteResponse
import dev.bento.api.generated.SpaceMemberResponse
import dev.bento.data.Invalidations
import dev.bento.data.SpacesRepository
import dev.bento.data.Topic
import javax.inject.Inject
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

/** Where one invitation is, from making it to the person being in. */
sealed interface InviteStep {
    data object Preparing : InviteStep

    /** It could not be made. */
    data class Failed(val problem: SpaceProblem) : InviteStep

    /** Waiting for somebody to use it: the code and the link. */
    data class Code(val invite: SpaceInviteResponse) : InviteStep

    /** Somebody asked: the page shows their card. */
    data class Requests(val invite: SpaceInviteResponse) : InviteStep

    /** Let in, until [expiresAt] to arrive. */
    data class Granting(val name: String, val readmission: Boolean, val expiresAt: String) : InviteStep

    data class Joined(val name: String) : InviteStep

    /** A member's invitation to come back ended. They were a member before too, so that proves nothing. */
    data class Readmitted(val name: String) : InviteStep

    /** Let in, but the invitation ended first: that account is shut out. */
    data class NotJoined(val name: String) : InviteStep

    /** Not open any more, and nobody was seen using it. */
    data object Closed : InviteStep
}

/** "Invita a alguien a Familia": makes one invitation and follows it. The link stays in memory and is never logged. */
@HiltViewModel
class SpaceInviteViewModel @Inject constructor(
    private val repository: SpacesRepository,
    private val invalidations: Invalidations
) : ViewModel() {
    private val _step = MutableStateFlow<InviteStep>(InviteStep.Preparing)
    val step: StateFlow<InviteStep> = _step.asStateFlow()

    /** The invitation on screen, for the screen to keep through a process death. An id is not a secret. */
    private val _inviteId = MutableStateFlow<String?>(null)
    val inviteId: StateFlow<String?> = _inviteId.asStateFlow()

    private var spaceId: String? = null
    private var creating: Job? = null
    private val following = Mutex()

    /** People of the space when the invitation was made: only somebody new proves that it worked. */
    private var before: Set<Long>? = null

    /** Whoever asked with this invitation or was let in with it, by id. */
    private val seen = mutableMapOf<Long, String>()
    private var granted: InviteStep.Granting? = null
    private var grantedId: Long? = null
    private var gone = 0

    /** [known] is the invitation this screen had before the system closed the app. */
    fun open(id: String, known: String? = null) {
        if (spaceId != null) return
        spaceId = id
        _inviteId.value = known
        viewModelScope.launch { invalidations.topics.collect { if (Topic.SPACES in it) look() } }
        if (known == null) another() else viewModelScope.launch { look() }
    }

    /** `Invitar a otra persona` and `Reintentar`. */
    fun another() {
        val id = spaceId ?: return
        if (creating?.isActive == true) return
        _step.value = InviteStep.Preparing
        _inviteId.value = null
        seen.clear()
        granted = null
        grantedId = null
        gone = 0
        creating = viewModelScope.launch { create(id) }
    }

    /** A new space takes a few seconds to send its first changes: until then the engine asks to wait. */
    private suspend fun create(id: String) {
        val members = trySpace { repository.members(id) }
        before = (members as? SpaceResult.Ok)?.value?.ids()
        repeat(TRIES) { attempt ->
            when (val result = trySpace { repository.createInvite(id) }) {
                is SpaceResult.Ok -> {
                    if (before == null) before = peopleOf(id)?.ids()
                    _inviteId.value = result.value.id
                    _step.value = InviteStep.Code(result.value)
                    return
                }

                is SpaceResult.Failed -> if (!result.problem.soon || attempt == TRIES - 1) {
                    _step.value = InviteStep.Failed(result.problem)
                    return
                }
            }
            delay(TRY_MS)
        }
    }

    /** While the page is on screen: events may be late or lost. */
    suspend fun follow() {
        while (true) {
            look()
            delay(LOOK_MS)
        }
    }

    suspend fun look() = following.withLock {
        val id = spaceId ?: return@withLock
        val inviteId = _inviteId.value ?: return@withLock
        if (isOver(_step.value)) return@withLock
        val invites = (trySpace { repository.invites(id) } as? SpaceResult.Ok)?.value ?: return@withLock
        val people = peopleOf(id) ?: return@withLock
        // Another invitation was asked for while this one was being read.
        if (_inviteId.value != inviteId) return@withLock
        val invite = invites.firstOrNull { it.id == inviteId }
        if (invite != null) {
            gone = 0
            onInvite(invite, people)
        } else {
            onGone(people)
        }
    }

    private fun onInvite(invite: SpaceInviteResponse, people: List<SpaceMemberResponse>) {
        if (before == null) before = people.ids()
        invite.requests.forEach { seen[it.userId] = it.name }
        val approved = invite.approved
        if (approved == null) {
            granted = null
            grantedId = null
            _step.value = if (invite.pending().isEmpty()) InviteStep.Code(invite) else InviteStep.Requests(invite)
            return
        }
        val known = granted?.takeIf { grantedId == approved.userId }?.readmission
        val wasThere = known ?: (approved.userId in before.orEmpty())
        val readmission = wasThere || invite.readmissions.any { it.userId == approved.userId }
        val step = InviteStep.Granting(approved.name, readmission, invite.expiresAt)
        granted = step
        grantedId = approved.userId
        _step.value = step
    }

    private fun onGone(people: List<SpaceMemberResponse>) {
        val grant = granted
        val members = people.ids()
        val arrived = seen.filterKeys { it in members && it !in before.orEmpty() }.values.firstOrNull()
        val end = when {
            grant?.readmission == true -> InviteStep.Readmitted(grant.name)
            grant != null && grantedId in members -> InviteStep.Joined(grant.name)
            arrived != null -> InviteStep.Joined(arrived)
            grant != null -> InviteStep.NotJoined(grant.name)
            else -> InviteStep.Closed
        }
        // Coming in and closing the invitation are two writes: bad news waits for a second look.
        gone += 1
        if (end is InviteStep.Joined || end is InviteStep.Readmitted || gone > 1) _step.value = end
    }

    private suspend fun peopleOf(id: String): List<SpaceMemberResponse>? =
        (trySpace { repository.members(id) } as? SpaceResult.Ok)?.value

    private fun isOver(step: InviteStep): Boolean = when (step) {
        is InviteStep.Joined, is InviteStep.Readmitted, is InviteStep.NotJoined, InviteStep.Closed -> true
        else -> false
    }

    private fun List<SpaceMemberResponse>.ids(): Set<Long> = map { it.userId }.toSet()

    private companion object {
        const val TRIES = 60
        const val TRY_MS = 1_000L
        const val LOOK_MS = 5_000L
    }
}
