package dev.bento.feature.settings

import dev.bento.api.ApiErrors
import dev.bento.data.Invalidations
import dev.bento.testing.FakeApiTransport
import dev.bento.testing.MainDispatcherRule
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test

/** The Takeout import screen: picker → preview → start → progress, pause/resume/cancel and the documents' grants. */
@OptIn(ExperimentalCoroutinesApi::class)
class TakeoutImportViewModelTest {
    @get:Rule
    val main = MainDispatcherRule()

    private val api = FakeApiTransport().apply { on("GET /api/imports/takeout") { """{"imports":[]}""" } }
    private val documents = FakeTakeoutDocuments()

    private fun vm() = TakeoutImportViewModel(
        TakeoutRepository(api.endpoints(), Invalidations()),
        documents,
        main.dispatcher,
        pollMs = 2_000
    )

    @Test
    fun pickingPreviewsStartingPollsAndTheEndGivesTheGrantsBack() = runTest(main.dispatcher) {
        api.on("POST /api/imports/takeout/preview") { call ->
            assertTrue(ZIP_1 in call.body!! && ZIP_2 in call.body!!)
            PREVIEW
        }
        var status = "importing"
        var imported = 2
        val both = listOf(ZIP_1, ZIP_2)
        api.on("POST /api/imports/takeout") { takeout(status, imported = imported, sources = both) }
        api.on("GET /api/imports/takeout/tki_1") { takeout(status, imported = imported, sources = both) }
        val vm = vm()
        advanceUntilIdle()
        assertTrue(!vm.state.value.loading && vm.state.value.progress == null)

        vm.onPicked(listOf(ZIP_1, ZIP_2))
        advanceUntilIdle()
        assertEquals(listOf(ZIP_1, ZIP_2), documents.held.toList())
        val preview = vm.state.value.preview!!
        assertEquals(8412, preview.photos)
        assertEquals(1203, preview.videos)
        assertEquals(2, preview.albums)
        assertEquals(listOf("takeout-001.zip", "takeout-002.zip"), vm.state.value.files.map { it.name })

        vm.start()
        runCurrent()
        val started = vm.state.value
        assertNull(started.preview)
        assertEquals(TakeoutStatus.Importing, started.progress!!.status)
        assertEquals(0, api.count("GET /api/imports/takeout/tki_1"))

        imported = 5
        advanceTimeBy(2_001)
        assertEquals(5, vm.state.value.progress!!.imported)
        assertEquals(listOf(ZIP_1, ZIP_2), documents.held.toList())

        status = "done"
        advanceTimeBy(2_001)
        advanceUntilIdle()
        assertEquals(TakeoutStatus.Done, vm.state.value.progress!!.status)
        assertTrue("the grants are given back once the import ends", documents.held.isEmpty())
        val polls = api.count("GET /api/imports/takeout/tki_1")
        advanceTimeBy(10_000)
        assertEquals("no polling after the end", polls, api.count("GET /api/imports/takeout/tki_1"))

        vm.finish()
        assertNull(vm.state.value.progress)
    }

    @Test
    fun aRefusedPreviewExplainsWhyAndDropsTheSelection() = runTest(main.dispatcher) {
        api.on("POST /api/imports/takeout/preview") {
            throw ApiErrors.from(
                422,
                """{"error":{"code":"validation_failed","message":"x","details":{"reason":"not_a_takeout"}}}"""
            )
        }
        val vm = vm()
        vm.onPicked(listOf(ZIP_1))
        advanceUntilIdle()
        assertEquals(TakeoutError.NotATakeout, vm.state.value.error)
        assertTrue(vm.state.value.files.isEmpty())
        assertNull(vm.state.value.preview)
        assertTrue(documents.held.isEmpty())

        vm.onPicked(emptyList())
        advanceUntilIdle()
        assertEquals("backing out of the picker changes nothing", TakeoutError.NotATakeout, vm.state.value.error)
    }

    @Test
    fun choosingOtherFilesReleasesTheFirstOnes() = runTest(main.dispatcher) {
        api.on("POST /api/imports/takeout/preview") { PREVIEW }
        val vm = vm()
        vm.onPicked(listOf(ZIP_1, ZIP_2))
        advanceUntilIdle()
        vm.onPicked(listOf(ZIP_2))
        advanceUntilIdle()
        assertEquals(listOf(ZIP_2), documents.held.toList())
        vm.chooseOther()
        advanceUntilIdle()
        assertTrue(documents.held.isEmpty())
        assertNull(vm.state.value.preview)
    }

