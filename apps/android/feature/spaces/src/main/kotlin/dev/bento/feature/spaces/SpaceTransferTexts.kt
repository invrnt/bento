package dev.bento.feature.spaces

import androidx.annotation.PluralsRes
import androidx.annotation.StringRes
import androidx.compose.runtime.Composable
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import dev.bento.data.ApiProblem
import dev.bento.data.SpaceRef
import dev.bento.data.SpacesState
import dev.bento.designsystem.component.SpaceTransferSelection
import dev.bento.designsystem.format.formatCount
import dev.bento.designsystem.format.pluralCountResource
import dev.bento.strings.R as StringsR

/** How sentences call a space: "tu espacio" for the personal one. */
@Composable
internal fun SpaceRef.inSentence(): String =
    if (isPersonal) stringResource(StringsR.string.spaces_transfer_personal) else spaceName(name)

@Composable
internal fun spaceName(name: String?): String =
    name?.ifBlank { null } ?: stringResource(StringsR.string.spaces_unnamed)

@Composable
internal fun SpacesState.nameOf(spaceId: String): String =
    ((this as? SpacesState.Ready)?.find(spaceId)?.let { SpaceRef(it.id, it.name) } ?: SpaceRef(spaceId)).inSentence()

/** "2 elementos y 1 carpeta y todo lo que contiene"; [whole] adds what goes with the folders. */
@Composable
internal fun SpaceTransferSelection.text(whole: Boolean = false): String {
    val folders = folderIds.size
    val items = count - folders
    val foldersText = pluralCountResource(
        if (whole) StringsR.plurals.spaces_transfer_folders_whole else StringsR.plurals.spaces_transfer_folders,
        folders
    )
    val itemsText = pluralCountResource(StringsR.plurals.spaces_transfer_items, items)
    return when {
        folders == 0 -> itemsText
        items == 0 -> foldersText
        else -> stringResource(StringsR.string.spaces_transfer_items_and_folders, itemsText, foldersText)
    }
}

/** What the group is doing or how it ended, in one line. */
@Composable
internal fun TransferGroup.title(nameOf: @Composable (String) -> String): String {
    val target = nameOf(targetId)
    return when (phase) {
        TransferPhase.Copying -> counted(
            total,
            if (isMove) StringsR.plurals.spaces_transfer_moving else StringsR.plurals.spaces_transfer_copying,
            if (isMove) StringsR.string.spaces_transfer_moving_empty else StringsR.string.spaces_transfer_copying_empty,
            target
        )

        TransferPhase.Uploading -> stringResource(StringsR.string.spaces_transfer_uploading, target)

        TransferPhase.Cancelling -> stringResource(StringsR.string.spaces_transfer_cancelling)

        TransferPhase.Undoing -> stringResource(StringsR.string.spaces_transfer_undoing)

        TransferPhase.Undone -> undoneTitle(nameOf(sourceId))

        TransferPhase.Cancelled -> counted(
            done,
            StringsR.plurals.spaces_transfer_cancelled,
            StringsR.string.spaces_transfer_cancelled_none,
            target
        )

        else -> endedTitle(target)
    }
}

@Composable
private fun TransferGroup.endedTitle(target: String): String = when {
    phase == TransferPhase.Failed -> stringResource(
        if (isMove) StringsR.string.spaces_transfer_failed_move else StringsR.string.spaces_transfer_failed_copy,
        target
    )

    isMove -> counted(done, StringsR.plurals.spaces_transfer_moved, StringsR.string.spaces_transfer_moved_empty, target)

    else -> counted(
        done,
        StringsR.plurals.spaces_transfer_copied,
        StringsR.string.spaces_transfer_copied_empty,
        target
    )
}

@Composable
private fun counted(count: Int, @PluralsRes some: Int, @StringRes none: Int, space: String): String =
    if (count == 0) stringResource(none, space) else pluralCountResource(some, count, space)

/** Never "Deshecho" alone when something, or everything, did not come back. */
@Composable
private fun TransferGroup.undoneTitle(source: String): String = when {
    notReturned == 0 && returned == 0 -> stringResource(StringsR.string.spaces_transfer_undone_untouched, source)
    notReturned == 0 -> stringResource(StringsR.string.spaces_transfer_undone, source)
    returned == 0 -> stringResource(StringsR.string.spaces_transfer_undone_none, source)
    else -> pluralCountResource(StringsR.plurals.spaces_transfer_undone_some, returned, source)
}

/** What to expect while it runs; null once it ended. */
@Composable
internal fun TransferGroup.hint(nameOf: @Composable (String) -> String): String? = when (phase) {
    TransferPhase.Copying -> if (isMove) {
        stringResource(StringsR.string.spaces_transfer_hint_moving, nameOf(targetId))
    } else {
        stringResource(StringsR.string.spaces_transfer_hint_copying)
    }

    TransferPhase.Uploading -> stringResource(StringsR.string.spaces_transfer_hint_uploading)

    TransferPhase.Cancelling -> stringResource(StringsR.string.spaces_transfer_hint_cancelling)

    TransferPhase.Undoing -> stringResource(StringsR.string.spaces_transfer_hint_undoing, nameOf(targetId))

    else -> null
}

