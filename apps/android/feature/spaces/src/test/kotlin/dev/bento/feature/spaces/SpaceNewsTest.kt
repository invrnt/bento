package dev.bento.feature.spaces

import dev.bento.data.CurrentSpace
import dev.bento.data.InMemorySpaceStore
import dev.bento.data.Invalidations
import dev.bento.data.SpaceRef
import dev.bento.data.SpacesRepository
import dev.bento.data.UiCache
import dev.bento.feature.spaces.SpaceLibraryFixtures.eventJson
import dev.bento.feature.spaces.SpaceLibraryFixtures.family
import dev.bento.feature.spaces.SpaceLibraryFixtures.items
import dev.bento.feature.spaces.SpaceLibraryFixtures.sample
import dev.bento.feature.spaces.SpaceLibraryFixtures.trip
import dev.bento.testing.FakeApiTransport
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

    private fun TestScope.news(): SpaceNews {
        val current = CurrentSpace(InMemorySpaceStore(enabled = true))
        val invalidations = Invalidations()
        val spaces =
            SpacesRepository(api.endpoints(), current, invalidations, UiCache(temp.root, "1"), backgroundScope)
        return SpaceNews(spaces, invalidations, backgroundScope).also { runCurrent() }
    }

    private fun TestScope.settle() {
        runCurrent()
        advanceTimeBy(3_000)
        runCurrent()
    }

    @Test
    fun `opening shows what the event brings and asks for nothing else`() = runTest {
        val document = sample("a2", "pdf", "Plan.pdf", "f_docs")
        events = items(eventJson(count = 2, media = 1, samples = listOf(sample("a1"), document)))
        val news = news()
        news.show(family)
        settle()
        assertEquals("ev_1", news.state.value.event?.id)
        news.open()
        settle()
        assertTrue(news.state.value.open)
        val (photo, file) = news.state.value.event!!.samples
        assertTrue(photo.isMedia)
        assertFalse(file.isMedia)
        assertEquals("f_docs", file.folderId)
        assertTrue(api.calls.all { it.path.startsWith("/api/spaces/space_family/events") })
        // Marked exactly as it was shown.
        assertEquals(
            """{"items":[{"count":2,"id":"ev_1","last_at":"2024-12-20T10:00:00Z"}],"mark":"seen"}""",
            api.calls.single { it.method == "POST" }.body
        )
    }

    @Test
    fun `a late answer never lands in another space`() = runTest {
        var shown: SpaceNews? = null
        api.on(EVENTS) {
            // The person goes to another space while this one is being asked.
            shown?.show(trip)
            events
        }
        val news = news()
        shown = news
        news.show(family)
        settle()
        assertEquals(trip.id, news.state.value.space.id)
        assertNull(news.state.value.event)
        assertFalse(news.state.value.open)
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
