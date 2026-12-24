package dev.bento.feature.spaces

import dev.bento.data.Invalidations
import dev.bento.feature.spaces.PeopleFixtures.CARLOS
import dev.bento.feature.spaces.PeopleFixtures.EMOJIS
import dev.bento.feature.spaces.PeopleFixtures.INVITE
import dev.bento.feature.spaces.PeopleFixtures.INVITES
import dev.bento.feature.spaces.PeopleFixtures.LUIS
import dev.bento.feature.spaces.PeopleFixtures.OTHER_EMOJIS
import dev.bento.feature.spaces.PeopleFixtures.SPACE
import dev.bento.testing.MainDispatcherRule
import dev.bento.testing.SpaceFixtures
import dev.bento.testing.SpaceFixtures.FAMILY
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

private const val APPROVE = "POST $INVITES/$INVITE/approve"
private const val REVOKE = "DELETE $INVITES/$INVITE"
private const val VERIFY = "POST $SPACE/members/$LUIS/verify"
private const val REMOVE = "DELETE $SPACE/members/$LUIS"
private const val LEAVE = "POST $SPACE/leave"
private const val DELETE = "DELETE $SPACE"

@OptIn(ExperimentalCoroutinesApi::class)
class SpacePeopleViewModelTest {
    @get:Rule
    val main = MainDispatcherRule()

    @get:Rule
    val temp = TemporaryFolder()

    private val server = PeopleServer()
    private val transport = server.transport

    /** One for the whole app, like the screens share it. */
    private val comparisons = ComparedEmojis()

    private fun TestScope.people(): SpacePeopleViewModel {
        val repository = PeopleFixtures.repository(transport, temp.root, backgroundScope)
        return SpacePeopleViewModel(repository, Invalidations(), comparisons).also {
            it.open(FAMILY)
            advanceUntilIdle()
        }
    }

    private fun asks(sign: String = "key_1", emojis: List<String> = EMOJIS) = PeopleFixtures.invite(
        requests = PeopleFixtures.request(),
        introduced = PeopleFixtures.keys(sign = sign, emojis = emojis)
    )

    private fun comesBack(sign: String = "key_1", emojis: List<String> = EMOJIS) = PeopleFixtures.invite(
        requests = PeopleFixtures.request(LUIS, "Luis", contact = null),
        readmissions = PeopleFixtures.keys(LUIS, sign, emojis)
    )

    private fun member() {
        server.space = SpaceFixtures.space(role = "member")
        server.members = listOf(
            PeopleFixtures.member(PeopleFixtures.ANA, "Ana"),
            PeopleFixtures.member(LUIS, "Luis", me = true, emojis = null)
        )
    }

    @Test
    fun `a member is never asked for the invitations`() = runTest(main.dispatcher) {
        member()
        val state = people().state.value
        assertEquals(PeoplePhase.Ready, state.phase)
        assertFalse(state.owner)
        assertEquals(0, transport.count("GET $INVITES"))
    }

    @Test
    fun `a first request can be approved without comparing and names the key on screen`() = runTest(main.dispatcher) {
        server.invites = listOf(asks())
        transport.on(APPROVE) { PeopleFixtures.invite(approved = CARLOS to "Carlos Ruiz") }
        val people = people()
        people.approve(people.state.value.requests.single())
        people.approve(people.state.value.requests.single())
        advanceUntilIdle()
        assertEquals("two taps are one answer", 1, transport.count(APPROVE))
        val body = server.body(APPROVE)
        assertTrue(body, "\"sign_pub\":\"key_1\"" in body)
        assertFalse(body, "\"emojis_match\":true" in body)
    }

    @Test
    fun `somebody coming back is only let in after their emojis match`() = runTest(main.dispatcher) {
        server.invites = listOf(comesBack())
        transport.on(APPROVE) { PeopleFixtures.invite(approved = LUIS to "Luis") }
        val people = people()
        val request = people.state.value.requests.single()
        assertTrue(request.readmission)
        people.approve(request)
        advanceUntilIdle()
        assertEquals(0, transport.count(APPROVE))
        people.compare(CompareSubject.Asker(request))
        people.answerComparison(same = true)
        people.approve(request)
        advanceUntilIdle()
        assertTrue("\"emojis_match\":true" in server.body(APPROVE))
    }

