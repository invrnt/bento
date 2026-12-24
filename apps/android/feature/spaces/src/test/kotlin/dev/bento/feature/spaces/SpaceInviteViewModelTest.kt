package dev.bento.feature.spaces

import dev.bento.data.Invalidations
import dev.bento.feature.spaces.PeopleFixtures.CARLOS
import dev.bento.feature.spaces.PeopleFixtures.INVITE
import dev.bento.feature.spaces.PeopleFixtures.INVITES
import dev.bento.feature.spaces.PeopleFixtures.LUIS
import dev.bento.testing.MainDispatcherRule
import dev.bento.testing.SpaceFixtures.FAMILY
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

private const val CREATE = "POST $INVITES"

@OptIn(ExperimentalCoroutinesApi::class)
class SpaceInviteViewModelTest {
    @get:Rule
    val main = MainDispatcherRule()

    @get:Rule
    val temp = TemporaryFolder()

    private val server = PeopleServer().apply {
        transport.on(CREATE) {
            invites = listOf(PeopleFixtures.invite())
            invites.single()
        }
    }

    private fun TestScope.invite(known: String? = null): SpaceInviteViewModel {
        val repository = PeopleFixtures.repository(server.transport, temp.root, backgroundScope)
        return SpaceInviteViewModel(repository, Invalidations()).also {
            it.open(FAMILY, known)
            advanceUntilIdle()
        }
    }

    private fun letIn(id: Long, name: String, readmission: Boolean = false) {
        val keys = if (readmission) PeopleFixtures.keys(id) else ""
        server.invites = listOf(PeopleFixtures.invite(approved = id to name, readmissions = keys))
    }

    @Test
    fun `a space still sending its first changes makes the page wait`() = runTest(main.dispatcher) {
        var tries = 0
        server.transport.on(CREATE) {
            tries += 1
            if (tries < 4) PeopleFixtures.refuse(409, "space_sync_pending", "{}")
            PeopleFixtures.invite()
        }
        val invite = invite()
        assertEquals(4, tries)
        assertTrue(invite.step.value is InviteStep.Code)
        assertEquals(INVITE, invite.inviteId.value)
    }

    @Test
    fun `a missing key does not solve itself by waiting`() = runTest(main.dispatcher) {
        server.transport.fail(CREATE, 409, "space_keys_missing")
        val invite = invite()
        assertEquals(1, server.transport.count(CREATE))
        assertEquals(InviteStep.Failed(SpaceProblem("space_keys_missing")), invite.step.value)
    }

    private fun ended(result: String, user: Long? = null, name: String = "", readmission: Boolean = false) {
        val outcome = PeopleFixtures.outcome(result, user, readmission)
        server.invites = listOf(PeopleFixtures.invite(approved = user?.let { it to name }, outcome = outcome))
    }

    @Test
    fun `from the code to the person being in`() = runTest(main.dispatcher) {
        val invite = invite()
        server.invites = listOf(PeopleFixtures.invite(requests = PeopleFixtures.request()))
        invite.look()
        assertTrue(invite.step.value is InviteStep.Requests)
        letIn(CARLOS, "Carlos Ruiz")
        server.members += PeopleFixtures.member(CARLOS, "Carlos Ruiz")
        invite.look()
        assertEquals("being in the list is not enough", "Carlos Ruiz", (invite.step.value as InviteStep.Granting).name)
        ended("granted", CARLOS, "Carlos Ruiz")
        invite.look()
        assertEquals(InviteStep.Joined("Carlos Ruiz", readmission = false), invite.step.value)
    }

    @Test
    fun `somebody else let in with the same link is not a success`() = runTest(main.dispatcher) {
        val invite = invite()
        letIn(CARLOS, "Carlos Ruiz")
        invite.look()
        ended("granted", LUIS, "Luis")
        invite.look()
        assertEquals(InviteStep.Ended(InviteEnd.SomebodyElse, "Carlos Ruiz"), invite.step.value)
    }

    @Test
    fun `an account is only out for good once its device showed its keys`() = runTest(main.dispatcher) {
        val invite = invite()
        letIn(CARLOS, "Carlos Ruiz")
        invite.look()
        ended("expired", CARLOS, "Carlos Ruiz")
        invite.look()
        assertEquals(InviteStep.NotJoined("Carlos Ruiz", shutOut = false), invite.step.value)
        invite.another()
        advanceUntilIdle()
        server.invites = listOf(
            PeopleFixtures.invite(introduced = PeopleFixtures.keys(), approved = CARLOS to "Carlos Ruiz")
        )
        invite.look()
        ended("expired", CARLOS, "Carlos Ruiz")
        invite.look()
        assertEquals(InviteStep.NotJoined("Carlos Ruiz", shutOut = true), invite.step.value)
    }

    @Test
    fun `a member coming back is in once the engine says so`() = runTest(main.dispatcher) {
        val invite = invite()
        letIn(LUIS, "Luis", readmission = true)
        invite.look()
        assertTrue(invite.step.value is InviteStep.Granting)
        ended("granted", LUIS, "Luis", readmission = true)
        invite.look()
        assertEquals(InviteStep.Joined("Luis", readmission = true), invite.step.value)
    }

    @Test
    fun `each other end has its reason`() = runTest(main.dispatcher) {
        val ends = mapOf(
            "keys_in_use" to InviteEnd.KeysInUse,
            "member_gone" to InviteEnd.MemberGone,
            // Luis is in the space, so what ended is only their access.
            "cancelled" to InviteEnd.WithoutAccess
        )
        ends.forEach { (result, end) ->
            val invite = invite()
            letIn(LUIS, "Luis", readmission = true)
            invite.look()
            ended(result, LUIS, "Luis", readmission = true)
            invite.look()
            assertEquals(InviteStep.Ended(end, "Luis"), invite.step.value)
        }
        val unused = invite()
        ended("keys_changed")
        unused.look()
        assertEquals(InviteStep.Ended(InviteEnd.KeysChanged), unused.step.value)
    }

    @Test
    fun `coming back to the page does not make a second invitation`() = runTest(main.dispatcher) {
        server.invites = listOf(PeopleFixtures.invite())
        val invite = invite(known = INVITE)
        assertTrue(invite.step.value is InviteStep.Code)
        assertEquals(0, server.transport.count(CREATE))
        server.invites = emptyList()
        invite.look()
        assertEquals(InviteStep.Ended(InviteEnd.Closed), invite.step.value)
        invite.another()
        advanceUntilIdle()
        assertEquals(1, server.transport.count(CREATE))
    }
}
