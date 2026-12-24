package dev.bento.feature.spaces

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import dev.bento.designsystem.component.BentoAnnounce
import dev.bento.designsystem.component.BentoButton
import dev.bento.designsystem.component.BentoButtonVariant
import dev.bento.designsystem.component.Callout
import dev.bento.designsystem.component.CalloutTone
import dev.bento.designsystem.theme.BentoShapes
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR

/** What the cards of people who ask to come in do. */
data class RequestActions(
    val onApprove: (SpaceRequest) -> Unit = {},
    val onReject: (SpaceRequest) -> Unit = {},
    val onCompare: (CompareSubject) -> Unit = {}
)

/** "Carlos Ruiz quiere entrar a Familia", or a member who asks for their access back. */
@Composable
internal fun SpaceRequestCard(
    request: SpaceRequest,
    space: String,
    state: SpacePeopleState,
    actions: RequestActions,
    modifier: Modifier = Modifier
) {
    val name = request.person.name
    val matched = state.compared[request.key]
    Column(
        modifier
            .padding(horizontal = 16.dp)
            .fillMaxWidth()
            .background(BentoTheme.colors.raised, BentoShapes.lg)
            .padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp)
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(14.dp), verticalAlignment = Alignment.CenterVertically) {
            PersonPhoto(name, state.photos[request.person.userId])
            Column(Modifier.weight(1f)) {
                Text(
                    if (request.readmission) {
                        stringResource(StringsR.string.spaces_readmit_title, name)
                    } else {
                        stringResource(StringsR.string.spaces_request_title, name, space)
                    },
                    Modifier.semantics { heading() },
                    color = BentoTheme.colors.ink,
                    style = BentoTheme.typography.bodyStrong
                )
                request.person.username?.ifBlank { null }?.let {
                    Text("@$it", color = BentoTheme.colors.inkMuted, style = BentoTheme.typography.metadata)
                }
            }
        }
        RequestContext(request, space, matched)
        if (state.hasNewKey(request)) {
            Callout(
                tone = CalloutTone.Warning,
                body = stringResource(StringsR.string.spaces_request_new_key, name),
                announce = BentoAnnounce.Assertive
            )
        }
        state.requestProblem?.takeIf { it.userId == request.person.userId }?.let {
            Callout(tone = CalloutTone.Danger, body = it.problem.text(space), announce = BentoAnnounce.Assertive)
        }
        RequestButtons(request, matched, state, actions)
    }
}

/** Who they are for the organizer, and what they said about the emojis. */
@Composable
private fun RequestContext(request: SpaceRequest, space: String, matched: Boolean?) {
    val name = request.person.name
    when {
        matched == false -> Callout(
            tone = CalloutTone.Danger,
            title = stringResource(StringsR.string.spaces_mismatch_title),
            body = if (request.readmission) {
                stringResource(StringsR.string.spaces_ban_mismatch_readmit, name, space)
            } else {
                stringResource(StringsR.string.spaces_ban_mismatch_request, space)
            }
        )

        // Whether a member coming back is a contact is not known, and it would not matter.
        request.readmission -> BodyText(stringResource(StringsR.string.spaces_readmit_body, space, name))

        request.person.isContact == true ->
            Callout(tone = CalloutTone.Success, body = stringResource(StringsR.string.spaces_request_contact))

        request.person.isContact == false ->
            Callout(tone = CalloutTone.Warning, body = stringResource(StringsR.string.spaces_request_stranger))

        else -> Callout(tone = CalloutTone.Warning, body = stringResource(StringsR.string.spaces_request_unknown))
    }
    if (matched == true) {
        Callout(tone = CalloutTone.Success, body = stringResource(StringsR.string.spaces_request_matched))
    }
}

/**
 * One main action: let them in, or, for somebody coming back or whose key changed, compare first. After "No coinciden"
 * there is no way to let them in without comparing again.
 */
@Composable
private fun RequestButtons(
    request: SpaceRequest,
    matched: Boolean?,
    state: SpacePeopleState,
    actions: RequestActions
) {
    val enabled = !state.busy
    val canCompare = request.emojis.isNotEmpty()
    val newKey = state.hasNewKey(request)
    val compareFirst = matched == null && (request.readmission || newKey)
    if (matched != false && !compareFirst) {
        BentoButton(
            stringResource(
                if (request.readmission) StringsR.string.spaces_readmit_admit else StringsR.string.spaces_request_admit
            ),
            { actions.onApprove(request) },
            Modifier.fillMaxWidth(),
            variant = BentoButtonVariant.Primary,
            enabled = enabled
        )
    }
    if (canCompare && matched != true) {
        BentoButton(
            stringResource(
                when {
                    matched == false || newKey -> StringsR.string.spaces_compare_again
                    request.readmission -> StringsR.string.spaces_readmit_compare
                    else -> StringsR.string.spaces_request_compare
                }
            ),
            { actions.onCompare(CompareSubject.Asker(request)) },
            Modifier.fillMaxWidth(),
            variant = if (compareFirst) BentoButtonVariant.Primary else BentoButtonVariant.Secondary,
            enabled = enabled
        )
    }
    BentoButton(
        stringResource(
            if (request.readmission) StringsR.string.spaces_readmit_reject else StringsR.string.spaces_request_reject
        ),
        { actions.onReject(request) },
        Modifier.fillMaxWidth(),
        variant = BentoButtonVariant.Ghost,
        enabled = enabled
    )
}