    @Test
    fun `emojis that change while comparing cannot be answered and lose the old answer`() = runTest(main.dispatcher) {
        server.invites = listOf(comesBack())
        val people = people()
        val old = people.state.value.requests.single()
        people.compare(CompareSubject.Asker(old))
        server.invites = listOf(comesBack("key_2", OTHER_EMOJIS))
        people.refresh()
        advanceUntilIdle()
        val open = people.state.value.dialog as PeopleDialog.Compare
        assertTrue(open.changed)
        assertEquals("the ones that were compared stay on screen", EMOJIS, open.emojis)
        people.answerComparison(same = true)
        assertTrue(people.state.value.compared.isEmpty())
        people.compareAgain()
        val again = people.state.value.dialog as PeopleDialog.Compare
        assertFalse(again.changed)
        assertEquals(OTHER_EMOJIS, again.emojis)
        people.answerComparison(same = true)
        people.approve(old)
        advanceUntilIdle()
        assertEquals("the old card does nothing", 0, transport.count(APPROVE))
    }

    @Test
    fun `after a mismatch the request cannot be approved`() = runTest(main.dispatcher) {
        server.invites = listOf(asks())
        val people = people()
        val request = people.state.value.requests.single()
        people.compare(CompareSubject.Asker(request))
        people.answerComparison(same = false)
        assertTrue((people.state.value.dialog as PeopleDialog.Compare).mismatch)
        people.dismissDialog()
        people.approve(request)
        advanceUntilIdle()
        assertEquals(0, transport.count(APPROVE))
    }

    @Test
    fun `a mismatch counts in every screen and looking again does not take it back`() = runTest(main.dispatcher) {
        server.invites = listOf(asks())
        val people = people()
        val other = people()
        val request = people.state.value.requests.single()
        people.compare(CompareSubject.Asker(request))
        people.answerComparison(same = false)
        people.compareAgain()
        people.dismissDialog()
        advanceUntilIdle()
        listOf(people, other, people()).forEach {
            assertEquals(false, it.state.value.compared[request.key])
            it.approve(request)
        }
        advanceUntilIdle()
        assertEquals(0, transport.count(APPROVE))
    }

    @Test
    fun `a compared request that comes with another key has to be compared again`() = runTest(main.dispatcher) {
        server.invites = listOf(asks())
        transport.on(APPROVE) { PeopleFixtures.invite(approved = CARLOS to "Carlos Ruiz") }
        val people = people()
        assertFalse(people.state.value.hasNewKey(people.state.value.requests.single()))
        people.compare(CompareSubject.Asker(people.state.value.requests.single()))
        people.answerComparison(same = true)
        server.invites = listOf(asks("key_2", OTHER_EMOJIS))
        people.refresh()
        advanceUntilIdle()
        val request = people.state.value.requests.single()
        assertTrue(people.state.value.hasNewKey(request))
        people.approve(request)
        advanceUntilIdle()
        assertEquals(0, transport.count(APPROVE))
        people.compare(CompareSubject.Asker(request))
        people.answerComparison(same = true)
        people.approve(request)
        advanceUntilIdle()
        assertEquals(1, transport.count(APPROVE))
    }

    @Test
    fun `a refused answer is shown in the card of that person`() = runTest(main.dispatcher) {
        server.invites = listOf(asks())
        transport.fail(APPROVE, 409, "space_members_limit")
        val people = people()
        people.approve(people.state.value.requests.single())
        advanceUntilIdle()
        assertEquals(
            RequestProblem(CARLOS, SpaceProblem("space_members_limit")),
            people.state.value.requestProblem
        )
        assertFalse(people.state.value.busy)
    }

    @Test
    fun `verifying sends the emojis that were on screen`() = runTest(main.dispatcher) {
        transport.on(VERIFY) { PeopleFixtures.member(LUIS, "Luis", verified = true) }
        val people = people()
        people.compare(CompareSubject.Member(LUIS, "Luis"))
        people.answerComparison(same = true)
        advanceUntilIdle()
        assertTrue(EMOJIS.joinToString(",") { "\"$it\"" } in server.body(VERIFY))
        assertEquals(PeopleMessage.Verified("Luis"), people.state.value.message)
        assertNull(people.state.value.dialog)
    }

