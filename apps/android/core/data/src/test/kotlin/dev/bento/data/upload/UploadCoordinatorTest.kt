package dev.bento.data.upload

import dev.bento.api.BentoJson
import dev.bento.api.generated.BentoInterfacesHttpRoutesAndroidImportRequest
import dev.bento.data.CurrentSpace
import dev.bento.data.Invalidations
import dev.bento.data.SpaceRef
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

    private val spaces = CurrentSpace()
    private val family = SpaceRef("space_family", "Familia")
    private val photo = listOf(PickedContent("content://media/1"))

    private fun TestScope.coordinator() =
        UploadCoordinator(
            api.endpoints(),
            handles,
            transfers,
            MemoryFailures(),
            Invalidations(),
            backgroundScope,
            pollMs = 10,
            spaces = spaces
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
    fun `an upload goes to the space of the screen that started it`() = runTest {
        spaces.enabled = true
        // The app is already in another space.
        spaces.select(SpaceRef("space_other", "Piso"))
        coordinator().submit(photo, UploadTarget(folderId = null, space = family))
        spaces.reset()
        advanceTimeBy(1_000)
        assertEquals(family.id, sent().spaceId)
    }

    @Test
    fun `with shared spaces on every import names its space, the personal one and folders included`() = runTest {
        spaces.enabled = true
        val uploads = coordinator()
        uploads.submit(photo, UploadTarget(folderId = "f_1", space = SpaceRef.PERSONAL))
        advanceTimeBy(1_000)
        assertEquals("personal", sent().spaceId)
        api.calls.clear()
        uploads.submit(photo, UploadTarget(folderId = "f_2", space = family))
        advanceTimeBy(1_000)
        assertEquals("f_2", sent().folderId)
        assertEquals(family.id, sent().spaceId)
    }

    @Test
    fun `with shared spaces off nothing about them is sent`() = runTest {
        coordinator().submit(photo, UploadTarget(folderId = null, space = SpaceRef.PERSONAL))
        advanceTimeBy(1_000)
        assertNull(sent().spaceId)
    }

    @Test
    fun `names are sanitized like the backend`() {
        assertEquals("x.db", SafeNames.file("../../data/x.db"))
        assertEquals("_CON", SafeNames.file("CON"))
        assertEquals("archivo", SafeNames.file("  ..  "))
    }
}
