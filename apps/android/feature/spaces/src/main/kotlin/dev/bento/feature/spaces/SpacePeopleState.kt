package dev.bento.feature.spaces

import dev.bento.api.generated.SpaceInviteRequestResponse
import dev.bento.api.generated.SpaceInviteResponse
import dev.bento.api.generated.SpaceMemberResponse
import dev.bento.api.generated.SpaceRequestKeysResponse
import dev.bento.api.generated.SpaceResponse
import dev.bento.data.isOwner

/** Most people a space can have, the organizer included (architecture/shared-spaces.md). */
internal const val MAX_PEOPLE = 10

private const val PENDING = "pending"
internal const val INVITE_OPEN = "open"

/** Who asked, through which invitation and with which key: what somebody's answer is about. */
data class RequestKey(val inviteId: String, val userId: Long, val signPub: String?)

/** Somebody who asks to come in, or ([readmission]) a member whose Bento lost its access. */
data class SpaceRequest(
    val inviteId: String,
    val person: SpaceInviteRequestResponse,
    val keys: SpaceRequestKeysResponse?,
    val readmission: Boolean
) {
    val key: RequestKey get() = RequestKey(inviteId, person.userId, keys?.signPub)
    val emojis: List<String> get() = keys?.safetyEmojis.orEmpty()
}

/** Requests of an open invitation that nobody has answered. */
internal fun SpaceInviteResponse.pending(): List<SpaceRequest> =
    if (state != INVITE_OPEN) emptyList() else requests.filter { it.state == PENDING }.map { request(it) }

private fun SpaceInviteResponse.request(person: SpaceInviteRequestResponse): SpaceRequest {
    val lost = readmissions.firstOrNull { it.userId == person.userId }
    val keys = lost ?: introduced.firstOrNull { it.userId == person.userId }
    return SpaceRequest(id, person, keys, readmission = lost != null)
}

/**
 * The device of whoever was let in already showed its keys. From then on they may hold a key of the space, so if the
 * invitation ends without them that account stays out for good; before that it can be invited again.
 */
internal val SpaceInviteResponse.approvedIntroduced: Boolean
    get() = approved?.let { person -> introduced.any { it.userId == person.userId } } == true

/** Whose emojis are on screen. */
sealed interface CompareSubject {
    val name: String

    data class Member(val userId: Long, override val name: String) : CompareSubject

    data class Asker(val request: SpaceRequest) : CompareSubject {
        override val name: String get() = request.person.name
    }
}

/** The one question open over Personas. It lives in the view model, so a rotation neither loses nor repeats it. */
sealed interface PeopleDialog {
    /** [changed]: the emojis are no longer these, so no answer about them counts. [mismatch]: what to do now. */
    data class Compare(
        val subject: CompareSubject,
        val emojis: List<String>,
        val changed: Boolean = false,
        val mismatch: Boolean = false
    ) : PeopleDialog

    data class Remove(val userId: Long, val name: String) : PeopleDialog

    data object Edit : PeopleDialog

    data object Leave : PeopleDialog

    /**
     * Leaving loses [uploads] files and [changes] changes that only this phone has. [more]: they grew since the person
     * last saw them.
     */
    data class LeavePending(val uploads: Int, val changes: Int, val more: Boolean = false) : PeopleDialog {
        /** Whether what [problem] would lose now is no more than what this shows. */
        fun covers(problem: SpaceProblem): Boolean =
            problem.code == SpaceCodes.UPLOADS_PENDING && problem.uploads <= uploads && problem.changes <= changes
    }

    data object Delete : PeopleDialog

    /**
     * [damaged]: a key is missing, so repairing may take somebody out and lose something. [forecast] says whom, when
     * the engine knows.
     */
    data class Repair(val damaged: Boolean, val forecast: RepairForecast? = null) : PeopleDialog

