package dev.bento.feature.spaces

import android.content.Context
import android.content.Intent
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import dev.bento.api.generated.SpaceInviteResponse
import dev.bento.designsystem.component.BentoAnnounce
import dev.bento.designsystem.component.BentoButton
import dev.bento.designsystem.component.BentoButtonVariant
import dev.bento.designsystem.component.Callout
import dev.bento.designsystem.component.CalloutTone
import dev.bento.designsystem.component.ErrorState
import dev.bento.designsystem.component.LoadingState
import dev.bento.designsystem.component.QrView
import dev.bento.designsystem.component.SettingsPage
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.strings.R as StringsR
import dev.bento.trust.SensitiveClipboard
import dev.bento.trust.TrustDates
import dev.bento.trust.toMatrix

data class InviteActions(
    val onCopy: (String) -> Unit = {},
    val onShare: (String) -> Unit = {},
    /** `Invitar a otra persona`, and `Reintentar` when it could not be made. */
    val onAnother: () -> Unit = {},
    val onDone: () -> Unit = {},
    val requests: RequestActions = RequestActions()
)

/** "Invita a alguien a Familia". When somebody asks to come in, their card takes the place of the code by itself. */
@Composable
internal fun SpaceInviteContent(
    step: InviteStep,
    people: SpacePeopleState,
    actions: InviteActions,
    onBack: () -> Unit,
    modifier: Modifier = Modifier
) {
    val space = people.space?.displayName() ?: stringResource(StringsR.string.spaces_unnamed)
    SettingsPage(stringResource(StringsR.string.spaces_invite_title, space), onBack, modifier) {
        when (step) {
            InviteStep.Preparing -> LoadingState(label = stringResource(StringsR.string.spaces_invite_preparing))

            is InviteStep.Failed ->
                ErrorState(step.problem.text(space), Modifier.padding(16.dp), onRetry = actions.onAnother)

            is InviteStep.Code -> InvitePadding { CodeStep(step.invite, space, actions) }

            // Drawn from Personas, which owns the answers; until it has read them there is nothing to tap.
            is InviteStep.Requests -> {
                val requests = people.requests.filter { it.inviteId == step.invite.id }
                if (requests.isEmpty()) LoadingState()
                requests.forEach { SpaceRequestCard(it, space, people, actions.requests) }
            }

            else -> InvitePadding { InviteResult(step, people, space, actions.copy(onDone = onBack)) }
        }
    }
}

@Composable
private fun InvitePadding(content: @Composable ColumnScope.() -> Unit) = Column(
    Modifier.fillMaxWidth().padding(horizontal = 16.dp),
    verticalArrangement = Arrangement.spacedBy(16.dp),
    content = content
)

@Composable
private fun ColumnScope.CodeStep(invite: SpaceInviteResponse, space: String, actions: InviteActions) {
    invite.qr?.let {
        QrView(
            it.toMatrix(),
            Modifier.align(Alignment.CenterHorizontally),
            stringResource(StringsR.string.spaces_invite_qr, space)
        )
    }
    (invite.webLink ?: invite.link)?.let { link ->
        BentoButton(
            stringResource(StringsR.string.spaces_invite_share),
            { actions.onShare(link) },
            Modifier.fillMaxWidth(),
            variant = BentoButtonVariant.Primary,
            leadingIcon = BentoIcons.Share2
        )
        BentoButton(
            stringResource(StringsR.string.spaces_invite_copy),
            { actions.onCopy(link) },
            Modifier.fillMaxWidth(),
            leadingIcon = BentoIcons.Copy
        )
    }
    InviteExpiry(invite)
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        BodyText(stringResource(StringsR.string.spaces_invite_step1))
        BodyText(stringResource(StringsR.string.spaces_invite_step2))
        BodyText(stringResource(StringsR.string.spaces_invite_step3))
    }
    BodyText(stringResource(StringsR.string.spaces_invite_sees, space))
}

@Composable
private fun InviteExpiry(invite: SpaceInviteResponse) {
    TrustDates.long(invite.expiresAt)?.let {
        CenteredText(stringResource(StringsR.string.spaces_invite_expires, it))
    }
}

