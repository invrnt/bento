package dev.bento.data

import dev.bento.api.ApiErrors
import dev.bento.api.SpaceErrorTransport
import dev.bento.api.SpaceErrors
import dev.bento.api.generated.BentoEndpoints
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
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

@OptIn(ExperimentalCoroutinesApi::class)
class SpacesRepositoryTest {
    @get:Rule
    val temp = TemporaryFolder()

    private val transport = FakeApiTransport().apply {
        on("GET /api/spaces/joins") { SpaceFixtures.joins() }
    }
    private val errors = SpaceErrors()
    private val endpoints = BentoEndpoints(SpaceErrorTransport(transport, errors))
    private val invalidations = Invalidations()
    private val store = InMemorySpaceStore()
    private val current = CurrentSpace(store)

    private fun TestScope.repository(): SpacesRepository =
        SpacesRepository(
            endpoints,
            current,
            invalidations,
            UiCache(temp.root, "1"),
            backgroundScope,
            errors
        ).also { runCurrent() }

    private fun answer(vararg shared: String) = transport.on("GET /api/spaces") { SpaceFixtures.list(*shared) }

    @Test
    fun `nothing is shown nor asked until the first refresh`() = runTest {
        val repository = repository()
        invalidations.invalidate(Topic.SPACES)
        runCurrent()
        assertFalse(repository.visible.value)
        assertEquals(SpacesState.Unknown, repository.state.value)
        assertTrue(transport.calls.isEmpty())
    }

    @Test
    fun `with the flag off no entry point is shown and the space goes back to the personal one`() = runTest {
        store.enabled = true
        current.select(SpaceRef(FAMILY, "Familia"))
        transport.on("GET /api/spaces") { SpaceFixtures.list(enabled = false, canCreate = false) }
        val repository = repository()
        repository.refresh()
        assertEquals(SpacesState.Disabled, repository.state.value)
        assertFalse(repository.visible.value)
        assertFalse(store.enabled)
        assertTrue(current.value.isPersonal)
        assertNull(repository.notice.value)
        assertEquals("only the list is asked", 0, transport.count("GET /api/spaces/joins"))
    }

    @Test
    fun `the list offers shared spaces and pending joins`() = runTest {
        answer(SpaceFixtures.space(), SpaceFixtures.space("space_old", "Piso", state = "removed"))
        transport.on("GET /api/spaces/joins") {
            SpaceFixtures.joins(SpaceFixtures.join(), SpaceFixtures.join("join_0", "rejected"))
        }
        val repository = repository()
        repository.refresh()
        val ready = repository.state.value as SpacesState.Ready
        assertTrue(repository.visible.value)
        assertEquals(listOf(FAMILY, "space_old"), ready.shared.map { it.id })
        assertEquals(listOf("join_1"), ready.pendingJoins.map { it.id })
        assertTrue("an ended space asks for attention", ready.attention)
        assertTrue(repository.select(FAMILY))
        assertEquals("Familia", current.value.name)
        assertFalse("an ended space cannot be opened", repository.select("space_old"))
        assertEquals(SpaceNotice.CannotOpen("Piso"), repository.notice.value)
        assertEquals(FAMILY, current.value.id)
    }

    @Test
    fun `opening one from outside asks for the list again before giving up`() = runTest {
        store.enabled = true
        var asked = 0
        transport.on("GET /api/spaces") {
            if (++asked < 3) throw ApiErrors.from(503, """{"error":{"code":"storage_unavailable","message":"x"}}""")
            SpaceFixtures.list(SpaceFixtures.space())
        }
        val repository = repository()
        assertTrue(repository.open(FAMILY))
        assertEquals(3, asked)
        assertEquals(FAMILY, current.value.id)
        assertNull(repository.notice.value)
        assertFalse(repository.open("space_gone"))
        assertEquals(SpaceNotice.CannotOpen(null), repository.notice.value)
        assertEquals(FAMILY, current.value.id)
    }

