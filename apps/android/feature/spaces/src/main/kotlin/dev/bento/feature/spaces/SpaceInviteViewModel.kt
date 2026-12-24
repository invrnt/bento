package dev.bento.feature.spaces

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import dagger.hilt.android.lifecycle.HiltViewModel
import dev.bento.api.generated.SpaceInviteApprovedResponse
import dev.bento.api.generated.SpaceInviteOutcomeResponse
import dev.bento.api.generated.SpaceInviteResponse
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

    /** [name] was let in and has until the invitation ends to arrive. */
    data class Granting(val name: String, val invite: SpaceInviteResponse) : InviteStep

    /** The engine says that whoever was let in here has the keys. [readmission]: they were a member before. */
    data class Joined(val name: String, val readmission: Boolean) : InviteStep

    /** Let in, but the invitation ended first. [shutOut]: their Bento had answered, so it is for good. */
    data class NotJoined(val name: String, val shutOut: Boolean) : InviteStep

    /** It ended. [name] is whoever was let in, for the ends about them. */
    data class Ended(val end: InviteEnd, val name: String = "") : InviteStep
}

/** How an invitation ended without anything to celebrate. */
enum class InviteEnd {
    /** Used, cancelled or expired, and nobody was let in here. */
    Closed,

    /** The organizer's keys changed after the link was sent. */
    KeysChanged,

    /** The member who asked to come back still had their access. */
    KeysInUse,

    /** Whoever was let in left or was removed meanwhile. */
    MemberGone,

    /** Another device of the organizer let in somebody else with the same link. */
    SomebodyElse,

    /** They are in the space and their Bento has no access yet: only another invitation gives it. */
    WithoutAccess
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

    /** Whoever was let in here: the engine changes `approved` when another device let in somebody else first. */
    private var letIn: SpaceInviteApprovedResponse? = null

    /** Their device showed its keys: without the invitation they stay out for good. */
    private var introduced = false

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
        letIn = null
        introduced = false
        creating = viewModelScope.launch { create(id) }
    }

    /** A new space takes a few seconds to send its first changes: until then the engine asks to wait. */
    private suspend fun create(id: String) {
        repeat(TRIES) { attempt ->
            when (val result = trySpace { repository.createInvite(id) }) {
                is SpaceResult.Ok -> {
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
        if (_step.value.isOver) return@withLock
        val result = trySpace { repository.invite(id, inviteId) }
        // Another invitation may have been asked for while this one was being read.
        if (_inviteId.value != inviteId) return@withLock
        val step = when (result) {
            is SpaceResult.Ok -> stepOf(id, result.value)

            is SpaceResult.Failed ->
                InviteStep.Ended(InviteEnd.Closed).takeIf { result.problem.code == SpaceCodes.REQUEST_GONE }
        }
        if (step != null && _inviteId.value == inviteId) _step.value = step
    }

    /** Null when it cannot be told yet. */
    private suspend fun stepOf(spaceId: String, invite: SpaceInviteResponse): InviteStep? {
        val outcome = invite.outcome
        if (outcome != null) return endOf(spaceId, outcome)
        val approved = invite.approved
        if (approved == null) {
            return if (invite.pending().isEmpty()) InviteStep.Code(invite) else InviteStep.Requests(invite)
        }
        val person = letIn ?: approved.also { letIn = it }
        if (person.userId != approved.userId) return InviteStep.Ended(InviteEnd.SomebodyElse, person.name)
        introduced = introduced || invite.approvedIntroduced
        return InviteStep.Granting(person.name, invite)
    }

    /** Only `granted` to whoever was let in here is a success. */
    private suspend fun endOf(spaceId: String, outcome: SpaceInviteOutcomeResponse): InviteStep? {
        val person = letIn
            ?: return InviteStep.Ended(if (outcome.result == KEYS_CHANGED) InviteEnd.KeysChanged else InviteEnd.Closed)
        return when {
            outcome.userId != null && outcome.userId != person.userId ->
                InviteStep.Ended(InviteEnd.SomebodyElse, person.name)

            outcome.result == GRANTED -> InviteStep.Joined(person.name, outcome.readmission)

            outcome.result == KEYS_IN_USE -> InviteStep.Ended(InviteEnd.KeysInUse, person.name)

            outcome.result == MEMBER_GONE -> InviteStep.Ended(InviteEnd.MemberGone, person.name)

            else -> withoutArriving(spaceId, person)
        }
    }

    /** Somebody registered already stays a member, and a new invitation gives them the access. */
    private suspend fun withoutArriving(spaceId: String, person: SpaceInviteApprovedResponse): InviteStep? {
        val members = (trySpace { repository.members(spaceId) } as? SpaceResult.Ok)?.value ?: return null
        return if (members.any { it.userId == person.userId }) {
            InviteStep.Ended(InviteEnd.WithoutAccess, person.name)
        } else {
            InviteStep.NotJoined(person.name, shutOut = introduced)
        }
    }

    private val InviteStep.isOver: Boolean
        get() = this is InviteStep.Joined || this is InviteStep.NotJoined || this is InviteStep.Ended

    private companion object {
        const val TRIES = 60
        const val TRY_MS = 1_000L
        const val LOOK_MS = 5_000L

        /** `outcome.result` (contract §4). */
        const val GRANTED = "granted"
        const val KEYS_CHANGED = "keys_changed"
        const val KEYS_IN_USE = "keys_in_use"
        const val MEMBER_GONE = "member_gone"
    }
}
