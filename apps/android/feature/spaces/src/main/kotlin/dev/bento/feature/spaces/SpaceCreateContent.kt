package dev.bento.feature.spaces

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.material3.Text
import androidx.compose.material3.ripple
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import dev.bento.data.SpaceValues
import dev.bento.designsystem.component.BentoAnnounce
import dev.bento.designsystem.component.BentoButton
import dev.bento.designsystem.component.BentoButtonVariant
import dev.bento.designsystem.component.BentoIcon
import dev.bento.designsystem.component.BentoTextField
import dev.bento.designsystem.component.Callout
import dev.bento.designsystem.component.CalloutTone
import dev.bento.designsystem.component.ErrorState
import dev.bento.designsystem.component.LoadingState
import dev.bento.designsystem.component.SettingsPage
import dev.bento.designsystem.component.bentoFocusRing
import dev.bento.designsystem.component.spaceColors
import dev.bento.designsystem.format.pluralCountResource
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoShapes
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR

@Composable
internal fun SpaceCreateContent(
    state: SpaceCreateState,
    onBack: () -> Unit,
    onColor: (String) -> Unit,
    onCreate: (String) -> Unit,
    onRetry: () -> Unit,
    modifier: Modifier = Modifier
) = SettingsPage(stringResource(StringsR.string.spaces_create_title), onBack, modifier) {
    when {
        state.step != SpaceCreateStep.Loading -> CreateForm(state, onColor, onCreate)

        state.problem != null ->
            ErrorState(state.problem.text(""), Modifier.padding(16.dp), onRetry = onRetry)

        else -> LoadingState()
    }
}

@Composable
private fun CreateForm(state: SpaceCreateState, onColor: (String) -> Unit, onCreate: (String) -> Unit) {
    val suggestion = stringResource(StringsR.string.spaces_create_name_suggestion)
    val field = rememberTextFieldState(if (state.suggestName) suggestion else "")
    var tried by rememberSaveable { mutableStateOf(false) }
    val name = field.text.toString()
    val editing = state.step == SpaceCreateStep.Editing
    val uncertain = state.step == SpaceCreateStep.Uncertain
    val submit = {
        tried = true
        if (isSpaceName(name)) onCreate(name)
    }
    Column(Modifier.padding(horizontal = 16.dp), verticalArrangement = Arrangement.spacedBy(16.dp)) {
        BodyText(stringResource(StringsR.string.spaces_create_body))
        BentoTextField(
            field,
            stringResource(StringsR.string.spaces_create_name),
            error = if (tried && !isSpaceName(name)) {
                stringResource(StringsR.string.spaces_create_name_invalid)
            } else {
                null
            },
            enabled = editing,
            onKeyboardAction = { submit() }
        )
        SpaceColorPicker(state.color, onColor, enabled = editing)
        CreateStatus(state)
        BentoButton(
            stringResource(
                if (uncertain) StringsR.string.common_action_retry else StringsR.string.spaces_create_submit
            ),
            submit,
            Modifier.fillMaxWidth(),
            variant = BentoButtonVariant.Primary,
            enabled = uncertain || state.block == null,
            loading = state.step == SpaceCreateStep.Creating
        )
    }
}

/** One message at a time: what is happening, or why it cannot be done and what to do. */
@Composable
private fun CreateStatus(state: SpaceCreateState) = when {
    state.step == SpaceCreateStep.Creating -> Callout(
        tone = CalloutTone.Info,
        title = stringResource(StringsR.string.spaces_create_working, state.name),
        body = stringResource(StringsR.string.spaces_create_working_body),
        announce = BentoAnnounce.Polite
    )

    state.step == SpaceCreateStep.Uncertain -> Callout(
        tone = CalloutTone.Warning,
        // Telegram did answer: it says how long to wait.
        body = state.problem?.takeIf { it.code == SpaceCodes.FLOOD }?.text(state.name)
            ?: stringResource(StringsR.string.spaces_create_uncertain, state.name),
        announce = BentoAnnounce.Assertive
    )

    state.block == SpaceCreateBlock.Full || state.problem?.code == SpaceCodes.LIMIT -> Callout(
        tone = CalloutTone.Info,
        body = pluralCountResource(StringsR.plurals.spaces_create_limit, state.limit)
    )

    state.block == SpaceCreateBlock.NotReady -> Callout(
        tone = CalloutTone.Info,
        body = stringResource(StringsR.string.spaces_create_not_ready)
    )

    state.problem != null -> Callout(
        tone = CalloutTone.Danger,
        body = state.problem.text(state.name),
        announce = BentoAnnounce.Assertive
    )

    else -> Unit
}

@Composable
internal fun BodyText(text: String, modifier: Modifier = Modifier, textAlign: TextAlign? = null) = Text(
    text,
    modifier,
    color = BentoTheme.colors.inkMuted,
    style = BentoTheme.typography.body,
    textAlign = textAlign
)

/** The four colors of a space, as one group of options with their names. */
@Composable
internal fun SpaceColorPicker(selected: String, onSelect: (String) -> Unit, enabled: Boolean = true) {
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(
            stringResource(StringsR.string.spaces_create_color),
            color = BentoTheme.colors.ink,
            style = BentoTheme.typography.label
        )
        Row(Modifier.fillMaxWidth().selectableGroup(), horizontalArrangement = Arrangement.spacedBy(4.dp)) {
            SpaceValues.COLORS.forEach { color ->
                ColorOption(color, color == selected, enabled, Modifier.weight(1f)) { onSelect(color) }
            }
        }
    }
}

@Composable
private fun ColorOption(
    color: String,
    selected: Boolean,
    enabled: Boolean,
    modifier: Modifier = Modifier,
    onSelect: () -> Unit
) {
    val interaction = remember { MutableInteractionSource() }
    val colors = spaceColors(color)
    val line = if (selected) BentoTheme.colors.ink else BentoTheme.colors.tray
    Column(
        modifier
            .heightIn(min = 48.dp)
            .clip(BentoShapes.md)
            .selectable(selected, interaction, ripple(), enabled, Role.RadioButton, onSelect)
            .bentoFocusRing(interaction, BentoShapes.md)
            .padding(vertical = 4.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(4.dp)
    ) {
        Box(
            Modifier
                .size(44.dp)
                .border(2.dp, line, BentoShapes.full)
                .padding(4.dp)
                .background(colors.container, BentoShapes.full),
            contentAlignment = Alignment.Center
        ) {
            if (selected) BentoIcon(BentoIcons.Check, contentDescription = null, tint = colors.content)
        }
        Text(
            stringResource(colorNames.getValue(color)),
            color = BentoTheme.colors.ink,
            style = BentoTheme.typography.metadata,
            textAlign = TextAlign.Center
        )
    }
}

private val colorNames = mapOf(
    "indigo" to StringsR.string.spaces_color_indigo,
    "shu" to StringsR.string.spaces_color_shu,
    "green" to StringsR.string.spaces_color_green,
    "amber" to StringsR.string.spaces_color_amber
)
