package dev.bento.feature.pairing

import androidx.lifecycle.viewModelScope
import androidx.test.core.app.ApplicationProvider
import dev.bento.api.BentoHttp
import dev.bento.testing.FakeApiTransport
import dev.bento.testing.MainDispatcherRule
import dev.bento.testing.TrustFixtures
import dev.bento.trust.AppGateResolver
import dev.bento.trust.DeviceLabels
import dev.bento.trust.GateStore
import dev.bento.trust.LoginRepository
import dev.bento.trust.PairingRepository
import dev.bento.trust.VaultRepository
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import okhttp3.OkHttpClient
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

@RunWith(RobolectricTestRunner::class)
class PairingTest {
    @get:Rule
    val main = MainDispatcherRule()

    private val api = FakeApiTransport()
    private val repo = PairingRepository(api.endpoints())
    private val http = BentoHttp(
        OkHttpClient(),
        object : dev.bento.api.EndpointProvider {
            override suspend fun ready(): dev.bento.engine.EngineState.Ready =
                throw dev.bento.api.ApiException.EngineUnavailable()
        }
    )
    private val vault = VaultRepository(api.endpoints())
    private val store = GateStore(ApplicationProvider.getApplicationContext())

    /** Sessions that never end on their own keep polling; stop them so runTest can finish. */
    private fun stop(vararg vms: androidx.lifecycle.ViewModel) = vms.forEach { it.viewModelScope.cancel() }

    private fun join() = JoinViewModel(
        repo,
        vault,
        LoginRepository(api.endpoints(), http),
        AppGateResolver(vault, store)
    )

    @Test
    fun problemMapping() {
        assertEquals(PairingProblem.RequestTaken, pairingProblem("pairing_request_taken"))
        assertEquals(PairingProblem.DeviceRemoved, pairingProblem("pairing_device_removed"))
        assertEquals(PairingProblem.VaultAmbiguous, pairingProblem("pairing_vault_ambiguous"))
        assertEquals(PairingProblem.RelayUnavailable, pairingProblem("relay_unreachable"))
        assertEquals(PairingProblem.NotFound, pairingProblem("room_not_found"))
        assertEquals(PairingProblem.NumberMismatch, pairingProblem("pairing_number_mismatch"))
        assertEquals(PairingProblem.NotFound, pairingProblem("pairing_expired"))
        assertEquals(PairingProblem.RateLimited, pairingProblem("rate_limited"))
        assertEquals(PairingProblem.WrongCode, pairingProblem("pairing_protocol"))
        assertEquals(PairingProblem.Network, pairingProblem("network_error"))
        assertEquals(PairingProblem.Generic, pairingProblem(null))
    }

    @Test
    fun codesFromScansAndPastes() {
        assertEquals("K7Q2MXR9T4WA", PairingCodes.fromScanOrPaste("bento://join?v=1&c=K7Q2-MXR9-T4WA"))
        assertEquals("K7Q2MXR9T4WA", PairingCodes.fromScanOrPaste("https://bento.example/join#v=1&c=k7q2-mxr9-t4wa"))
        assertEquals("K7Q2MXR9T4WA", PairingCodes.fromScanOrPaste("k7q2-mxr9-t4wa"))
        assertNull(PairingCodes.fromScanOrPaste("K7Q2MXR9T4WA"))
        assertNull(PairingCodes.fromScanOrPaste("https://evil.example/other#c=K7Q2-MXR9-T4WA"))
        assertNull(PairingCodes.fromScanOrPaste("bento-recovery:${TrustFixtures.RECOVERY_CODE}"))
        // A new device's code (reverse flow) is never a join code.
        assertNull(PairingCodes.fromScanOrPaste("bento://add?v=1&c=K7Q2-MXR9-T4WA"))
    }

