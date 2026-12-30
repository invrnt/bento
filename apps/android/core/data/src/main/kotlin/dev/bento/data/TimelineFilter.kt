package dev.bento.data

/**
 * A server-side view of the photo timeline (`GET /photos/timeline?filter=` and `/photos/timeline/index?filter=`,
 * api/photo-backup-contract.md §3.4). Favoritos, Videos, Capturas, Movimiento, album detail and a device's photos all
 * reuse the same positional grid with their own cursor and month index.
 */
sealed interface TimelineFilter {
    /** The `filter` query value: `all|favorites|videos|screenshots|motion|album:<id>|device:<id>|person:<id>`. */
    val wire: String

    data object All : TimelineFilter {
        override val wire: String = "all"
    }

    data object Favorites : TimelineFilter {
        override val wire: String = "favorites"
    }

    data object Videos : TimelineFilter {
        override val wire: String = "videos"
    }

    data object Screenshots : TimelineFilter {
        override val wire: String = "screenshots"
    }

    data object Motion : TimelineFilter {
        override val wire: String = "motion"
    }

    data class Album(val id: String) : TimelineFilter {
        override val wire: String get() = "album:$id"
    }

    data class Device(val id: String) : TimelineFilter {
        override val wire: String get() = "device:$id"
    }

    /** One person's or unnamed group's photos (People, api/people-contract.md). */
    data class Person(val id: String) : TimelineFilter {
        override val wire: String get() = "person:$id"
    }

    companion object {
        /** Inverse of [wire] (navigation arguments); null for an unknown or empty value. */
        fun parse(wire: String?): TimelineFilter? {
            val raw = wire?.trim().orEmpty()
            val value = raw.substringAfter(':', "")
            return when {
                raw == All.wire -> All
                raw == Favorites.wire -> Favorites
                raw == Videos.wire -> Videos
                raw == Screenshots.wire -> Screenshots
                raw == Motion.wire -> Motion
                raw.startsWith("album:") && value.isNotEmpty() -> Album(value)
                raw.startsWith("device:") && value.isNotEmpty() -> Device(value)
                raw.startsWith("person:") && value.isNotEmpty() -> Person(value)
                else -> null
            }
        }
    }
}

/** Bulk actions of `POST /photos/bulk` (`PhotoBulkRequest.action`). */
object PhotoBulkActions {
    const val FAVORITE = "favorite"
    const val UNFAVORITE = "unfavorite"
    const val TRASH = "trash"
    const val ADD_TO_ALBUM = "add_to_album"
    const val MOVE = "move"
    const val SHIFT_DATE = "shift_date"
    const val SET_DATE = "set_date"
}