/** The code alone, for `Ver código`. It scrolls so that a phone on its side does not shrink the code. */
@Composable
internal fun InviteCode(invite: SpaceInviteResponse, space: String) = Column(
    Modifier.fillMaxWidth().verticalScroll(rememberScrollState()),
    verticalArrangement = Arrangement.spacedBy(16.dp),
    horizontalAlignment = Alignment.CenterHorizontally
) {
    invite.qr?.let {
        QrView(it.toMatrix(), contentDescription = stringResource(StringsR.string.spaces_invite_qr, space))
    }
    InviteExpiry(invite)
}

/** After the answer: on their way, in, or not. */
@Composable
private fun InviteResult(step: InviteStep, people: SpacePeopleState, space: String, actions: InviteActions) {
    when (step) {
        is InviteStep.Granting -> {
            Callout(
                tone = CalloutTone.Info,
                title = stringResource(StringsR.string.spaces_granting, step.name),
                body = stringResource(StringsR.string.spaces_granting_body),
                announce = BentoAnnounce.Polite
            )
            GrantDeadline(step.invite, people.isReadmission(step.invite), space)
        }

        is InviteStep.Joined -> Callout(
            tone = CalloutTone.Success,
            body = if (step.readmission) {
                stringResource(StringsR.string.spaces_invite_readmitted, step.name, space)
            } else {
                stringResource(StringsR.string.spaces_invite_joined, step.name, space)
            },
            announce = BentoAnnounce.Polite
        )

        is InviteStep.NotJoined -> Callout(
            tone = CalloutTone.Warning,
            title = stringResource(StringsR.string.spaces_invite_not_joined, step.name),
            body = if (step.shutOut) {
                stringResource(StringsR.string.spaces_ban_not_joined, space, step.name)
            } else {
                stringResource(StringsR.string.spaces_ban_maybe_not_joined, space)
            },
            announce = BentoAnnounce.Assertive
        )

        is InviteStep.Ended -> EndCallout(step, space)

        else -> Unit
    }
    MainButton(stringResource(StringsR.string.spaces_done), actions.onDone)
    MainButton(
        stringResource(StringsR.string.spaces_invite_another),
        actions.onAnother,
        variant = BentoButtonVariant.Ghost
    )
}

@Composable
private fun EndCallout(step: InviteStep.Ended, space: String) {
    val quiet = step.end == InviteEnd.Closed || step.end == InviteEnd.KeysInUse
    Callout(
        tone = if (quiet) CalloutTone.Info else CalloutTone.Warning,
        title = when (step.end) {
            InviteEnd.SomebodyElse -> stringResource(StringsR.string.spaces_invite_other)
            InviteEnd.WithoutAccess -> stringResource(StringsR.string.spaces_invite_no_access, step.name)
            else -> stringResource(StringsR.string.spaces_invite_closed)
        },
        body = when (step.end) {
            InviteEnd.Closed -> stringResource(StringsR.string.spaces_invite_closed_body)
            InviteEnd.KeysChanged -> stringResource(StringsR.string.spaces_invite_keys_changed)
            InviteEnd.KeysInUse -> stringResource(StringsR.string.spaces_invite_keys_in_use, step.name, space)
            InviteEnd.MemberGone -> stringResource(StringsR.string.spaces_invite_member_gone, step.name, space)
            InviteEnd.SomebodyElse -> stringResource(StringsR.string.spaces_invite_other_body, step.name)
            InviteEnd.WithoutAccess -> stringResource(StringsR.string.spaces_invite_no_access_body, step.name, space)
        },
        announce = if (quiet) BentoAnnounce.Polite else BentoAnnounce.Assertive
    )
}

/** The link lets somebody ask to come in: the system keeps it out of previews and it does not stay in the clipboard. */
internal fun copyInvitation(context: Context, link: String): Boolean =
    SensitiveClipboard.copy(context, link, clearAfterMs = CLIP_MS)

/** The system share sheet with [text], which already carries the link. False when nothing can take it. */
internal fun shareInvitation(context: Context, text: String, title: String): Boolean {
    val send = Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, text)
    return runCatching {
        context.startActivity(Intent.createChooser(send, title).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
    }.isSuccess
}

private const val CLIP_MS = 5 * 60_000L
