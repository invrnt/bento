package dev.bento.feature.spaces

import android.content.res.Resources
import android.text.format.DateFormat
import dev.bento.api.generated.AssetResponse
import dev.bento.api.generated.SpaceEventResponse
import dev.bento.data.Invalidations
import dev.bento.data.Outcome
import dev.bento.data.SpaceRef
import dev.bento.data.SpacesRepository
import dev.bento.data.attempt
import dev.bento.data.hasNews
import dev.bento.designsystem.format.SpaceNewsText
import dev.bento.strings.R as StringsR
import java.time.LocalDate
import java.time.OffsetDateTime
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.DateTimeParseException
import java.util.Locale
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.launchIn
import kotlinx.coroutines.flow.onEach
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

/** Something somebody added; [name] is only known, and only needed, when not everything is a photo. */
data class NewsItem(
    val assetId: String,
    val isMedia: Boolean,
    val name: String? = null,
    val mimeType: String? = null,
    val folderId: String? = null
)

data class NewsState(
    val space: SpaceRef = SpaceRef.PERSONAL,
    val event: SpaceEventResponse? = null,
    /** "Ver" was tapped: [items] are shown until the person hides them. */
    val open: Boolean = false,
    /** Null while they are being read. */
    val items: List<NewsItem>? = null
)

/**
 * The strip of Fotos in a shared space: the newest thing others added that was not seen here (contract §8). Bound to
 * the space given to [show]; an answer about another one is dropped. Its calls run on the main thread's [scope].
 */
class SpaceNews(
    private val spaces: SpacesRepository,
    private val detail: suspend (assetId: String) -> AssetResponse,
    invalidations: Invalidations,
    private val scope: CoroutineScope
) {
    private val _state = MutableStateFlow(NewsState())
    val state: StateFlow<NewsState> = _state.asStateFlow()

    /** Hidden or opened here, so they stay away also when the engine could not be told. */
    private val handled = mutableSetOf<String>()
    private val requests = Channel<Unit>(Channel.CONFLATED)
    private var opening: Job? = null

    init {
        scope.launch {
            for (request in requests) {
                load()
                delay(GAP_MS)
            }
        }
        invalidations.topics.onEach { topics -> if (topics.hasNews()) refresh() }.launchIn(scope)
    }

    /** Null hides the strip and asks for nothing. */
    fun show(space: SpaceRef?) {
        val next = space ?: SpaceRef.PERSONAL
        if (next.id != _state.value.space.id) {
            opening?.cancel()
            _state.value = NewsState(next)
        }
        refresh()
    }

    private fun refresh() {
        if (!_state.value.space.isPersonal) requests.trySend(Unit)
    }

    private suspend fun load() {
        val asked = _state.value.space
        if (asked.isPersonal || !spaces.visible.value) return
        val events = (attempt { spaces.events(asked.id) } as? Outcome.Ok)?.value ?: return
        _state.update { state ->
            // Not over what the person is looking at.
            if (state.space.id != asked.id || state.open) state else state.copy(event = newestUnseen(events))
        }
    }

    /** The engine sends them newest first. One that grew is news again. */
    private fun newestUnseen(events: List<SpaceEventResponse>): SpaceEventResponse? =
        events.firstOrNull { it.kind == ADDED && !it.seen && it.count > 0 && it.key !in handled }

    fun open() {
        val (space, event) = _state.value
        if (event == null || _state.value.open) return
        _state.update { it.copy(open = true, items = null) }
        opening = scope.launch {
            val items = items(event)
            _state.update { state ->
                if (state.space.id == space.id && state.event?.key == event.key) state.copy(items = items) else state
            }
        }
        seen(space, event)
    }

    fun dismiss() {
        val (space, event) = _state.value
        if (event == null) return
        opening?.cancel()
        _state.value = NewsState(space)
        seen(space, event)
    }

    /** Marked exactly as it was shown, so what arrives in between stays new. */
    private fun seen(space: SpaceRef, event: SpaceEventResponse) {
        if (!handled.add(event.key)) {
            refresh()
            return
        }
        scope.launch {
            attempt { spaces.ackEvents(space.id, listOf(event)) }
            refresh()
        }
    }

    /** With other files among them, each one is read to know what it is: a document must not open as a photo. */
    private suspend fun items(event: SpaceEventResponse): List<NewsItem> {
        val ids = event.sampleAssetIds
        if (event.mediaCount == event.count) return ids.map { NewsItem(it, isMedia = true) }
        return coroutineScope {
            ids.take(MIXED).map { id -> async { (attempt { detail(id) } as? Outcome.Ok)?.value } }.awaitAll()
        }.filterNotNull().map { asset ->
            NewsItem(
                asset.id,
                isMedia = asset.mimeType.startsWith("image/") || asset.mimeType.startsWith("video/"),
                name = asset.filename,
                mimeType = asset.mimeType,
                folderId = asset.folderId
            )
        }
    }

    private companion object {
        const val ADDED = "added"
        const val GAP_MS = 2_000L

        /** Items read one by one when not all are photos. */
        const val MIXED = 20
    }
}

/** "Carlos añadió 24 fotos". */
internal fun SpaceEventResponse.message(resources: Resources): String =
    SpaceNewsText.message(resources, user.name, count.toInt(), mediaCount.toInt())

private val SpaceEventResponse.key: String get() = "$id|$count|$lastAt"

/** "hoy", "ayer" or "3 dic"; the engine gives the day in this phone's time zone. */
internal fun newsDay(day: String, resources: Resources, today: LocalDate = LocalDate.now()): String? {
    val date = try {
        LocalDate.parse(day)
    } catch (_: DateTimeParseException) {
        return null
    }
    return when (date) {
        today -> resources.getString(StringsR.string.spaces_news_today)
        today.minusDays(1) -> resources.getString(StringsR.string.spaces_news_yesterday)
        else -> shortDate(date, resources.configuration.locales[0], today)
    }
}

/** "3 dic", with the year when it is another one. */
internal fun shortDate(date: LocalDate, locale: Locale, today: LocalDate = LocalDate.now()): String {
    val skeleton = if (date.year == today.year) "dMMM" else "dMMMy"
    return DateTimeFormatter.ofPattern(DateFormat.getBestDateTimePattern(locale, skeleton), locale).format(date)
}

/** The day of an ISO 8601 instant in this phone's time zone. */
internal fun localDay(instant: String, zone: ZoneId = ZoneId.systemDefault()): LocalDate? = try {
    OffsetDateTime.parse(instant).atZoneSameInstant(zone).toLocalDate()
} catch (_: DateTimeParseException) {
    null
}
