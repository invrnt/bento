package dev.bento.feature.settings

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import dev.bento.designsystem.component.BentoButton
import dev.bento.designsystem.component.BentoButtonVariant
import dev.bento.designsystem.component.BentoDialog
import dev.bento.designsystem.component.BentoSheet
import dev.bento.designsystem.component.BentoTextField
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR

// Dialogs and sheets --------------------------------------------------------------------------------------------

@Composable
internal fun SettingsDialogs(state: SettingsUiState, actions: SettingsActions) {
    if (state.confirmSignOut) {
        BentoDialog(
            title = stringResource(StringsR.string.settings_sign_out_title),
            consequence = stringResource(StringsR.string.settings_sign_out_consequence),
            confirmLabel = stringResource(StringsR.string.settings_sign_out),
            onConfirm = actions.onSignOut,
            onDismissRequest = { actions.onAskSignOut(false) },
            icon = BentoIcons.LogOut
        )
    }
    if (state.editingRelay) RelaySheet(state, actions)
    if (state.confirmReset) ResetSheet(actions)
}

@Composable
private fun RelaySheet(state: SettingsUiState, actions: SettingsActions) {
    val field = rememberTextFieldState(state.phone?.relayUrl.orEmpty())
    BentoSheet(onDismissRequest = {
        actions.onEditRelay(false)
    }, title = stringResource(StringsR.string.settings_relay)) {
        Column(
            Modifier.fillMaxWidth().padding(horizontal = 24.dp, vertical = 8.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp)
        ) {
            Text(
                stringResource(StringsR.string.settings_relay_help),
                color = BentoTheme.colors.inkMuted,
                style = BentoTheme.typography.body
            )
            val text = field.text.toString().trim()
            val invalid = relayInputInvalid(text)
            BentoTextField(
                field,
                label = stringResource(StringsR.string.settings_relay_field),
                placeholder = relayPlaceholder(state.defaultRelayUrl),
                error = if (invalid) stringResource(StringsR.string.settings_relay_invalid) else null
            )
            BentoButton(
                stringResource(StringsR.string.common_action_save),
                { actions.onRelay(text) },
                Modifier.fillMaxWidth(),
                variant = BentoButtonVariant.Primary,
                enabled = !invalid
            )
            if (customRelayUrl(state.phone) != null) {
                BentoButton(stringResource(StringsR.string.settings_relay_restore), {
                    actions.onRelay("")
                }, Modifier.fillMaxWidth(), variant = BentoButtonVariant.Ghost)
            }
        }
    }
}

/** Typed confirmation ("RESTABLECER" / "RESET"): what stays (the vault, other devices) and what goes (this phone). */
@Composable
fun ResetSheet(actions: SettingsActions) {
    val word = stringResource(StringsR.string.settings_reset_word)
    val field = rememberTextFieldState()
    BentoSheet(onDismissRequest = {
        actions.onAskReset(false)
    }, title = stringResource(StringsR.string.settings_reset)) {
        ResetSheetBody(word, field, actions)
    }
}

@Composable
fun ResetSheetBody(word: String, field: TextFieldState, actions: SettingsActions) {
    Column(
        Modifier.fillMaxWidth().padding(horizontal = 24.dp, vertical = 8.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp)
    ) {
        Text(
            stringResource(StringsR.string.settings_reset_consequence),
            color = BentoTheme.colors.ink,
            style = BentoTheme.typography.body
        )
        Text(
            stringResource(StringsR.string.settings_reset_stays),
            color = BentoTheme.colors.inkMuted,
            style = BentoTheme.typography.body
        )
        BentoTextField(field, label = stringResource(StringsR.string.settings_reset_type, word))
        BentoButton(
            stringResource(StringsR.string.settings_reset_confirm),
            actions.onReset,
            Modifier.fillMaxWidth(),
            variant = BentoButtonVariant.Danger,
            enabled = PhoneReset.confirmed(field.text.toString(), word)
        )
    }
}
