package dev.bento.feature.spaces

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import dev.bento.data.SpaceValues
import dev.bento.designsystem.component.BentoAnnounce
import dev.bento.designsystem.component.BentoButton
import dev.bento.designsystem.component.BentoButtonVariant
import dev.bento.designsystem.component.BentoSheet
import dev.bento.designsystem.component.BentoTextField
import dev.bento.designsystem.component.Callout
import dev.bento.designsystem.component.CalloutTone
import dev.bento.designsystem.format.pluralCountResource
import dev.bento.strings.R as StringsR

/** Answers to the question open over Personas. */
data class PeopleDialogActions(
    val onDismiss: () -> Unit = {},
    val onCompared: (same: Boolean) -> Unit = {},
    val onCompareAgain: () -> Unit = {},
    val onRemove: () -> Unit = {},
    /** From a mismatch: asks before removing. */
    val onAskRemove: (userId: Long, name: String) -> Unit = { _, _ -> },
    val onCancelInvite: () -> Unit = {},
    val onEdit: (name: String, color: String) -> Unit = { _, _ -> },
    val onRepair: () -> Unit = {},
    val onLeave: () -> Unit = {},
    val onDelete: (typed: String) -> Unit = {}
)

/** One dialog per question. Each says what cannot be undone before the button that does it. */
@Composable
internal fun PeopleDialogs(state: SpacePeopleState, actions: PeopleDialogActions) {
    val name = state.space?.displayName() ?: return
    when (val open = state.dialog) {
        null -> Unit
        is PeopleDialog.Compare -> CompareDialog(open, name, state, actions)
        is PeopleDialog.Remove -> RemoveDialog(open, name, state, actions)
        is PeopleDialog.CancelInvite -> CancelInviteDialog(open, name, state, actions)
        PeopleDialog.Edit -> EditDialog(state, actions)
        is PeopleDialog.Repair -> RepairDialog(open, name, state, actions)
        PeopleDialog.Leave -> LeaveDialog(name, state, actions)
        is PeopleDialog.LeavePending -> LeavePendingDialog(open, name, state, actions)
        PeopleDialog.Delete -> DeleteDialog(name, state, actions)
        is PeopleDialog.Code -> CodeSheet(open, name, state, actions)
    }
}

@Composable
private fun CompareDialog(
    open: PeopleDialog.Compare,
    space: String,
    state: SpacePeopleState,
    actions: PeopleDialogActions
) {
    val name = open.subject.name
    val again = open.changed || open.mismatch
    SpaceQuestion(
        title = when {
            open.mismatch -> stringResource(StringsR.string.spaces_mismatch_title)
            open.subject is CompareSubject.Member -> stringResource(StringsR.string.spaces_verify_title, name)
            else -> stringResource(StringsR.string.spaces_compare_title, name)
        },
        confirm = if (again) {
            SpaceQuestionAction(stringResource(StringsR.string.spaces_compare_again), onClick = actions.onCompareAgain)
        } else {
            SpaceQuestionAction(stringResource(StringsR.string.spaces_compare_same)) { actions.onCompared(true) }
        },
        onDismiss = actions.onDismiss,
        busy = state.busy,
        problem = state.problem?.text(space),
        dismissLabel = stringResource(StringsR.string.common_action_close)
    ) {
        if (open.mismatch) {
            MismatchHelp(open.subject, space, state, actions)
        } else {
            CompareBody(open, state.busy, actions)
        }
    }
}

@Composable
internal fun CompareBody(open: PeopleDialog.Compare, busy: Boolean, actions: PeopleDialogActions) {
    val name = open.subject.name
    val asker = open.subject is CompareSubject.Asker
    DialogText(
        stringResource(
            if (asker) StringsR.string.spaces_request_compare_body else StringsR.string.spaces_verify_body,
            name
        )
    )
    SafetyEmojis(open.emojis)
    if (open.changed) {
        Callout(
            tone = CalloutTone.Warning,
            body = stringResource(StringsR.string.spaces_compare_changed),
            announce = BentoAnnounce.Assertive
        )
        return
    }
    if (!asker) DialogText(stringResource(StringsR.string.spaces_verify_where, name))
    BentoButton(
        stringResource(StringsR.string.spaces_compare_different),
        { actions.onCompared(false) },
        Modifier.fillMaxWidth(),
        variant = BentoButtonVariant.DangerGhost,
        enabled = !busy
    )
}

