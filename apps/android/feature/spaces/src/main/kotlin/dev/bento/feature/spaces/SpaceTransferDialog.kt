package dev.bento.feature.spaces

import androidx.compose.foundation.layout.Column
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import dev.bento.data.SpaceRef
import dev.bento.designsystem.component.BentoAnnounce
import dev.bento.designsystem.component.BentoButton
import dev.bento.designsystem.component.BentoButtonVariant
import dev.bento.designsystem.component.BentoIcon
import dev.bento.designsystem.component.BentoTextAction
import dev.bento.designsystem.component.Callout
import dev.bento.designsystem.component.CalloutTone
import dev.bento.designsystem.component.ListRow
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR

@Immutable
internal data class TransferDialogActions(
    val onTarget: (SpaceRef) -> Unit = {},
    val onPickFolder: () -> Unit = {},
    val onClearFolder: () -> Unit = {},
    val onSend: () -> Unit = {},
    val onClose: () -> Unit = {}
)

/** Says who will see it and where it goes before a copy or a move to another space starts. */
@Composable
internal fun TransferDialog(draft: TransferDraft, actions: TransferDialogActions) = SpaceDialog(
    title = draft.title(),
    busy = draft.sending,
    onDismiss = actions.onClose,
    actions = { TransferDialogButtons(draft, actions) },
    status = draft.status(),
    content = { TransferDialogBody(draft, actions) }
)

@Composable
internal fun TransferDraft.title(): String = stringResource(
    if (isMove) StringsR.string.spaces_transfer_move_title else StringsR.string.spaces_transfer_copy_title,
    selection.text(),
    target?.inSentence() ?: stringResource(StringsR.string.spaces_transfer_elsewhere)
)

@Composable
internal fun TransferDialogButtons(draft: TransferDraft, actions: TransferDialogActions) {
    val started = draft.sent.isNotEmpty()
    BentoButton(
        stringResource(if (started) StringsR.string.spaces_transfer_close else StringsR.string.common_action_cancel),
        actions.onClose,
        variant = BentoButtonVariant.Ghost,
        enabled = !draft.sending
    )
    if (draft.mustSelectAgain) return
    val send = when {
        started -> StringsR.string.common_action_retry
        draft.isMove -> StringsR.string.spaces_transfer_start_move
        else -> StringsR.string.spaces_transfer_start_copy
    }
    BentoButton(
        stringResource(send),
        actions.onSend,
        variant = BentoButtonVariant.Primary,
        enabled = draft.canSend || draft.sending,
        loading = draft.sending
    )
}

@Composable
internal fun TransferDialogBody(draft: TransferDraft, actions: TransferDialogActions) {
    if (draft.targets.size > 1) TargetChoice(draft, actions.onTarget)
    draft.target?.let { target ->
        val name = target.inSentence()
        if (!target.isPersonal) {
            Callout(
                tone = CalloutTone.Info,
                body = pluralStringResource(StringsR.plurals.spaces_transfer_visible, draft.selection.count, name),
                icon = BentoIcons.Eye
            )
        }
        if (draft.selection.folderIds.isNotEmpty()) DialogText(draft.selection.text(whole = true) + ".")
        DialogText(draft.consequence(name))
        FolderChoice(draft, actions)
    }
}

/** What is going on or went wrong, always in sight; null while nothing was asked for. */
internal fun TransferDraft.status(): (@Composable () -> Unit)? {
    if (!sending && problem == null) return null
    return { TransferDialogStatus(this) }
}

@Composable
private fun TransferDialogStatus(draft: TransferDraft) {
    if (draft.sending) {
        Text(
            stringResource(StringsR.string.spaces_transfer_preparing),
            Modifier.semantics { liveRegion = LiveRegionMode.Polite },
            color = BentoTheme.colors.ink,
            style = BentoTheme.typography.body
        )
    }
    draft.problem?.let { problem ->
        Callout(
            tone = CalloutTone.Danger,
            title = if (draft.sent.isEmpty()) {
                null
            } else {
                stringResource(
                    if (draft.mustSelectAgain) {
                        StringsR.string.spaces_transfer_partly_stopped
                    } else {
                        StringsR.string.spaces_transfer_partly_sent
                    }
                )
            },
            body = problem.text(),
            announce = BentoAnnounce.Assertive
        )
    }
}

@Composable
private fun TargetChoice(draft: TransferDraft, onTarget: (SpaceRef) -> Unit) = Column {
    DialogText(stringResource(StringsR.string.spaces_transfer_choose))
    draft.targets.forEach { space ->
        SpaceChoiceRow(
            space.label(),
            if (space.isPersonal) stringResource(StringsR.string.spaces_personal) else spaceName(space.name),
            selected = space.id == draft.target?.id,
            enabled = draft.canChange
        ) { onTarget(space) }
    }
}

/** What happens to the originals, and until when it can be undone. */
@Composable
private fun TransferDraft.consequence(target: String): String {
    if (!isMove) return stringResource(StringsR.string.spaces_transfer_copy_body, target)
    // Files are what an undo puts back, and nobody knows here whether a folder has any.
    val onlyFolders = selection.folderIds.size == selection.count
    // What a folder holds are several originals.
    val originals = if (selection.folderIds.isEmpty()) selection.count else MANY
    return listOfNotNull(
        pluralStringResource(
            StringsR.plurals.spaces_transfer_move_body,
            originals,
            source.inSentence(),
            target
        ),
        stringResource(
            if (onlyFolders) {
                StringsR.string.spaces_transfer_undo_folders
            } else {
                StringsR.string.spaces_transfer_undo_days
            }
        ),
        if (source.isPersonal) {
            null
        } else {
            pluralStringResource(
                StringsR.plurals.spaces_transfer_move_from_shared,
                selection.count,
                source.inSentence()
            )
        }
    ).joinToString(" ")
}

private const val MANY = 2

/** No folder until one is picked: the top of Archivos is not a folder. */
@Composable
private fun FolderChoice(draft: TransferDraft, actions: TransferDialogActions) = Column {
    val folder = draft.folder
    ListRow(
        headline = if (folder == null) {
            stringResource(StringsR.string.spaces_transfer_folder)
        } else {
            stringResource(StringsR.string.spaces_transfer_folder_chosen, folder.name)
        },
        leading = { BentoIcon(BentoIcons.FolderClosed, contentDescription = null, tint = BentoTheme.colors.inkMuted) },
        trailing = {
            BentoIcon(BentoIcons.ChevronRight, contentDescription = null, tint = BentoTheme.colors.inkSubtle)
        },
        enabled = draft.canChange,
        onClick = actions.onPickFolder
    )
    if (folder == null) {
        Text(
            stringResource(StringsR.string.spaces_transfer_folder_none),
            color = BentoTheme.colors.inkMuted,
            style = BentoTheme.typography.metadata
        )
    } else if (draft.canChange) {
        BentoTextAction(stringResource(StringsR.string.spaces_transfer_folder_clear), actions.onClearFolder)
    }
}
