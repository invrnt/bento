package dev.bento.feature.spaces

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.repeatOnLifecycle
import dev.bento.api.generated.SpaceJoinPreviewResponse
import dev.bento.designsystem.component.BentoAnnounce
import dev.bento.designsystem.component.BentoButton
import dev.bento.designsystem.component.BentoButtonVariant
import dev.bento.designsystem.component.BentoTextField
import dev.bento.designsystem.component.Callout
import dev.bento.designsystem.component.CalloutTone
import dev.bento.designsystem.component.ErrorState
import dev.bento.designsystem.component.LoadingState
import dev.bento.designsystem.component.SettingsPage
import dev.bento.designsystem.component.SpaceLabel
import dev.bento.designsystem.component.SpaceTile
import dev.bento.designsystem.format.pluralCountResource
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR
import dev.bento.trust.SecureWindow
import dev.bento.trust.TrustDates

/** What the invitation page can do; the shell decides where the ones that leave it lead. */
data class InvitationActions(
    /** First run is under way: back to it. The shell brings the invitation back at the end. */
    val onContinueSetup: () -> Unit = {},
    /** `Ahora no`, or nothing left to do here: forgets the invitation. */
    val onDecline: () -> Unit = {},
    val onSetUp: (InvitationSetup) -> Unit = {},
    val onOpenSpace: (spaceId: String) -> Unit = {},
    /** The spaces and requests that take up the person's places. */
    val onSpaces: () -> Unit = {},
    /** A pasted message had this link. It is as secret as the one that opens the page: keep it in memory only. */
    val onLink: (String) -> Unit = {},
    val onRetry: () -> Unit = {},
    val onPaste: (String) -> Boolean = { false },
    val onAsk: () -> Unit = {},
    val onAskCancel: (open: Boolean) -> Unit = {},
    val onCancel: () -> Unit = {}
)

/** What an invitation link opens: "Ana te invita a Familia". A null [link] is malformed. */
@Composable
fun SpaceInvitationScreen(
    link: String?,
    inSetup: Boolean,
    actions: InvitationActions,
    modifier: Modifier = Modifier,
    viewModel: SpaceInvitationViewModel = hiltViewModel()
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    LaunchedEffect(viewModel, link) { viewModel.open(link) }
    LaunchedEffect(viewModel, lifecycle) {
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            viewModel.look()
            viewModel.follow()
        }
    }
    LaunchedEffect(state) { if (state == InvitationState.Disabled) actions.onDecline() }
    // The field where the link is pasted shows it.
    if (state == InvitationState.Invalid) SecureWindow()
    SpaceInvitationContent(
        state,
        inSetup,
        actions.copy(
            onRetry = viewModel::retry,
            onPaste = { text -> viewModel.paste(text)?.also(actions.onLink) != null },
            onAsk = viewModel::ask,
            onAskCancel = viewModel::askCancel,
            onCancel = viewModel::cancel
        ),
        modifier
    )
}

@Composable
internal fun SpaceInvitationContent(
    state: InvitationState,
    inSetup: Boolean,
    actions: InvitationActions,
    modifier: Modifier = Modifier
) {
    SettingsPage(
        stringResource(StringsR.string.spaces_join_title_generic),
        onBack = if (inSetup) actions.onContinueSetup else actions.onDecline,
        modifier = modifier
    ) {
        when (state) {
            InvitationState.Loading -> LoadingState(label = stringResource(StringsR.string.spaces_join_loading))

            InvitationState.Disabled -> Unit

            is InvitationState.Failed ->
                ErrorState(state.problem.text(""), Modifier.padding(16.dp), onRetry = actions.onRetry)

            InvitationState.Invalid -> PasteInvitation(actions)

            is InvitationState.Ready -> InvitationCard(state, inSetup, actions)

            is InvitationState.Following -> FollowedJoin(state, actions)
        }
    }
    if (state is InvitationState.Following && state.confirmCancel) CancelJoinDialog(state, actions)
}