    @Test
    fun `a key that changed under the answer asks to compare again`() = runTest(main.dispatcher) {
        transport.fail(VERIFY, 409, "space_request_changed")
        val people = people()
        people.compare(CompareSubject.Member(LUIS, "Luis"))
        people.answerComparison(same = true)
        advanceUntilIdle()
        assertTrue((people.state.value.dialog as PeopleDialog.Compare).changed)
        assertNull(people.state.value.message)
    }

    @Test
    fun `a verification that could not be taken back is said`() = runTest(main.dispatcher) {
        server.members = listOf(PeopleFixtures.member(LUIS, "Luis", verified = true))
        transport.fail(VERIFY, 503, "storage_unavailable")
        val people = people()
        people.unverify(people.state.value.members.single())
        advanceUntilIdle()
        assertEquals(
            PeopleMessage.Failed(SpaceProblem("storage_unavailable")),
            people.state.value.message
        )
    }

    @Test
    fun `somebody is only gone once nothing of the removal is left`() = runTest(main.dispatcher) {
        transport.on(REMOVE) {
            server.members = server.members.take(1)
            server.space = SpaceFixtures.space().replace("\"pending_removals\":[]", "\"pending_removals\":[$LUIS]")
            """{"member":${PeopleFixtures.member(LUIS, "Luis")},"telegram_removed":false}"""
        }
        val people = people()
        people.ask(PeopleDialog.Remove(LUIS, "Luis"))
        people.remove()
        people.remove()
        people.dismissDialog()
        assertTrue("it does not close as if cancelled", people.state.value.dialog is PeopleDialog.Remove)
        advanceUntilIdle()
        assertEquals(1, transport.count(REMOVE))
        assertNull(people.state.value.message)
        server.space = SpaceFixtures.space()
        people.refresh()
        advanceUntilIdle()
        assertEquals(PeopleMessage.Removed("Luis"), people.state.value.message)
    }

    @Test
    fun `an invitation is not cancelled when somebody was let in meanwhile`() = runTest(main.dispatcher) {
        server.invites = listOf(PeopleFixtures.invite())
        transport.on(REVOKE) { PeopleFixtures.invite() }
        val people = people()
        people.ask(PeopleDialog.CancelInvite(INVITE))
        server.invites = listOf(PeopleFixtures.invite(approved = CARLOS to "Carlos Ruiz"))
        people.cancelInvite()
        advanceUntilIdle()
        assertEquals("that would be about somebody else", 0, transport.count(REVOKE))
        assertEquals(PeopleMessage.Changed, people.state.value.message)
        people.ask(PeopleDialog.CancelInvite(INVITE, CARLOS, "Carlos Ruiz"))
        people.cancelInvite()
        advanceUntilIdle()
        assertEquals(1, transport.count(REVOKE))
        assertEquals(PeopleMessage.GrantCancelled("Carlos Ruiz"), people.state.value.message)
    }

    @Test
    fun `cancelling an access is asked again once their device showed its keys`() = runTest(main.dispatcher) {
        server.invites = listOf(PeopleFixtures.invite(approved = CARLOS to "Carlos Ruiz"))
        val people = people()
        people.ask(PeopleDialog.CancelInvite(INVITE, CARLOS, "Carlos Ruiz"))
        server.invites = listOf(
            PeopleFixtures.invite(introduced = PeopleFixtures.keys(), approved = CARLOS to "Carlos Ruiz")
        )
        people.refresh()
        advanceUntilIdle()
        assertNull(people.state.value.dialog)
        assertEquals(PeopleMessage.Changed, people.state.value.message)
    }

    @Test
    fun `an invitation of a member coming back is told apart`() = runTest(main.dispatcher) {
        server.invites = listOf(
            PeopleFixtures.invite(approved = LUIS to "Luis"),
            PeopleFixtures.invite(approved = CARLOS to "Carlos Ruiz", id = "inv_2")
        )
        val state = people().state.value
        assertEquals(listOf(true, false), state.invites.map(state::isReadmission))
    }

