package dev.bento.data

import dev.bento.background.SpaceNews
import dev.bento.background.SpaceNewsPoster
import dev.bento.testing.FakeApiTransport
import dev.bento.testing.SpaceFixtures
import dev.bento.testing.SpaceFixtures.FAMILY
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

@OptIn(ExperimentalCoroutinesApi::class)
class SpaceNewsNotifierTest {
    @get:Rule
    val temp = TemporaryFolder()

    private val posted = mutableListOf<SpaceNews>()
    private var allowed = true
    private val poster = object : SpaceNewsPoster {
        override fun canPost(): Boolean = allowed

        override fun post(news: SpaceNews) {
            posted += news
        }
    }
    private val invalidations = Invalidations()
    private val transport = FakeApiTransport().apply {
        on("GET /api/spaces/joins") { SpaceFixtures.joins() }
        on("GET /api/spaces") {
            SpaceFixtures.list(SpaceFixtures.space(), SpaceFixtures.space("space_old", "Piso", state = "left"))
        }
        on("GET /api/spaces/$FAMILY/events") { """{"items":[${event("ev_1", true)},${event("ev_2", false)}]}""" }
        on(ACK) { """{"items":[]}""" }
    }

    private fun event(id: String, notify: Boolean) =
        """{"id":"$id","user":{"user_id":9,"name":"Carlos"},"kind":"added","count":24,"media_count":20,""" +
            """"day":"2026-12-20","last_at":"2026-12-20T10:00:00Z","sample_asset_ids":[],"seen":false,""" +
            """"notify":$notify}"""

    private fun TestScope.notifier(enabled: Boolean = true): SpaceNewsNotifier {
        val current = CurrentSpace(InMemorySpaceStore(enabled = enabled))
        val spaces = SpacesRepository(
            transport.endpoints(),
            current,
            invalidations,
            UiCache(temp.root, "1"),
            backgroundScope
        )
        return SpaceNewsNotifier(spaces, invalidations, backgroundScope, poster).also { runCurrent() }
    }

    @Test
    fun `it posts what the engine asks for and tells it`() = runTest {
        notifier().check()
        assertEquals(listOf(SpaceNews(FAMILY, "Familia", "ev_1", "Carlos", 24, 20)), posted)
        assertEquals(
            """{"items":[{"count":24,"id":"ev_1","last_at":"2026-12-20T10:00:00Z"}],"mark":"notified"}""",
            transport.calls.single { it.method == "POST" }.body
        )
        assertEquals("an ended space is not asked", 0, transport.count("GET /api/spaces/space_old/events"))
    }

    @Test
    fun `many events make one round`() = runTest {
        notifier()
        repeat(5) {
            invalidations.invalidate(Topic.SPACES)
            runCurrent()
        }
        advanceTimeBy(9_000)
        runCurrent()
        assertEquals(1, transport.count("GET /api/spaces/$FAMILY/events"))
    }

    @Test
    fun `without permission or without shared spaces nothing is asked`() = runTest {
        allowed = false
        val notifier = notifier()
        assertFalse(notifier.wanted)
        notifier.check()
        invalidations.invalidate(Topic.SPACES)
        runCurrent()
        allowed = true
        val off = notifier(enabled = false)
        assertFalse(off.wanted)
        off.check()
        assertTrue(transport.calls.isEmpty())
        assertTrue(posted.isEmpty())
    }

    private companion object {
        const val ACK = "POST /api/spaces/$FAMILY/events/ack"
    }
}
