package dev.bento.designsystem.format

import android.content.res.Resources
import androidx.annotation.PluralsRes
import dev.bento.strings.R as StringsR

/**
 * What somebody added to a shared space, in the same words on the strip of Fotos and in the notification: "fotos" only
 * when all of them are photos or videos, "archivos" when none is, "elementos" otherwise. The number is the total.
 */
public object SpaceNewsText {
    /** "Carlos añadió 24 fotos". */
    public fun message(resources: Resources, name: String?, count: Int, mediaCount: Int): String = resources.getString(
        StringsR.string.spaces_news_message,
        person(resources, name),
        BentoFormat.plural(resources, what(count, mediaCount), count)
    )

    /** "Carlos añadió 24 fotos a Familia". */
    public fun inSpace(resources: Resources, name: String?, count: Int, mediaCount: Int, space: String?): String =
        resources.getString(
            StringsR.string.spaces_news_notification,
            person(resources, name),
            BentoFormat.plural(resources, what(count, mediaCount), count),
            space?.ifBlank { null } ?: resources.getString(StringsR.string.spaces_unnamed)
        )

    private fun person(resources: Resources, name: String?): String =
        name?.ifBlank { null } ?: resources.getString(StringsR.string.spaces_news_someone)

    @PluralsRes
    private fun what(count: Int, mediaCount: Int): Int = when (mediaCount) {
        count -> StringsR.plurals.spaces_news_photos
        0 -> StringsR.plurals.spaces_news_files
        else -> StringsR.plurals.spaces_news_items
    }
}
