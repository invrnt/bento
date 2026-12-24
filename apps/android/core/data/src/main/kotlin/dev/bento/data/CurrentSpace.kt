package dev.bento.data

import android.content.Context
import android.content.SharedPreferences
import java.util.concurrent.CopyOnWriteArrayList
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/** A space as every call needs it: its id, and what the chip shows before `GET /spaces` answers. */
data class SpaceRef(val id: String, val name: String? = null, val color: String? = null) {
    val isPersonal: Boolean get() = id == PERSONAL_ID

    /** Null in Mi espacio: what caches are named after. Requests carry [CurrentSpace.wire] instead. */
    val sharedId: String? get() = id.takeUnless { isPersonal }

    companion object {
        const val PERSONAL_ID = "personal"

        /** `space` of a search over every space ("Todos mis espacios"). */
        const val ALL = "all"
        val PERSONAL = SpaceRef(PERSONAL_ID)
    }
}

/** What this phone remembers about spaces between starts, read before the first frame. */
interface SpaceStore {
    var space: SpaceRef

    /** Shared spaces were on the last time the engine answered: the chip shows at once instead of popping in. */
    var enabled: Boolean

    /** The last choice of "Guardar en" in Compartir con Bento. */
    var shareSpace: SpaceRef
}

class InMemorySpaceStore(
    override var space: SpaceRef = SpaceRef.PERSONAL,
    override var enabled: Boolean = false,
    override var shareSpace: SpaceRef = SpaceRef.PERSONAL
) : SpaceStore

class SharedSpaceStore(private val prefs: SharedPreferences) : SpaceStore {
    override var space: SpaceRef
        get() = SpaceRef(
            id = prefs.getString(KEY_ID, null)?.ifEmpty { null } ?: SpaceRef.PERSONAL_ID,
            name = prefs.getString(KEY_NAME, null),
            color = prefs.getString(KEY_COLOR, null)
        )
        set(value) = prefs.edit()
            .putString(KEY_ID, value.id)
            .putString(KEY_NAME, value.name)
            .putString(KEY_COLOR, value.color)
            .apply()

    override var enabled: Boolean
        get() = prefs.getBoolean(KEY_ENABLED, false)
        set(value) = prefs.edit().putBoolean(KEY_ENABLED, value).apply()

    override var shareSpace: SpaceRef
        get() = SpaceRef(
            id = prefs.getString(KEY_SHARE_ID, null)?.ifEmpty { null } ?: SpaceRef.PERSONAL_ID,
            name = prefs.getString(KEY_SHARE_NAME, null),
            color = prefs.getString(KEY_SHARE_COLOR, null)
        )
        set(value) = prefs.edit()
            .putString(KEY_SHARE_ID, value.id)
            .putString(KEY_SHARE_NAME, value.name)
            .putString(KEY_SHARE_COLOR, value.color)
            .apply()

    companion object {
        private const val KEY_SHARE_ID = "share_id"
        private const val KEY_SHARE_NAME = "share_name"
        private const val KEY_SHARE_COLOR = "share_color"
        private const val KEY_ID = "current_id"
        private const val KEY_NAME = "current_name"
        private const val KEY_COLOR = "current_color"
        private const val KEY_ENABLED = "enabled"

        fun create(context: Context): SharedSpaceStore =
            SharedSpaceStore(context.getSharedPreferences("bento_spaces", Context.MODE_PRIVATE))
    }
}

/**
 * The space this phone is looking at. Everything that lists, searches, counts, creates or uploads reads [value] once,
 * when it is asked, and stays bound to it: an answer that arrives after a switch lands in the caches of the space it
 * was asked for, never in the new one's. Screens are rebuilt per space (`spaceEntryKey` in the app's navigation), which
 * drops their selection, scroll position and paging.
 */
class CurrentSpace(private val store: SpaceStore = InMemorySpaceStore()) {
    private val _space = MutableStateFlow(store.space)
    val space: StateFlow<SpaceRef> = _space.asStateFlow()
    val value: SpaceRef get() = _space.value

    /** Shared spaces are on (the last known answer until the engine gives a new one). */
    var enabled: Boolean by store::enabled

    /** Where Compartir saves unless the person chooses again: the last choice, Mi espacio without shared spaces. */
    var shareSpace: SpaceRef
        get() = if (enabled) store.shareSpace else SpaceRef.PERSONAL
        set(value) {
            store.shareSpace = value
        }
    private val listeners = CopyOnWriteArrayList<(SpaceRef) -> Unit>()

    /**
     * The `space` / `space_id` of a request about [space]. While shared spaces are on it is always sent, Mi espacio and
     * requests that name a folder included, so a mix-up is a `space_mismatch` and never lands in the wrong place. While
     * they are off nothing is sent: those requests are exactly the ones from before spaces existed.
     */
    fun wire(space: SpaceRef = value): String? = if (enabled) space.id else space.sharedId

    /** Runs [listener] on every switch (not on a rename), before the screens of the new space ask for anything. */
    fun onChange(listener: (SpaceRef) -> Unit) {
        listeners += listener
    }

    /** Switches to [next], or takes its new name and color when it is already the current one. */
    @Synchronized
    fun select(next: SpaceRef) {
        val previous = _space.value
        if (next == previous) return
        store.space = next
        _space.value = next
        if (next.id != previous.id) listeners.forEach { it(next) }
    }

    /** Back to Mi espacio (sign-out, another vault, the space ended). */
    fun reset() = select(SpaceRef.PERSONAL)
}