    @Test
    fun addDeviceCodesAreToldApartFromJoinCodes() {
        assertEquals("K7Q2MXR9T4WA", PairingCodes.forAddDevice("bento://add?v=1&c=K7Q2-MXR9-T4WA"))
        assertEquals("K7Q2MXR9T4WA", PairingCodes.forAddDevice("BENTO://ADD?v=1&c=k7q2-mxr9-t4wa"))
        assertEquals("K7Q2MXR9T4WA", PairingCodes.forAddDevice("k7q2-mxr9-t4wa"))
        assertNull(PairingCodes.forAddDevice("bento://join?v=1&c=K7Q2-MXR9-T4WA"))
        assertNull(PairingCodes.forAddDevice("https://bento.example/join#v=1&c=K7Q2-MXR9-T4WA"))
        assertNull(PairingCodes.forAddDevice("bento://address?c=K7Q2-MXR9-T4WA"))
        assertNull(PairingCodes.forAddDevice("bento://add?v=1&c=K7Q2"))
        assertEquals(PairingCodes.Kind.Add, PairingCodes.parse("bento://add?v=1&c=K7Q2-MXR9-T4WA")?.kind)
        assertEquals(PairingCodes.Kind.Join, PairingCodes.parse("bento://join?v=1&c=K7Q2-MXR9-T4WA")?.kind)
        assertEquals(PairingCodes.Kind.Bare, PairingCodes.parse("K7Q2-MXR9-T4WA")?.kind)
        assertTrue(PairingCodes.isJoinLink("https://bento.example/join/#v=1&c=K7Q2-MXR9-T4WA"))
        assertFalse(PairingCodes.isJoinLink("bento://add?v=1&c=K7Q2-MXR9-T4WA"))
        assertEquals(PairingProblem.NotFound, pairingProblem("pairing_room_not_found"))
        assertEquals(PairingProblem.WrongCode, pairingProblem("pairing_code_invalid"))
    }

    @Test
    fun deviceLabels() {
        assertEquals("Portátil · Linux", DeviceLabels.displayName("Portátil", "Linux"))
        assertEquals("Mac de Ana macOS", DeviceLabels.displayName("Mac de Ana macOS", "macOS"))
        assertTrue(DeviceLabels.isComputer("windows"))
    }

    @Test
    fun linksPrefillButNeverAutoJoin() = runTest(main.dispatcher) {
        api.on("GET /api/vault") { TrustFixtures.vault(state = "signed_out") }
        val vm = join()
        vm.start("K7Q2-MXR9-T4WA", choose = false)
        advanceUntilIdle()
        assertEquals(JoinStep.Entry, vm.state.value.step)
        assertEquals(EntryMode.Type, vm.state.value.entryMode)
        assertEquals("K7Q2MXR9T4WA", vm.state.value.prefill)
        assertEquals(0, api.count("POST /api/pairing/join"))
    }

    @Test
    fun alreadyMemberSeesAlready() = runTest(main.dispatcher) {
        api.on("GET /api/vault") { TrustFixtures.vault(state = "ready") }
        val vm = join()
        vm.start(null, choose = false)
        advanceUntilIdle()
        assertEquals(JoinStep.Already, vm.state.value.step)
    }

    @Test
    fun relayJoinFollowsToBootstrapAndLandsInPhotos() = runTest(main.dispatcher) {
        api.on("GET /api/vault") { TrustFixtures.vault(state = "signed_out") }
        api.on("POST /api/pairing/join") { TrustFixtures.pairing("connected") }
        var state = TrustFixtures.pairing("awaiting_approval", sas = TrustFixtures.SAS)
        api.on("GET /api/pairing/pair_1") { state }
        api.on("GET /api/sync/status") { TrustFixtures.sync("bootstrapping", 1240, 3000) }
        val vm = join()
        vm.start(null, false)
        advanceUntilIdle()
        vm.join("K7Q2-MXR9-T4WA")
        runCurrent()
        assertEquals(JoinStep.Pairing, vm.state.value.step)
        assertEquals("""{"code":"K7Q2-MXR9-T4WA"}""", api.calls.first { it.path == "/api/pairing/join" }.body)
        advanceTimeBy(1_100)
        assertEquals(TrustFixtures.SAS, vm.state.value.pairing?.sas)
        state = TrustFixtures.pairing("bootstrapping")
        advanceTimeBy(1_100)
        assertEquals(JoinStep.Bootstrap, vm.state.value.step)
        assertEquals(1240L, vm.state.value.bootstrap.done)
        advanceTimeBy(2_600)
        assertEquals(JoinEffect.Done, vm.effect.first())
        assertTrue(store.cachedApp)
    }

