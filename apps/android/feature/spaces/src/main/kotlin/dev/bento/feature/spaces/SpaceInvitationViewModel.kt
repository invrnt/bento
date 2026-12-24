package dev.bento.feature.spaces

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import dagger.hilt.android.lifecycle.HiltViewModel
import dev.bento.api.SpaceError
import dev.bento.api.generated.SpaceJoinPreviewResponse
import dev.bento.api.generated.SpaceJoinResponse
import dev.bento.data.Invalidations
import dev.bento.data.SpacesRepository
import dev.bento.data.SpacesState
import dev.bento.data.Topic
import dev.bento.data.hasEnded
import dev.bento.data.isPending
import dev.bento.trust.VaultRepository
import javax.inject.Inject
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

/** What Bento needs from the person before they can ask to join. */
enum class InvitationSetup {
    /** This phone has never been connected to Telegram, or works without it. */
    Connect,

    /** The Telegram session was lost. */
    Reconnect,

    /** Connected, but this phone cannot open the person's Bento yet. */
    Unlock
}

/** Why the invitation cannot be used, from its preview or from the refusal of `Pedir entrar`. */
sealed interface InvitationBlock {
    data object Already : InvitationBlock

    data object Expired : InvitationBlock

    /** Used or cancelled. */
    data object Used : InvitationBlock

    data object Own : InvitationBlock

    /** This Telegram account was in the space before. */
    data object Former : InvitationBlock

    data class Limit(val limit: Int) : InvitationBlock

    data class NeedsSetup(val setup: InvitationSetup) : InvitationBlock

    /** Bento is starting: it solves itself. */
    data object Preparing : InvitationBlock
}

sealed interface InvitationState {
    data object Loading : InvitationState

    /** The link is not an invitation this version understands: the page asks for it again. */
    data object Invalid : InvitationState

    data class Failed(val problem: SpaceProblem) : InvitationState

    /** Shared spaces are off: the screen closes as if the link had not been opened. */
    data object Disabled : InvitationState

    data class Ready(
        val preview: SpaceJoinPreviewResponse,
        val block: InvitationBlock? = null,
        val asking: Boolean = false,
        val problem: SpaceProblem? = null
    ) : InvitationState

    /** The request was sent. [mounted]: the space is in the list, so it can be opened. */
    data class Following(
        val join: SpaceJoinResponse,
        val mounted: Boolean = false,
        val confirmCancel: Boolean = false,
        val busy: Boolean = false,
        val late: Boolean = false,
        val problem: SpaceProblem? = null
    ) : InvitationState
}

/**
 * An invitation, from reading it to being in the space. Asking to join is always the person's tap. The link carries the
 * invitation's secret: it stays in memory and is never logged.
 */
