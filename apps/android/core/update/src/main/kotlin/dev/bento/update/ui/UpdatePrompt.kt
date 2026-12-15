package dev.bento.update.ui

import android.content.Context
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.material3.BasicAlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.paneTitle
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.DialogProperties
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.LifecycleEventEffect
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import dagger.hilt.android.lifecycle.HiltViewModel
import dev.bento.designsystem.component.BentoButton
import dev.bento.designsystem.component.BentoButtonVariant
import dev.bento.designsystem.component.BentoIcon
import dev.bento.designsystem.component.ProgressBar
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoElevation
import dev.bento.designsystem.theme.BentoShapes
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.designsystem.theme.bentoShadow
import dev.bento.strings.R as StringsR
import dev.bento.update.UpdateChecker
import dev.bento.update.UpdateState
import dev.bento.update.release
import javax.inject.Inject

/** Callbacks of the one-tap prompt. */
data class UpdatePromptActions(
    val onInstall: () -> Unit = {},
    val onLater: () -> Unit = {},
    val onOpenSettings: () -> Unit = {}
)

@HiltViewModel
class UpdatePromptViewModel @Inject constructor(private val checker: UpdateChecker) : ViewModel() {
    val state = checker.state
    val visible = checker.showPrompt

    fun actions(context: Context) = UpdatePromptActions(
        onInstall = checker::installNow,
        onLater = checker::dismissPrompt,
        onOpenSettings = { checker.openUnknownSourcesSettings(context) }
    )

    fun onResume() = checker.refreshPermission()
}

/**
 * The dialog a new version gets when Bento opens: "Instalar ahora" downloads, verifies and hands the APK to Android's
 * installer in one go; "Más tarde" closes it until the next launch. Mounted once at the app root.
 */
@Composable
fun UpdatePrompt(viewModel: UpdatePromptViewModel = hiltViewModel()) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    val visible by viewModel.visible.collectAsStateWithLifecycle()
    val context = LocalContext.current
    LifecycleEventEffect(Lifecycle.Event.ON_RESUME) { viewModel.onResume() }
    if (visible) UpdatePromptDialog(state, viewModel.actions(context))
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun UpdatePromptDialog(state: UpdateState, actions: UpdatePromptActions) {
    BasicAlertDialog(
        onDismissRequest = actions.onLater,
        properties = DialogProperties(usePlatformDefaultWidth = false)
    ) {
        Box(Modifier.padding(horizontal = 24.dp), contentAlignment = Alignment.Center) {
            UpdatePromptCard(state, actions)
        }
    }
}

/** Card of [UpdatePromptDialog]; public so screenshots can render it without a window. */
@Composable
fun UpdatePromptCard(state: UpdateState, actions: UpdatePromptActions) {
    val release = state.release ?: return
    val c = BentoTheme.colors
    val context = LocalContext.current
    val title = stringResource(StringsR.string.update_prompt_title, release.version)
    Column(
        Modifier
            .widthIn(max = 440.dp)
            .bentoShadow(BentoElevation.Xl, BentoShapes.xl)
            .clip(BentoShapes.xl)
            .background(c.raised)
            .padding(24.dp)
            .semantics { paneTitle = title }
    ) {
        Box(Modifier.size(44.dp).clip(BentoShapes.lg).background(c.accentSoft), contentAlignment = Alignment.Center) {
            BentoIcon(BentoIcons.Download, contentDescription = null, tint = c.accentInk)
        }
        Text(
            title,
            color = c.ink,
            style = BentoTheme.typography.sectionTitle,
            modifier = Modifier.padding(top = 16.dp).semantics { heading() }
        )
        Text(
            stringResource(StringsR.string.update_prompt_body, size(context, release.sizeBytes)),
            color = c.inkMuted,
            style = BentoTheme.typography.body,
            modifier = Modifier.padding(top = 6.dp)
        )
        Column(
            Modifier.fillMaxWidth().padding(top = 16.dp).semantics { liveRegion = LiveRegionMode.Polite },
            verticalArrangement = Arrangement.spacedBy(8.dp)
        ) {
            when (state) {
                is UpdateState.Downloading ->
                    ProgressBar(state.progress, label = stringResource(StringsR.string.update_downloading_label))

                is UpdateState.Ready -> if (state.needsPermission) {
                    Status(stringResource(StringsR.string.update_prompt_permission))
                }

                is UpdateState.Failed -> Status(stringResource(failureText(state.reason)), color = c.dangerInk)

                else -> Unit
            }
        }
        FlowRow(
            Modifier.fillMaxWidth().padding(top = 16.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
            verticalArrangement = Arrangement.spacedBy(8.dp)
        ) {
            when {
                state is UpdateState.Downloading -> BentoButton(
                    stringResource(StringsR.string.update_prompt_background),
                    actions.onLater,
                    variant = BentoButtonVariant.Ghost
                )

                state is UpdateState.Ready && state.needsPermission -> {
                    BentoButton(
                        stringResource(StringsR.string.update_prompt_later),
                        actions.onLater,
                        variant = BentoButtonVariant.Secondary
                    )
                    BentoButton(
                        stringResource(StringsR.string.update_permission_action),
                        actions.onOpenSettings,
                        variant = BentoButtonVariant.Primary
                    )
                }

                else -> {
                    BentoButton(
                        stringResource(StringsR.string.update_prompt_later),
                        actions.onLater,
                        variant = BentoButtonVariant.Secondary
                    )
                    BentoButton(
                        stringResource(
                            if (state is UpdateState.Failed) {
                                StringsR.string.update_retry
                            } else {
                                StringsR.string.update_prompt_install
                            }
                        ),
                        actions.onInstall,
                        variant = BentoButtonVariant.Primary
                    )
                }
            }
        }
    }
}

@Composable
private fun Status(text: String, color: androidx.compose.ui.graphics.Color = BentoTheme.colors.inkMuted) =
    Text(text, color = color, style = BentoTheme.typography.body)
