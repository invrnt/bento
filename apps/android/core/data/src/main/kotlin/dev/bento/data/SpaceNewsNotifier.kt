package dev.bento.data

import android.content.Context
import android.content.SharedPreferences
import dev.bento.api.generated.SpaceResponse
import dev.bento.background.SpaceNews
import dev.bento.background.SpaceNewsCheck
import dev.bento.background.SpaceNewsPoster
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.launchIn
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.onEach
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

/** New content of a shared space is announced as `library`, and what was seen as `spaces` (contract §8). */
fun Set<Topic>.hasNews(): Boolean = Topic.DRIVE in this || Topic.SPACES in this

/** Entries that were posted and the engine does not know yet, as `space/entry`: they are never posted again. */
interface PostedNews {
    var keys: Set<String>
}

class InMemoryPostedNews(override var keys: Set<String> = emptySet()) : PostedNews

class SharedPostedNews(private val prefs: SharedPreferences) : PostedNews {
    override var keys: Set<String>
        get() = prefs.getStringSet(KEY, null).orEmpty().toSet()
        set(value) = prefs.edit().putStringSet(KEY, value).apply()

    companion object {
        private const val KEY = "posted"

        fun create(context: Context): SharedPostedNews =
            SharedPostedNews(context.getSharedPreferences("bento_space_news", Context.MODE_PRIVATE))
    }
}

/**
 * Posts what others added to the shared spaces when the engine asks for it (`notify: true`): it decides who, when and
 * how often, the person's "Avisarme de novedades" included. It is told right after posting, and until that gets through
 * [posted] remembers it, so nothing is announced twice. What was posted goes away with its space. Follows the engine's
 * events while the app runs and is asked once at the end of each background sync.
 */
class SpaceNewsNotifier(
    private val spaces: SpacesRepository,
    invalidations: Invalidations,
    scope: CoroutineScope,
    private val poster: SpaceNewsPoster,
    private val posted: PostedNews = InMemoryPostedNews()
) : SpaceNewsCheck {
    private val turn = Mutex()
    private val requests = Channel<Unit>(Channel.CONFLATED)

    override val wanted: Boolean get() = spaces.visible.value && poster.canPost()

    init {
        scope.launch {
            for (request in requests) {
                check()
                delay(GAP_MS)
            }
        }
        invalidations.topics.onEach { if (it.hasNews() && wanted) requests.trySend(Unit) }.launchIn(scope)
        spaces.state.map { it.open() }.distinctUntilChanged().filterNotNull().onEach(::forgetOthers).launchIn(scope)
    }

    /** The spaces that can be opened here; null while nobody knows. */
    private fun SpacesState.open(): Set<String>? = when (this) {
        SpacesState.Unknown -> null
        SpacesState.Disabled -> emptySet()
        is SpacesState.Ready -> shared.filterNot { it.hasEnded }.map { it.id }.toSet()
    }

    private suspend fun forgetOthers(open: Set<String>) = turn.withLock {
        poster.keepOnly(open)
        val left = posted.keys.filter { it.substringBefore('/') in open }.toSet()
        if (left != posted.keys) posted.keys = left
    }

    override suspend fun check() = turn.withLock {
        if (wanted && spaces.offered()) {
            (spaces.state.value as? SpacesState.Ready)?.shared.orEmpty()
                .filter { it.state == SpaceValues.ACTIVE && it.notify && !it.isBootstrapping }
                .forEach { announce(it) }
        }
    }

    private suspend fun announce(space: SpaceResponse) {
        val events = (attempt { spaces.events(space.id) } as? Outcome.Ok)?.value.orEmpty().filter { it.notify }
        // It may have ended while the engine answered.
        if (events.isEmpty() || space.id !in spaces.state.value.open().orEmpty()) return
        val keys = events.map { "${space.id}/${it.id}" }.toSet()
        events.filter { "${space.id}/${it.id}" !in posted.keys }.forEach { event ->
            poster.post(
                SpaceNews(
                    spaceId = space.id,
                    space = space.name,
                    key = event.id,
                    person = event.user.name,
                    count = event.count.toInt(),
                    mediaCount = event.mediaCount.toInt()
                )
            )
        }
        posted.keys += keys
        if (attempt { spaces.ackEvents(space.id, events, SpaceValues.NOTIFIED) } is Outcome.Ok) posted.keys -= keys
    }

    private companion object {
        /** Least time between two rounds, however many events arrive. */
        const val GAP_MS = 10_000L
    }
}