    @Test
    fun anImportLeftRunningIsShownAgainAndCanBePausedResumedAndCancelled() = runTest(main.dispatcher) {
        // After a process restart: the engine resumed the import; the grants of an old finished one go back.
        documents.held += listOf(ZIP_1, OLD_ZIP)
        api.on("GET /api/imports/takeout") {
            """{"imports":[${takeout("importing")},${takeout("done", id = "tki_0", sources = listOf(OLD_ZIP))}]}"""
        }
        api.on("GET /api/imports/takeout/tki_1") { takeout("importing") }
        api.on("POST /api/imports/takeout/tki_1/pause") { takeout("paused") }
        api.on("POST /api/imports/takeout/tki_1/resume") { takeout("source_missing") }
        api.on("POST /api/imports/takeout/tki_1/cancel") { takeout("cancelled") }
        val vm = vm()
        runCurrent()
        assertEquals("tki_1", vm.state.value.progress!!.id)
        assertEquals(listOf(ZIP_1), documents.held.toList())

        vm.pause()
        runCurrent()
        assertEquals(TakeoutStatus.Paused, vm.state.value.progress!!.status)
        val polls = api.count("GET /api/imports/takeout/tki_1")
        advanceTimeBy(6_000)
        assertEquals("a paused import is not polled", polls, api.count("GET /api/imports/takeout/tki_1"))

        vm.resume()
        runCurrent()
        assertEquals(TakeoutStatus.SourceMissing, vm.state.value.progress!!.status)

        vm.cancel()
        advanceUntilIdle()
        assertEquals(TakeoutStatus.Cancelled, vm.state.value.progress!!.status)
        assertTrue(documents.held.isEmpty())
    }

    @Test
    fun aConflictShowsTheImportWhereItIsNow() = runTest(main.dispatcher) {
        api.on("GET /api/imports/takeout") { """{"imports":[${takeout("paused")}]}""" }
        api.on("POST /api/imports/takeout/tki_1/resume") {
            throw ApiErrors.from(
                409,
                """{"error":{"code":"conflict","message":"x","details":{"reason":"import_running"}}}"""
            )
        }
        api.on("GET /api/imports/takeout/tki_1") { takeout("paused") }
        val vm = vm()
        advanceUntilIdle()
        vm.resume()
        advanceUntilIdle()
        assertEquals(TakeoutError.AlreadyRunning, vm.state.value.error)
        assertEquals(TakeoutStatus.Paused, vm.state.value.progress!!.status)
    }

    @Test
    fun aFullDiskShowsWhyAndFailedFilesCanBeRetried() = runTest(main.dispatcher) {
        api.on("GET /api/imports/takeout") {
            """{"imports":[${takeout("paused", failed = 2, reason = "storage_full")}]}"""
        }
        api.on("POST /api/imports/takeout/tki_1/retry-failed") { takeout("importing") }
        api.on("GET /api/imports/takeout/tki_1") { takeout("importing") }
        val vm = vm()
        advanceUntilIdle()
        val paused = vm.state.value.progress!!
        assertEquals(TakeoutError.StorageFull, paused.stopError)
        assertTrue(paused.canRetryFailed)

        vm.retryFailed()
        runCurrent()
        assertEquals(1, api.count("POST /api/imports/takeout/tki_1/retry-failed"))
        val retried = vm.state.value.progress!!
        assertEquals(TakeoutStatus.Importing, retried.status)
        assertNull(retried.stopError)
        assertTrue(!retried.canRetryFailed)
        // Stop polling so the virtual clock can settle.
        vm.finish()
    }

    @Test
    fun aPlanThatFailedSaysWhy() {
        val failed = TakeoutProgress("tki_1", TakeoutStatus.Failed, 0, reason = "not_a_takeout")
        assertEquals(TakeoutError.NotATakeout, failed.stopError)
        assertNull(failed.copy(status = TakeoutStatus.Paused, reason = null).stopError)
        assertEquals(TakeoutError.Generic, TakeoutError.ofReason("planning_failed"))
    }

    private class FakeTakeoutDocuments : TakeoutDocuments {
        val held = linkedSetOf<String>()

        override fun keep(uris: List<String>): List<TakeoutFile> = uris.map { uri ->
            held += uri
            TakeoutFile(uri, uri.substringAfterLast("%2F"), 1_000)
        }

        override fun release(uris: List<String>) {
            held -= uris.toSet()
        }
    }

    companion object {
        const val ZIP_1 = "content://com.android.externalstorage.documents/document/primary%3A%2Ftakeout-001.zip"
        const val ZIP_2 = "content://com.android.externalstorage.documents/document/primary%3A%2Ftakeout-002.zip"
        const val OLD_ZIP = "content://com.android.providers.downloads.documents/document/42"

        val PREVIEW = """{"sources":[{"path":"$ZIP_1","kind":"zip","entries":10},{"path":"$ZIP_2","kind":"zip","entries":3}],
            "photos":8412,"videos":1203,"total_bytes":52311223344,
            "albums":[{"key":"Cartagena","title":"Cartagena","items":214},{"key":"Boda","title":"Boda","items":80}],
            "favorites":312,"with_location":6120,"without_sidecar":14,"edited_copies":88,"skipped_trash":40}"""

        fun takeout(
            status: String,
            id: String = "tki_1",
            imported: Int = 0,
            sources: List<String> = listOf(ZIP_1),
            failed: Int = 0,
            reason: String? = null
        ): String {
            val list = sources.joinToString(",") { """{"path":"$it","kind":"zip","available":true}""" }
            val why = reason?.let { "\"$it\"" } ?: "null"
            return """{"id":"$id","status":"$status","sources":[$list],"total":9655,"imported":$imported,
                "duplicates":0,"failed":$failed,"skipped":40,"albums":0,"current":null,
                "created_at":"2026-12-17T01:00:00Z","updated_at":"2026-12-17T01:00:00Z","finished_at":null,
                "reason":$why,"errors":[]}"""
        }
    }
}
