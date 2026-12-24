package dev.bento.feature.spaces

import androidx.compose.runtime.Composable
import androidx.compose.ui.res.stringResource
import dev.bento.api.generated.SpaceJoinResponse
import dev.bento.designsystem.component.BentoAnnounce
import dev.bento.designsystem.component.BentoButtonVariant
import dev.bento.designsystem.component.Callout
import dev.bento.designsystem.component.CalloutTone
import dev.bento.designsystem.component.SpaceLabel
import dev.bento.strings.R as StringsR
import dev.bento.trust.TrustDates

/** What the page of a request says. */
private enum class JoinStage {
    Inside,

    /** The request does not exist any more. */
    Lost,
    Failed,
    Waiting,

    /** Already in the space: the organizer compares the emojis before giving the keys again. */
    Readmission,
    Cancelled,
    Arriving
}

private val InvitationState.Following.stage: JoinStage
    get() = when {
        join.state == JoinStates.COMPLETED -> JoinStage.Inside

        // Being in the list proves nothing by itself: somebody coming back was already there.
        join.state == JoinStates.BOOTSTRAPPING && mounted -> JoinStage.Inside

        problem?.code == SpaceCodes.NOT_FOUND -> JoinStage.Lost

        join.hasFailed -> JoinStage.Failed

        join.state == JoinStates.WAITING -> JoinStage.Waiting

        join.awaitsReadmission -> JoinStage.Readmission

        join.state == JoinStates.CANCELLED -> JoinStage.Cancelled

        else -> JoinStage.Arriving
    }

/** The page after `Pedir entrar`: waiting, being let in, inside, or why not. */
@Composable
internal fun FollowedJoin(state: InvitationState.Following, actions: InvitationActions) {
    val join = state.join
    val stage = state.stage
    InvitationPage(join.title(stage), SpaceLabel(join.spaceId, join.space.name, join.space.color)) {
        when (stage) {
            JoinStage.Inside -> Inside(state, actions)
            JoinStage.Lost -> Ended(actions, stringResource(StringsR.string.spaces_join_ended_gone))
            JoinStage.Failed -> Ended(actions, join.failureText(), shutOut = join.mayBeShutOut)
            JoinStage.Waiting -> Waiting(join, actions)
            JoinStage.Readmission -> Readmission(join, actions)
            JoinStage.Cancelled -> Cancelled(actions)
            JoinStage.Arriving -> Arriving(state, actions)
        }
    }
}

@Composable
private fun SpaceJoinResponse.title(stage: JoinStage): String = when (stage) {
    JoinStage.Inside -> stringResource(StringsR.string.spaces_join_ready_title, space.name)
    JoinStage.Lost, JoinStage.Failed -> stringResource(StringsR.string.spaces_join_ended_title, space.name)
    JoinStage.Waiting -> stringResource(StringsR.string.spaces_join_waiting_title, space.name)
    JoinStage.Readmission -> stringResource(StringsR.string.spaces_join_readmission_title, inviter(owner.name))
    JoinStage.Cancelled -> invitationTitle(owner.name, space.name)
    JoinStage.Arriving -> stringResource(StringsR.string.spaces_join_joining_title, space.name)
}

@Composable
private fun Waiting(join: SpaceJoinResponse, actions: InvitationActions) {
    CenteredText(stringResource(StringsR.string.spaces_join_waiting_body, inviter(join.owner.name)))
    JoinEmojis(join)
    TrustDates.long(join.expiresAt)?.let {
        CenteredText(stringResource(StringsR.string.spaces_join_waiting_until, it))
    }
    CloseButton(actions, BentoButtonVariant.Primary)
    MainButton(
        stringResource(StringsR.string.spaces_join_cancel),
        { actions.onAskCancel(true) },
        variant = BentoButtonVariant.Ghost
    )
}

/** Nobody has to let them in again, and it cannot be cancelled: all that is left is comparing. */
@Composable
private fun Readmission(join: SpaceJoinResponse, actions: InvitationActions) {
    JoinEmojis(join)
    CloseButton(actions, BentoButtonVariant.Primary)
}

/** Let in, and the keys are on their way. There is no date to show: this has no deadline a person can act on. */
@Composable
private fun Arriving(state: InvitationState.Following, actions: InvitationActions) {
    if (state.late) {
        Callout(
            tone = CalloutTone.Info,
            body = stringResource(StringsR.string.spaces_join_cancel_late, state.join.space.name),
            announce = BentoAnnounce.Assertive
        )
    }
    CenteredText(stringResource(StringsR.string.spaces_join_joining_body, inviter(state.join.owner.name)))
    CloseButton(actions, BentoButtonVariant.Primary)
}

@Composable
private fun Inside(state: InvitationState.Following, actions: InvitationActions) {
    CenteredText(stringResource(StringsR.string.spaces_join_downloading_body))
    if (state.mounted) {
        MainButton(
            stringResource(StringsR.string.spaces_join_open, state.join.space.name),
            { actions.onOpenSpace(state.join.spaceId) }
        )
    }
    CloseButton(actions, BentoButtonVariant.Ghost)
}

@Composable
private fun Ended(actions: InvitationActions, text: String, shutOut: Boolean = false) {
    Callout(tone = CalloutTone.Warning, body = text, announce = BentoAnnounce.Assertive)
    if (shutOut) BodyText(stringResource(StringsR.string.spaces_ban_join_ended))
    CloseButton(actions, BentoButtonVariant.Primary)
}

@Composable
private fun Cancelled(actions: InvitationActions) {
    Callout(
        tone = CalloutTone.Info,
        body = stringResource(StringsR.string.spaces_join_cancelled),
        announce = BentoAnnounce.Polite
    )
    CloseButton(actions, BentoButtonVariant.Primary)
    MainButton(
        stringResource(StringsR.string.spaces_join_ask_again),
        actions.onRetry,
        variant = BentoButtonVariant.Ghost
    )
}

@Composable
private fun CloseButton(actions: InvitationActions, variant: BentoButtonVariant) =
    MainButton(stringResource(StringsR.string.spaces_join_close), actions.onDecline, variant = variant)

@Composable
internal fun CancelJoinDialog(state: InvitationState.Following, actions: InvitationActions) = CancelJoinDialog(
    space = state.join.space.name,
    busy = state.busy,
    problem = state.problem,
    onConfirm = actions.onCancel,
    onDismiss = { actions.onAskCancel(false) }
)

@Composable
internal fun CancelJoinDialog(
    space: String,
    busy: Boolean,
    problem: SpaceProblem?,
    onConfirm: () -> Unit,
    onDismiss: () -> Unit
) = SpaceQuestion(
    title = stringResource(StringsR.string.spaces_join_cancel_title),
    confirm = SpaceQuestionAction(
        stringResource(StringsR.string.spaces_join_cancel),
        danger = true,
        onClick = onConfirm
    ),
    onDismiss = onDismiss,
    busy = busy,
    problem = problem?.text(space),
    dismissLabel = stringResource(StringsR.string.spaces_join_cancel_keep)
) {
    DialogText(stringResource(StringsR.string.spaces_join_cancel_body, space))
}
