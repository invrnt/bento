package dev.bento.feature.spaces

import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import dagger.hilt.android.lifecycle.HiltViewModel
import dev.bento.api.SpaceError
import dev.bento.api.generated.SpaceJoinPreviewResponse
import dev.bento.data.Outcome
import dev.bento.data.SpacesRepository
import dev.bento.data.attempt
import dev.bento.designsystem.component.BentoButton
import dev.bento.designsystem.component.BentoButtonVariant
import dev.bento.designsystem.component.Callout
import dev.bento.designsystem.component.CalloutTone
import dev.bento.designsystem.component.EmptyState
import dev.bento.designsystem.component.ErrorState
import dev.bento.designsystem.component.LoadingState
import dev.bento.designsystem.component.SettingsPage
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.strings.R as StringsR
import javax.inject.Inject
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch

sealed interface InvitationState {
    data object Loading : InvitationState

    /** The link is not an invitation this version understands. */
    data object Invalid : InvitationState

    data object Failed : InvitationState

    /** Shared spaces are off: the screen closes as if the link had not been opened. */
    data object Disabled : InvitationState

    data class Ready(val preview: SpaceJoinPreviewResponse) : InvitationState
}

/** Reads an invitation. It never asks to join: that is the person's `Pedir entrar`. The link is never logged. */
@HiltViewModel
class SpaceInvitationViewModel @Inject constructor(private val repository: SpacesRepository) : ViewModel() {
    private val _state = MutableStateFlow<InvitationState>(InvitationState.Loading)
    val state: StateFlow<InvitationState> = _state.asStateFlow()

    fun open(link: String?) {
        if (link == null) {
            _state.value = InvitationState.Invalid
            return
        }
        _state.value = InvitationState.Loading
        viewModelScope.launch {
            _state.value = when (val result = attempt { repository.previewJoin(link) }) {
                is Outcome.Ok -> InvitationState.Ready(result.value)

                is Outcome.Err -> when (result.problem.code) {
                    SpaceError.DISABLED -> InvitationState.Disabled
                    INVALID -> InvitationState.Invalid
                    else -> InvitationState.Failed
                }
            }
        }
    }

    private companion object {
        const val INVALID = "space_invite_invalid"
    }
}

/**
 * What an invitation link opens: "Ana te invita a Familia". A null [link] is malformed. During first run ([inSetup])
 * `Continuar` goes back to it and the shell brings the invitation back at the end; [onDecline] forgets it.
 */
@Composable
fun SpaceInvitationScreen(
    link: String?,
    inSetup: Boolean,
    onContinueSetup: () -> Unit,
    onDecline: () -> Unit,
    modifier: Modifier = Modifier,
    viewModel: SpaceInvitationViewModel = hiltViewModel()
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    LaunchedEffect(viewModel, link) { viewModel.open(link) }
    LaunchedEffect(state) { if (state == InvitationState.Disabled) onDecline() }
    SpaceInvitationContent(state, inSetup, onContinueSetup, onDecline, { viewModel.open(link) }, modifier)
}

@Composable
internal fun SpaceInvitationContent(
    state: InvitationState,
    inSetup: Boolean,
    onContinueSetup: () -> Unit,
    onDecline: () -> Unit,
    onRetry: () -> Unit,
    modifier: Modifier = Modifier
) = SettingsPage(
    stringResource(StringsR.string.spaces_join_title_generic),
    onBack = if (inSetup) onContinueSetup else onDecline,
    modifier = modifier
) {
    when (state) {
        InvitationState.Loading -> LoadingState(label = stringResource(StringsR.string.spaces_join_loading))

        InvitationState.Disabled -> Unit

        InvitationState.Failed ->
            ErrorState(
                body = stringResource(StringsR.string.common_error_generic),
                modifier = Modifier.padding(16.dp),
                onRetry = onRetry
            )

        InvitationState.Invalid ->
            Callout(
                Modifier.padding(16.dp),
                tone = CalloutTone.Warning,
                body = stringResource(StringsR.string.spaces_join_invalid)
            )

        is InvitationState.Ready -> InvitationCard(state.preview, inSetup, onContinueSetup, onDecline)
    }
}

/** `Pedir entrar` and the reasons it may not be possible come with the join flow (Stage 38, People). */
@Composable
private fun InvitationCard(
    preview: SpaceJoinPreviewResponse,
    inSetup: Boolean,
    onContinueSetup: () -> Unit,
    onDecline: () -> Unit
) {
    val organizer = preview.owner.name?.ifBlank { null }
    EmptyState(
        title = if (organizer == null) {
            stringResource(StringsR.string.spaces_join_title_unknown, preview.space.name)
        } else {
            stringResource(StringsR.string.spaces_join_title, organizer, preview.space.name)
        },
        body = stringResource(StringsR.string.spaces_join_body),
        icon = BentoIcons.Users,
        modifier = Modifier.fillMaxWidth().padding(16.dp)
    )
    Callout(
        Modifier.padding(horizontal = 16.dp),
        tone = CalloutTone.Info,
        body = stringResource(
            if (inSetup) StringsR.string.spaces_join_setup else StringsR.string.spaces_screen_pending
        )
    )
    if (inSetup) {
        BentoButton(
            stringResource(StringsR.string.common_action_continue),
            onContinueSetup,
            Modifier.fillMaxWidth().padding(horizontal = 16.dp),
            variant = BentoButtonVariant.Primary
        )
    }
    BentoButton(
        stringResource(StringsR.string.spaces_join_not_now),
        onDecline,
        Modifier.fillMaxWidth().padding(horizontal = 16.dp),
        variant = BentoButtonVariant.Ghost
    )
}
