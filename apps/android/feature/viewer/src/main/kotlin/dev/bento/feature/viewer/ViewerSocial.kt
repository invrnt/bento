package dev.bento.feature.viewer

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.input.clearText
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.unit.dp
import dev.bento.api.generated.SpaceCommentResponse
import dev.bento.api.generated.SpaceSocialResponse
import dev.bento.designsystem.component.BentoIcon
import dev.bento.designsystem.component.BentoIconButton
import dev.bento.designsystem.component.BentoSheet
import dev.bento.designsystem.component.BentoTextAction
import dev.bento.designsystem.component.BentoTextField
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR
import java.text.NumberFormat
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale

enum class SocialError { Limit, Other }

/** Likes and comments of the item on screen, in a shared space; [people] names everyone who ever was in it. */
data class SocialUi(
    val assetId: String,
    val spaceId: String,
    val social: SpaceSocialResponse,
    val people: Map<Long, String> = emptyMap(),
    val busy: Boolean = false,
    val error: SocialError? = null
)

/** What the viewer shows and does with likes and comments; null in Mi espacio. */
class ViewerSocial(
    val ui: SocialUi?,
    val onLike: () -> Unit = {},
    val onAdd: (String) -> Unit = {},
    val onEdit: (String, String) -> Unit = { _, _ -> },
    val onDelete: (String) -> Unit = {}
)

/** What the list shows: a comment its author deleted is gone; one the organizer deleted leaves a line saying so. */
internal fun visibleComments(social: SpaceSocialResponse): List<SpaceCommentResponse> =
    social.comments.filter { !it.deleted || it.deletedByUserId != it.authorUserId }

private const val NAMED_AT_MOST = 3

/** "Tú, Ana y Beto", "Ana, Beto, Carlos y 2 más", "A nadie le gusta todavía". */
@Composable
internal fun likesLine(ui: SocialUi): String {
    val social = ui.social
    val you = stringResource(StringsR.string.social_you)
    val someone = stringResource(StringsR.string.social_someone)
    val names = buildList {
        if (social.likes.likedByMe) add(you)
        social.likes.userIds.filter { it != social.meUserId }.forEach { add(ui.people[it] ?: someone) }
    }
    if (names.isEmpty()) return stringResource(StringsR.string.social_likes_none)
    val shown = names.take(NAMED_AT_MOST)
    val rest = names.size - shown.size
    return if (rest > 0) {
        stringResource(StringsR.string.social_likes_more, shown.joinToString(", "), rest)
    } else {
        joinNames(shown)
    }
}

/** "Ana", "Ana y Beto", "Tú, Ana y Beto" (Spanish and English share the shape with their own "y"/"and"). */
@Composable
private fun joinNames(names: List<String>): String {
    if (names.size == 1) return names.first()
    val and = if (LocalConfiguration.current.locales[0].language == "es") " y " else " and "
    return names.dropLast(1).joinToString(", ") + and + names.last()
}

/** "17:05" today, "14 mar 2024, 17:05" before (Android's own patterns, the same on every machine). */
internal fun commentTime(
    value: String?,
    now: Instant = Instant.now(),
    zone: ZoneId = ZoneId.systemDefault(),
    locale: Locale = Locale.getDefault()
): String? {
    val at = value?.let { runCatching { Instant.parse(it) }.getOrNull() } ?: return null
    val today = at.atZone(zone).toLocalDate() == now.atZone(zone).toLocalDate()
    val skeleton = if (today) "jmm" else "yMMMdjmm"
    val pattern = android.text.format.DateFormat.getBestDateTimePattern(locale, skeleton)
    return DateTimeFormatter.ofPattern(pattern, locale).withZone(zone).format(at)
}

