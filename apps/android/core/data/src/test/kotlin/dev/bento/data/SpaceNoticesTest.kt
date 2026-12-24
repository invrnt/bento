package dev.bento.data

import dev.bento.api.BentoJson
import dev.bento.api.generated.SpaceResponse
import dev.bento.testing.SpaceFixtures
import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.flow.toList
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class SpaceNoticesTest {
    private fun ready(vararg spaces: String) = SpacesState.Ready(
        spaces.map { BentoJson.decodeFromString(SpaceResponse.serializer(), it) },
        limit = 4,
        canCreate = true,
        joins = emptyList()
    )

    private suspend fun outdated(vararg states: SpacesState) = SpaceNotices.outdated(flowOf(*states)).toList()

    @Test
    fun `a request leaves once nobody waits for an answer`() = runTest {
        val seen = outdated(
            SpacesState.Unknown,
            ready(SpaceFixtures.space(pendingRequests = 2)),
            ready(SpaceFixtures.space(pendingRequests = 1)),
            ready(SpaceFixtures.space())
        )
        assertFalse("somebody waits", "space_join_request" in seen.first())
        assertEquals(setOf("space_join_request"), seen.last())
        assertEquals(2, seen.size)
    }

    @Test
    fun `a space that ended keeps its notice until it is dismissed`() = runTest {
        val seen = outdated(ready(SpaceFixtures.space(state = "removed")), ready())
        assertFalse("space_removed" in seen.first())
        assertTrue("there is no space to open", "space_member_joined" in seen.first())
        assertEquals(setOf("space_removed"), seen.last())
    }

    @Test
    fun `nobody keeps a notice of what they deleted themselves`() = runTest {
        assertTrue("space_closed" in outdated(ready(SpaceFixtures.space(state = "closed"))).single())
        assertFalse("space_closed" in outdated(ready(SpaceFixtures.space(state = "closed", role = "member"))).single())
    }

    @Test
    fun `with shared spaces off nothing stays`() = runTest {
        assertEquals(8, outdated(SpacesState.Disabled).single().size)
    }

    @Test
    fun `an unchanged list takes nothing down`() = runTest {
        val seen = outdated(ready(SpaceFixtures.space()), ready(SpaceFixtures.space(members = 4)))
        assertEquals("only the first look", 1, seen.size)
    }
}
