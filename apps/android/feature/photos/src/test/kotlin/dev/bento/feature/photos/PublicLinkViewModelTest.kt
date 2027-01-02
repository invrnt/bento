package dev.bento.feature.photos

import dev.bento.data.PublicLinksRepository
import dev.bento.strings.R as StringsR
import dev.bento.testing.FakeApiTransport
import dev.bento.testing.MainDispatcherRule
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test

class PublicLinkViewModelTest {
    @get:Rule
    val main = MainDispatcherRule()

    private val transport = FakeApiTransport()
    private val link = """{"id":"AbCdEfGhIjKlMnOp","asset_id":"a1","filename":"playa.jpg","quality":"standard",""" +
        """"size_bytes":1000,"created_at":"2027-01-01T10:00:00Z","expires_at":"2027-01-08T10:00:00Z",""" +
        """"url":"https://bento.example/s/AbCdEfGhIjKlMnOp#k","kind":"photo","asset_ids":[],"album_id":null}"""

    private fun viewModel() = PublicLinkViewModel(PublicLinksRepository(transport.endpoints()))

    @Test
    fun `opens on the live link, then deleting it reports done`() = runTest(main.dispatcher) {
        transport.on("GET /api/public-links") { """{"available":true,"items":[$link]}""" }
        transport.on("DELETE /api/public-links/AbCdEfGhIjKlMnOp") { "{}" }
        val vm = viewModel()
        vm.load(PublicLinkTarget.Item(MediaSamples.asset("a1", "2026-12-24")))
        advanceUntilIdle()
        assertEquals("AbCdEfGhIjKlMnOp", vm.state.value.link?.id)

        vm.delete()
        advanceUntilIdle()
        assertTrue(vm.state.value.deleted)
    }

    @Test
    fun `a daily limit becomes a plain message and keeps the choices`() = runTest(main.dispatcher) {
        transport.on("GET /api/public-links") { """{"available":true,"items":[]}""" }
        transport.fail("POST /api/assets/a1/public-links", 429, "public_link_daily_limit")
        val vm = viewModel()
        vm.load(PublicLinkTarget.Item(MediaSamples.asset("a1", "2026-12-24")))
        advanceUntilIdle()

        vm.create(original = false, days = 7, english = false)
        advanceUntilIdle()
        assertNull(vm.state.value.link)
        assertEquals(StringsR.string.public_link_error_daily_limit, vm.state.value.error)
    }

    @Test
    fun `an album looks up and creates its own link`() = runTest(main.dispatcher) {
        transport.on("GET /api/public-links") { """{"available":true,"items":[]}""" }
        transport.on("POST /api/public-links") { link }
        val vm = viewModel()
        vm.load(PublicLinkTarget.Album("al1", "Playa", listOf("a1", "a2"), coverAssetId = "a1"))
        advanceUntilIdle()
        assertEquals("al1", transport.calls.first().query["album_id"])

        vm.create(original = false, days = 7, english = false)
        advanceUntilIdle()
        assertEquals("AbCdEfGhIjKlMnOp", vm.state.value.link?.id)
    }

    @Test
    fun `a video too long for a link says so`() = runTest(main.dispatcher) {
        transport.on("GET /api/public-links") { """{"available":true,"items":[]}""" }
        transport.fail("POST /api/assets/a1/public-links", 413, "public_link_video_too_long")
        val vm = viewModel()
        vm.load(PublicLinkTarget.Item(MediaSamples.asset("a1", "2026-12-24")))
        advanceUntilIdle()

        vm.create(original = false, days = 7, english = false)
        advanceUntilIdle()
        assertEquals(StringsR.string.public_link_error_video_too_long, vm.state.value.error)
    }
}
