package dev.bento.feature.spaces

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.BasicAlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.paneTitle
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.DialogProperties
import dev.bento.designsystem.component.BentoAnnounce
import dev.bento.designsystem.component.BentoButton
import dev.bento.designsystem.component.BentoButtonVariant
import dev.bento.designsystem.component.Callout
import dev.bento.designsystem.component.CalloutTone
import dev.bento.designsystem.theme.BentoElevation
import dev.bento.designsystem.theme.BentoShapes
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.designsystem.theme.bentoShadow
import dev.bento.strings.R as StringsR

/** The button that does what the dialog asks. */
internal data class SpaceDialogAction(
    val label: String,
    val danger: Boolean = false,
    val enabled: Boolean = true,
    val onClick: () -> Unit
)

/**
 * A question about a space. Unlike the design system's dialog it knows that the answer takes a while: while [busy] it
 * neither closes nor fires again, so nobody believes they cancelled something that is already happening.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun SpaceDialog(
    title: String,
    confirm: SpaceDialogAction?,
    onDismiss: () -> Unit,
    busy: Boolean = false,
    problem: String? = null,
    dismissLabel: String = stringResource(StringsR.string.spaces_keep),
    content: @Composable ColumnScope.() -> Unit
) = BasicAlertDialog(
    onDismissRequest = { if (!busy) onDismiss() },
    properties = DialogProperties(
        dismissOnBackPress = !busy,
        dismissOnClickOutside = !busy,
        usePlatformDefaultWidth = false
    )
) {
    Box(Modifier.padding(24.dp), contentAlignment = Alignment.Center) {
        SpaceDialogCard(title, confirm, onDismiss, busy, problem, dismissLabel, content)
    }
}

/** Card of [SpaceDialog]; screenshots draw it without a window. */
@Composable
internal fun SpaceDialogCard(
    title: String,
    confirm: SpaceDialogAction?,
    onDismiss: () -> Unit,
    busy: Boolean = false,
    problem: String? = null,
    dismissLabel: String = stringResource(StringsR.string.spaces_keep),
    content: @Composable ColumnScope.() -> Unit
) = Column(
    Modifier
        .widthIn(max = 440.dp)
        .fillMaxWidth()
        .bentoShadow(BentoElevation.Xl, BentoShapes.xl)
        .clip(BentoShapes.xl)
        .background(BentoTheme.colors.raised)
        .verticalScroll(rememberScrollState())
        .padding(24.dp)
        .semantics { paneTitle = title },
    verticalArrangement = Arrangement.spacedBy(12.dp)
) {
    Text(
        title,
        Modifier.semantics { heading() },
        color = BentoTheme.colors.ink,
        style = BentoTheme.typography.sectionTitle
    )
    content()
    if (problem != null) {
        Callout(tone = CalloutTone.Danger, body = problem, announce = BentoAnnounce.Assertive)
    }
    Column(Modifier.fillMaxWidth().padding(top = 8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        if (confirm != null) {
            BentoButton(
                confirm.label,
                confirm.onClick,
                Modifier.fillMaxWidth(),
                variant = if (confirm.danger) BentoButtonVariant.Danger else BentoButtonVariant.Primary,
                enabled = confirm.enabled,
                loading = busy
            )
        }
        BentoButton(
            dismissLabel,
            onDismiss,
            Modifier.fillMaxWidth(),
            variant = BentoButtonVariant.Ghost,
            enabled = !busy
        )
    }
}

@Composable
internal fun DialogText(text: String, strong: Boolean = false) = Text(
    text,
    color = if (strong) BentoTheme.colors.ink else BentoTheme.colors.inkMuted,
    style = if (strong) BentoTheme.typography.bodyStrong else BentoTheme.typography.body
)
