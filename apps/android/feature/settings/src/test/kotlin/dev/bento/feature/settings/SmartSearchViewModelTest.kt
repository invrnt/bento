package dev.bento.feature.settings

import dev.bento.api.BentoJson
import dev.bento.api.generated.SmartSearchStatusResponse
import dev.bento.testing.FakeApiTransport
import dev.bento.testing.MainDispatcherRule
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test

/** Ajustes › Búsqueda › Buscar por significado: sheet, download progress, pause/cancel, removal, refusals. */
@OptIn(ExperimentalCoroutinesApi::class)
class SmartSearchViewModelTest {
    @get:Rule
    val main = MainDispatcherRule()

    private val api = FakeApiTransport()
    private var metered = false

    private fun vm() = SmartSearchViewModel(api.endpoints(), { metered }, pollMs = 1_000)

    @Test
    fun turningItOnAsksFirstThenDownloadsAndPollsUntilReady() = runTest(main.dispatcher) {
        var state = "off"
        var done = 0L
        api.on("GET /api/smart-search") { smartSearchStatus(state, bytesDone = done) }
        api.on("POST /api/smart-search/activate") {
            state = "downloading"
            smartSearchStatus(state)
        }
        metered = true
        val vm = vm()
        advanceUntilIdle()
        assertEquals(SmartSearchPhase.Off, vm.state.value.phase)

        vm.actions.onToggle(true)
        assertTrue(vm.state.value.confirmActivate)
        assertTrue("the sheet warns about mobile data", vm.state.value.metered)
        assertEquals(0, api.count("POST /api/smart-search/activate"))

        vm.actions.onConfirmActivate()
        advanceTimeBy(1)
        assertFalse(vm.state.value.confirmActivate)
        assertEquals(SmartSearchPhase.Downloading, vm.state.value.phase)

        done = 150_000_000
        advanceTimeBy(1_001)
        assertEquals(150_000_000, vm.state.value.status!!.download.bytesDone)

        state = "ready"
        advanceTimeBy(1_001)
        assertEquals(SmartSearchPhase.Ready, vm.state.value.phase)
        val polls = api.count("GET /api/smart-search")
        advanceTimeBy(10_000)
        assertEquals("no polling once ready", polls, api.count("GET /api/smart-search"))
    }

    @Test
    fun turningItOffWhileDownloadingCancelsAndOnceReadyAsksBeforeRemoving() = runTest(main.dispatcher) {
        var state = "paused"
        api.on("GET /api/smart-search") { smartSearchStatus(state) }
        api.on("POST /api/smart-search/cancel") {
            state = "off"
            smartSearchStatus(state)
        }
        api.on("DELETE /api/smart-search/model") {
            state = "off"
            smartSearchStatus(state)
        }
        val vm = vm()
        advanceUntilIdle()
        vm.actions.onToggle(false)
        advanceUntilIdle()
        assertEquals(1, api.count("POST /api/smart-search/cancel"))
        assertEquals(SmartSearchPhase.Off, vm.state.value.phase)

        state = "ready"
        vm.refresh()
        advanceUntilIdle()
        vm.actions.onToggle(false)
        assertTrue(vm.state.value.confirmRemove)
        assertEquals(0, api.count("DELETE /api/smart-search/model"))
        vm.actions.onConfirmRemove()
        advanceUntilIdle()
        assertEquals(1, api.count("DELETE /api/smart-search/model"))
        assertEquals(SmartSearchPhase.Off, vm.state.value.phase)
    }

    @Test
    fun aPhoneThatCannotRunItSaysSoAndARefusalShowsTheCurrentStatus() = runTest(main.dispatcher) {
        var supported = false
        api.on("GET /api/smart-search") { smartSearchStatus("off", deviceSupported = supported) }
        val vm = vm()
        advanceUntilIdle()
        assertEquals(SmartSearchPhase.Unsupported, vm.state.value.phase)
        vm.actions.onToggle(true)
        assertFalse("no sheet on an unsupported phone", vm.state.value.confirmActivate)

        supported = true
        api.fail("POST /api/smart-search/activate", 409, "smart_search_device_unsupported")
        vm.refresh()
        advanceUntilIdle()
        vm.actions.onToggle(true)
        vm.actions.onConfirmActivate()
        advanceUntilIdle()
        assertTrue(vm.state.value.failed)
        assertFalse(vm.state.value.busy)
        assertEquals(SmartSearchPhase.Off, vm.state.value.phase)
    }

    @Test
    fun theActivationNeedsTheModelPlusTenPercentFree() {
        val status = BentoJson.decodeFromString(SmartSearchStatusResponse.serializer(), smartSearchStatus("off"))
        assertEquals(340_841_002, smartSearchRequiredBytes(status))
    }
}

/** `GET /api/smart-search` as the engine answers it on a phone (EmbeddingGemma 2, 309,855,456 bytes). */
fun smartSearchStatus(
    state: String,
    bytesDone: Long = 0,
    waitingNetwork: Boolean = false,
    errorCode: String? = null,
    deviceSupported: Boolean = true,
    freeBytes: Long = 52_613_349_376
): String = """
    {"state":"$state","waiting_network":$waitingNetwork,
     "error_code":${errorCode?.let { "\"$it\"" } ?: "null"},
     "failed_step":${errorCode?.let { "\"$it\"" } ?: "null"},
     "space_id":${if (state == "off") "null" else "\"embeddinggemma-2-q8_0@6ea3e3a3/768\""},
     "download":{"bytes_done":$bytesDone,"bytes_total":309855456},
     "indexing":{"done":0,"total":0},
     "model":{"model_id":"embeddinggemma-2-q8_0","display_name":"EmbeddingGemma 2","license_spdx":"Apache-2.0",
      "license_url":"/api/smart-search/license","size_bytes":309855456,"download_host":"huggingface.co","dims":768},
     "free_bytes":$freeBytes,"update_available":null,"locked":false,
     "search_available":${state == "ready"},"can_use_now":false,"suggest_in_onboarding":false,
     "device_supported":$deviceSupported,"images":null}
""".trimIndent()