/** Space tile, headline and what is below it. */
@Composable
internal fun InvitationPage(
    title: String,
    space: SpaceLabel?,
    content: @Composable ColumnScope.() -> Unit
) = Column(
    Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp),
    verticalArrangement = Arrangement.spacedBy(16.dp)
) {
    if (space != null) SpaceTile(space, Modifier.align(Alignment.CenterHorizontally), size = 72.dp)
    Text(
        title,
        Modifier.fillMaxWidth().semantics { heading() },
        color = BentoTheme.colors.ink,
        style = BentoTheme.typography.sectionTitle,
        textAlign = TextAlign.Center
    )
    content()
}

@Composable
internal fun CenteredText(text: String) =
    BodyText(text, Modifier.fillMaxWidth(), textAlign = TextAlign.Center)

@Composable
internal fun MainButton(
    text: String,
    onClick: () -> Unit,
    loading: Boolean = false,
    variant: BentoButtonVariant = BentoButtonVariant.Primary
) = BentoButton(text, onClick, Modifier.fillMaxWidth(), variant = variant, loading = loading)

/** The field takes the whole message: nobody should have to cut the link out of it. */
@Composable
private fun PasteInvitation(actions: InvitationActions) {
    // Not saved: the text carries the invitation's secret.
    val field = remember { TextFieldState() }
    var failed by remember { mutableStateOf(false) }
    val submit = { failed = !actions.onPaste(field.text.toString()) }
    Column(Modifier.padding(horizontal = 16.dp), verticalArrangement = Arrangement.spacedBy(16.dp)) {
        Callout(tone = CalloutTone.Warning, body = stringResource(StringsR.string.spaces_join_invalid))
        BentoTextField(
            field,
            stringResource(StringsR.string.spaces_join_paste),
            hint = stringResource(StringsR.string.spaces_join_paste_hint),
            error = if (failed) stringResource(StringsR.string.spaces_join_paste_error) else null,
            onKeyboardAction = { submit() }
        )
        MainButton(stringResource(StringsR.string.spaces_join_paste_submit), submit)
        MainButton(
            stringResource(StringsR.string.spaces_join_not_now),
            actions.onDecline,
            variant = BentoButtonVariant.Ghost
        )
    }
}

@Composable
private fun InvitationCard(state: InvitationState.Ready, inSetup: Boolean, actions: InvitationActions) {
    val preview = state.preview
    // Unlocking is all this phone needs: Bento is set up already.
    val locked = state.block == InvitationBlock.NeedsSetup(InvitationSetup.Unlock)
    val open = state.block.isOpen
    InvitationPage(
        state.title(),
        SpaceLabel("", preview.space.name, preview.space.color)
    ) {
        if (open) {
            CenteredText(stringResource(StringsR.string.spaces_join_body))
            CenteredText(stringResource(StringsR.string.spaces_join_private))
        }
        when {
            open && inSetup && !locked ->
                Callout(tone = CalloutTone.Info, body = stringResource(StringsR.string.spaces_join_setup))

            state.block != null -> BlockCallout(state.block, preview)

            else -> Offer(state)
        }
        InvitationButtons(state, inSetup, locked, actions)
    }
}

/** Who invites, or what became of the invitation. */
@Composable
private fun InvitationState.Ready.title(): String {
    val space = preview.space.name
    return when (block) {
        InvitationBlock.Own -> stringResource(StringsR.string.spaces_join_own_title, space)
        InvitationBlock.Expired -> stringResource(StringsR.string.spaces_join_expired_title, space)
        InvitationBlock.Used -> stringResource(StringsR.string.spaces_join_used_title, space)
        InvitationBlock.Former -> stringResource(StringsR.string.spaces_join_former_title, space)
        else -> invitationTitle(preview.owner.name, space)
    }
}

/** Whether it still leads into the space, now or once something is solved: only then the page says what is inside. */
private val InvitationBlock?.isOpen: Boolean
    get() = when (this) {
        null, InvitationBlock.Preparing, is InvitationBlock.Limit, is InvitationBlock.NeedsSetup -> true

        InvitationBlock.Already,
        InvitationBlock.Expired,
        InvitationBlock.Former,
        InvitationBlock.Own,
        InvitationBlock.Used -> false
    }