    /**
     * The person let in with the invitation, if any. Cancelling shuts them out for good once they [introduced]
     * themselves, unless it is a [readmission].
     */
    data class CancelInvite(
        val inviteId: String,
        val userId: Long? = null,
        val name: String? = null,
        val readmission: Boolean = false,
        val introduced: Boolean = false
    ) : PeopleDialog {
        /** Whether [invite] is still what was asked about. */
        fun isAbout(invite: SpaceInviteResponse): Boolean =
            invite.id == inviteId && invite.approved?.userId == userId && invite.approvedIntroduced == introduced
    }

    data class Code(val inviteId: String) : PeopleDialog
}

/** Said once over the screen. */
sealed interface PeopleMessage {
    data class Verified(val name: String) : PeopleMessage

    data class Unverified(val name: String) : PeopleMessage

    data class Removed(val name: String) : PeopleMessage

    data class Rejected(val name: String) : PeopleMessage

    data class GrantCancelled(val name: String) : PeopleMessage

    data object InviteCancelled : PeopleMessage

    /** What was asked about is not the same any more, so nothing was done. */
    data object Changed : PeopleMessage

    data object NotifyFailed : PeopleMessage

    data class Failed(val problem: SpaceProblem) : PeopleMessage
}

enum class PeoplePhase {
    Loading,
    Ready,

    /** Nothing could be read yet. */
    Failed,

    /** The space ended here. */
    Gone,

    /** The person left or deleted it: the screen closes. */
    Finished
}

/** Why an answer to somebody's request did not go through, shown in that person's card. */
data class RequestProblem(val userId: Long, val problem: SpaceProblem)

data class SpacePeopleState(
    val phase: PeoplePhase = PeoplePhase.Loading,
    val space: SpaceResponse? = null,
    val members: List<SpaceMemberResponse> = emptyList(),
    val invites: List<SpaceInviteResponse> = emptyList(),
    val photos: Map<Long, ByteArray> = emptyMap(),
    val dialog: PeopleDialog? = null,
    /** An answer is on its way: nothing else can be asked. */
    val busy: Boolean = false,
    /** Of [dialog], or of the page in [PeoplePhase.Failed]. */
    val problem: SpaceProblem? = null,
    val requestProblem: RequestProblem? = null,
    /** What the person said about the emojis of each request, bound to the key they belong to ([ComparedEmojis]). */
    val compared: Map<RequestKey, Boolean> = emptyMap(),
    /** Some answer said that a key is missing, whatever the list says. */
    val damaged: Boolean = false,
    val message: PeopleMessage? = null
) {
    val owner: Boolean get() = space?.isOwner == true
    val requests: List<SpaceRequest> get() = invites.flatMap { it.pending() }

    /** The space needs `Reparar acceso`. */
    val needsRepair: Boolean get() = damaged || space?.error?.code == SpaceCodes.KEYS_MISSING

    /** What `Reparar acceso` means now. */
    val repairQuestion: PeopleDialog.Repair
        get() = PeopleDialog.Repair(needsRepair, space?.repairForecast.takeIf { needsRepair })

    /** The emojis of [request] were compared, and it comes with another key since. */
    fun hasNewKey(request: SpaceRequest): Boolean = request.key !in compared &&
        compared.keys.any { it.inviteId == request.inviteId && it.userId == request.person.userId }

    /** Somebody already in the space who is being let in again: ending that never shuts them out. */
    fun isReadmission(invite: SpaceInviteResponse): Boolean {
        val userId = invite.approved?.userId ?: return false
        return invite.readmissions.any { it.userId == userId } || members.any { it.userId == userId }
    }

    /** The emojis [subject] has now; null when there is nothing left to compare. */
    internal fun emojisOf(subject: CompareSubject): List<String>? = when (subject) {
        is CompareSubject.Member -> members.firstOrNull { it.userId == subject.userId }?.safetyEmojis
        is CompareSubject.Asker -> requestOf(subject.request)?.emojis
    }?.ifEmpty { null }

    /** [request] as it is now: same person and invitation, maybe with another key. */
    internal fun requestOf(request: SpaceRequest): SpaceRequest? =
        requests.firstOrNull { it.inviteId == request.inviteId && it.person.userId == request.person.userId }
}
