package dev.bento.feature.spaces

import dev.bento.data.CurrentSpace
import dev.bento.data.Invalidations
import dev.bento.data.SpacesRepository
import dev.bento.data.UiCache
import dev.bento.testing.FakeApiTransport
import dev.bento.testing.MainDispatcherRule
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

private const val PREVIEW = "POST /api/spaces/joins/preview"
private const val LINK = "https://bento.example/invite#v=1&d=AAAA"

@OptIn(ExperimentalCoroutinesApi::class)
class SpaceInvitationViewModelTest {
    @get:Rule
    val main = MainDispatcherRule()

    @get:Rule
    val temp = TemporaryFolder()

    private val transport = FakeApiTransport()

    private fun TestScope.open(link: String?): InvitationState {
        val repository = SpacesRepository(
            transport.endpoints(),
            CurrentSpace(),
            Invalidations(),
            UiCache(temp.root, "1"),
            backgroundScope
        )
        val viewModel = SpaceInvitationViewModel(repository)
        viewModel.open(link)
        advanceUntilIdle()
        return viewModel.state.value
    }

    @Test
    fun `opening a link reads it as it came and never asks to join`() = runTest(main.dispatcher) {
        transport.on(PREVIEW) {
            """{"space_id":"spc_a","space":{"name":"Familia","color":"green"},"owner":{"name":"Ana"},""" +
                """"expires_at":"2026-12-08T00:00:00Z","already_member":false,"can_join":true,"reason":null}"""
        }
        val state = open(LINK) as InvitationState.Ready
        assertEquals("Familia", state.preview.space.name)
        assertEquals(listOf(PREVIEW), transport.calls.map { "${it.method} ${it.path}" })
        assertTrue(LINK in transport.calls.single().body!!)
    }

    @Test
    fun `each answer has its state`() = runTest(main.dispatcher) {
        assertEquals(InvitationState.Invalid, open(null))
        assertTrue("a malformed link is not even sent", transport.calls.isEmpty())
        transport.fail(PREVIEW, 400, "space_invite_invalid")
        assertEquals(InvitationState.Invalid, open(LINK))
        transport.fail(PREVIEW, 404, "spaces_disabled")
        assertEquals(InvitationState.Disabled, open(LINK))
        transport.fail(PREVIEW, 503, "storage_unavailable")
        assertEquals(InvitationState.Failed, open(LINK))
    }
}
