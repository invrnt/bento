package dev.bento.feature.spaces

import dev.bento.data.Invalidations
import dev.bento.feature.spaces.PeopleFixtures.LINK
import dev.bento.testing.FakeApiTransport
import dev.bento.testing.MainDispatcherRule
import dev.bento.testing.SpaceFixtures
import dev.bento.trust.VaultRepository
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

private const val PREVIEW = "POST /api/spaces/joins/preview"
private const val JOIN = "POST /api/spaces/joins"
private const val DETAIL = "GET /api/spaces/joins/join_1"
private const val CANCEL = "DELETE /api/spaces/joins/join_1"

@OptIn(ExperimentalCoroutinesApi::class)
class SpaceInvitationViewModelTest {
    @get:Rule
    val main = MainDispatcherRule()

    @get:Rule
    val temp = TemporaryFolder()

    private var spaces = listOf<String>()
    private var joins = listOf<String>()
    private val transport = FakeApiTransport().apply {
        on("GET /api/spaces") { SpaceFixtures.list(*spaces.toTypedArray()) }
        on("GET /api/spaces/joins") { SpaceFixtures.joins(*joins.toTypedArray()) }
        on(PREVIEW) { PeopleFixtures.preview() }
    }

    private fun TestScope.viewModel(link: String?): SpaceInvitationViewModel {
        val repository = PeopleFixtures.repository(transport, temp.root, backgroundScope)
        return SpaceInvitationViewModel(repository, VaultRepository(transport.endpoints()), Invalidations()).also {
            it.open(link)
            advanceUntilIdle()
        }
    }

    private fun TestScope.open(link: String?): InvitationState = viewModel(link).state.value

    private fun TestScope.block(): InvitationBlock? = (open(LINK) as InvitationState.Ready).block

    @Test
    fun `opening a link reads it as it came and never asks to join`() = runTest(main.dispatcher) {
        val state = open(LINK) as InvitationState.Ready
        assertEquals("Familia", state.preview.space.name)
        assertNull(state.block)
        assertEquals(0, transport.count(JOIN))
        assertTrue(LINK in transport.calls.single { it.path.endsWith("/preview") }.body!!)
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
        assertEquals(InvitationState.Failed(SpaceProblem("storage_unavailable")), open(LINK))
    }

    @Test
    fun `each reason says what is in the way`() = runTest(main.dispatcher) {
        val reasons = mapOf(
            "expired" to InvitationBlock.Expired,
            "former_member" to InvitationBlock.Former,
            "own_space" to InvitationBlock.Own,
            "limit" to InvitationBlock.Limit(4)
        )
        reasons.forEach { (reason, expected) ->
            transport.on(PREVIEW) { PeopleFixtures.preview(reason) }
            assertEquals(expected, block())
        }
        transport.on(PREVIEW) { PeopleFixtures.preview(member = true) }
        assertEquals(InvitationBlock.Already, block())
    }

    @Test
    fun `a locked phone is unlocked, not connected`() = runTest(main.dispatcher) {
        transport.on(PREVIEW) { PeopleFixtures.preview("vault_not_ready") }
        val setups = mapOf(
            PeopleFixtures.vault("locked") to InvitationSetup.Unlock,
            PeopleFixtures.vault("no_vault") to InvitationSetup.Connect,
            PeopleFixtures.vault("signed_out") to InvitationSetup.Connect,
            PeopleFixtures.vault("signed_out", "session_closed") to InvitationSetup.Reconnect
        )
        setups.forEach { (vault, setup) ->
            transport.on("GET /api/vault") { vault }
            assertEquals(InvitationBlock.NeedsSetup(setup), block())
        }
        transport.on("GET /api/vault") { PeopleFixtures.vault("starting") }
        assertEquals(InvitationBlock.Preparing, block())
    }