    @Test
    fun `the spaces topic reads the list again`() = runTest {
        answer()
        val repository = repository()
        repository.refresh()
        answer(SpaceFixtures.space())
        invalidations.invalidate(Topic.SPACES)
        runCurrent()
        assertEquals(1, (repository.state.value as SpacesState.Ready).shared.size)
    }

    @Test
    fun `a network error keeps what is on screen`() = runTest {
        answer(SpaceFixtures.space())
        val repository = repository()
        repository.refresh()
        transport.fail("GET /api/spaces", 503, "storage_unavailable")
        assertTrue(repository.refresh() is Outcome.Err)
        assertEquals(1, (repository.state.value as SpacesState.Ready).shared.size)
        assertTrue(repository.visible.value)
    }

    @Test
    fun `a space that ended goes back to the personal one and says so`() = runTest {
        answer(SpaceFixtures.space())
        val repository = repository()
        repository.refresh()
        repository.select(FAMILY)
        answer(SpaceFixtures.space(state = "closed", role = "member"))
        repository.refresh()
        assertTrue(current.value.isPersonal)
        assertEquals(SpaceNotice.Unavailable("Familia"), repository.notice.value)
        repository.noticeShown()
        assertNull(repository.notice.value)
    }

    @Test
    fun `space_not_found on any screen goes back to the personal one`() = runTest {
        answer(SpaceFixtures.space())
        val repository = repository()
        repository.refresh()
        repository.select(FAMILY)
        answer()
        transport.fail("GET /api/drive/items", 404, "space_not_found")
        attempt { endpoints.driveItems(space = current.wire()) }
        runCurrent()
        assertTrue(current.value.isPersonal)
        assertEquals(SpaceNotice.Unavailable("Familia"), repository.notice.value)
    }

    @Test
    fun `a late error of the space before changes nothing`() = runTest {
        answer(SpaceFixtures.space(), SpaceFixtures.space("space_b", "Piso"))
        val repository = repository()
        repository.refresh()
        repository.select("space_b")
        transport.fail("GET /api/drive/items", 404, "space_not_found")
        attempt { endpoints.driveItems(space = FAMILY) }
        runCurrent()
        assertEquals("space_b", current.value.id)
        assertNull(repository.notice.value)
    }

    @Test
    fun `space_not_ready stays in the space and retry asks again`() = runTest {
        answer(SpaceFixtures.space())
        val repository = repository()
        repository.refresh()
        repository.select(FAMILY)
        transport.fail("GET /api/drive/items", 409, "space_not_ready")
        attempt { endpoints.driveItems(space = FAMILY) }
        runCurrent()
        assertEquals(FAMILY, current.value.id)
        assertEquals(SpaceNotice.NotReady("Familia"), repository.notice.value)
        val asked = transport.count("GET /api/spaces")
        repository.retryCurrent()
        runCurrent()
        assertNull(repository.notice.value)
        assertTrue(transport.count("GET /api/spaces") > asked)
    }

    @Test
    fun `the not ready banner goes away by itself once the space answers`() = runTest {
        answer(SpaceFixtures.space())
        val repository = repository()
        repository.refresh()
        repository.select(FAMILY)
        transport.fail("GET /api/photos/albums", 409, "space_not_ready")
        attempt { endpoints.listAlbums(space = FAMILY) }
        runCurrent()
        assertEquals(SpaceNotice.NotReady("Familia"), repository.notice.value)
        val asked = transport.count("GET /api/spaces")
        val seen = mutableListOf<Set<Topic>>()
        backgroundScope.launchCollect(invalidations, seen)
        advanceTimeBy(5_001)
        runCurrent()
        assertEquals("nobody tapped Reintentar", asked + 1, transport.count("GET /api/spaces"))
        assertTrue("the screens ask again", seen.any { Topic.TIMELINE in it })
        assertEquals("until one of them gets its answer", SpaceNotice.NotReady("Familia"), repository.notice.value)
        transport.on("GET /api/photos/albums") { """{"items":[],"next_cursor":null}""" }
        endpoints.listAlbums(space = FAMILY)
        runCurrent()
        assertNull(repository.notice.value)
        advanceTimeBy(600_000)
        assertEquals("and nothing keeps asking", asked + 1, transport.count("GET /api/spaces"))
    }