/** Above the actions bar in a shared space: `Me gusta` with its count, and the comments with theirs. */
@Composable
internal fun SocialRow(ui: SocialUi, onLike: () -> Unit, onComments: () -> Unit, modifier: Modifier = Modifier) {
    val likes = ui.social.likes
    val count = visibleComments(ui.social).count { !it.deleted }
    val numbers = NumberFormat.getIntegerInstance()
    Row(modifier.padding(horizontal = 16.dp, vertical = 8.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        val likeLabel =
            stringResource(if (likes.likedByMe) StringsR.string.social_like_undo else StringsR.string.social_like)
        Pill(
            icon = if (likes.likedByMe) BentoIcons.ThumbsUpFilled else BentoIcons.ThumbsUp,
            text = if (likes.count > 0) numbers.format(likes.count) else stringResource(StringsR.string.social_like),
            description = if (likes.count > 0) "$likeLabel · ${numbers.format(likes.count)}" else likeLabel,
            highlighted = likes.likedByMe,
            enabled = !ui.busy,
            onClick = onLike,
            modifier = Modifier.testTag(ViewerTestTags.Like)
        )
        Pill(
            icon = BentoIcons.MessageCircle,
            text = if (count > 0) numbers.format(count) else stringResource(StringsR.string.social_comments),
            description = if (count > 0) {
                pluralStringResource(StringsR.plurals.social_comments_count, count, numbers.format(count))
            } else {
                stringResource(StringsR.string.social_comments)
            },
            highlighted = false,
            enabled = true,
            onClick = onComments,
            modifier = Modifier.testTag(ViewerTestTags.Comments)
        )
    }
}

@Composable
private fun Pill(
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    text: String,
    description: String,
    highlighted: Boolean,
    enabled: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier
) {
    val c = BentoTheme.colors
    Row(
        modifier
            .heightIn(min = 40.dp)
            .clip(CircleShape)
            .background(c.black.copy(alpha = 0.45f))
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
            .semantics(mergeDescendants = true) {
                contentDescription = description
                selected = highlighted
            }
            .padding(horizontal = 16.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp)
    ) {
        BentoIcon(icon, null, tint = if (highlighted) c.accent else c.white, size = 18.dp)
        Text(text, color = c.white, style = BentoTheme.typography.labelStrong)
    }
}

/** The comments of the item, who likes it, and the field to write one; a sheet over the viewer. */
@Composable
internal fun CommentsSheet(social: ViewerSocial, onDismiss: () -> Unit) {
    val ui = social.ui ?: return
    BentoSheet(onDismissRequest = onDismiss, title = stringResource(StringsR.string.social_comments)) {
        CommentsContent(ui, social)
    }
}

@Composable
internal fun CommentsContent(ui: SocialUi, social: ViewerSocial, modifier: Modifier = Modifier) {
    val c = BentoTheme.colors
    val comments = visibleComments(ui.social)
    Column(modifier.fillMaxWidth().testTag(ViewerTestTags.CommentsSheet)) {
        Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.padding(bottom = 12.dp)) {
            BentoIcon(
                if (ui.social.likes.likedByMe) BentoIcons.ThumbsUpFilled else BentoIcons.ThumbsUp,
                null,
                tint = if (ui.social.likes.likedByMe) c.accent else c.inkMuted,
                size = 18.dp
            )
            Spacer(Modifier.width(8.dp))
            Text(likesLine(ui), color = c.inkMuted, style = BentoTheme.typography.body)
        }
        if (comments.isEmpty()) {
            Text(
                stringResource(StringsR.string.social_comments_empty),
                color = c.inkMuted,
                style = BentoTheme.typography.body,
                modifier = Modifier.padding(vertical = 16.dp)
            )
        }
        LazyColumn(
            Modifier.fillMaxWidth().heightIn(max = 420.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp)
        ) {
            items(comments, key = { it.id }) { comment -> CommentRow(ui, comment, social) }
        }
        notReadingLine(ui)?.let {
            Text(
                it,
                color = c.inkSubtle,
                style = BentoTheme.typography.caption,
                modifier = Modifier.padding(top = 16.dp)
            )
        }
        ui.error?.let {
            Text(
                stringResource(
                    if (it ==
                        SocialError.Limit
                    ) {
                        StringsR.string.social_error_limit
                    } else {
                        StringsR.string.social_error_other
                    }
                ),
                color = c.dangerInk,
                style = BentoTheme.typography.body,
                modifier = Modifier.padding(top = 12.dp)
            )
        }
        Composer(
            busy = ui.busy,
            label = stringResource(StringsR.string.social_compose),
            onSubmit = social.onAdd,
            modifier = Modifier.padding(top = 16.dp)
        )
    }
}

@Composable
private fun notReadingLine(ui: SocialUi): String? {
    val ids = ui.social.notReadingUserIds
    if (ids.isEmpty()) return null
    val someone = stringResource(StringsR.string.social_someone)
    val names = joinNames(ids.map { ui.people[it] ?: someone })
    return pluralStringResource(StringsR.plurals.social_not_reading, ids.size, names)
}

