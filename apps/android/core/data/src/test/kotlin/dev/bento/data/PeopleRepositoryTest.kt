package dev.bento.data

import dev.bento.testing.FakeApiTransport
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class PeopleRepositoryTest {
    private val transport = FakeApiTransport()
    private val invalidations = Invalidations()
    private val people = PeopleRepository(transport.endpoints(), invalidations)

    private fun person(id: String, name: String?) =
        """{"id":"$id","name":${name?.let { "\"$it\"" } ?: "null"},"named":${name != null},"hidden":false,""" +
            """"face_count":3,"photo_count":2,"cover":{"asset_id":"a1","idx":0,"box":[0.1,0.2,0.3,0.4]}}"""

    @Test
    fun `naming a group follows the new id and refreshes people and photos`() = runTest {
        transport.on("PATCH /api/people/grp_1") { person("person_1", "Ana") }
        val seen = mutableListOf<Set<Topic>>()
        backgroundScope.launch(start = CoroutineStart.UNDISPATCHED) { invalidations.topics.collect { seen += it } }
        val named = people.rename("grp_1", "Ana")
        testScheduler.runCurrent()
        assertEquals("person_1", named.id)
        assertTrue(transport.calls.single().body.orEmpty().contains(""""name":"Ana""""))
        assertTrue(seen.any { Topic.PEOPLE in it && Topic.TIMELINE_CONTENT in it })
    }

    @Test
    fun `facesOf keeps only the person's faces as asset and index keys`() = runTest {
        transport.on("GET /api/photos/a1/faces") {
            """{"items":[{"idx":0,"box":[0,0,1,1],"small":false,"person_id":"person_1","name":"Ana"},""" +
                """{"idx":1,"box":[0,0,1,1],"small":false,"person_id":"grp_2","name":null}]}"""
        }
        transport.on("GET /api/photos/a2/faces") {
            """{"items":[{"idx":2,"box":[0,0,1,1],"small":false,"person_id":"person_1","name":"Ana"}]}"""
        }
        assertEquals(listOf("a1:0", "a2:2"), people.facesOf("person_1", listOf("a1", "a2")))
    }

    @Test
    fun `not this person sends the face keys and undo restores them`() = runTest {
        transport.on("POST /api/people/person_1/faces/remove") { person("person_1", "Ana") }
        transport.on("POST /api/people/person_1/faces/restore") { person("person_1", "Ana") }
        people.removeFaces("person_1", listOf("a1:0"))
        people.restoreFaces("person_1", listOf("a1:0"))
        assertEquals(
            listOf("""{"faces":["a1:0"]}""", """{"faces":["a1:0"]}"""),
            transport.calls.map { it.body }
        )
    }

    @Test
    fun `the person filter goes to the timeline as person id`() {
        assertEquals("person:person_1", TimelineFilter.Person("person_1").wire)
        assertEquals(TimelineFilter.Person("person_1"), TimelineFilter.parse("person:person_1"))
    }
}