    @Test
    fun `the whole message can be pasted and only its link is sent`() = runTest(main.dispatcher) {
        val invitation = viewModel(null)
        assertNull(invitation.paste("Hola, te paso el enlace luego"))
        assertEquals(LINK, invitation.paste("Te invito a Familia en Bento:\n$LINK\n¡Entra!"))
        advanceUntilIdle()
        // The shell keeps the link and gives it back: it is the same invitation.
        invitation.open(LINK)
        advanceUntilIdle()
        val body = transport.calls.single { it.path.endsWith("/preview") }.body!!
        assertTrue(LINK in body)
        assertFalse("Te invito" in body)
    }

    @Test
    fun `two taps ask once and the request is followed`() = runTest(main.dispatcher) {
        transport.on(JOIN) { SpaceFixtures.join() }
        val invitation = viewModel(LINK)
        invitation.ask()
        invitation.ask()
        advanceUntilIdle()
        assertEquals(1, transport.count(JOIN))
        assertTrue(invitation.state.value is InvitationState.Following)
        transport.on(DETAIL) { SpaceFixtures.join(state = "completed") }
        spaces = listOf(SpaceFixtures.space(role = "member"))
        invitation.look()
        assertTrue((invitation.state.value as InvitationState.Following).mounted)
    }

    @Test
    fun `after a lost answer the request that was sent is found`() = runTest(main.dispatcher) {
        transport.on(JOIN) {
            joins = listOf(SpaceFixtures.join())
            PeopleFixtures.lost()
        }
        val invitation = viewModel(LINK)
        invitation.ask()
        advanceUntilIdle()
        assertEquals("join_1", (invitation.state.value as InvitationState.Following).join.id)
    }

    @Test
    fun `an invitation used by somebody else is told when asking`() = runTest(main.dispatcher) {
        transport.fail(JOIN, 410, "space_invite_revoked")
        val invitation = viewModel(LINK)
        invitation.ask()
        advanceUntilIdle()
        assertEquals(InvitationBlock.Used, (invitation.state.value as InvitationState.Ready).block)
    }

    @Test
    fun `cancelling too late says they were let in`() = runTest(main.dispatcher) {
        joins = listOf(SpaceFixtures.join())
        transport.fail(CANCEL, 409, "space_already_member")
        transport.on(DETAIL) { SpaceFixtures.join(state = "joining") }
        val invitation = viewModel(LINK)
        invitation.cancel()
        advanceUntilIdle()
        assertEquals("nobody asked", 0, transport.count(CANCEL))
        invitation.askCancel(true)
        invitation.cancel()
        invitation.cancel()
        advanceUntilIdle()
        assertEquals(1, transport.count(CANCEL))
        val state = invitation.state.value as InvitationState.Following
        assertTrue(state.late)
        assertFalse(state.confirmCancel)
        assertEquals("joining", state.join.state)
    }

    @Test
    fun `a request that does not exist any more is said instead of asked again`() = runTest(main.dispatcher) {
        joins = listOf(SpaceFixtures.join())
        transport.fail(CANCEL, 404, "space_not_found")
        val invitation = viewModel(LINK)
        invitation.askCancel(true)
        invitation.cancel()
        advanceUntilIdle()
        val state = invitation.state.value as InvitationState.Following
        assertFalse(state.confirmCancel)
        assertFalse(state.busy)
        assertEquals("space_not_found", state.problem?.code)
    }

    @Test
    fun `freeing a place is noticed when the page comes back`() = runTest(main.dispatcher) {
        transport.on(PREVIEW) { PeopleFixtures.preview("limit") }
        val invitation = viewModel(LINK)
        assertEquals(InvitationBlock.Limit(4), (invitation.state.value as InvitationState.Ready).block)
        invitation.look()
        assertEquals(InvitationBlock.Limit(4), (invitation.state.value as InvitationState.Ready).block)
        transport.on(PREVIEW) { PeopleFixtures.preview() }
        invitation.look()
        assertNull((invitation.state.value as InvitationState.Ready).block)
    }

    @Test
    fun `a request to another space with the same name is not this one`() = runTest(main.dispatcher) {
        joins = listOf(SpaceFixtures.join().replace(SpaceFixtures.FAMILY, "space_other"))
        assertTrue(open(LINK) is InvitationState.Ready)
    }
}