    @Test
    fun wrongCodeAndRelayProblemsStayOnEntry() = runTest(main.dispatcher) {
        api.on("GET /api/vault") { TrustFixtures.vault(state = "signed_out") }
        api.fail("POST /api/pairing/join", 400, "pairing_code_mismatch")
        val vm = join()
        vm.start(null, false)
        advanceUntilIdle()
        vm.join("K7Q2MXR9T4WA")
        advanceUntilIdle()
        assertEquals(PairingProblem.WrongCode, vm.state.value.joinProblem)
        api.fail("POST /api/pairing/join", 503, "relay_unavailable")
        vm.join("K7Q2MXR9T4WA")
        advanceUntilIdle()
        assertEquals(PairingProblem.RelayUnavailable, vm.state.value.joinProblem)
        assertEquals(JoinStep.Entry, vm.state.value.step)
    }

    @Test
    fun fallbackRequiresCoincidenAndNoCoincidenCancels() = runTest(main.dispatcher) {
        api.on("GET /api/vault") { TrustFixtures.vault(state = "locked") }
        val awaiting = TrustFixtures.pairing(
            "awaiting_approval",
            transport = "telegram",
            sas = TrustFixtures.SAS,
            vault = true,
            peer = null
        )
        api.on("POST /api/pairing/request") { awaiting }
        api.on("GET /api/pairing/pair_1") { awaiting }
        api.on("POST /api/pairing/pair_1/confirm") {
            TrustFixtures.pairing(
                "approving",
                transport = "telegram",
                sas = TrustFixtures.SAS,
                vault = true,
                peer = null
            )
        }
        api.on("DELETE /api/pairing/pair_1") { TrustFixtures.pairing("cancelled", transport = "telegram") }
        val vm = join()
        vm.start(null, choose = true)
        advanceUntilIdle()
        assertEquals(JoinStep.Choose, vm.state.value.step)
        vm.requestAccess()
        runCurrent()
        assertTrue(PairingRepository.needsGuestConfirmation(vm.state.value.pairing!!))
        vm.confirmMatch()
        runCurrent()
        assertEquals("approving", vm.state.value.pairing?.state)

        // The first session keeps polling, so time never goes idle: step it explicitly.
        val other = join()
        other.start(null, choose = true)
        runCurrent()
        other.requestAccess()
        runCurrent()
        other.rejectMatch()
        runCurrent()
        assertTrue(other.state.value.mismatch)
        assertEquals(1, api.count("DELETE /api/pairing/pair_1"))
        assertEquals(1, api.count("POST /api/pairing/pair_1/confirm"))
        stop(vm, other)
    }

    @Test
    fun removedIdentityAndTakenRequestsSurface() = runTest(main.dispatcher) {
        api.on("GET /api/vault") { TrustFixtures.vault(state = "signed_out") }
        api.on("POST /api/pairing/join") { TrustFixtures.pairing("connected") }
        api.on("GET /api/pairing/pair_1") { TrustFixtures.pairing("rejected", error = "pairing_device_removed") }
        val vm = join()
        vm.start(null, false)
        advanceUntilIdle()
        vm.join("K7Q2MXR9T4WA")
        advanceTimeBy(1_100)
        assertEquals("rejected", vm.state.value.pairing?.state)

        api.on("POST /api/pairing/requests/req_1/review") {
            throw dev.bento.api.ApiErrors.from(409, """{"error":{"code":"pairing_request_taken","message":"x"}}""")
        }
        val review = PairingRequestViewModel(repo)
        review.review("req_1")
        advanceUntilIdle()
        assertEquals(PairingProblem.RequestTaken, review.state.value.problem)
    }

    @Test
    fun phoneLoginDuringPairingKeepsThePairingAndResumesItsCode() = runTest(main.dispatcher) {
        api.on("GET /api/vault") { TrustFixtures.vault(state = "signed_out") }
        api.on("POST /api/pairing/join") { TrustFixtures.pairing("needs_telegram_login", telegramQr = true) }
        api.on("GET /api/pairing/pair_1") { TrustFixtures.pairing("needs_telegram_login") }
        api.on("GET /api/account") { TrustFixtures.account("signed_out") }
        val vm = join()
        vm.start(null, false)
        advanceUntilIdle()
        vm.join("K7Q2MXR9T4WA")
        advanceTimeBy(500)
        assertEquals(JoinStep.Pairing, vm.state.value.step)
        assertFalse(vm.state.value.guestLogin.phone)
        vm.usePhoneDuringPairing()
        assertTrue(vm.state.value.guestLogin.phone)
        assertEquals(JoinStep.Pairing, vm.state.value.step)
        assertEquals("the pairing is not cancelled", 0, api.count("DELETE /api/pairing/pair_1"))
        vm.phoneLoginClosed()
        assertFalse(vm.state.value.guestLogin.phone)
        // A phone login already waiting for its code (screen recreated) resumes there.
        api.on("GET /api/account") { TrustFixtures.account("code_required") }
        advanceTimeBy(1_100)
        assertTrue(vm.state.value.guestLogin.phone)
        api.on("GET /api/pairing/pair_1") { TrustFixtures.pairing("cancelled") }
        advanceTimeBy(1_100)
    }