@HiltViewModel
class SpaceInvitationViewModel @Inject constructor(
    private val repository: SpacesRepository,
    private val vault: VaultRepository,
    private val invalidations: Invalidations
) : ViewModel() {
    private val _state = MutableStateFlow<InvitationState>(InvitationState.Loading)
    val state: StateFlow<InvitationState> = _state.asStateFlow()

    private var opened = false
    private var given: String? = null
    private var link: String? = null
    private var job: Job? = null

    init {
        viewModelScope.launch { invalidations.topics.collect { if (Topic.SPACES in it) look() } }
    }

    /** The link the screen was opened with. Coming back to the screen (a rotation) does not read it again. */
    fun open(link: String?) {
        if (opened && (link == given || link == this.link)) return
        opened = true
        given = link
        read(link)
    }

    /** `Ver invitación`: [text] may be the whole message the link came in. Its link, or null without a complete one. */
    fun paste(text: String): String? = findInvitation(text)?.also(::read)

    fun retry() = read(link)

    private fun read(link: String?) {
        this.link = link
        job?.cancel()
        if (link == null) {
            _state.value = InvitationState.Invalid
            return
        }
        _state.value = InvitationState.Loading
        job = viewModelScope.launch { _state.value = preview(link) }
    }

    private suspend fun preview(link: String): InvitationState =
        when (val result = trySpace { repository.previewJoin(link) }) {
            is SpaceResult.Ok -> {
                repository.refresh()
                underWay(result.value)?.let(::following)
                    ?: InvitationState.Ready(result.value, previewBlock(result.value))
            }

            is SpaceResult.Failed -> when (result.problem.code) {
                SpaceError.DISABLED -> InvitationState.Disabled
                SpaceCodes.INVITE_INVALID, SpaceCodes.INVALID -> InvitationState.Invalid
                else -> InvitationState.Failed(result.problem)
            }
        }

    /** The request already sent with this invitation. A join does not carry its link: the space may have had others. */
    private fun underWay(preview: SpaceJoinPreviewResponse): SpaceJoinResponse? =
        (repository.state.value as? SpacesState.Ready)?.pendingJoins?.firstOrNull {
            it.spaceId == preview.spaceId && it.expiresAt == preview.expiresAt
        }

    private fun following(join: SpaceJoinResponse) = InvitationState.Following(join, mounted = isMounted(join.spaceId))

    private fun isMounted(spaceId: String): Boolean =
        (repository.state.value as? SpacesState.Ready)?.find(spaceId)?.hasEnded == false

    private suspend fun previewBlock(preview: SpaceJoinPreviewResponse): InvitationBlock? = when {
        preview.alreadyMember -> InvitationBlock.Already
        preview.reason == "expired" -> InvitationBlock.Expired
        preview.reason == "former_member" -> InvitationBlock.Former
        preview.reason == "own_space" -> InvitationBlock.Own
        preview.reason == "limit" -> limit()
        preview.reason == "vault_not_ready" -> setup()
        else -> null
    }

    private suspend fun refusalBlock(problem: SpaceProblem): InvitationBlock? = when (problem.code) {
        SpaceCodes.ALREADY_MEMBER -> InvitationBlock.Already
        SpaceCodes.LIMIT -> limit()
        SpaceCodes.VAULT -> setup()
        "space_former_member" -> InvitationBlock.Former
        "space_invite_expired" -> InvitationBlock.Expired
        "space_invite_revoked", "space_invite_used" -> InvitationBlock.Used
        else -> null
    }

    private fun limit() = InvitationBlock.Limit((repository.state.value as? SpacesState.Ready)?.limit ?: LIMIT)

    /** `vault_not_ready` covers very different things: only some of them need the person. */
    private suspend fun setup(): InvitationBlock {
        val status = (trySpace { vault.status() } as? SpaceResult.Ok)?.value
        return when (status?.state) {
            "locked" -> InvitationBlock.NeedsSetup(InvitationSetup.Unlock)

            "no_vault", "local_only" -> InvitationBlock.NeedsSetup(InvitationSetup.Connect)

            "signed_out" -> InvitationBlock.NeedsSetup(
                if (status.reason == "session_closed") InvitationSetup.Reconnect else InvitationSetup.Connect
            )

            else -> InvitationBlock.Preparing
        }
    }

    /** `Pedir entrar`. After a lost answer the request is looked for before it is sent again. */
    fun ask() {
        val ready = _state.value as? InvitationState.Ready ?: return
        val link = link ?: return
        if (ready.asking || ready.block != null) return
        _state.value = ready.copy(asking = true, problem = null)
        job = viewModelScope.launch {
            _state.value = when (val result = trySpace { repository.join(link) }) {
                is SpaceResult.Ok -> following(result.value)

                is SpaceResult.Failed -> {
                    repository.refresh()
                    val sent = underWay(ready.preview)
                    val block = refusalBlock(result.problem)
                    when {
                        sent != null -> following(sent)
                        result.problem.code == SpaceCodes.INVITE_INVALID -> InvitationState.Invalid
                        block != null -> ready.copy(block = block)
                        else -> ready.copy(problem = result.problem)
                    }
                }
            }
        }
    }

    // After asking ------------------------------------------------------------------------------------------------

    /** While the page is on screen: events may be late or lost. */
    suspend fun follow() {
        while (true) {
            delay(LOOK_MS)
            look()
        }
    }

    /** Back on screen, maybe after connecting Telegram, unlocking or leaving another space. */
    suspend fun look() {
        when (val shown = _state.value) {
            is InvitationState.Following -> lookAtJoin(shown)

            is InvitationState.Ready -> if (shown.canChange) {
                val block = previewAgain() ?: return
                _state.update { now -> if (now == shown) block else now }
            }

            else -> Unit
        }
    }

    /** What is in the way is on this phone, so it may be gone the next time the invitation is read. */
    private val InvitationState.Ready.canChange: Boolean
        get() = block == InvitationBlock.Preparing || block is InvitationBlock.NeedsSetup ||
            block is InvitationBlock.Limit

    private suspend fun previewAgain(): InvitationState.Ready? {
        val link = link ?: return null
        val preview = (trySpace { repository.previewJoin(link) } as? SpaceResult.Ok)?.value ?: return null
        return InvitationState.Ready(preview, previewBlock(preview))
    }

    private suspend fun lookAtJoin(shown: InvitationState.Following) {
        val settled = !shown.join.isPending && (shown.mounted || shown.join.state != COMPLETED)
        if (shown.busy || settled) return
        when (val result = trySpace { repository.joinDetail(shown.join.id) }) {
            is SpaceResult.Ok -> {
                if (result.value.state in ARRIVED && !isMounted(shown.join.spaceId)) repository.refresh()
                update(shown.join.id) { it.copy(join = result.value, mounted = isMounted(result.value.spaceId)) }
            }

            is SpaceResult.Failed -> if (result.problem.code == SpaceCodes.NOT_FOUND) {
                update(shown.join.id) { it.copy(problem = result.problem, confirmCancel = false) }
            }
        }
    }

    /** Changes the page only while it still shows [joinId]. */
    private fun update(joinId: String, change: (InvitationState.Following) -> InvitationState.Following) =
        _state.update { if (it is InvitationState.Following && it.join.id == joinId) change(it) else it }

    fun askCancel(open: Boolean) {
        val shown = _state.value as? InvitationState.Following ?: return
        if (!shown.busy) update(shown.join.id) { it.copy(confirmCancel = open, problem = null) }
    }

    /**
     * `Cancelar solicitud`. When they were let in first, or the request does not exist any more, there is nothing left
     * to cancel: the page says so.
     */
    fun cancel() {
        val shown = _state.value as? InvitationState.Following ?: return
        if (shown.busy || !shown.confirmCancel) return
        val id = shown.join.id
        update(id) { it.copy(busy = true, problem = null) }
        viewModelScope.launch {
            when (val result = trySpace { repository.cancelJoin(id) }) {
                is SpaceResult.Ok -> update(id) { it.copy(join = result.value, busy = false, confirmCancel = false) }

                is SpaceResult.Failed -> {
                    val late = result.problem.code == SpaceCodes.ALREADY_MEMBER
                    val lost = result.problem.code == SpaceCodes.NOT_FOUND
                    update(id) {
                        it.copy(
                            busy = false,
                            late = late,
                            confirmCancel = !late && !lost,
                            problem = result.problem.takeUnless { late }
                        )
                    }
                    if (late) look()
                }
            }
        }
    }

    private companion object {
        const val LOOK_MS = 5_000L
        const val LIMIT = 4
        const val COMPLETED = "completed"
        val ARRIVED = setOf("bootstrapping", COMPLETED)
    }
}

/** The invitation link inside [text] (a whole pasted message), or null. What it says is the engine's to check. */
internal fun findInvitation(text: String): String? = invitationLink.find(text)?.value

private val invitationLink = Regex(
    """(?:bento://invite/?\?|https://[^\s/#?]+/(?:en/)?invite/?#)v=1&d=[A-Za-z0-9_-]{16,8000}"""
)