@Composable
private fun CommentRow(ui: SocialUi, comment: SpaceCommentResponse, social: ViewerSocial) {
    val c = BentoTheme.colors
    val me = ui.social.meUserId
    val you = stringResource(StringsR.string.social_you)
    val someone = stringResource(StringsR.string.social_someone)
    fun nameOf(id: Long?): String = when (id) {
        null -> someone
        me -> you
        else -> ui.people[id] ?: someone
    }
    if (comment.deleted) {
        DeletedLine(comment.deletedByUserId?.let(::nameOf))
        return
    }
    var editing by remember(comment.id) { mutableStateOf(false) }
    val name = nameOf(comment.authorUserId)
    Row(Modifier.fillMaxWidth()) {
        Box(
            Modifier.size(32.dp).clip(CircleShape).background(c.accentSoft),
            contentAlignment = Alignment.Center
        ) {
            Text(name.take(1).uppercase(), color = c.accentInk, style = BentoTheme.typography.labelStrong)
        }
        Spacer(Modifier.width(12.dp))
        Column(Modifier.weight(1f)) {
            val meta = listOfNotNull(
                commentTime(comment.createdAt, locale = LocalConfiguration.current.locales[0]),
                stringResource(StringsR.string.social_comment_edited).takeIf { comment.edited },
                stringResource(StringsR.string.social_comment_pending).takeIf { comment.pending }
            ).joinToString(" · ")
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(name, color = c.ink, style = BentoTheme.typography.bodyStrong)
                if (meta.isNotEmpty()) {
                    Spacer(Modifier.width(8.dp))
                    Text(meta, color = c.inkSubtle, style = BentoTheme.typography.caption)
                }
            }
            if (editing) {
                Composer(
                    busy = ui.busy,
                    label = stringResource(StringsR.string.social_comment_edit),
                    initial = comment.text.orEmpty(),
                    onSubmit = { text ->
                        social.onEdit(comment.id, text)
                        editing = false
                    },
                    onCancel = { editing = false }
                )
            } else {
                Text(comment.text.orEmpty(), color = c.ink, style = BentoTheme.typography.body)
            }
            if (!editing) {
                CommentActions(comment, onEdit = {
                    editing = true
                }, onDelete = { social.onDelete(comment.id) })
            }
        }
    }
}

/** `Editar` for its author, `Eliminar` for its author or the organizer. */
@Composable
private fun CommentActions(comment: SpaceCommentResponse, onEdit: () -> Unit, onDelete: () -> Unit) {
    if (!comment.canEdit && !comment.canDelete) return
    Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
        if (comment.canEdit) BentoTextAction(stringResource(StringsR.string.social_comment_edit), onEdit)
        if (comment.canDelete) BentoTextAction(stringResource(StringsR.string.social_comment_delete), onDelete)
    }
}

@Composable
private fun DeletedLine(by: String?) {
    Text(
        if (by != null) {
            stringResource(StringsR.string.social_comment_deleted_by, by)
        } else {
            stringResource(StringsR.string.social_comment_deleted)
        },
        color = BentoTheme.colors.inkSubtle,
        style = BentoTheme.typography.body.copy(fontStyle = FontStyle.Italic)
    )
}

@Composable
private fun Composer(
    busy: Boolean,
    label: String,
    onSubmit: (String) -> Unit,
    modifier: Modifier = Modifier,
    initial: String = "",
    onCancel: (() -> Unit)? = null
) {
    val state = rememberTextFieldState(initial)
    val ready = state.text.isNotBlank() && !busy
    Row(modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        BentoTextField(
            state = state,
            label = label,
            placeholder = if (onCancel == null) label else null,
            hideLabel = true,
            singleLine = false,
            modifier = Modifier.weight(1f).testTag(ViewerTestTags.CommentField)
        )
        if (onCancel != null) {
            BentoTextAction(stringResource(StringsR.string.social_comment_cancel), onCancel)
        }
        BentoIconButton(
            BentoIcons.SendHorizontal,
            stringResource(
                if (onCancel == null) StringsR.string.social_compose_send else StringsR.string.social_comment_save
            ),
            {
                onSubmit(state.text.toString())
                if (onCancel == null) state.clearText()
            },
            enabled = ready
        )
    }
}
