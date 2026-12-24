package dev.bento.feature.spaces

import dev.bento.api.ApiException
import dev.bento.api.generated.AssetResponse
import dev.bento.data.CurrentSpace
import dev.bento.data.InMemorySpaceStore
import dev.bento.data.Invalidations
import dev.bento.data.SpaceRef
import dev.bento.data.SpacesRepository
import dev.bento.data.UiCache
import dev.bento.feature.spaces.SpaceLibraryFixtures.eventJson
import dev.bento.feature.spaces.SpaceLibraryFixtures.family
import dev.bento.feature.spaces.SpaceLibraryFixtures.items
import dev.bento.feature.spaces.SpaceLibraryFixtures.trip
import dev.bento.testing.FakeApiTransport
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

@OptIn(ExperimentalCoroutinesApi::class)
class SpaceNewsTest {
    @get:Rule
    val temp = TemporaryFolder()

    private var events = items(eventJson())
    private val api = FakeApiTransport().apply {
        on(EVENTS) { events }
        on(ACK) { events }
        on("GET /api/spaces/${trip.id}/events") { items() }
    }

    private fun TestScope.news(
        detail: suspend (String) -> AssetResponse = { throw ApiException.Network(java.io.IOException("offline")) }
    ): SpaceNews {
        val current = CurrentSpace(InMemorySpaceStore(enabled = true))
        val invalidations = Invalidations()
        val spaces =
            SpacesRepository(api.endpoints(), current, invalidations, UiCache(temp.root, "1"), backgroundScope)
        return SpaceNews(spaces, detail, invalidations, backgroundScope).also { runCurrent() }
    }

    private fun TestScope.settle() {
        runCurrent()
        advanceTimeBy(3_000)
        runCurrent()
    }

    private fun asset(id: String, mime: String) = AssetResponse(
        createdAt = "2026-12-20T10:00:00Z",
        favorite = false,
        filename = "$id.bin",
        folderId = "f_docs",
        id = id,
        kind = "file",
        mimeType = mime,
        mode = "managed",
        processingState = "done",
        sha256 = "0",
        sizeBytes = 1,
        updatedAt = "2026-12-20T10:00:00Z"
    )

    @Test
    fun `only photos open without asking what each one is`() = runTest {
        val news = news()
        news.show(family)
        settle()
        assertEquals("ev_1", news.state.value.event?.id)
        news.open()
        settle()
        assertEquals(listOf(NewsItem("a1", isMedia = true), NewsItem("a2", isMedia = true)), news.state.value.items)
        // Marked exactly as it was shown.
        assertEquals(
            """{"items":[{"count":24,"id":"ev_1","last_at":"2024-12-20T10:00:00Z"}],"mark":"seen"}""",
            api.calls.single { it.method == "POST" }.body
        )
    }

    @Test
    fun `with other files among them each one says what it is`() = runTest {
        events = items(eventJson(count = 2, media = 1))
        val news = news { id -> asset(id, if (id == "a1") "image/jpeg" else "application/pdf") }
        news.show(family)
        settle()
        news.open()
        settle()
        val (photo, document) = news.state.value.items!!
        assertTrue(photo.isMedia)
        assertFalse(document.isMedia)
        assertEquals("a2.bin", document.name)
        assertEquals("f_docs", document.folderId)
    }

    @Test
    fun `a late answer never lands in another space`() = runTest {
        events = items(eventJson(count = 2, media = 0))
        val gate = CompletableDeferred<Unit>()
        val news = news { id ->
            gate.await()
            asset(id, "application/pdf")
        }
        news.show(family)
        settle()
        news.open()
        runCurrent()
        news.show(trip)
        gate.complete(Unit)
        settle()
        assertEquals(trip.id, news.state.value.space.id)
        assertNull(news.state.value.event)
        assertNull(news.state.value.items)
    }

    @Test
    fun `what was dismissed stays away until it grows`() = runTest {
        val news = news()
        news.show(family)
        settle()
        news.dismiss()
        settle()
        assertNull(news.state.value.event)
        events = items(eventJson(count = 30))
        news.show(family)
        settle()
        assertEquals(30L, news.state.value.event?.count)
    }

    @Test
    fun `nothing is asked in Mi espacio`() = runTest {
        val news = news()
        news.show(SpaceRef.PERSONAL)
        news.show(null)
        settle()
        assertTrue(api.calls.isEmpty())
    }

    private companion object {
        const val EVENTS = "GET /api/spaces/space_family/events"
        const val ACK = "POST /api/spaces/space_family/events/ack"
    }
}
