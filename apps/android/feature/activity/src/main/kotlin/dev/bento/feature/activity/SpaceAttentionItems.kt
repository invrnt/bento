package dev.bento.feature.activity

import androidx.annotation.StringRes
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.res.stringResource
import dev.bento.designsystem.format.pluralCountResource
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.strings.R as StringsR

/*
 * What happened to the people of a shared space, in Actividad (api/shared-spaces-contract.md §8). The engine sends none
 * of these while shared spaces are off.
 */

/** Good to know, nothing to fix: the avatar and the status line do not ask for attention because of them. */
private val NEWS = setOf("space_joined", "space_member_joined", "space_bulk_trash")

/** Their `name` is the space's; in the other `space_*` kinds it is a person's. */
private val NAMED_AFTER_SPACE = setOf("space_joined", "space_removed", "space_closed")

internal val AttentionDto.isNews: Boolean get() = kind in NEWS

internal val AttentionDto.spaceId: String? get() = string("space_id")?.ifBlank { null }

/** The engine says where a notice leads; without its space there is nowhere to go. */
internal fun spaceActionOf(item: AttentionDto): AttentionAction = when {
    item.spaceId == null -> AttentionAction.None
    item.action == "open_space" -> AttentionAction.OpenSpace
    item.action == "open_space_people" -> AttentionAction.OpenSpacePeople
    item.action == "open_space_trash" -> AttentionAction.OpenSpaceTrash
    item.action == "dismiss_space" -> AttentionAction.DismissSpace
    else -> AttentionAction.None
}

/** The button of a notice about a space, or null when [entry] has none. */
@Composable
internal fun spaceButton(
    entry: AttentionEntry.Backend,
    actions: ActivityActions,
    navigation: ActivityNavigation
): Pair<String, () -> Unit>? {
    val spaceId = entry.item.spaceId ?: return null
    val (label, onSpace) = when (entry.action) {
        AttentionAction.OpenSpace -> StringsR.string.activity_action_open_space to navigation.onSpace
        AttentionAction.OpenSpacePeople -> StringsR.string.activity_action_open_people to navigation.onSpacePeople
        AttentionAction.OpenSpaceTrash -> StringsR.string.activity_action_open_space_trash to navigation.onSpaceTrash
        AttentionAction.DismissSpace -> StringsR.string.spaces_ended_ok to actions.onDismissSpace
        else -> return null
    }
    return stringResource(label) to { onSpace(spaceId) }
}

internal fun attentionIcon(entry: AttentionEntry): ImageVector = when ((entry as? AttentionEntry.Backend)?.item?.kind) {
    "space_join_request", "space_member_joined" -> BentoIcons.User
    "space_joined", "space_removed", "space_closed" -> BentoIcons.Users
    "space_key_changed", "space_keys_unreadable" -> BentoIcons.KeyRound
    "space_bulk_trash" -> BentoIcons.Trash2
    else -> BentoIcons.TriangleAlert
}

private data class SpaceCopy(@StringRes val title: Int, @StringRes val body: Int)

/** Titles take the space (%1$s) and the person (%2$s). */
private val copies = mapOf(
    "space_join_request" to SpaceCopy(
        StringsR.string.activity_attention_space_join_request,
        StringsR.string.activity_attention_space_join_request_body
    ),
    "space_joined" to SpaceCopy(
        StringsR.string.activity_attention_space_joined,
        StringsR.string.activity_attention_space_joined_body
    ),
    "space_member_joined" to SpaceCopy(
        StringsR.string.activity_attention_space_member_joined,
        StringsR.string.activity_attention_space_member_joined_body
    ),
    "space_removed" to SpaceCopy(
        StringsR.string.activity_attention_space_removed,
        StringsR.string.activity_attention_space_removed_body
    ),
    "space_closed" to SpaceCopy(
        StringsR.string.activity_attention_space_closed,
        StringsR.string.activity_attention_space_closed_body
    ),
    "space_key_changed" to SpaceCopy(
        StringsR.string.activity_attention_space_key_changed,
        StringsR.string.activity_attention_space_key_changed_body
    ),
    "space_keys_unreadable" to SpaceCopy(
        StringsR.string.activity_attention_space_keys_unreadable,
        StringsR.string.activity_attention_space_keys_unreadable_body
    )
)

/** Title and one sentence; null when [item] is not a notice about a space that this version knows. */
@Composable
internal fun spaceAttentionText(item: AttentionDto, spaceName: String?): Pair<String, String?>? {
    val given = item.string("name")?.ifBlank { null }
    val ownName = given.takeIf { item.kind in NAMED_AFTER_SPACE }
    val person = given ?: stringResource(StringsR.string.spaces_news_someone)
    val space = ownName ?: spaceName ?: stringResource(StringsR.string.activity_attention_space_unnamed)
    if (item.kind == "space_bulk_trash") {
        val title = pluralCountResource(
            StringsR.plurals.activity_attention_space_bulk_trash,
            item.int("count") ?: 0,
            person,
            space
        )
        return title to stringResource(StringsR.string.activity_attention_space_bulk_trash_body)
    }
    val copy = copies[item.kind] ?: return null
    return stringResource(copy.title, space, person) to stringResource(copy.body)
}
