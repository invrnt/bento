package dev.bento.data

import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.flow

/** Codes of the notifications about shared spaces (contract §8) that have nothing left behind them. */
internal object SpaceNotices {
    private const val JOIN_REQUEST = "space_join_request"
    private const val REMOVED = "space_removed"
    private const val CLOSED = "space_closed"

    /** They only make sense while there is a space to open. */
    private val aboutOpenSpaces = setOf(
        "space_joined",
        "space_member_joined",
        "space_key_changed",
        "space_keys_unreadable",
        "space_bulk_trash"
    )
    private val all = aboutOpenSpaces + JOIN_REQUEST + REMOVED + CLOSED

    /**
     * What each state of [states] leaves without a reason: a request once it is answered, a space that ended once it is
     * dismissed, everything else once the spaces are gone. Only what stopped being true since the state before, so a
     * list read just before something happened does not take its notice down. The first state counts whole: the app may
     * have been closed meanwhile.
     */
    fun outdated(states: Flow<SpacesState>): Flow<Set<String>> = flow {
        var before = all
        states.collect { state ->
            if (state == SpacesState.Unknown) return@collect
            val now = current(state)
            val over = before - now
            before = now
            if (over.isNotEmpty()) emit(over)
        }
    }

    private fun current(state: SpacesState): Set<String> {
        val spaces = (state as? SpacesState.Ready)?.shared.orEmpty()
        val open = spaces.filterNot { it.hasEnded }
        return buildSet {
            if (open.isNotEmpty()) addAll(aboutOpenSpaces)
            if (open.any { it.pendingRequests > 0 }) add(JOIN_REQUEST)
            if (spaces.any { it.state == SpaceValues.REMOVED }) add(REMOVED)
            if (spaces.any { it.state == SpaceValues.CLOSED && !it.endedByMe }) add(CLOSED)
        }
    }
}