/** What to do when they are different depends on who can do something about it. */
@Composable
private fun MismatchHelp(
    subject: CompareSubject,
    space: String,
    state: SpacePeopleState,
    actions: PeopleDialogActions
) {
    val owner = state.space?.owner
    when (subject) {
        is CompareSubject.Asker -> DialogText(
            if (subject.request.readmission) {
                stringResource(StringsR.string.spaces_ban_mismatch_readmit, subject.name, space)
            } else {
                stringResource(StringsR.string.spaces_ban_mismatch_request, space)
            }
        )

        is CompareSubject.Member -> if (state.owner) {
            DialogText(stringResource(StringsR.string.spaces_ban_mismatch_owner, subject.name, space))
            BentoButton(
                stringResource(StringsR.string.spaces_people_menu_remove, space),
                { actions.onAskRemove(subject.userId, subject.name) },
                Modifier.fillMaxWidth(),
                variant = BentoButtonVariant.DangerGhost,
                enabled = !state.busy
            )
        } else if (owner?.userId == subject.userId) {
            DialogText(stringResource(StringsR.string.spaces_ban_mismatch_organizer, subject.name, space))
        } else {
            val organizer = organizerName(owner?.name)
            DialogText(stringResource(StringsR.string.spaces_ban_mismatch_member, organizer, subject.name, space))
        }
    }
}

@Composable
internal fun organizerName(name: String?): String =
    name?.ifBlank { null } ?: stringResource(StringsR.string.spaces_people_organizer)

@Composable
private fun RemoveDialog(
    open: PeopleDialog.Remove,
    space: String,
    state: SpacePeopleState,
    actions: PeopleDialogActions
) = SpaceQuestion(
    title = stringResource(StringsR.string.spaces_remove_title, open.name, space),
    confirm = SpaceQuestionAction(
        stringResource(StringsR.string.spaces_remove_confirm),
        danger = true,
        onClick = actions.onRemove
    ),
    onDismiss = actions.onDismiss,
    busy = state.busy,
    problem = state.problem?.text(space)
) {
    DialogText(stringResource(StringsR.string.spaces_remove_body, space))
    DialogText(stringResource(StringsR.string.spaces_ban_remove), strong = true)
}

/**
 * Four different things: a link nobody used, a member coming back, somebody let in whose Bento may not have answered
 * yet (both cases are said) and, the only one that is surely for good, somebody whose Bento already answered.
 */
@Composable
private fun CancelInviteDialog(
    open: PeopleDialog.CancelInvite,
    space: String,
    state: SpacePeopleState,
    actions: PeopleDialogActions
) {
    val name = open.name
    SpaceQuestion(
        title = when {
            name == null -> stringResource(StringsR.string.spaces_invitation_cancel_title)
            open.readmission -> stringResource(StringsR.string.spaces_readmit_cancel_title, name)
            else -> stringResource(StringsR.string.spaces_ban_grant_cancel_title, name)
        },
        confirm = SpaceQuestionAction(
            stringResource(
                when {
                    name == null -> StringsR.string.spaces_invitation_cancel
                    open.readmission -> StringsR.string.spaces_readmit_reject
                    else -> StringsR.string.spaces_ban_grant_cancel_confirm
                }
            ),
            danger = true,
            onClick = actions.onCancelInvite
        ),
        onDismiss = actions.onDismiss,
        busy = state.busy,
        problem = state.problem?.text(space)
    ) {
        DialogText(
            when {
                name == null -> stringResource(StringsR.string.spaces_invitation_cancel_body)
                open.readmission -> stringResource(StringsR.string.spaces_readmit_cancel_body, space)
                open.introduced -> stringResource(StringsR.string.spaces_ban_grant_cancel_body, space)
                else -> stringResource(StringsR.string.spaces_ban_maybe_cancel_body, space)
            },
            strong = open.introduced && !open.readmission
        )
    }
}

@Composable
private fun EditDialog(state: SpacePeopleState, actions: PeopleDialogActions) {
    val space = state.space ?: return
    val field = rememberTextFieldState(space.name.orEmpty())
    var color by rememberSaveable { mutableStateOf(space.color ?: SpaceValues.COLORS.first()) }
    val name = field.text.toString()
    val valid = isSpaceName(name)
    SpaceQuestion(
        title = stringResource(StringsR.string.spaces_edit),
        confirm = SpaceQuestionAction(
            stringResource(StringsR.string.common_action_save),
            enabled = valid
        ) { actions.onEdit(name, color) },
        onDismiss = actions.onDismiss,
        busy = state.busy,
        problem = state.problem?.text(space.displayName()),
        dismissLabel = stringResource(StringsR.string.common_action_cancel)
    ) {
        DialogText(stringResource(StringsR.string.spaces_edit_body))
        BentoTextField(
            field,
            stringResource(StringsR.string.spaces_create_name),
            error = if (valid) null else stringResource(StringsR.string.spaces_create_name_invalid),
            enabled = !state.busy
        )
        SpaceColorPicker(color, { color = it }, enabled = !state.busy)
    }
}

