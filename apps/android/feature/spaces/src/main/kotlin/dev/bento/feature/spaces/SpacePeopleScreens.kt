package dev.bento.feature.spaces

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleResumeEffect
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.repeatOnLifecycle
import dev.bento.designsystem.component.LocalSpaceSlots
import dev.bento.strings.R as StringsR
import dev.bento.trust.SecureWindow
import kotlinx.coroutines.launch

/**
 * "Un espacio para compartir": name, color, `Crear espacio`. [onCreated] gets the new space's id, for the shell to
 * switch to it and open Invitar.
 */
@Composable
fun SpaceCreateScreen(
    onBack: () -> Unit,
    onCreated: (spaceId: String) -> Unit,
    modifier: Modifier = Modifier,
    viewModel: SpaceCreateViewModel = hiltViewModel()
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    LaunchedEffect(state.created) { state.created?.let(onCreated) }
    SpaceCreateContent(state, onBack, viewModel::pickColor, viewModel::create, viewModel::load, modifier)
}

/** Personas: header, people, requests, invitations, `Avisarme de novedades`, leave or delete. */
@Composable
fun SpacePeopleScreen(
    spaceId: String,
    navigation: SpacesNavigation,
    onBack: () -> Unit,
    modifier: Modifier = Modifier,
    viewModel: SpacePeopleViewModel = hiltViewModel()
) {
    val state = peopleState(spaceId, viewModel, onBack)
    SpacePeopleContent(state, viewModel.actions(onInvite = { navigation.invite(spaceId) }), onBack, modifier)
    PeopleDialogs(state, viewModel.dialogActions())
}

/** The admit card of a request; without [inviteId], every request of the space. */
@Composable
fun SpaceAdmitScreen(
    spaceId: String,
    inviteId: String?,
    onBack: () -> Unit,
    modifier: Modifier = Modifier,
    viewModel: SpacePeopleViewModel = hiltViewModel()
) {
    val state = peopleState(spaceId, viewModel, onBack)
    SpaceAdmitContent(state, inviteId, viewModel.actions(), onBack, modifier)
    PeopleDialogs(state, viewModel.dialogActions())
}

/** "Invita a alguien a Familia": QR, `Compartir…`, `Copiar enlace`, and the card of whoever asks. */
@Composable
fun SpaceInviteScreen(
    spaceId: String,
    onBack: () -> Unit,
    modifier: Modifier = Modifier,
    viewModel: SpaceInviteViewModel = hiltViewModel(),
    peopleViewModel: SpacePeopleViewModel = hiltViewModel()
) {
    val people = peopleState(spaceId, peopleViewModel, onBack)
    val step by viewModel.step.collectAsStateWithLifecycle()
    val inviteId by viewModel.inviteId.collectAsStateWithLifecycle()
    var kept by rememberSaveable { mutableStateOf<String?>(null) }
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    val context = LocalContext.current
    val copy = rememberCopyInvitation()
    val space = people.space?.displayName() ?: stringResource(StringsR.string.spaces_unnamed)
    val title = stringResource(StringsR.string.spaces_invite_title, space)
    LaunchedEffect(viewModel, spaceId) { viewModel.open(spaceId, kept) }
    LaunchedEffect(inviteId) { inviteId?.let { kept = it } }
    LaunchedEffect(viewModel, lifecycle) {
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) { viewModel.follow() }
    }
    // An answer given in the card moves the invitation on.
    LaunchedEffect(people.busy) { if (!people.busy) viewModel.look() }
    if (step is InviteStep.Code) SecureWindow()
    // The words around the link are a resource, so they are put together where it can be read.
    val message = stringResource(StringsR.string.spaces_invite_share_text, space, LINK_MARK)
    SpaceInviteContent(
        step,
        people,
        InviteActions(
            onCopy = copy,
            onShare = { link -> shareInvitation(context, message.replace(LINK_MARK, link), title) },
            onAnother = viewModel::another,
            requests = peopleViewModel.requestActions()
        ),
        onBack,
        modifier
    )
    PeopleDialogs(people, peopleViewModel.dialogActions())
}

