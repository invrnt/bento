package dev.bento.data

import androidx.paging.testing.asSnapshot
import dev.bento.testing.FakeApiTransport
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.launchIn
import kotlinx.coroutines.flow.onEach
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.builtins.serializer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotSame
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

internal fun CoroutineScope.launchCollect(invalidations: Invalidations, into: MutableList<Set<Topic>>) {
    invalidations.topics.onEach { into += it }.launchIn(this)
}

private val FAMILY = SpaceRef("space_family", "Familia", "green")

@OptIn(ExperimentalCoroutinesApi::class)
class CurrentSpaceTest {
    @get:Rule
    val temp = TemporaryFolder()

    private val transport = FakeApiTransport().apply {
        on("GET /api/photos/timeline") { call -> page(if (call.query["space"] == null) "mine" else "ours") }
        on("GET /api/photos/timeline/index") { """{"months":[]}""" }
    }

    private fun page(id: String) = """{"groups":[{"date":"2024-03-02","assets":[{"id":"$id","filename":"$id.jpg",""" +
        """"kind":"photo","mime_type":"image/jpeg","mode":"photos","processing_state":"ready","sha256":"x",""" +
        """"size_bytes":10,"created_at":"2024-03-01T00:00:00Z","favorite":false,"folder_id":null,""" +
        """"preview_url":null,"thumbnail_url":null,"taken_at":null,"updated_at":"2024-03-01T00:00:00Z"}]}],""" +
        """"next_cursor":null}"""

    @Test
    fun `the choice is kept and listeners only hear a switch`() {
        val store = InMemorySpaceStore()
        val current = CurrentSpace(store)
        val heard = mutableListOf<String>()
        current.onChange { heard += it.id }
        current.select(FAMILY)
        current.select(FAMILY.copy(name = "La familia"))
        assertEquals(listOf(FAMILY.id), heard)
        assertEquals("La familia", CurrentSpace(store).value.name)
        current.reset()
        assertEquals(listOf(FAMILY.id, SpaceRef.PERSONAL_ID), heard)
    }

    @Test
    fun `the space is always named while shared spaces are on, and never while they are off`() {
        val current = CurrentSpace()
        assertNull(current.wire())
        current.enabled = true
        assertEquals("personal", current.wire())
        assertEquals(FAMILY.id, current.wire(FAMILY))
        current.select(FAMILY)
        assertEquals(FAMILY.id, current.wire())
        assertEquals("a screen of the space before keeps naming it", "personal", current.wire(SpaceRef.PERSONAL))
    }

    @Test
    fun `folders are listed and created naming their space`() = runTest {
        val current = CurrentSpace(InMemorySpaceStore(enabled = true))
        val drive =
            DriveRepository(
                transport.endpoints(),
                Invalidations(),
                UiCache(temp.root, "1"),
                backgroundScope,
                spaces = current
            )
        attempt { drive.createFolder("Viaje", "f_1", SpaceRef.PERSONAL) }
        assertTrue("\"space_id\":\"personal\"" in transport.calls.last().body!!)
        attempt { drive.createFolder("Viaje", "f_2", FAMILY) }
        assertTrue("\"space_id\":\"${FAMILY.id}\"" in transport.calls.last().body!!)
        current.enabled = false
        attempt { drive.createFolder("Viaje", "f_1", SpaceRef.PERSONAL) }
        assertFalse("space_id" in transport.calls.last().body!!)
    }

    @Test
    fun `the timeline asks for the space on screen and keeps no view of the other`() = runTest {
        val current = CurrentSpace()
        val repository =
            TimelineRepository(
                transport.endpoints(),
                Invalidations(),
                UiCache(temp.root, "1"),
                backgroundScope,
                current
            )
        repository.timeline().asSnapshot()
        assertFalse("identical to before shared spaces", transport.calls.any { "space" in it.query })
        val shared = repository.sharedPositional(TimelineFilter.All)
        current.select(FAMILY)
        assertNotSame(shared, repository.sharedPositional(TimelineFilter.All))
        assertEquals(listOf("day:2024-03-02", "asset:ours"), repository.timeline().asSnapshot().map { it.key })
        assertEquals(FAMILY.id, transport.calls.last { it.path == "/api/photos/timeline" }.query["space"])
    }

    @Test
    fun `a first screen that arrives after a switch lands in its own cache`() = runTest {
        val current = CurrentSpace()
        val cache = UiCache(temp.root, "1")
        val repository =
            TimelineRepository(transport.endpoints(), Invalidations(), cache, backgroundScope, current)
        transport.on("GET /api/photos/timeline") {
            // The person switches while the engine is answering.
            current.select(FAMILY)
            page("mine")
        }
        repository.timeline().asSnapshot()
        assertNull("nothing of Mi espacio shows in Familia", repository.cachedFirstScreen())
        current.reset()
        assertEquals(listOf("mine"), repository.cachedFirstScreen()?.map { it.id })
    }

    @Test
    fun `the space of the last share only counts while shared spaces are on`() {
        val current = CurrentSpace(InMemorySpaceStore(enabled = true))
        assertTrue(current.shareSpace.isPersonal)
        current.shareSpace = FAMILY
        assertEquals(FAMILY, current.shareSpace)
        assertTrue("the one on screen is another matter", current.value.isPersonal)
        current.enabled = false
        assertTrue(current.shareSpace.isPersonal)
    }

    @Test
    fun `cached screens are apart per space and go with it`() {
        val cache = UiCache(temp.root, "1")
        cache.write("drive-root", listOf("mine"), String.serializer())
        cache.write("drive-root", listOf("ours"), String.serializer(), space = FAMILY)
        assertEquals(listOf("mine"), cache.read("drive-root", String.serializer()))
        assertEquals(listOf("ours"), cache.read("drive-root", String.serializer(), FAMILY))
        assertTrue(
            "the id is not in the file name",
            temp.root.list().orEmpty().none { FAMILY.id in it }
        )
        cache.retainSpaces(listOf(FAMILY.id))
        assertEquals(listOf("ours"), cache.read("drive-root", String.serializer(), FAMILY))
        cache.retainSpaces(emptyList())
        assertNull(cache.read("drive-root", String.serializer(), FAMILY))
        assertEquals(listOf("mine"), cache.read("drive-root", String.serializer()))
    }
}
