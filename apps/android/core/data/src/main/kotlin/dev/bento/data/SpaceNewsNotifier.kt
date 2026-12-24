package dev.bento.data

import dev.bento.api.generated.SpaceResponse
import dev.bento.background.SpaceNews
import dev.bento.background.SpaceNewsCheck
import dev.bento.background.SpaceNewsPoster
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.launchIn
import kotlinx.coroutines.flow.onEach
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

/** New content of a shared space is announced as `library`, and what was seen as `spaces` (contract §8). */
fun Set<Topic>.hasNews(): Boolean = Topic.DRIVE in this || Topic.SPACES in this

/**
 * Posts what others added to the shared spaces when the engine asks for it (`notify: true`): it decides who, when and
 * how often. It is told right after posting, so nothing is announced twice. Follows the engine's events while the app
 * runs and is asked once at the end of each background sync.
 */
class SpaceNewsNotifier(
    private val spaces: SpacesRepository,
    invalidations: Invalidations,
    scope: CoroutineScope,
    private val poster: SpaceNewsPoster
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
        if (events.isEmpty()) return
        events.forEach { event ->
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
        attempt { spaces.ackEvents(space.id, events, SpaceValues.NOTIFIED) }
    }

    private companion object {
        /** Least time between two rounds, however many events arrive. */
        const val GAP_MS = 10_000L
    }
}