private const val LINK_MARK = "\u0000"

/** Opens the people of [spaceId], keeps them fresh, says what happened and closes when the person ended it here. */
@Composable
private fun peopleState(spaceId: String, viewModel: SpacePeopleViewModel, onBack: () -> Unit): SpacePeopleState {
    val state by viewModel.state.collectAsStateWithLifecycle()
    LaunchedEffect(viewModel, spaceId) { viewModel.open(spaceId) }
    LifecycleResumeEffect(viewModel) {
        viewModel.refresh()
        onPauseOrDispose { }
    }
    LaunchedEffect(state.phase) { if (state.phase == PeoplePhase.Finished) onBack() }
    val space = state.space?.displayName() ?: stringResource(StringsR.string.spaces_unnamed)
    PeopleMessages(state.message, space, viewModel::messageShown)
    return state
}

/** Over every screen, so closing the page does not cut the message short. */
@Composable
private fun PeopleMessages(message: PeopleMessage?, space: String, onShown: () -> Unit) {
    val messages = LocalSpaceSlots.current.messages
    val scope = rememberCoroutineScope()
    val text = message?.text(space)
    LaunchedEffect(message) {
        if (text == null) return@LaunchedEffect
        scope.launch { messages?.show(text) }
        onShown()
    }
}

@Composable
private fun PeopleMessage.text(space: String): String = when (this) {
    is PeopleMessage.Verified -> stringResource(StringsR.string.spaces_verify_done, name)
    is PeopleMessage.Unverified -> stringResource(StringsR.string.spaces_people_unverified, name)
    is PeopleMessage.Removed -> stringResource(StringsR.string.spaces_remove_done, name, space)
    is PeopleMessage.Rejected -> stringResource(StringsR.string.spaces_request_rejected, name)
    is PeopleMessage.GrantCancelled -> stringResource(StringsR.string.spaces_grant_cancelled, name)
    PeopleMessage.InviteCancelled -> stringResource(StringsR.string.spaces_invitation_cancelled)
    PeopleMessage.Changed -> stringResource(StringsR.string.spaces_dialog_changed)
    PeopleMessage.NotifyFailed -> stringResource(StringsR.string.spaces_notify_failed)
    is PeopleMessage.Failed -> problem.text(space)
}

/** Copies an invitation link and says so, or how else to send it. */
@Composable
private fun rememberCopyInvitation(): (String) -> Unit {
    val context = LocalContext.current
    val messages = LocalSpaceSlots.current.messages
    val scope = rememberCoroutineScope()
    val copied = stringResource(StringsR.string.spaces_invite_copied)
    val failed = stringResource(StringsR.string.spaces_invite_copy_failed)
    return { link ->
        val text = if (copyInvitation(context, link)) copied else failed
        scope.launch { messages?.show(text) }
    }
}

@Composable
private fun SpacePeopleViewModel.actions(onInvite: () -> Unit = {}): PeopleActions = PeopleActions(
    onRetry = this::refresh,
    onInvite = onInvite,
    onAsk = this::ask,
    onAskRepair = this::askRepair,
    onUnverify = this::unverify,
    onNotify = this::setNotify,
    onCopyLink = rememberCopyInvitation(),
    onDismissEnded = this::dismissEnded,
    requests = requestActions()
)

private fun SpacePeopleViewModel.requestActions() = RequestActions(
    onApprove = this::approve,
    onReject = this::reject,
    onCompare = this::compare
)

private fun SpacePeopleViewModel.dialogActions() = PeopleDialogActions(
    onDismiss = this::dismissDialog,
    onCompared = this::answerComparison,
    onCompareAgain = this::compareAgain,
    onRemove = this::remove,
    onAskRemove = { userId, name -> ask(PeopleDialog.Remove(userId, name)) },
    onCancelInvite = this::cancelInvite,
    onEdit = this::edit,
    onRepair = this::repair,
    onLeave = this::leave,
    onDelete = this::delete
)
