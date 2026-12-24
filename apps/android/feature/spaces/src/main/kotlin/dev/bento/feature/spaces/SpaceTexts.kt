package dev.bento.feature.spaces

import androidx.compose.runtime.Composable
import androidx.compose.ui.res.stringResource
import dev.bento.api.generated.SpaceResponse
import dev.bento.data.SpaceRef
import dev.bento.data.SpaceValues
import dev.bento.data.endedByMe
import dev.bento.data.isOwner
import dev.bento.data.isPersonal
import dev.bento.data.needsAttention
import dev.bento.data.ref
import dev.bento.designsystem.component.SpaceLabel
import dev.bento.designsystem.format.formatCount
import dev.bento.designsystem.format.pluralCountResource
import dev.bento.strings.R as StringsR

/** What the design system shows for a space; null for Mi espacio. */
@Composable
fun SpaceRef.label(): SpaceLabel? =
    if (isPersonal) null else SpaceLabel(id, spaceName(name), color)

@Composable
internal fun SpaceResponse.displayName(): String = when {
    isPersonal -> stringResource(StringsR.string.spaces_personal)
    else -> spaceName(name)
}

@Composable
internal fun SpaceResponse.label(): SpaceLabel? = ref.label()

/** "Organizador/a · 3 personas", read by TalkBack after the name. */
@Composable
internal fun SpaceResponse.supportingText(): String {
    if (isPersonal) return stringResource(StringsR.string.spaces_personal_supporting)
    val role = stringResource(if (isOwner) StringsR.string.spaces_role_owner else StringsR.string.spaces_role_member)
    val count = membersCount.toInt()
    val line = stringResource(
        StringsR.string.spaces_row_supporting,
        role,
        pluralCountResource(StringsR.plurals.spaces_people, count)
    )
    if (!needsAttention) return line
    return stringResource(
        StringsR.string.spaces_row_supporting,
        line,
        stringResource(StringsR.string.spaces_attention)
    )
}

/** "Ana te quitó de Familia", "Eliminaste Familia" or "Ya no tienes acceso a Familia". */
@Composable
internal fun SpaceResponse.endedText(): String {
    val space = displayName()
    val organizer = owner?.name?.ifBlank { null }
    return when {
        state == SpaceValues.LEFT -> stringResource(StringsR.string.spaces_ended_left, space)

        endedByMe -> stringResource(StringsR.string.spaces_ended_closed_by_me, space)

        state == SpaceValues.REMOVED && organizer != null ->
            stringResource(StringsR.string.spaces_ended_removed, organizer, space)

        state == SpaceValues.CLOSED && organizer != null ->
            stringResource(StringsR.string.spaces_ended_closed, organizer, space)

        else -> stringResource(StringsR.string.spaces_ended_other, space)
    }
}

/** "Descargando Familia… 1.240 de 3.000". */
@Composable
internal fun SpaceResponse.bootstrapText(): String {
    val progress = bootstrap
    if (progress == null || progress.total <= 0) {
        return stringResource(StringsR.string.spaces_bootstrap, displayName())
    }
    return stringResource(
        StringsR.string.spaces_bootstrap_progress,
        displayName(),
        formatCount(progress.done),
        formatCount(progress.total)
    )
}