/** What did not go through: how many first, then why. Empty when all of it did. */
@Composable
internal fun TransferGroup.problemLines(nameOf: @Composable (String) -> String): List<String> {
    val undone = phase == TransferPhase.Undone || phase == TransferPhase.Undoing
    val lines = mutableListOf<String>()
    if (phase == TransferPhase.Undone && notReturned > 0) {
        lines += pluralCountResource(StringsR.plurals.spaces_transfer_not_returned, notReturned)
    } else if (failed > 0) {
        lines += pluralCountResource(StringsR.plurals.spaces_transfer_failed_count, failed)
    }
    if (!undone && originalsStay) {
        lines += pluralStringResource(StringsR.plurals.spaces_transfer_originals_stay, failed)
    }
    if (phase == TransferPhase.Cancelled && cancelled > 0) {
        lines += pluralCountResource(StringsR.plurals.spaces_transfer_skipped, cancelled)
    }
    lines += failureReasons()
    if (unsent) lines += unsentText(nameOf(sourceId))
    return lines
}

/** Nothing was lost: what was not sent is where it was. */
@Composable
internal fun unsentText(source: String): String = stringResource(StringsR.string.spaces_transfer_unsent, source)

@Composable
internal fun UnsentPart.title(target: String): String = stringResource(
    if (isMove) StringsR.string.spaces_transfer_unsent_move else StringsR.string.spaces_transfer_unsent_copy,
    target
)

@Composable
private fun TransferGroup.failureReasons(): List<String> {
    // Two codes may read the same.
    val reasons = failures.entries.groupBy({ failureText(it.key) }, { it.value }).mapValues { it.value.sum() }
    // The engine lists the first ones only: with more of them the numbers of each reason would be wrong.
    val counted = exact && reasons.size > 1
    return reasons.map { (reason, count) ->
        if (counted) {
            stringResource(StringsR.string.spaces_transfer_failure_counted, stringResource(reason), formatCount(count))
        } else {
            stringResource(reason)
        }
    }
}

@StringRes
private fun failureText(code: String): Int = when (code) {
    "asset_not_found" -> StringsR.string.spaces_transfer_failure_not_found
    "disk_full" -> StringsR.string.spaces_transfer_failure_disk_full
    "integrity_failed", "storage_unavailable" -> StringsR.string.spaces_transfer_failure_unreadable
    "space_not_found" -> StringsR.string.spaces_transfer_failure_space_gone
    "space_not_ready" -> StringsR.string.spaces_transfer_failure_not_ready
    "space_transfer_copy_gone" -> StringsR.string.spaces_transfer_failure_copy_gone
    "space_transfer_copy_unverified" -> StringsR.string.spaces_transfer_failure_copy_unverified
    "space_transfer_upload_failed" -> StringsR.string.spaces_transfer_failure_upload
    else -> StringsR.string.spaces_transfer_failure_generic
}

/** Why a transfer, its cancel or its undo was refused. */
@Composable
internal fun TransferProblem.text(): String {
    if (tooMany) return stringResource(StringsR.string.spaces_transfer_error_too_many, formatCount(max ?: MAX_IDS))
    return stringResource(if (code == "validation_failed") refusalText(reason) else errorText(code))
}

/** The engine names the most only for a selection; the most ids of one request are fixed (contract §7). */
private const val MAX_IDS = 2_000L

@StringRes
private fun refusalText(reason: String?): Int = when (reason) {
    "nothing_selected" -> StringsR.string.spaces_transfer_error_nothing
    "same_space" -> StringsR.string.spaces_transfer_error_same_space
    else -> StringsR.string.spaces_error_generic
}

@StringRes
private fun errorText(code: String): Int = when (code) {
    "asset_not_found" -> StringsR.string.spaces_transfer_error_asset_gone
    "disk_full" -> StringsR.string.spaces_transfer_error_disk_full
    "folder_not_found" -> StringsR.string.spaces_transfer_error_folder_gone
    "selection_not_found" -> StringsR.string.spaces_transfer_error_expired
    "space_mismatch" -> StringsR.string.spaces_transfer_error_mismatch
    "space_not_found", "spaces_disabled" -> StringsR.string.spaces_transfer_error_space_gone
    "space_not_ready" -> StringsR.string.spaces_transfer_error_not_ready
    "space_transfer_not_found" -> StringsR.string.spaces_transfer_error_forgotten
    ApiProblem.NETWORK -> StringsR.string.spaces_transfer_error_network
    else -> StringsR.string.spaces_error_generic
}
