package dev.bento.data

import dev.bento.api.ApiException
import dev.bento.api.BinaryEndpoints
import dev.bento.api.SpaceError
import dev.bento.api.SpaceErrors
import dev.bento.api.generated.BentoEndpoints
import dev.bento.api.generated.SpaceApproveRequest
import dev.bento.api.generated.SpaceCommentRequest
import dev.bento.api.generated.SpaceCreateRequest
import dev.bento.api.generated.SpaceDeleteRequest
import dev.bento.api.generated.SpaceEventAckItem
import dev.bento.api.generated.SpaceEventResponse
import dev.bento.api.generated.SpaceEventsAckRequest
import dev.bento.api.generated.SpaceInviteRequestResponse
import dev.bento.api.generated.SpaceInviteResponse
import dev.bento.api.generated.SpaceJoinPreviewResponse
import dev.bento.api.generated.SpaceJoinResponse
import dev.bento.api.generated.SpaceLeaveRequest
import dev.bento.api.generated.SpaceLikeRequest
import dev.bento.api.generated.SpaceLinkRequest
import dev.bento.api.generated.SpaceMemberRemovalResponse
import dev.bento.api.generated.SpaceMemberResponse
import dev.bento.api.generated.SpaceRejectRequest
import dev.bento.api.generated.SpaceResponse
import dev.bento.api.generated.SpaceSocialResponse
import dev.bento.api.generated.SpaceTransferRequest
import dev.bento.api.generated.SpaceTransferResponse
import dev.bento.api.generated.SpaceTransferStartResponse
import dev.bento.api.generated.SpaceUpdateRequest
import dev.bento.api.generated.SpaceVerifyRequest
import dev.bento.api.generated.SpacesResponse
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.launchIn
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.onEach
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

/** Values of `SpaceResponse.state`, `role` and `color`, and of a join's `state` (contract §4, §7). */
object SpaceValues {
    const val ACTIVE = "active"
    const val LEFT = "left"
    const val REMOVED = "removed"
    const val CLOSED = "closed"
    const val OWNER = "owner"
    const val COPY = "copy"
    const val MOVE = "move"
    const val SEEN = "seen"
    const val NOTIFIED = "notified"
    val COLORS = listOf("indigo", "shu", "green", "amber")

    /** Joins that are over: they no longer show as pending in the switcher. */
    val FINISHED_JOINS = setOf("completed", "rejected", "expired", "cancelled", "failed")
}

val SpaceResponse.isPersonal: Boolean get() = id == SpaceRef.PERSONAL_ID

/** The space can no longer be opened here; it stays in the list until the person dismisses it. */
val SpaceResponse.hasEnded: Boolean
    get() = state == SpaceValues.LEFT || state == SpaceValues.REMOVED || state == SpaceValues.CLOSED

/** The person left it or deleted it: nobody has to tell them. */
val SpaceResponse.endedByMe: Boolean
    get() = state == SpaceValues.LEFT || (state == SpaceValues.CLOSED && isOwner)

/** Still downloading its library to this device: `state` stays `active` meanwhile. */
val SpaceResponse.isBootstrapping: Boolean get() = bootstrap != null
val SpaceResponse.isOwner: Boolean get() = role == SpaceValues.OWNER
val SpaceResponse.ref: SpaceRef get() = SpaceRef(id, name, color)

/** The dot of the switcher: a request to let in, an error, or a space somebody else ended and was not dismissed. */
val SpaceResponse.needsAttention: Boolean
    get() = pendingRequests > 0 || error != null || (hasEnded && !endedByMe)
val SpaceJoinResponse.isPending: Boolean get() = state !in SpaceValues.FINISHED_JOINS

/** What `GET /spaces` and `GET /spaces/joins` say. */
sealed interface SpacesState {
    /** Not answered yet: nothing is offered unless it was on the last time. */
    data object Unknown : SpacesState

    /** `enabled: false`: the app looks and behaves as if shared spaces did not exist. */
    data object Disabled : SpacesState

    data class Ready(
        val spaces: List<SpaceResponse>,
        val limit: Int,
        val canCreate: Boolean,
        val joins: List<SpaceJoinResponse>
    ) : SpacesState {
        val shared: List<SpaceResponse> get() = spaces.filterNot { it.isPersonal }
        val pendingJoins: List<SpaceJoinResponse> get() = joins.filter { it.isPending }
        val attention: Boolean get() = shared.any { it.needsAttention }

        fun find(spaceId: String): SpaceResponse? = spaces.firstOrNull { it.id == spaceId }
    }
}

