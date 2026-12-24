package dev.bento.feature.spaces

import androidx.compose.runtime.Composable
import androidx.compose.ui.res.stringResource
import dev.bento.api.generated.SpaceJoinResponse
import dev.bento.strings.R as StringsR

/** Values of a join's `state` (contract §6). */
internal object JoinStates {
    const val WAITING = "waiting_approval"
    const val JOINING = "joining"
    const val BOOTSTRAPPING = "bootstrapping"
    const val COMPLETED = "completed"
    const val CANCELLED = "cancelled"
    const val REJECTED = "rejected"
    const val EXPIRED = "expired"
}

/** The organizer's name in the middle of a sentence, or words for whoever sent the invitation. */
@Composable
internal fun inviter(name: String?): String =
    name?.ifBlank { null } ?: stringResource(StringsR.string.spaces_join_inviter)

/** "Ana te invita a Familia". */
@Composable
internal fun invitationTitle(owner: String?, space: String): String {
    val organizer = owner?.ifBlank { null }
    return if (organizer == null) {
        stringResource(StringsR.string.spaces_join_title_unknown, space)
    } else {
        stringResource(StringsR.string.spaces_join_title, organizer, space)
    }
}

/** It ended without the space and the person did not cancel it. */
internal val SpaceJoinResponse.hasFailed: Boolean
    get() = state == JoinStates.REJECTED || state == JoinStates.EXPIRED || state == "failed"

/** Somebody who was in the space already: the organizer compares the emojis before giving the keys again. */
internal val SpaceJoinResponse.awaitsReadmission: Boolean
    get() = readmission && state == JoinStates.JOINING

/**
 * The emojis of a request and what they are for. Of somebody new the organizer has no keys to compare until they are
 * in; of somebody coming back they are what the organizer is waiting for.
 */
@Composable
internal fun JoinEmojis(join: SpaceJoinResponse) {
    if (join.safetyEmojis.isEmpty()) return
    val owner = inviter(join.owner.name)
    BodyText(
        if (join.readmission) {
            stringResource(StringsR.string.spaces_join_readmission_emojis, owner, join.space.name)
        } else {
            stringResource(StringsR.string.spaces_join_waiting_emojis, owner)
        }
    )
    SafetyEmojis(join.safetyEmojis)
}

/** One line about a request, for a list. A `joining` one is never "expired": the keys may take weeks. */
@Composable
internal fun SpaceJoinResponse.stateText(): String = when (state) {
    JoinStates.WAITING -> stringResource(StringsR.string.spaces_join_state_waiting)

    JoinStates.JOINING -> if (readmission) {
        stringResource(StringsR.string.spaces_join_readmission_title, inviter(owner.name))
    } else {
        stringResource(StringsR.string.spaces_join_state_joining)
    }

    JoinStates.BOOTSTRAPPING -> stringResource(StringsR.string.spaces_join_state_downloading)

    JoinStates.COMPLETED -> stringResource(StringsR.string.spaces_join_ready_title, space.name)

    JoinStates.CANCELLED -> stringResource(StringsR.string.spaces_join_cancelled)

    else -> failureText()
}

/** Why a request ended without the space, and what to do about it. */
@Composable
internal fun SpaceJoinResponse.failureText(): String {
    val owner = inviter(owner.name)
    return when (error?.code) {
        "space_access_lost" -> stringResource(StringsR.string.spaces_join_ended_lost, space.name, owner)
        "space_former_member" -> stringResource(StringsR.string.spaces_ban_join_former, owner)
        "space_grant_invalid" -> stringResource(StringsR.string.spaces_join_ended_unsafe, owner)
        "space_invite_stale" -> stringResource(StringsR.string.spaces_join_ended_stale, owner)
        "space_invite_expired" -> stringResource(StringsR.string.spaces_join_ended_expired, owner)
        "space_invite_revoked" -> stringResource(StringsR.string.spaces_join_ended_rejected, owner)
        else -> endedText(owner)
    }
}

@Composable
private fun SpaceJoinResponse.endedText(owner: String): String = stringResource(
    when (state) {
        JoinStates.EXPIRED -> StringsR.string.spaces_join_ended_expired
        JoinStates.REJECTED -> StringsR.string.spaces_join_ended_rejected
        else -> StringsR.string.spaces_join_ended_generic
    },
    owner
)

/**
 * The invitation ended. A new one normally works; it does not when this Bento had already answered after being let in,
 * and the engine does not say whether that happened.
 */
internal val SpaceJoinResponse.mayBeShutOut: Boolean
    get() = state == JoinStates.EXPIRED || state == JoinStates.REJECTED
