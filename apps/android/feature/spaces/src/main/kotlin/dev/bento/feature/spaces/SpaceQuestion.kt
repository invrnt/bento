package dev.bento.feature.spaces

import androidx.compose.runtime.Composable
import androidx.compose.ui.res.stringResource
import dev.bento.designsystem.component.BentoAnnounce
import dev.bento.designsystem.component.BentoButton
import dev.bento.designsystem.component.BentoButtonVariant
import dev.bento.designsystem.component.Callout
import dev.bento.designsystem.component.CalloutTone
import dev.bento.strings.R as StringsR

/** The button that does what the question asks. */
internal data class SpaceQuestionAction(
    val label: String,
    val danger: Boolean = false,
    val enabled: Boolean = true,
    val onClick: () -> Unit
)

/**
 * A [SpaceDialog] with one answer and a way back, for the people of a space. While [busy] neither button fires again,
 * so nobody believes they cancelled something that is already happening.
 */
@Composable
internal fun SpaceQuestion(
    title: String,
    confirm: SpaceQuestionAction,
    onDismiss: () -> Unit,
    busy: Boolean = false,
    problem: String? = null,
    dismissLabel: String = stringResource(StringsR.string.spaces_keep),
    content: @Composable () -> Unit
) = SpaceDialog(
    title = title,
    busy = busy,
    onDismiss = onDismiss,
    actions = { SpaceQuestionButtons(confirm, onDismiss, busy, dismissLabel) },
    status = problemStatus(problem),
    content = content
)

@Composable
internal fun SpaceQuestionButtons(
    confirm: SpaceQuestionAction,
    onDismiss: () -> Unit,
    busy: Boolean,
    dismissLabel: String
) {
    BentoButton(dismissLabel, onDismiss, variant = BentoButtonVariant.Ghost, enabled = !busy)
    BentoButton(
        confirm.label,
        confirm.onClick,
        variant = if (confirm.danger) BentoButtonVariant.Danger else BentoButtonVariant.Primary,
        enabled = confirm.enabled,
        loading = busy
    )
}

private fun problemStatus(problem: String?): (@Composable () -> Unit)? {
    if (problem == null) return null
    return { SpaceQuestionProblem(problem) }
}

@Composable
private fun SpaceQuestionProblem(problem: String) =
    Callout(tone = CalloutTone.Danger, body = problem, announce = BentoAnnounce.Assertive)
