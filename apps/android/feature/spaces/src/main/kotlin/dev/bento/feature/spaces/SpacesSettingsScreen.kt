package dev.bento.feature.spaces

import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.compose.LifecycleResumeEffect
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import dev.bento.data.SpacesState
import dev.bento.data.hasEnded
import dev.bento.designsystem.component.LoadingState
import dev.bento.designsystem.component.SettingsGroup
import dev.bento.designsystem.component.SettingsPage
import dev.bento.designsystem.component.SettingsRow
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR

/** The `Espacios` row of Ajustes; renders nothing while shared spaces are off. */
@Composable
fun SpacesSettingsRow(onOpen: () -> Unit, viewModel: SpacesViewModel = hiltViewModel()) {
    val visible by viewModel.visible.collectAsStateWithLifecycle()
    if (!visible) return
    SettingsGroup {
        SettingsRow(
            stringResource(StringsR.string.spaces_settings_title),
            onClick = onOpen,
            summary = stringResource(StringsR.string.spaces_settings_summary),
            icon = BentoIcons.Users
        )
    }
}

/** Ajustes › Espacios: each shared space opens Personas, plus create and the pending joins. */
@Composable
fun SpacesSettingsScreen(
    navigation: SpacesNavigation,
    onBack: () -> Unit,
    modifier: Modifier = Modifier,
    viewModel: SpacesViewModel = hiltViewModel()
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    LifecycleResumeEffect(viewModel) {
        viewModel.refresh()
        onPauseOrDispose { }
    }
    SpacesSettingsContent(state, navigation, onBack, modifier)
}

@Composable
internal fun SpacesSettingsContent(
    state: SpacesState,
    navigation: SpacesNavigation,
    onBack: () -> Unit,
    modifier: Modifier = Modifier
) = SettingsPage(stringResource(StringsR.string.spaces_settings_title), onBack, modifier) {
    val ready = state as? SpacesState.Ready
    if (ready == null) {
        if (state == SpacesState.Unknown) LoadingState()
        return@SettingsPage
    }
    val spaces = ready.shared.filterNot { it.hasEnded }
    if (spaces.isEmpty() && ready.pendingJoins.isEmpty()) {
        Text(
            stringResource(StringsR.string.spaces_settings_empty),
            Modifier.padding(horizontal = 16.dp),
            color = BentoTheme.colors.inkMuted,
            style = BentoTheme.typography.body
        )
    }
    SettingsGroup {
        spaces.forEach { space -> SpaceRow(space, selected = false) { navigation.people(space.id) } }
        ready.pendingJoins.forEach { PendingJoinRow(it) }
        CreateRow(ready, navigation.create)
    }
}
