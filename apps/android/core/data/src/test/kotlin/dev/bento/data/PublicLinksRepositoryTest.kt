package dev.bento.data

import dev.bento.testing.FakeApiTransport
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class PublicLinksRepositoryTest {
    private val transport = FakeApiTransport()
    private val links = PublicLinksRepository(transport.endpoints())

    private val link = """{"id":"AbCdEfGhIjKlMnOp","asset_id":"a1","filename":"playa.jpg","quality":"standard",""" +
        """"size_bytes":1000,"created_at":"2027-01-01T10:00:00Z","expires_at":"2027-01-08T10:00:00Z",""" +
        """"url":"https://bento.example/s/AbCdEfGhIjKlMnOp#k","kind":"photo","asset_ids":[],"album_id":null}"""

    @Test
    fun `create sends size, days and page language`() = runTest {
        transport.on("POST /api/assets/a1/public-links") { link }
        val made = links.create("a1", original = true, days = 1, english = true)
        assertEquals("AbCdEfGhIjKlMnOp", made.id)
        val body = transport.calls.single().body.orEmpty()
        assertTrue(body, body.contains(""""quality":"original"""") && body.contains(""""ttl_days":1"""))
        assertTrue(body, body.contains(""""lang":"en""""))
    }

    @Test
    fun `list narrows to one photo and says when links are off`() = runTest {
        transport.on("GET /api/public-links") { """{"available":false,"items":[]}""" }
        assertFalse(links.list("a1").available)
        assertEquals("a1", transport.calls.single().query["asset_id"])
    }

    @Test
    fun `an album link sends its items in order, title and album`() = runTest {
        transport.on("POST /api/public-links") { link }
        links.createAlbum("al1", "Playa", listOf("a1", "a2"), days = 1, english = false)
        val body = transport.calls.single().body.orEmpty()
        assertTrue(body, body.contains(""""asset_ids":["a1","a2"]""") && body.contains(""""album_id":"al1""""))
        assertTrue(body, body.contains(""""title":"Playa"""") && body.contains(""""ttl_days":1"""))
    }

    @Test
    fun `list narrows to one album`() = runTest {
        transport.on("GET /api/public-links") { """{"available":true,"items":[]}""" }
        links.list(albumId = "al1")
        assertEquals("al1", transport.calls.single().query["album_id"])
    }
}
