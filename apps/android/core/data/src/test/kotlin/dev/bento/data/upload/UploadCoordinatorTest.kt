package dev.bento.data.upload

import dev.bento.api.BentoJson
import dev.bento.api.generated.BentoInterfacesHttpRoutesAndroidImportRequest
import dev.bento.data.Invalidations
import dev.bento.testing.FakeApiTransport
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class UploadCoordinatorTest {
    private class MemoryFailures : UploadFailures {
        val recorded = mutableListOf<Pair<String, String>>()

        override fun record(name: String, reason: String) {
            recorded += name to reason
        }

        override fun journalStart(names: List<String>): String = "j"

        override fun journalFinish(id: String) = Unit

        override fun recoverInterrupted() = Unit
    }

    private val handles = object : ContentHandles {
        var next = 1L

        override fun register(uri: String) = ContentHandles.Registered(
            next++,
            uri.substringAfterLast('/') + ".jpg",
            "image/jpeg",
            10
        )
    }

    private val transfers = object : TransferControl {
        override fun start(estimatedBytes: Long) = Unit

        override fun stop() = Unit
    }

    private val api = FakeApiTransport().apply {
        on("POST /api/android/imports") { """{"import_id":"imp_1","done":false,"counts":{},"items":[]}""" }
        on("GET /api/android/imports/imp_1") {
            """{"import_id":"imp_1","done":true,"counts":{},""" +
                """"items":[{"client_index":0,"asset_id":"as_0","status":"done","error":null}]}"""
        }
    }

    private fun TestScope.coordinator() =
        UploadCoordinator(
            api.endpoints(),
            handles,
            transfers,
            MemoryFailures(),
            Invalidations(),
            backgroundScope,
            pollMs = 10
        )

    private fun sent(): BentoInterfacesHttpRoutesAndroidImportRequest = BentoJson.decodeFromString(
        BentoInterfacesHttpRoutesAndroidImportRequest.serializer(),
        api.calls.first { it.method == "POST" }.body!!
    )

    @Test
    fun `photos mode never sends a folder so the backend places by date`() = runTest {
        val uploads = coordinator()
        uploads.enqueue(listOf("content://media/1"), folderId = "f_ignored")
        advanceTimeBy(1_000)
        assertNull(sent().folderId)
        assertEquals(listOf("1.jpg"), sent().items.map { it.displayName })
        assertEquals(UploadStatus.Done, uploads.state.value.rows.single().status)
    }

    @Test
    fun `files mode keeps the chosen folder`() = runTest {
        coordinator().enqueue(listOf("content://media/1"), folderId = "f_1", mode = UploadCoordinator.MODE_FILES)
        advanceTimeBy(1_000)
        assertEquals("f_1", sent().folderId)
    }

    @Test
    fun `names are sanitized like the backend`() {
        assertEquals("x.db", SafeNames.file("../../data/x.db"))
        assertEquals("_CON", SafeNames.file("CON"))
        assertEquals("archivo", SafeNames.file("  ..  "))
    }
}