    @Test
    fun `a not ready error that names no space is not blamed on the one on screen`() = runTest {
        answer(SpaceFixtures.space())
        val repository = repository()
        repository.refresh()
        repository.select(FAMILY)
        transport.fail("GET /api/drive/items", 409, "space_not_ready")
        attempt { endpoints.driveItems() }
        runCurrent()
        assertNull(repository.notice.value)
    }

    @Test
    fun `an invitation is offered only with the flag on, and that is asked once`() = runTest {
        transport.on("GET /api/spaces") { SpaceFixtures.list(enabled = false, canCreate = false) }
        val off = repository()
        assertFalse(off.offered())
        assertFalse(off.offered())
        off.refresh()
        assertEquals(1, transport.count("GET /api/spaces"))
        answer()
        assertTrue(repository().offered())
    }

    @Test
    fun `a downloading space is one with bootstrap, and its end refreshes the library`() = runTest {
        answer(SpaceFixtures.space(bootstrap = 1_240 to 3_000))
        val repository = repository()
        repository.refresh()
        repository.select(FAMILY)
        val shown = (repository.state.value as SpacesState.Ready).find(FAMILY)!!
        assertTrue(shown.isBootstrapping)
        assertEquals(1_240L, shown.bootstrap!!.done)
        val seen = mutableListOf<Set<Topic>>()
        backgroundScope.launchCollect(invalidations, seen)
        runCurrent()
        answer(SpaceFixtures.space())
        repository.refresh()
        runCurrent()
        assertTrue(seen.any { Topic.TIMELINE in it })
    }

    @Test
    fun `leaving the space on screen needs no notice`() = runTest {
        answer(SpaceFixtures.space(role = "member"))
        transport.on("POST /api/spaces/$FAMILY/leave") { """{"left":true}""" }
        val repository = repository()
        repository.refresh()
        repository.select(FAMILY)
        answer(SpaceFixtures.space(state = "left", role = "member"))
        repository.leave(FAMILY)
        assertTrue(current.value.isPersonal)
        assertNull(repository.notice.value)
        assertTrue(transport.calls.any { it.path.endsWith("/leave") })
    }

    @Test
    fun `what the person ended elsewhere needs no notice and asks for nothing`() = runTest {
        for ((state, role) in listOf("left" to "member", "closed" to "owner")) {
            answer(SpaceFixtures.space(role = role))
            val repository = repository()
            repository.refresh()
            repository.select(FAMILY)
            answer(SpaceFixtures.space(state = state, role = role))
            repository.refresh()
            assertTrue(state, current.value.isPersonal)
            assertNull(state, repository.notice.value)
            assertFalse(state, (repository.state.value as SpacesState.Ready).attention)
        }
    }

    @Test
    fun `a request that fails while the person deletes the space needs no notice`() = runTest {
        answer(SpaceFixtures.space().replace(""""deleting":false""", """"deleting":true"""))
        val repository = repository()
        repository.refresh()
        repository.select(FAMILY)
        answer()
        transport.fail("GET /api/drive/items", 404, "space_not_found")
        attempt { endpoints.driveItems(space = current.wire()) }
        runCurrent()
        assertTrue(current.value.isPersonal)
        assertNull(repository.notice.value)
    }

    @Test
    fun `opening an invitation only reads it`() = runTest {
        transport.on("POST /api/spaces/joins/preview") {
            """{"space_id":"spc_a","space":{"name":"Familia","color":"green"},"owner":{"name":"Ana"},""" +
                """"expires_at":"2026-12-08T00:00:00Z","already_member":false,"can_join":true,"reason":null}"""
        }
        val preview = repository().previewJoin("bento://invite?v=1&d=abc")
        assertEquals("Familia", preview.space.name)
        assertEquals(0, transport.count("POST /api/spaces/joins"))
    }
}
