package dev.bento.feature.spaces

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import dagger.hilt.android.lifecycle.HiltViewModel
import dev.bento.api.ApiException
import dev.bento.api.generated.SpaceMemberResponse
import dev.bento.api.generated.SpaceResponse
import dev.bento.data.ApiProblem
import dev.bento.data.Invalidations
import dev.bento.data.Outcome
import dev.bento.data.SpacesRepository
import dev.bento.data.SpacesState
import dev.bento.data.Topic
import dev.bento.data.hasEnded
import dev.bento.data.isOwner
import javax.inject.Inject
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

/**
 * The people of one space and everything done to them: requests, verifying, removing, invitations, repairing, leaving
 * and deleting. One action at a time; every answer is bound to what was on screen, never to what replaced it.
 */
@HiltViewModel
class SpacePeopleViewModel @Inject constructor(
    private val repository: SpacesRepository,
    private val invalidations: Invalidations,
    private val comparisons: ComparedEmojis
) : ViewModel() {
    private val _state = MutableStateFlow(SpacePeopleState(compared = comparisons.answers.value))
    val state: StateFlow<SpacePeopleState> = _state.asStateFlow()

    private var spaceId: String? = null
    private val loading = Mutex()
    private val askedPhotos = mutableSetOf<Long>()

    /** People whose removal was asked for here, to say it only once it is true. */
    private val removing = mutableMapOf<Long, String>()

    /** `Salir` or `Eliminar` went through: when the space goes away it is not news. */
    private var ending = false

    fun open(id: String) {
        if (spaceId != null) return
        spaceId = id
        viewModelScope.launch {
            launch { comparisons.answers.collect { answers -> _state.update { it.copy(compared = answers) } } }
            launch { invalidations.topics.collect { if (Topic.SPACES in it) load(id) } }
            load(id)
        }
    }

    fun refresh() {
        val id = spaceId ?: return
        viewModelScope.launch { load(id) }
    }

    // Reading -----------------------------------------------------------------------------------------------------

    private suspend fun load(id: String) = loading.withLock {
        val listed = repository.refresh()
        val ready = repository.state.value as? SpacesState.Ready
        val space = ready?.find(id)
        when {
            repository.state.value == SpacesState.Disabled -> gone(null)
            ready == null -> unreadable(SpaceProblem(ApiProblem.ENGINE))
            space == null || space.hasEnded -> gone(space)
            else -> loadPeople(space, stale = listed is Outcome.Err)
        }
    }

    private fun gone(space: SpaceResponse?) = _state.update {
        it.copy(
            phase = if (ending) PeoplePhase.Finished else PeoplePhase.Gone,
            space = space ?: it.space,
            dialog = null,
            invites = emptyList()
        )
    }

    /** Keeps what is on screen; without anything, the page offers to try again. */
    private fun unreadable(problem: SpaceProblem) = _state.update {
        if (it.phase == PeoplePhase.Ready) it else it.copy(phase = PeoplePhase.Failed, problem = problem)
    }

    /** Invitations before people: somebody who comes in meanwhile is seen as a member, never as nobody. */
    private suspend fun loadPeople(space: SpaceResponse, stale: Boolean) {
        val invites = if (space.isOwner) {
            trySpace { repository.invites(space.id) }
        } else {
            SpaceResult.Ok(emptyList())
        }
        val members = trySpace { repository.members(space.id) }
        if (members is SpaceResult.Failed) return unreadable(members.problem)
        if (invites is SpaceResult.Failed) return unreadable(invites.problem)
        val people = (members as SpaceResult.Ok).value
        _state.update {
            it.copy(
                phase = PeoplePhase.Ready,
                space = space,
                members = people,
                invites = (invites as SpaceResult.Ok).value,
                problem = if (it.phase == PeoplePhase.Ready) it.problem else null,
                damaged = it.damaged && !space.repairing
            ).reconciled()
        }
        if (!stale) announceRemovals(space, people)
        loadPhotos(space.id)
    }

    /**
     * What is asked on screen must still be about the same thing; when it is not, the question closes and says why.
     * With an answer on its way it stays: closing would look like cancelling it, and what changed may be that answer.
     */
    private fun SpacePeopleState.reconciled(): SpacePeopleState {
        val left = if (busy) dialog else dialog?.let { reconcile(it) }
        val changed = left == null && dialog != null && dialog !is PeopleDialog.Code
        return copy(
            requestProblem = requestProblem?.takeIf { problem -> requests.any { it.person.userId == problem.userId } },
            dialog = left,
            message = if (changed) PeopleMessage.Changed else message
        )
    }

    private fun SpacePeopleState.reconcile(open: PeopleDialog): PeopleDialog? = when (open) {
        is PeopleDialog.Compare -> reconcile(open)

        is PeopleDialog.Remove -> open.takeIf { members.any { it.userId == open.userId } }

        // Somebody was let in, or it ended, under the question: the old tap would mean something else.
        is PeopleDialog.CancelInvite -> open.takeIf { invites.any { open.isAbout(it) } }

        is PeopleDialog.Code -> open.takeIf { invites.any { it.id == open.inviteId && it.qr != null } }

        is PeopleDialog.Repair -> open.takeIf { !needsRepair || it == repairQuestion }

        else -> open
    }

    private fun SpacePeopleState.reconcile(open: PeopleDialog.Compare): PeopleDialog? {
        val now = emojisOf(open.subject) ?: return null
        val subject = open.subject
        val sameKey = subject !is CompareSubject.Asker || requestOf(subject.request)?.key == subject.request.key
        return if (sameKey && now == open.emojis) open else open.copy(changed = true)
    }

    /** "Carlos ya no está en Familia" is only true once nothing of the removal is left to do. */
    private fun announceRemovals(space: SpaceResponse, members: List<SpaceMemberResponse>) {
        val done = removing.filterKeys { id -> id !in space.pendingRemovals && members.none { it.userId == id } }
        done.forEach { (id, name) ->
            removing.remove(id)
            say(PeopleMessage.Removed(name))
        }
    }

    private fun loadPhotos(id: String) {
        val people = _state.value.members.map { it.userId } + _state.value.requests.map { it.person.userId }
        val missing = people.filter { askedPhotos.add(it) }
        if (missing.isEmpty()) return
        viewModelScope.launch {
            missing.forEach { userId ->
                val photo = (trySpace { repository.memberAvatar(id, userId) } as? SpaceResult.Ok)?.value
                if (photo != null) _state.update { it.copy(photos = it.photos + (userId to photo)) }
            }
        }
    }

    // Dialogs -----------------------------------------------------------------------------------------------------

    fun ask(dialog: PeopleDialog) {
        if (!_state.value.busy) _state.update { it.copy(dialog = dialog, problem = null) }
    }

    fun askRepair() = ask(_state.value.repairQuestion)

    /** Closing while the answer is on its way would look like cancelling it. */
    fun dismissDialog() {
        if (!_state.value.busy) _state.update { it.copy(dialog = null, problem = null) }
    }

    fun messageShown() = _state.update { it.copy(message = null) }

    private fun say(message: PeopleMessage) = _state.update { it.copy(message = message) }

    private fun close(message: PeopleMessage? = null) =
        _state.update { it.copy(dialog = null, problem = null, message = message ?: it.message) }

    /** Runs one action. [failed] gets what the engine refused; by default the open dialog says it. */
    private fun <T> act(
        block: suspend (String) -> T,
        failed: (SpaceProblem) -> Unit = { problem -> _state.update { it.copy(problem = problem) } },
        done: (T) -> Unit
    ) {
        val id = spaceId ?: return
        if (_state.value.busy) return
        _state.update { it.copy(busy = true, problem = null, requestProblem = null) }
        viewModelScope.launch {
            try {
                when (val result = trySpace { block(id) }) {
                    is SpaceResult.Ok -> done(result.value)

                    is SpaceResult.Failed -> {
                        if (result.problem.needsRepair) _state.update { it.copy(damaged = true) }
                        failed(result.problem)
                    }
                }
                load(id)
            } finally {
                _state.update { it.copy(busy = false) }
            }
        }
    }

    // Comparing emojis --------------------------------------------------------------------------------------------

    fun compare(subject: CompareSubject) {
        val emojis = _state.value.emojisOf(subject) ?: return
        ask(PeopleDialog.Compare(subject, emojis))
    }

    /** `Comparar otra vez`: with the emojis there are now. The last answer counts until there is another one. */
    fun compareAgain() {
        val open = _state.value.dialog as? PeopleDialog.Compare ?: return
        val subject = when (val before = open.subject) {
            is CompareSubject.Member -> before
            is CompareSubject.Asker -> _state.value.requestOf(before.request)?.let { CompareSubject.Asker(it) }
        }
        val emojis = subject?.let { _state.value.emojisOf(it) }
        if (subject == null || emojis == null) return dismissDialog()
        ask(PeopleDialog.Compare(subject, emojis))
    }

    /** `Coinciden` or `No coinciden`, about the emojis in the open dialog and no others. */
    fun answerComparison(same: Boolean) {
        val now = _state.value
        val open = now.dialog as? PeopleDialog.Compare ?: return
        if (open.changed || now.busy) return
        when (val subject = open.subject) {
            is CompareSubject.Asker -> {
                comparisons.answer(subject.request.key, same)
                _state.update {
                    it.copy(
                        compared = comparisons.answers.value,
                        dialog = if (same) null else open.copy(mismatch = true)
                    )
                }
            }

            is CompareSubject.Member ->
                if (same) verify(subject, open) else _state.update { it.copy(dialog = open.copy(mismatch = true)) }
        }
    }

    private fun verify(member: CompareSubject.Member, open: PeopleDialog.Compare) = act(
        block = { repository.verifyMember(it, member.userId, verified = true, safetyEmojis = open.emojis) },
        failed = { problem ->
            _state.update {
                if (problem.code == SpaceCodes.REQUEST_CHANGED) {
                    it.copy(dialog = open.copy(changed = true))
                } else {
                    it.copy(problem = problem)
                }
            }
        },
        done = { close(PeopleMessage.Verified(member.name)) }
    )

    fun unverify(member: SpaceMemberResponse) = act(
        block = { repository.verifyMember(it, member.userId, verified = false) },
        failed = { say(PeopleMessage.Failed(it)) },
        done = { say(PeopleMessage.Unverified(member.name)) }
    )

    // Requests ----------------------------------------------------------------------------------------------------

    /** `Admitir` / `Devolver acceso`, for the key [request] was drawn with. A key that changed since is refused. */
    fun approve(request: SpaceRequest) {
        val matched = _state.value.compared[request.key]
        val compareFirst = request.readmission || _state.value.hasNewKey(request)
        if (matched == false || (compareFirst && matched != true)) return
        act(
            block = { id ->
                repository.approve(id, request.inviteId, request.person, request.keys?.signPub, matched == true)
            },
            failed = { problem -> failedRequest(request, problem) },
            done = {}
        )
    }

    fun reject(request: SpaceRequest) = act(
        block = { repository.reject(it, request.inviteId, request.person.userId) },
        failed = { problem -> failedRequest(request, problem) },
        done = { say(PeopleMessage.Rejected(request.person.name)) }
    )

    private fun failedRequest(request: SpaceRequest, problem: SpaceProblem) =
        _state.update { it.copy(requestProblem = RequestProblem(request.person.userId, problem)) }

    // People and invitations --------------------------------------------------------------------------------------

    fun remove() {
        val open = _state.value.dialog as? PeopleDialog.Remove ?: return
        act(
            block = { repository.removeMember(it, open.userId) },
            done = {
                removing[open.userId] = open.name
                close()
            }
        )
    }

    /** Looks once more before cancelling: it means something else once somebody was let in or showed their keys. */
    fun cancelInvite() {
        val open = _state.value.dialog as? PeopleDialog.CancelInvite ?: return
        act(
            block = { id ->
                val same = repository.invites(id).any { open.isAbout(it) }
                if (same) repository.revokeInvite(id, open.inviteId)
                same
            },
            done = { cancelled ->
                val name = open.name
                close(
                    when {
                        !cancelled -> PeopleMessage.Changed
                        name != null && !open.readmission -> PeopleMessage.GrantCancelled(name)
                        else -> PeopleMessage.InviteCancelled
                    }
                )
            }
        )
    }

    // The space ---------------------------------------------------------------------------------------------------

    fun edit(name: String, color: String) {
        if (_state.value.dialog == PeopleDialog.Edit && isSpaceName(name)) {
            act(block = { repository.update(it, name = name.trim(), color = color) }, done = { close() })
        }
    }

    fun setNotify(on: Boolean) = act(
        block = { repository.update(it, notify = on) },
        failed = { say(PeopleMessage.NotifyFailed) },
        done = {}
    )

    /** A refusal may have changed what repairing means: then it is asked again with the right words. */
    fun repair() {
        val open = _state.value.dialog as? PeopleDialog.Repair ?: return
        if (open != _state.value.repairQuestion) return askRepair()
        act(
            block = { repository.repair(it) },
            done = {
                _state.update { it.copy(damaged = false) }
                close()
            }
        )
    }

    /** `Salir`; from "Hay cosas sin enviar", `Salir y descartarlo`. */
    fun leave() {
        val open = _state.value.dialog
        val shown = open as? PeopleDialog.LeavePending
        if (open != PeopleDialog.Leave && shown == null) return
        act(
            block = { leave(it, shown) },
            failed = { problem ->
                when (problem.code) {
                    SpaceCodes.NOT_FOUND -> ended()

                    SpaceCodes.UPLOADS_PENDING -> {
                        val pending = PeopleDialog.LeavePending(problem.uploads, problem.changes, more = shown != null)
                        _state.update { it.copy(dialog = pending) }
                    }

                    else -> _state.update { it.copy(problem = problem) }
                }
            },
            done = { ended() }
        )
    }

    /** Asks without discarding first, also the second time: only what was [shown] may be lost, not what came later. */
    private suspend fun leave(id: String, shown: PeopleDialog.LeavePending?) = try {
        repository.leave(id)
    } catch (error: ApiException) {
        if (shown?.covers(SpaceProblem.from(error)) != true) throw error
        repository.leave(id, discardPending = true)
    }

    fun delete(typed: String) {
        if (_state.value.dialog != PeopleDialog.Delete) return
        act(
            block = { repository.delete(it, typed.trim()) },
            failed = { problem ->
                if (problem.code == SpaceCodes.NOT_FOUND) ended() else _state.update { it.copy(problem = problem) }
            },
            done = { ended() }
        )
    }

    /** It may finish later: until the space goes away the page says so. */
    private fun ended() {
        ending = true
        close()
    }

    /** `Entendido` on a space that ended: takes it off the list, if it is still there, and closes. */
    fun dismissEnded() = act(
        block = { id ->
            if ((repository.state.value as? SpacesState.Ready)?.find(id) != null) repository.dismiss(id)
        },
        failed = { problem ->
            if (problem.code == SpaceCodes.NOT_FOUND) ended() else _state.update { it.copy(problem = problem) }
        },
        done = { ended() }
    )
}