/** With a missing key the mild text would be a lie: whoever sent the damaged one may lose their place. */
@Composable
private fun RepairDialog(
    open: PeopleDialog.Repair,
    space: String,
    state: SpacePeopleState,
    actions: PeopleDialogActions
) = SpaceQuestion(
    title = stringResource(StringsR.string.spaces_repair_title, space),
    confirm = SpaceQuestionAction(
        stringResource(StringsR.string.spaces_repair_confirm),
        danger = open.damaged,
        onClick = actions.onRepair
    ),
    onDismiss = actions.onDismiss,
    busy = state.busy,
    problem = state.problem?.text(space)
) {
    if (open.damaged) {
        DialogText(stringResource(StringsR.string.spaces_repair_damaged, space))
        DialogText(open.removalText(space), strong = true)
        DialogText(stringResource(StringsR.string.spaces_repair_loss))
    } else {
        DialogText(stringResource(StringsR.string.spaces_repair_body, space))
    }
}

/** Whom the repair takes out of the space, as far as the engine knows; only without its word is it a "may". */
@Composable
private fun PeopleDialog.Repair.removalText(space: String): String {
    val person = forecast?.removes
    return when {
        forecast == null -> stringResource(StringsR.string.spaces_ban_repair_unknown)
        person == null -> stringResource(StringsR.string.spaces_repair_nobody)
        else -> stringResource(StringsR.string.spaces_ban_repair_person, person, space)
    }
}

@Composable
private fun LeaveDialog(space: String, state: SpacePeopleState, actions: PeopleDialogActions) = SpaceQuestion(
    title = stringResource(StringsR.string.spaces_leave_title, space),
    confirm = SpaceQuestionAction(
        stringResource(StringsR.string.spaces_leave_confirm),
        danger = true,
        onClick = actions.onLeave
    ),
    onDismiss = actions.onDismiss,
    busy = state.busy,
    problem = state.problem?.text(space)
) {
    DialogText(stringResource(StringsR.string.spaces_leave_body, space))
    DialogText(stringResource(StringsR.string.spaces_ban_leave), strong = true)
}

@Composable
private fun LeavePendingDialog(
    open: PeopleDialog.LeavePending,
    space: String,
    state: SpacePeopleState,
    actions: PeopleDialogActions
) = SpaceQuestion(
    title = stringResource(StringsR.string.spaces_leave_pending_title, space),
    confirm = SpaceQuestionAction(
        stringResource(StringsR.string.spaces_leave_pending_discard),
        danger = true,
        onClick = actions.onLeave
    ),
    onDismiss = actions.onDismiss,
    busy = state.busy,
    problem = state.problem?.text(space),
    dismissLabel = stringResource(StringsR.string.spaces_leave_pending_wait)
) {
    if (open.more) {
        Callout(
            tone = CalloutTone.Warning,
            body = stringResource(StringsR.string.spaces_leave_pending_more),
            announce = BentoAnnounce.Assertive
        )
    }
    if (open.uploads > 0) {
        DialogText(pluralCountResource(StringsR.plurals.spaces_leave_pending_files, open.uploads), strong = true)
    }
    if (open.changes > 0 || open.uploads == 0) {
        DialogText(stringResource(StringsR.string.spaces_leave_pending_changes), strong = true)
    }
    DialogText(stringResource(StringsR.string.spaces_ban_leave))
}

/** The name has to be typed: this is the one action that takes everything from everybody. */
@Composable
private fun DeleteDialog(space: String, state: SpacePeopleState, actions: PeopleDialogActions) {
    val field = rememberTextFieldState()
    val typed = field.text.toString()
    val people = state.space?.membersCount?.toInt() ?: 0
    SpaceQuestion(
        title = stringResource(StringsR.string.spaces_delete_title, space),
        confirm = SpaceQuestionAction(
            stringResource(StringsR.string.spaces_delete_confirm),
            danger = true,
            enabled = typed.trim() == space.trim()
        ) { actions.onDelete(typed) },
        onDismiss = actions.onDismiss,
        busy = state.busy,
        problem = state.problem?.text(space)
    ) {
        Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
            DialogText(
                if (people > 1) {
                    pluralCountResource(StringsR.plurals.spaces_delete_body, people)
                } else {
                    stringResource(StringsR.string.spaces_delete_alone)
                },
                strong = true
            )
            BentoTextField(
                field,
                stringResource(StringsR.string.spaces_delete_type, space),
                enabled = !state.busy
            )
        }
    }
}

/** `Ver código` of an open invitation. */
@Composable
private fun CodeSheet(
    open: PeopleDialog.Code,
    space: String,
    state: SpacePeopleState,
    actions: PeopleDialogActions
) {
    val invite = state.invites.firstOrNull { it.id == open.inviteId } ?: return
    BentoSheet(
        onDismissRequest = actions.onDismiss,
        title = stringResource(StringsR.string.spaces_invite_title, space),
        secure = true
    ) {
        InviteCode(invite, space)
    }
}
