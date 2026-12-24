package dev.bento.feature.collections

import android.text.format.DateUtils
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import dev.bento.api.generated.SpaceMemberResponse
import dev.bento.data.SpaceRef
import dev.bento.data.SpaceValues
import dev.bento.data.SpacesState
import dev.bento.data.isOwner
import dev.bento.designsystem.component.BentoIcon
import dev.bento.designsystem.component.BentoSheet
import dev.bento.designsystem.component.ErrorState
import dev.bento.designsystem.format.pluralCountResource
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR
import java.time.OffsetDateTime

/**
 * What the trash of a shared space needs besides its items (product/shared-spaces.md): who may delete each one
 * forever, and how many `Vaciar papelera` leaves. The engine has the last word; this only avoids offering what it
 * would refuse.
 */
@Immutable
data class SharedTrash(
    val name: String,
    val organizer: String? = null,
    val organizing: Boolean = false,
    /** Who this person is in the space; null before the list of people answers, or when it could not be read. */
    val me: Long? = null,
    val meAsked: Boolean = false,
    /** Items that would stay; null until they are counted. */
    val stays: Int? = null,
    /** What emptying would do could not be counted: it is not offered until it can. */
    val countFailed: Boolean = false
) {
    /** Whose each item is, for sure: what a count of the items that go and stay needs. */
    val knowsMine: Boolean get() = organizing || me != null

    /** The organizer deletes anything; the others, what they added and what nobody is recorded for. */
    fun canPurge(addedBy: Long?): Boolean = when {
        organizing || addedBy == null -> true
        me == null -> meAsked
        else -> addedBy == me
    }

    companion object {
        fun of(space: SpaceRef, state: SpacesState): SharedTrash? {
            if (space.isPersonal) return null
            val found = (state as? SpacesState.Ready)?.find(space.id)
            return SharedTrash(
                name = found?.name ?: space.name.orEmpty(),
                organizer = found?.owner?.name,
                organizing = found?.isOwner == true
            )
        }
    }
}

/** [members] as `GET /spaces/{id}/members` gave them; null when it failed: then the engine decides. */
internal fun SharedTrash.knowing(members: List<SpaceMemberResponse>?): SharedTrash {
    val mine = members?.firstOrNull { it.me } ?: return copy(meAsked = true)
    return copy(me = mine.userId, meAsked = true, organizing = organizing || mine.role == SpaceValues.OWNER)
}

/** What is known about the space now, with what was found out about its people and its items before. */
internal fun SharedTrash.keeping(known: SharedTrash?): SharedTrash = if (known == null) {
    this
} else {
    known.copy(name = name, organizer = organizer ?: known.organizer, organizing = organizing || known.organizing)
}

@Composable
internal fun SharedTrash.onlyTheirs(): String = organizer?.let {
    stringResource(StringsR.string.spaces_trash_only_theirs, it)
} ?: stringResource(StringsR.string.spaces_trash_only_theirs_unknown)

/** "Eliminado por Carlos · hace 2 días"; null when this phone does not know who. */
@Composable
internal fun deletedBy(item: TrashItem, nowMs: Long): String? {
    val person = item.deletedBy ?: return null
    val text = stringResource(StringsR.string.spaces_trash_deleted_by, person)
    val at = item.deletedAt?.let { runCatching { OffsetDateTime.parse(it).toInstant().toEpochMilli() }.getOrNull() }
        ?: return text
    val ago = DateUtils.getRelativeTimeSpanString(at.coerceAtMost(nowMs), nowMs, DateUtils.DAY_IN_MILLIS)
    return stringResource(StringsR.string.common_metadata_pair, text, ago.toString())
}

/** `Vaciar papelera` when everything in it is of other people. */
@Composable
internal fun NothingToEmpty(onClose: () -> Unit) =
    BentoSheet(onDismissRequest = onClose, title = stringResource(StringsR.string.collections_trash_empty_action)) {
        Text(
            stringResource(StringsR.string.spaces_trash_nothing_yours),
            color = BentoTheme.colors.inkMuted,
            style = BentoTheme.typography.body,
            modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp)
        )
    }

/** `Vaciar papelera` when what it would delete could not be counted: it never asks with numbers that may be wrong. */
@Composable
internal fun CannotCount(onRetry: () -> Unit, onClose: () -> Unit) =
    BentoSheet(onDismissRequest = onClose, title = stringResource(StringsR.string.collections_trash_empty_action)) {
        ErrorState(
            stringResource(StringsR.string.spaces_trash_count_failed),
            Modifier.fillMaxWidth().padding(24.dp),
            onRetry = onRetry
        )
    }

/** In place of `Eliminar para siempre` when it is not this person's to delete. */
@Composable
internal fun OnlyTheirsRow(shared: SharedTrash) = Row(
    Modifier.fillMaxWidth().heightIn(min = 56.dp).padding(horizontal = 16.dp, vertical = 8.dp),
    verticalAlignment = Alignment.CenterVertically,
    horizontalArrangement = Arrangement.spacedBy(16.dp)
) {
    BentoIcon(BentoIcons.Lock, null, tint = BentoTheme.colors.inkMuted)
    Text(shared.onlyTheirs(), color = BentoTheme.colors.inkMuted, style = BentoTheme.typography.body)
}

/** What the `Vaciar papelera` confirmation adds in a shared space. */
@Composable
internal fun SharedTrash.emptyNote(): String = listOfNotNull(
    stringResource(StringsR.string.spaces_trash_empty_body, name),
    stays?.takeIf { it > 0 }?.let { pluralCountResource(StringsR.plurals.spaces_trash_leaves, it) }
).joinToString(" ")