/** Until when it can be used, and why the last try did not go through. */
@Composable
private fun Offer(state: InvitationState.Ready) {
    TrustDates.long(state.preview.expiresAt)?.let {
        CenteredText(stringResource(StringsR.string.spaces_join_expires, it))
    }
    state.problem?.let {
        Callout(
            tone = CalloutTone.Danger,
            body = it.text(state.preview.space.name),
            announce = BentoAnnounce.Assertive
        )
    }
}

/** One thing to do, whatever the invitation is missing; `Ahora no` is always there. */
@Composable
private fun InvitationButtons(
    state: InvitationState.Ready,
    inSetup: Boolean,
    locked: Boolean,
    actions: InvitationActions
) {
    val block = state.block
    when {
        // Where that is done is the page below.
        inSetup -> MainButton(
            stringResource(if (locked) StringsR.string.spaces_join_unlock else StringsR.string.common_action_continue),
            actions.onContinueSetup
        )

        block == null ->
            MainButton(stringResource(StringsR.string.spaces_join_ask), actions.onAsk, loading = state.asking)

        block is InvitationBlock.NeedsSetup -> MainButton(
            stringResource(block.setup.action),
            { actions.onSetUp(block.setup) }
        )

        block == InvitationBlock.Already -> MainButton(
            stringResource(StringsR.string.spaces_join_open, state.preview.space.name),
            { actions.onOpenSpace(state.preview.spaceId) }
        )

        block is InvitationBlock.Limit ->
            MainButton(stringResource(StringsR.string.spaces_join_see_spaces), actions.onSpaces)

        else -> Unit
    }
    BentoButton(
        stringResource(
            if (block == null || block is InvitationBlock.NeedsSetup || block == InvitationBlock.Preparing) {
                StringsR.string.spaces_join_not_now
            } else {
                StringsR.string.spaces_join_close
            }
        ),
        actions.onDecline,
        Modifier.fillMaxWidth(),
        variant = BentoButtonVariant.Ghost,
        enabled = !state.asking
    )
}

private val InvitationSetup.action: Int
    get() = when (this) {
        InvitationSetup.Connect -> StringsR.string.spaces_join_connect
        InvitationSetup.Reconnect -> StringsR.string.common_action_reconnect
        InvitationSetup.Unlock -> StringsR.string.spaces_join_unlock
    }

@Composable
private fun BlockCallout(block: InvitationBlock, preview: SpaceJoinPreviewResponse) = Callout(
    tone = when (block) {
        InvitationBlock.Already,
        InvitationBlock.Own,
        InvitationBlock.Preparing,
        is InvitationBlock.NeedsSetup -> CalloutTone.Info

        else -> CalloutTone.Warning
    },
    body = block.text(inviter(preview.owner.name)),
    announce = BentoAnnounce.Polite
)

@Composable
private fun InvitationBlock.text(owner: String): String = when (this) {
    InvitationBlock.Already -> stringResource(StringsR.string.spaces_join_already)

    InvitationBlock.Expired -> stringResource(StringsR.string.spaces_join_expired, owner)

    InvitationBlock.Used -> stringResource(StringsR.string.spaces_join_used, owner)

    InvitationBlock.Own -> stringResource(StringsR.string.spaces_join_own)

    InvitationBlock.Former -> stringResource(StringsR.string.spaces_ban_join_former, owner)

    is InvitationBlock.Limit -> pluralCountResource(StringsR.plurals.spaces_join_limit, limit)

    InvitationBlock.Preparing -> stringResource(StringsR.string.spaces_join_preparing)

    is InvitationBlock.NeedsSetup -> stringResource(
        when (setup) {
            InvitationSetup.Connect -> StringsR.string.spaces_join_connect_body
            InvitationSetup.Reconnect -> StringsR.string.spaces_error_not_connected
            InvitationSetup.Unlock -> StringsR.string.spaces_join_locked_body
        }
    )
}