/** Something the person must be told about the space they were in. */
sealed interface SpaceNotice {
    val name: String?

    /** The space ended here; the app went back to Mi espacio. */
    data class Unavailable(override val name: String?) : SpaceNotice

    /** The space on screen cannot be used yet: [SpacesRepository.retryCurrent]. Goes away by itself once it can. */
    data class NotReady(override val name: String?) : SpaceNotice

    /** The space asked for could not be opened; the one on screen stays. */
    data class CannotOpen(override val name: String?) : SpaceNotice
}

/**
 * Shared spaces (api/shared-spaces-contract.md): the list that feeds the switcher, every `/spaces` operation, and the
 * one place that keeps [CurrentSpace] honest when a space ends or is not ready. Operations throw [ApiException] like
 * the other repositories (screens wrap them in [attempt]); `ApiProblem.code` carries the contract's error code.
 *
 * Nothing is asked until [refresh] is called once; after that the list follows [Topic.SPACES]. The flag is read when
 * the engine starts, inside this process, so after `enabled: false` nothing is asked again.
 */
class SpacesRepository(
    private val api: BentoEndpoints,
    private val current: CurrentSpace,
    private val invalidations: Invalidations,
    private val uiCache: UiCache,
    private val scope: CoroutineScope,
    private val spaceErrors: SpaceErrors = SpaceErrors(),
    /** Null in JVM tests: no member photos. */
    private val binary: BinaryEndpoints? = null
) {
    private val _state = MutableStateFlow<SpacesState>(SpacesState.Unknown)
    val state: StateFlow<SpacesState> = _state.asStateFlow()

    private val _visible = MutableStateFlow(current.enabled || !current.value.isPersonal)

    /** Whether any entry point to shared spaces is shown (the last known answer until the engine gives a new one). */
    val visible: StateFlow<Boolean> = _visible.asStateFlow()

    private val _notice = MutableStateFlow<SpaceNotice?>(null)
    val notice: StateFlow<SpaceNotice?> = _notice.asStateFlow()

    private val refreshing = Mutex()

    @Volatile private var started = false

    init {
        invalidations.topics.onEach { topics ->
            if (started && concerns(topics)) refresh()
        }.launchIn(scope)
        spaceErrors.errors.onEach(::onSpaceError).launchIn(scope)
        spaceErrors.recovered.onEach { if (it == current.value.id) clearNotReady() }.launchIn(scope)
        current.onChange { clearNotReady() }
        scope.launch {
            _notice.map { it is SpaceNotice.NotReady }.distinctUntilChanged().collectLatest { waiting ->
                if (waiting) keepTrying()
            }
        }
    }

    private fun concerns(topics: Set<Topic>): Boolean =
        Topic.SPACES in topics || (Topic.ACCOUNT in topics && syncing())

    /** The engine may not say when the keys arrive, so the list is read a few times more, each one further apart. */
    private suspend fun keepTrying() = RETRY_DELAYS_MS.forEach {
        delay(it)
        refresh()
    }

    /** Reads the list and the joins. An error keeps what is on screen; `enabled: false` hides every entry point. */
    suspend fun refresh(): Outcome<SpacesState> {
        started = true
        return refreshing.withLock { load() }
    }

    /** Whether an entry point from outside the app (an invitation link) may open. Only asks when nobody has yet. */
    suspend fun offered(): Boolean {
        started = true
        refreshing.withLock { if (_state.value == SpacesState.Unknown) load() }
        return _state.value != SpacesState.Disabled
    }

    private suspend fun load(): Outcome<SpacesState> =
        if (_state.value == SpacesState.Disabled) {
            Outcome.Ok(SpacesState.Disabled)
        } else {
            attempt {
                val list = api.listSpaces()
                if (list.enabled) accept(list, api.listSpaceJoins().items) else disable()
                _state.value
            }
        }

    private fun disable() {
        current.enabled = false
        _visible.value = false
        _notice.value = null
        _state.value = SpacesState.Disabled
        uiCache.retainSpaces(emptyList())
        current.reset()
    }

    private fun accept(list: SpacesResponse, joins: List<SpaceJoinResponse>) {
        val before = _state.value as? SpacesState.Ready
        val ready = SpacesState.Ready(list.items, list.limit.toInt(), list.canCreate, joins)
        current.enabled = true
        _visible.value = true
        _state.value = ready
        uiCache.retainSpaces(ready.shared.filterNot { it.hasEnded }.map { it.id })
        val shown = current.value
        if (shown.isPersonal) return
        val now = ready.find(shown.id)
        if (now == null || now.hasEnded) {
            leaveCurrent(now ?: before?.find(shown.id), shown.name)
            return
        }
        current.select(now.ref)
        if (!now.isUsable) return
        val waiting = _notice.value is SpaceNotice.NotReady
        // The banner stays until something about the space answers again.
        if (waiting) spaceErrors.watch(now.id)
        // Lists that failed or came back short while it was filling up.
        val filledUp = before != null && before.find(shown.id)?.isUsable != true
        if (waiting || filledUp) invalidations.invalidate(*LIBRARY)
    }

    private val SpaceResponse.isUsable: Boolean get() = state == SpaceValues.ACTIVE && !isBootstrapping

    /** True while the engine is filling a space or a join is under way: their progress moves with `sync` events. */
    private fun syncing(): Boolean = (_state.value as? SpacesState.Ready)?.let { ready ->
        ready.pendingJoins.isNotEmpty() || ready.shared.any { it.isBootstrapping }
    } ?: false

    private fun onSpaceError(error: SpaceError) {
        val shown = current.value
        if (error.code == SpaceError.NOT_READY) {
            // Without its space the error is left to the screen that asked.
            if (error.spaceId == shown.id && !shown.isPersonal) _notice.value = SpaceNotice.NotReady(shown.name)
            return
        }
        // A late answer about a space that is no longer on screen changes nothing.
        if (error.spaceId == shown.id && !shown.isPersonal) {
            leaveCurrent((_state.value as? SpacesState.Ready)?.find(shown.id), shown.name)
        }
        if (started) scope.launch { refresh() }
    }

    /** Back to Mi espacio, saying so unless the person is the one who left or deleted [space], here or elsewhere. */
    private fun leaveCurrent(space: SpaceResponse?, name: String?) {
        val mine = space != null && (space.endedByMe || space.leaving || space.deleting)
        if (!mine) _notice.value = SpaceNotice.Unavailable(space?.name ?: name)
        current.reset()
    }

    private fun clearNotReady() {
        spaceErrors.watch(null)
        if (_notice.value is SpaceNotice.NotReady) _notice.value = null
    }

    fun noticeShown() {
        _notice.value = null
    }

    /** `Reintentar` on [SpaceNotice.NotReady]: asks for the list and everything on screen again. */
    fun retryCurrent() {
        clearNotReady()
        invalidations.invalidate(*LIBRARY)
        scope.launch { refresh() }
    }

    /** Switches to [spaceId]; false, with a [SpaceNotice.CannotOpen], when it is not in the list or it ended. */
    fun select(spaceId: String): Boolean {
        if (spaceId == SpaceRef.PERSONAL_ID) {
            current.reset()
            return true
        }
        val space = (_state.value as? SpacesState.Ready)?.find(spaceId)
        if (space == null || space.hasEnded) {
            _notice.value = SpaceNotice.CannotOpen(space?.name)
            return false
        }
        current.select(space.ref)
        return true
    }

    /**
     * [select] from outside the app, which may have just started: the list is asked for a few times before saying that
     * [spaceId] could not be opened. False too, without a notice, when shared spaces are off.
     */
    suspend fun open(spaceId: String): Boolean {
        if (!offered()) return false
        for (wait in OPEN_DELAYS_MS) {
            if (_state.value != SpacesState.Unknown) break
            delay(wait)
            refresh()
        }
        // A list from before the space arrived.
        val ready = _state.value as? SpacesState.Ready
        if (ready != null && ready.find(spaceId) == null) refresh()
        return _state.value != SpacesState.Disabled && select(spaceId)
    }

    // Spaces ------------------------------------------------------------------------------------------------------

    /** The same [creationId] always answers with the same space, so asking again never makes a second one. */
    suspend fun create(name: String, color: String, creationId: String): SpaceResponse =
        api.createSpace(SpaceCreateRequest(color = color, creationId = creationId, name = name)).also { reload() }

    suspend fun detail(spaceId: String): SpaceResponse = api.spaceDetail(spaceId)

    /** Null leaves a field as it is. Name and color are the organizer's; `notify` is each person's. */
    suspend fun update(
        spaceId: String,
        name: String? = null,
        color: String? = null,
        notify: Boolean? = null
    ): SpaceResponse =
        api.updateSpace(spaceId, SpaceUpdateRequest(color = color, name = name, notify = notify)).also { reload() }

    /** `space_uploads_pending` (409) unless [discardPending]: this phone still holds something it has not sent. */
    suspend fun leave(spaceId: String, discardPending: Boolean = false) {
        api.leaveSpace(spaceId, SpaceLeaveRequest(discardPending = discardPending))
        ended(spaceId)
    }

    /** Deletes it for everybody; [confirmName] is what the person typed. */
    suspend fun delete(spaceId: String, confirmName: String) {
        api.deleteSpace(spaceId, SpaceDeleteRequest(confirmName = confirmName))
        ended(spaceId)
    }

    /** `Entendido`: takes an ended space off the list. */
    suspend fun dismiss(spaceId: String) {
        api.dismissSpace(spaceId)
        reload()
    }

    suspend fun repair(spaceId: String): SpaceResponse = api.repairSpace(spaceId).also { reload() }

    /** The person ended it here: back to Mi espacio without the "no longer available" notice. */
    private suspend fun ended(spaceId: String) {
        if (current.value.id == spaceId) current.reset()
        reload()
    }

    // People ------------------------------------------------------------------------------------------------------

    suspend fun members(spaceId: String, includeFormer: Boolean = false): List<SpaceMemberResponse> =
        api.listSpaceMembers(spaceId, includeFormer = includeFormer).items

    /** A member's Telegram photo (small JPEG), or null without one. */
    suspend fun memberAvatar(spaceId: String, userId: Long): ByteArray? = binary?.spaceMemberAvatar(spaceId, userId)

    suspend fun removeMember(spaceId: String, userId: Long): SpaceMemberRemovalResponse =
        api.removeSpaceMember(spaceId, userId.toString()).also { reload() }

    /** [safetyEmojis] are the ones the person compared, so a key that changed meanwhile is not marked verified. */
    suspend fun verifyMember(
        spaceId: String,
        userId: Long,
        verified: Boolean,
        safetyEmojis: List<String>? = null
    ): SpaceMemberResponse = api.verifySpaceMember(
        spaceId,
        userId.toString(),
        SpaceVerifyRequest(safetyEmojis = safetyEmojis, verified = verified)
    ).also { reload() }

    // Likes and comments ------------------------------------------------------------------------------------------

    /** Likes and comments of an item of the space; every change below answers the whole of it again. */
    suspend fun social(spaceId: String, assetId: String): SpaceSocialResponse = api.assetSocial(spaceId, assetId)

    suspend fun setLike(spaceId: String, assetId: String, liked: Boolean): SpaceSocialResponse =
        api.setLike(spaceId, assetId, SpaceLikeRequest(liked = liked))

    suspend fun addComment(spaceId: String, assetId: String, text: String): SpaceSocialResponse =
        api.addComment(spaceId, assetId, SpaceCommentRequest(text = text))

    /** Only its author edits a comment. */
    suspend fun editComment(spaceId: String, commentId: String, text: String): SpaceSocialResponse =
        api.editComment(spaceId, commentId, SpaceCommentRequest(text = text))

    /** Its author or the organizer deletes it. */
    suspend fun deleteComment(spaceId: String, commentId: String): SpaceSocialResponse =
        api.deleteComment(spaceId, commentId)

    // Invites -----------------------------------------------------------------------------------------------------

    suspend fun invites(spaceId: String): List<SpaceInviteResponse> = api.listSpaceInvites(spaceId).items

    /** One invitation in any state; `outcome` says how it ended. */
    suspend fun invite(spaceId: String, inviteId: String): SpaceInviteResponse = api.getSpaceInvite(spaceId, inviteId)

    suspend fun createInvite(spaceId: String): SpaceInviteResponse = api.createSpaceInvite(spaceId).also { reload() }

    suspend fun revokeInvite(spaceId: String, inviteId: String): SpaceInviteResponse =
        api.revokeSpaceInvite(spaceId, inviteId).also { reload() }

    /**
     * `Admitir`. A person coming back needs [signPub] and [emojisMatch] (`space_readmission_unconfirmed` otherwise),
     * after comparing the emojis of [SpaceInviteResponse.readmissions].
     */
    suspend fun approve(
        spaceId: String,
        inviteId: String,
        request: SpaceInviteRequestResponse,
        signPub: String? = null,
        emojisMatch: Boolean = false
    ): SpaceInviteResponse = api.approveSpaceRequest(
        spaceId,
        inviteId,
        SpaceApproveRequest(emojisMatch = emojisMatch, signPub = signPub, userId = request.userId)
    ).also { reload() }

    /** `No conozco a esta persona`. */
    suspend fun reject(spaceId: String, inviteId: String, userId: Long): SpaceInviteResponse =
        api.rejectSpaceRequest(spaceId, inviteId, SpaceRejectRequest(userId = userId)).also { reload() }

    // Joining -----------------------------------------------------------------------------------------------------

    /** What an invitation link opens. Reads only: it never asks to join. */
    suspend fun previewJoin(link: String): SpaceJoinPreviewResponse = api.previewSpaceJoin(SpaceLinkRequest(link))

    /** `Pedir entrar`. */
    suspend fun join(link: String): SpaceJoinResponse = api.startSpaceJoin(SpaceLinkRequest(link)).also { reload() }

    suspend fun joinDetail(joinId: String): SpaceJoinResponse = api.spaceJoinDetail(joinId)

    suspend fun cancelJoin(joinId: String): SpaceJoinResponse = api.cancelSpaceJoin(joinId).also { reload() }

    // News --------------------------------------------------------------------------------------------------------

    suspend fun events(spaceId: String, limit: Int = EVENTS): List<SpaceEventResponse> =
        api.listSpaceEvents(spaceId, limit = limit.toLong()).items

    /** Marks [events] as seen or notified exactly as they were read, so one that grew since stays unseen. */
    suspend fun ackEvents(
        spaceId: String,
        events: List<SpaceEventResponse>,
        mark: String = SpaceValues.SEEN
    ): List<SpaceEventResponse> = api.ackSpaceEvents(
        spaceId,
        SpaceEventsAckRequest(
            items = events.map { SpaceEventAckItem(count = it.count, id = it.id, lastAt = it.lastAt) },
            mark = mark
        )
    ).items

    // Copy and move between spaces --------------------------------------------------------------------------------

    /** Starts a copy or a move ([SpaceValues.COPY], [SpaceValues.MOVE]); it goes on in the engine. */
    suspend fun transfer(request: SpaceTransferRequest): SpaceTransferStartResponse =
        api.startSpaceTransfer(request).also { invalidations.invalidate(Topic.ACTIVITY) }

    suspend fun transfers(): List<SpaceTransferResponse> = api.listSpaceTransfers().items

    suspend fun transferDetail(transferId: String): SpaceTransferResponse = api.spaceTransferDetail(transferId)

    suspend fun cancelTransfer(transferId: String): SpaceTransferResponse =
        api.cancelSpaceTransfer(transferId).also { invalidations.invalidate(Topic.ACTIVITY) }

    suspend fun undoTransfer(transferId: String): SpaceTransferResponse =
        api.undoSpaceTransfer(transferId).also { invalidations.invalidate(Topic.ACTIVITY, *LIBRARY) }

    /** The operation worked; an error while reading the list again is not the operation's. */
    private suspend fun reload() {
        refresh()
    }

    companion object {
        /** Entries of the news strip read at once. */
        const val EVENTS = 50
        private val RETRY_DELAYS_MS = listOf(5_000L, 15_000L, 30_000L, 60_000L, 120_000L)

        /** Between tries of [open]: the engine may still be starting. */
        private val OPEN_DELAYS_MS = listOf(500L, 1_000L, 2_000L, 4_000L)
        private val LIBRARY = arrayOf(
            Topic.TIMELINE,
            Topic.TIMELINE_CONTENT,
            Topic.DRIVE,
            Topic.SEARCH,
            Topic.ALBUMS,
            Topic.TRASH
        )
    }
}