    @Test
    fun engineRestartEndsTheSessionAsNotFound() = runTest(main.dispatcher) {
        api.on("GET /api/vault") { TrustFixtures.vault(state = "signed_out") }
        api.on("POST /api/pairing/join") { TrustFixtures.pairing("connected") }
        val vm = join()
        vm.start(null, false)
        advanceUntilIdle()
        vm.join("K7Q2MXR9T4WA")
        advanceTimeBy(1_100)
        assertEquals("failed", vm.state.value.pairing?.state)
        assertEquals(PairingProblem.NotFound, pairingProblem(vm.state.value.pairing?.error?.code))
    }

    @Test
    fun hostShowsCodeThenApprovesAndCancelsWhenLeaving() = runTest(main.dispatcher) {
        api.on("POST /api/pairing/host") {
            TrustFixtures.pairing("waiting", role = "host", code = "K7Q2-MXR9-T4WA", peer = null)
        }
        api.on("GET /api/pairing/pair_1") {
            TrustFixtures.pairing("awaiting_approval", role = "host", sas = TrustFixtures.SAS)
        }
        api.on("POST /api/pairing/pair_1/approve") {
            TrustFixtures.pairing("approving", role = "host", sas = TrustFixtures.SAS)
        }
        val vm = HostPairingViewModel(repo, backgroundScope)
        runCurrent()
        assertEquals("scanning is the default", HostPhase.Scan, vm.state.value.phase)
        assertEquals(0, api.count("POST /api/pairing/host"))
        vm.showMyCode()
        runCurrent()
        assertEquals(HostPhase.Code, vm.state.value.phase)
        advanceTimeBy(1_100)
        assertEquals(HostPhase.Approve, vm.state.value.phase)
        vm.decide(true)
        runCurrent()
        assertEquals(HostPhase.Approving, vm.state.value.phase)

        api.on("DELETE /api/pairing/pair_1") { TrustFixtures.pairing("cancelled", role = "host") }
        vm.close()
        vm.close()
        runCurrent()
        assertEquals(1, api.count("DELETE /api/pairing/pair_1"))
        stop(vm)
    }

    @Test
    fun hostScansTheNewDevicesCodeThenApprovesWithEmojis() = runTest(main.dispatcher) {
        api.on("POST /api/pairing/host") {
            TrustFixtures.pairing("waiting", role = "host", code = "K7Q2-MXR9-T4WA", peer = null)
        }
        api.on("GET /api/pairing/pair_1") {
            TrustFixtures.pairing("waiting", role = "host", code = "K7Q2-MXR9-T4WA", peer = null)
        }
        api.on("DELETE /api/pairing/pair_1") { TrustFixtures.pairing("cancelled", role = "host") }
        api.on("POST /api/pairing/add-device") {
            TrustFixtures.pairing("connected", role = "host", peer = null, id = "pair_2")
        }
        var reverse = TrustFixtures.pairing("connected", role = "host", peer = null, id = "pair_2")
        api.on("GET /api/pairing/pair_2") { reverse }
        api.on("POST /api/pairing/pair_2/approve") {
            TrustFixtures.pairing("approving", role = "host", sas = TrustFixtures.SAS, id = "pair_2")
        }
        val vm = HostPairingViewModel(repo, backgroundScope)
        runCurrent()
        assertEquals(HostPhase.Scan, vm.state.value.phase)
        // From the classic code back to the scanner: the shown code ends as soon as the scanner opens.
        vm.showMyCode()
        runCurrent()
        assertEquals(HostPhase.Code, vm.state.value.phase)
        vm.openScan()
        runCurrent()
        assertEquals(HostPhase.Scan, vm.state.value.phase)
        assertEquals("the shown code ends as soon as the scanner opens", 1, api.count("DELETE /api/pairing/pair_1"))
        advanceTimeBy(1_100)
        assertEquals("no polling of the cancelled code", HostPhase.Scan, vm.state.value.phase)

        vm.addDevice("bento://add?v=1&c=k7q2-mxr9-t4wb")
        runCurrent()
        assertEquals("""{"code":"K7Q2-MXR9-T4WB"}""", api.calls.first { it.path == "/api/pairing/add-device" }.body)
        assertTrue(vm.state.value.reverse)
        assertEquals(HostPhase.Connecting, vm.state.value.phase)

        reverse = TrustFixtures.pairing("awaiting_approval", role = "host", sas = TrustFixtures.SAS, id = "pair_2")
        advanceTimeBy(1_100)
        assertEquals(HostPhase.Approve, vm.state.value.phase)
        assertEquals(TrustFixtures.SAS, vm.state.value.pairing?.sas)
        vm.decide(true)
        runCurrent()
        assertEquals(HostPhase.Approving, vm.state.value.phase)
        assertEquals(1, api.count("POST /api/pairing/pair_2/approve"))
        stop(vm)
    }

