package dev.bento.engine.bridge

import com.google.android.gms.common.ConnectionResult
import com.google.android.gms.common.api.ApiException
import com.google.android.gms.common.api.CommonStatusCodes
import com.google.android.gms.common.api.Status
import com.google.android.gms.common.moduleinstall.ModuleInstallStatusCodes
import dev.bento.testing.FakePlayServices
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

@RunWith(RobolectricTestRunner::class)
class PlayServicesTest {
    private var now = 0L
    private val playServices = FakePlayServices()
    private val gate = OcrGate(playServices) { now }

    @Test
    fun `connection codes become available, outdated or missing`() {
        val expected = mapOf(
            ConnectionResult.SUCCESS to PlayServicesStatus.Available,
            ConnectionResult.SERVICE_VERSION_UPDATE_REQUIRED to PlayServicesStatus.Outdated,
            ConnectionResult.SERVICE_UPDATING to PlayServicesStatus.Outdated,
            ConnectionResult.SERVICE_MISSING to PlayServicesStatus.Missing,
            ConnectionResult.SERVICE_DISABLED to PlayServicesStatus.Missing,
            ConnectionResult.SERVICE_INVALID to PlayServicesStatus.Missing
        )
        assertEquals(expected, expected.mapValues { (code, _) -> GooglePlayServices.statusOf(code) })
    }

    @Test
    fun `only permanent module failures are unsupported`() {
        fun state(code: Int) = GooglePlayServices.stateAfter(ApiException(Status(code)))
        assertEquals(ModuleState.Unsupported, state(CommonStatusCodes.API_NOT_CONNECTED))
        assertEquals(ModuleState.Unsupported, state(ModuleInstallStatusCodes.MODULE_NOT_FOUND))
        assertEquals(ModuleState.Pending, state(CommonStatusCodes.NETWORK_ERROR))
        assertEquals(ModuleState.Pending, state(ModuleInstallStatusCodes.INSUFFICIENT_STORAGE))
        assertEquals(ModuleState.Pending, GooglePlayServices.stateAfter(null))
    }

    @Test
    fun `without usable Play services OCR is unavailable and never asks for the module`() {
        for (status in listOf(PlayServicesStatus.Missing, PlayServicesStatus.Outdated)) {
            playServices.status = status
            assertFalse(gate.available())
            assertEquals(BridgeException.UNSUPPORTED, failure().code)
        }
        assertEquals(emptyList<Long>(), playServices.waits)
    }

    @Test
    fun `a Play services without the module makes OCR unavailable`() {
        playServices.module = ModuleState.Unsupported
        assertFalse(gate.available())
        gate.prepare()
        assertEquals(BridgeException.UNSUPPORTED, failure().code)
        assertEquals(emptyList<Long>(), playServices.waits)
    }

    @Test
    fun `with the module OCR runs and never requests it`() {
        assertTrue(gate.available())
        gate.prepare()
        repeat(3) { gate.requireReady() }
        assertEquals(emptyList<Long>(), playServices.waits)
    }

    @Test
    fun `a job never waits for a module still downloading`() {
        playServices.module = ModuleState.Pending
        assertTrue(gate.available())
        repeat(3) { failure() }
        assertEquals("requested once, without waiting", listOf(0L), playServices.waits)

        playServices.module = ModuleState.Ready
        failure()
        now += OcrGate.RECHECK_MS
        gate.requireReady()
        assertEquals(listOf(0L, 0L), playServices.waits)
    }

    @Test
    fun `only prepare waits for the module, and the jobs after it run`() {
        playServices.module = ModuleState.Pending
        gate.prepare()
        failure()
        playServices.module = ModuleState.Ready
        gate.prepare()
        gate.requireReady()
        assertEquals(listOf(OcrGate.WAIT_MS, OcrGate.WAIT_MS), playServices.waits)
    }

    private fun failure() = assertThrows(BridgeException::class.java) { gate.requireReady() }
}
