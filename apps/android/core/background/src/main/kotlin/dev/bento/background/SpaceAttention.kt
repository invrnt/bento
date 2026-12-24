package dev.bento.background

import android.content.Context
import dev.bento.strings.R as StringsR

/**
 * What happened to the people of a shared space (api/shared-spaces-contract.md §8), once per thing that happened. The
 * event carries no name and no space, so neither does the text.
 */
internal object SpaceAttention {
    private data class Copy(
        val title: Int,
        val text: Int,
        val action: Int = StringsR.string.common_action_review,
        val target: OpenTarget = OpenTarget.Spaces
    )

    /**
     * Ajustes › Espacios marks the space that has a request, ended or cannot be read, so the tap goes there. It says
     * nothing about these: their item of Actividad does, with the way to the library, the people or the trash.
     */
    private val activity = OpenTarget.Activity

    private val copies = mapOf(
        "space_join_request" to
            Copy(StringsR.string.spaces_notif_request_title, StringsR.string.spaces_notif_request_text),
        "space_joined" to Copy(
            StringsR.string.spaces_notif_joined_title,
            StringsR.string.spaces_notif_joined_text,
            StringsR.string.spaces_notif_open,
            activity
        ),
        "space_member_joined" to Copy(
            StringsR.string.spaces_notif_member_title,
            StringsR.string.spaces_notif_member_text,
            target = activity
        ),
        "space_removed" to
            Copy(StringsR.string.spaces_notif_removed_title, StringsR.string.spaces_notif_removed_text),
        "space_closed" to
            Copy(StringsR.string.spaces_notif_closed_title, StringsR.string.spaces_notif_closed_text),
        "space_key_changed" to Copy(
            StringsR.string.spaces_notif_key_title,
            StringsR.string.spaces_notif_key_text,
            target = activity
        ),
        "space_keys_unreadable" to
            Copy(StringsR.string.spaces_notif_keys_title, StringsR.string.spaces_notif_keys_text),
        "space_bulk_trash" to Copy(
            StringsR.string.spaces_notif_trash_title,
            StringsR.string.spaces_notif_trash_text,
            target = activity
        )
    )

    fun isAbout(code: String): Boolean = code in copies

    fun text(context: Context, code: String): NotificationText {
        val copy = copies.getValue(code)
        return NotificationText(
            context.getString(copy.title),
            context.getString(copy.text),
            context.getString(copy.action),
            copy.target
        )
    }
}