    @Test
    fun hostScanProblemsStayInTheScanModeAndShowMyCodeRestarts() = runTest(main.dispatcher) {
        api.on("POST /api/pairing/host") {
            TrustFixtures.pairing("waiting", role = "host", code = "K7Q2-MXR9-T4WA", peer = null)
        }
        api.on("GET /api/pairing/pair_1") {
            TrustFixtures.pairing("waiting", role = "host", code = "K7Q2-MXR9-T4WA", peer = null)
        }
        api.on("DELETE /api/pairing/pair_1") { TrustFixtures.pairing("cancelled", role = "host") }
        api.fail("POST /api/pairing/add-device", 404, "pairing_room_not_found")
        val vm = HostPairingViewModel(repo, backgroundScope)
        runCurrent()
        assertEquals(HostPhase.Scan, vm.state.value.phase)

        // Another device's host code is never sent.
        vm.addDevice("bento://join?v=1&c=K7Q2-MXR9-T4WB")
        assertEquals(PairingProblem.WrongCode, vm.state.value.scan?.problem)
        assertEquals(0, api.count("POST /api/pairing/add-device"))

        vm.addDevice("K7Q2MXR9T4WB")
        runCurrent()
        assertEquals(HostPhase.Scan, vm.state.value.phase)
        assertEquals(PairingProblem.NotFound, vm.state.value.scan?.problem)
        assertEquals(EntryMode.Type, vm.state.value.scan?.entryMode)
        assertEquals("K7Q2MXR9T4WB", vm.state.value.scan?.prefill)
        assertFalse(vm.state.value.scan!!.adding)

        api.fail("POST /api/pairing/add-device", 400, "pairing_code_invalid")
        vm.addDevice("K7Q2MXR9T4WB")
        runCurrent()
        assertEquals(PairingProblem.WrongCode, vm.state.value.scan?.problem)

        vm.showMyCode()
        runCurrent()
        assertNull(vm.state.value.scan)
        assertEquals(HostPhase.Code, vm.state.value.phase)
        assertEquals(1, api.count("POST /api/pairing/host"))
        stop(vm)
    }

    @Test
    fun hostRelayUnavailableExplainsTheFallback() = runTest(main.dispatcher) {
        api.fail("POST /api/pairing/host", 503, "relay_unavailable")
        val vm = HostPairingViewModel(repo, backgroundScope)
        vm.showMyCode()
        advanceUntilIdle()
        assertEquals(HostPhase.RelayUnavailable, vm.state.value.phase)
    }

    @Test
    fun retryAfterAScannedCodeFailsScansAgain() = runTest(main.dispatcher) {
        api.on("POST /api/pairing/add-device") {
            TrustFixtures.pairing("connected", role = "host", peer = null, id = "pair_2")
        }
        api.on("GET /api/pairing/pair_2") {
            TrustFixtures.pairing("rejected", role = "host", peer = null, id = "pair_2")
        }
        val vm = HostPairingViewModel(repo, backgroundScope)
        runCurrent()
        vm.addDevice("K7Q2MXR9T4WB")
        runCurrent()
        advanceTimeBy(1_100)
        assertEquals(HostPhase.Rejected, vm.state.value.phase)
        vm.retry()
        runCurrent()
        assertEquals(HostPhase.Scan, vm.state.value.phase)
        assertEquals(0, api.count("POST /api/pairing/host"))
        stop(vm)
    }
}
