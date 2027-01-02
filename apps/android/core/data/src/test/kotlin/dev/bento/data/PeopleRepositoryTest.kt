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
        """{"id":"$id","kind":"person","name":${name?.let { "\"$it\"" } ?: "null"},"named":${name != null},""" +
            """"hidden":false,"face_count":3,"photo_count":2,""" +
            """"cover":{"asset_id":"a1","idx":0,"box":[0.1,0.2,0.3,0.4]}}"""

    private fun face(idx: Int, personId: String, name: String?) =
        """{"idx":$idx,"box":[0,0,1,1],"small":false,"kind":"person","person_id":"$personId",""" +
            """"name":${name?.let { "\"$it\"" } ?: "null"}}"""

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
            """{"items":[${face(0, "person_1", "Ana")},${face(1, "grp_2", null)}]}"""
        }
        transport.on("GET /api/photos/a2/faces") { """{"items":[${face(2, "person_1", "Ana")}]}""" }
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
    fun `suggestions are read with their samples and candidates`() = runTest {
        transport.on("GET /api/people/suggestions") {
            """{"items":[{"id":"grp_1","kind":"cat","photo_count":12,"faces":["a1:1000"],""" +
                """"samples":[{"asset_id":"a1","idx":1000,"box":[0,0,1,1]}],"candidates":[${person("p1", "Luna")}]}]}"""
        }
        val question = people.suggestions().single()
        assertTrue(question.isPet)
        assertEquals("Luna", question.candidates.single().name)
        assertEquals(1000L, question.samples.single().idx)
    }

    @Test
    fun `an answer and its undo send the faces and refresh people and photos`() = runTest {
        // Both answer 204: BentoHttp reads an empty body as null.
        transport.on("POST /api/people/suggestions/answer") { "null" }
        transport.on("POST /api/people/suggestions/undo") { "null" }
        val seen = mutableListOf<Set<Topic>>()
        backgroundScope.launch(start = CoroutineStart.UNDISPATCHED) { invalidations.topics.collect { seen += it } }
        people.answerSuggestion(listOf("a1:1000"), same = "person_1")
        people.answerSuggestion(listOf("a2:1001"), same = null, different = listOf("person_1", "person_2"))
        people.undoSuggestion(listOf("a1:1000"), listOf("person_1"))
        testScheduler.runCurrent()
        assertEquals(
            listOf(
                """{"different":[],"faces":["a1:1000"],"same":"person_1"}""",
                """{"different":["person_1","person_2"],"faces":["a2:1001"]}""",
                """{"faces":["a1:1000"],"people":["person_1"]}"""
            ),
            transport.calls.map { it.body }
        )
        assertEquals(3, seen.count { Topic.PEOPLE in it && Topic.TIMELINE_CONTENT in it })
    }

    @Test
    fun `the person filter goes to the timeline as person id`() {
        assertEquals("person:person_1", TimelineFilter.Person("person_1").wire)
        assertEquals(TimelineFilter.Person("person_1"), TimelineFilter.parse("person:person_1"))
    }
}
