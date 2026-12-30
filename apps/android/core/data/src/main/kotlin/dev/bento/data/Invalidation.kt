package dev.bento.data

import androidx.paging.InvalidatingPagingSourceFactory
import androidx.paging.PagingSource
import dev.bento.api.EventsClient
import dev.bento.api.ServerEvent
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.catch
import kotlinx.coroutines.flow.launchIn
import kotlinx.coroutines.flow.onEach
import kotlinx.coroutines.launch
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull

/**
 * What changed; repositories invalidate the matching paging sources and caches. [TIMELINE]: photos were added, removed,
 * redated or refiled, so timeline pages refresh and the month index is refetched (photo counts may have changed).
 * [TIMELINE_CONTENT]: photos changed in place (rename, rotate, offline pin): pages refresh, the month index is kept.
 */
enum class Topic {
    TIMELINE,
    TIMELINE_CONTENT,
    DRIVE,
    SEARCH,
    ALBUMS,
    TRASH,
    ACTIVITY,
    DEVICES,
    SETTINGS,
    ACCOUNT,

    /** Shared spaces: the list, its people, invites and joins ([SpacesRepository]). */
    SPACES,

    /** People (faces found by desktop, names and corrections) ([PeopleRepository]). */
    PEOPLE
}

/**
 * Fan-out of invalidations from server events and local mutations. With a [scope], timeline topics
 * ([TIMELINE_TOPICS]) are coalesced to at most one emission per [timelineWindowMs] (leading edge immediate, one merged
 * trailing emission), so a backup's stream of `library` events refreshes Fotos calmly. Other topics pass through at
 * once. Without a scope (unit tests) nothing is delayed.
 */
class Invalidations(
    private val scope: CoroutineScope? = null,
    private val timelineWindowMs: Long = TIMELINE_WINDOW_MS,
    private val clock: () -> Long = { System.nanoTime() / 1_000_000 }
) {
    private val _topics =
        MutableSharedFlow<Set<Topic>>(extraBufferCapacity = 16, onBufferOverflow = BufferOverflow.DROP_OLDEST)
    val topics: SharedFlow<Set<Topic>> = _topics.asSharedFlow()

    private val lock = Any()
    private var lastTimelineAt: Long? = null
    private var pendingTimeline: Set<Topic> = emptySet()
    private var trailing: Job? = null

    fun invalidate(vararg topics: Topic) = emit(topics.toSet())

    fun invalidateAll() = emit(Topic.entries.toSet())

    /** Server events: a stream `change` invalidates what its topics feed; a polling `changed` (topic unknown) all. */
    fun follow(events: EventsClient, scope: CoroutineScope) {
        events.events().onEach { event ->
            when (event.event) {
                EventsClient.CHANGE -> topicsOf(event)?.let(::emit) ?: invalidateAll()
                EventsClient.CHANGED -> invalidateAll()
            }
        }.catch { }.launchIn(scope)
    }

    private fun emit(topics: Set<Topic>) {
        val timeline = topics intersect TIMELINE_TOPICS
        val scope = scope
        if (timeline.isEmpty() || scope == null) {
            if (topics.isNotEmpty()) _topics.tryEmit(topics)
            return
        }
        val rest = topics - TIMELINE_TOPICS
        if (rest.isNotEmpty()) _topics.tryEmit(rest)
        synchronized(lock) {
            if (trailing != null) {
                pendingTimeline = pendingTimeline + timeline
                return
            }
            val now = clock()
            val last = lastTimelineAt
            if (last == null || now - last >= timelineWindowMs) {
                lastTimelineAt = now
                _topics.tryEmit(timeline)
                return
            }
            pendingTimeline = timeline
            trailing = scope.launch {
                delay(timelineWindowMs - (now - last))
                val merged = synchronized(lock) {
                    lastTimelineAt = clock()
                    trailing = null
                    pendingTimeline.also { pendingTimeline = emptySet() }
                }
                _topics.tryEmit(merged)
            }
        }
    }

    /** A paging-source factory that is invalidated whenever one of [topics] changes. */
    fun <K : Any, V : Any> pagingFactory(
        scope: CoroutineScope,
        vararg topics: Topic,
        create: () -> PagingSource<K, V>
    ): InvalidatingPagingSourceFactory<K, V> {
        val factory = InvalidatingPagingSourceFactory(create)
        val wanted = topics.toSet()
        this.topics.onEach { changed -> if (changed.any { it in wanted }) factory.invalidate() }.launchIn(scope)
        return factory
    }
}

/** Topics coalesced by [Invalidations] (timeline pages and the month index). */
val TIMELINE_TOPICS: Set<Topic> = setOf(Topic.TIMELINE, Topic.TIMELINE_CONTENT)

/** At most one timeline refresh per this window (docs/design/photo-backup.md §5 "Calm refresh"). */
const val TIMELINE_WINDOW_MS = 2_000L

/**
 * What each `/api/events` topic feeds (api/android-endpoints.md §11 Events): `library` → Drive, Photos (added/removed
 * and in-place changes alike), albums, search, People;
 * `jobs` → jobs, Activity, backup status; `imports` → import progress (Activity); `sync` → sync status, vault, devices;
 * `spaces` → the space list, people, invites and joins, and Activity (requests and ended spaces show there too).
 */
internal val EVENT_TOPICS: Map<String, Set<Topic>> = mapOf(
    "library" to setOf(
        Topic.TIMELINE,
        Topic.TIMELINE_CONTENT,
        Topic.DRIVE,
        Topic.SEARCH,
        Topic.ALBUMS,
        Topic.TRASH,
        Topic.PEOPLE
    ),
    "jobs" to setOf(Topic.ACTIVITY, Topic.SETTINGS),
    "imports" to setOf(Topic.ACTIVITY),
    "sync" to setOf(Topic.ACTIVITY, Topic.DEVICES, Topic.ACCOUNT),
    "spaces" to setOf(Topic.SPACES, Topic.ACTIVITY)
)

/** The repository topics a `change` event names; null when its data is unreadable (callers invalidate all). */
internal fun topicsOf(event: ServerEvent): Set<Topic>? {
    val root = runCatching { Json.parseToJsonElement(event.data) }.getOrNull() as? JsonObject ?: return null
    val names = (root["topics"] as? JsonArray)?.mapNotNull { (it as? JsonPrimitive)?.contentOrNull } ?: return null
    val topics = names.flatMap { EVENT_TOPICS[it].orEmpty() }.toSet()
    // An unknown topic from a newer backend: refresh everything rather than miss it.
    return if (names.any { it !in EVENT_TOPICS }) Topic.entries.toSet() else topics
}