    @Test
    fun `leaving asks again before losing what only this phone has`() = runTest(main.dispatcher) {
        member()
        transport.on(LEAVE) { call ->
            if ("\"discard_pending\":true" !in call.body.orEmpty()) {
                val details = """{"pending":5,"uploads":3,"changes":2}"""
                PeopleFixtures.refuse(409, "space_uploads_pending", details)
            }
            server.space = null
            """{"left":true}"""
        }
        val people = people()
        people.leave()
        advanceUntilIdle()
        assertEquals("nobody asked", 0, transport.count(LEAVE))
        people.ask(PeopleDialog.Leave)
        people.leave()
        advanceUntilIdle()
        assertEquals(PeopleDialog.LeavePending(uploads = 3, changes = 2), people.state.value.dialog)
        assertEquals(PeoplePhase.Ready, people.state.value.phase)
        people.leave()
        advanceUntilIdle()
        assertEquals("it asks without discarding first", 3, transport.count(LEAVE))
        assertEquals(PeoplePhase.Finished, people.state.value.phase)
    }

    @Test
    fun `what was added since is not discarded without showing it`() = runTest(main.dispatcher) {
        member()
        var uploads = 3
        transport.on(LEAVE) {
            PeopleFixtures.refuse(409, "space_uploads_pending", """{"uploads":$uploads,"changes":2}""")
        }
        val people = people()
        people.ask(PeopleDialog.Leave)
        people.leave()
        advanceUntilIdle()
        uploads = 4
        people.leave()
        advanceUntilIdle()
        assertTrue(transport.calls.none { "\"discard_pending\":true" in it.body.orEmpty() })
        assertEquals(PeopleDialog.LeavePending(uploads = 4, changes = 2, more = true), people.state.value.dialog)
    }

    @Test
    fun `two taps delete once`() = runTest(main.dispatcher) {
        transport.on(DELETE) {
            server.space = null
            """{"deleted":true}"""
        }
        val people = people()
        people.ask(PeopleDialog.Delete)
        people.delete("Familia")
        people.delete("Familia")
        advanceUntilIdle()
        assertEquals(1, transport.count(DELETE))
    }

    @Test
    fun `a space that ended elsewhere says so instead of closing`() = runTest(main.dispatcher) {
        member()
        val people = people()
        people.ask(PeopleDialog.Leave)
        server.space = SpaceFixtures.space(state = "removed", role = "member")
        people.refresh()
        advanceUntilIdle()
        assertEquals(PeoplePhase.Gone, people.state.value.phase)
        assertNull(people.state.value.dialog)
        transport.on("POST $SPACE/dismiss") {
            server.space = null
            """{"dismissed":true}"""
        }
        people.dismissEnded()
        advanceUntilIdle()
        assertEquals(PeoplePhase.Finished, people.state.value.phase)
    }

    private fun repairWould(removes: String) {
        val details = """{"epoch":3,"repair":{"removes":$removes,"may_lose_content":true}}"""
        server.space = SpaceFixtures.space()
            .replace("\"error\":null", """"error":{"code":"space_keys_missing","message":"x","details":$details}""")
    }

    @Test
    fun `a missing key changes what repairing means`() = runTest(main.dispatcher) {
        val people = people()
        people.askRepair()
        assertEquals(PeopleDialog.Repair(damaged = false), people.state.value.dialog)
        server.space = SpaceFixtures.space()
            .replace("\"error\":null", """"error":{"code":"space_keys_missing","message":"x"}""")
        people.refresh()
        advanceUntilIdle()
        assertNull("the mild question is no longer true", people.state.value.dialog)
        assertEquals(PeopleMessage.Changed, people.state.value.message)
        people.askRepair()
        assertEquals(PeopleDialog.Repair(damaged = true), people.state.value.dialog)
        people.dismissDialog()
        repairWould("""{"user_id":$LUIS,"name":"Luis"}""")
        people.refresh()
        advanceUntilIdle()
        people.askRepair()
        assertEquals(PeopleDialog.Repair(true, RepairForecast("Luis")), people.state.value.dialog)
        people.dismissDialog()
        repairWould("null")
        people.refresh()
        advanceUntilIdle()
        people.askRepair()
        assertEquals(PeopleDialog.Repair(true, RepairForecast(removes = null)), people.state.value.dialog)
    }

    @Test
    fun `without an answer the page can be tried again`() = runTest(main.dispatcher) {
        transport.fail("GET $SPACE/members", 503, "storage_unavailable")
        val people = people()
        assertEquals(PeoplePhase.Failed, people.state.value.phase)
        transport.on("GET $SPACE/members") { PeopleFixtures.members(*server.members.toTypedArray()) }
        people.refresh()
        advanceUntilIdle()
        assertEquals(PeoplePhase.Ready, people.state.value.phase)
        assertNull(people.state.value.problem)
    }
}
