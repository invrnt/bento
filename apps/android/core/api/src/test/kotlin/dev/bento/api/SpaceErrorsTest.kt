package dev.bento.api

import dev.bento.api.generated.BentoEndpoints
import dev.bento.api.generated.FolderCreateRequest
import dev.bento.testing.FakeApiTransport
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.launchIn
import kotlinx.coroutines.flow.onEach
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class SpaceErrorsTest {
    private val transport = FakeApiTransport()
    private val errors = SpaceErrors()
    private val endpoints = BentoEndpoints(SpaceErrorTransport(transport, errors))
    private val reported = mutableListOf<SpaceError>()

    private fun TestScope.collect() {
        errors.errors.onEach { reported += it }.launchIn(backgroundScope)
        runCurrent()
    }

    private suspend fun codeOf(block: suspend () -> Unit): String? = try {
        block()
        null
    } catch (error: ApiException.Http) {
        error.code
    }

    @Test
    fun `a refused space is reported with its id and still thrown`() = runTest {
        collect()
        transport.fail("GET /api/drive/items", 404, "space_not_found")
        assertEquals("space_not_found", codeOf { endpoints.driveItems(space = "space_a") })
        transport.fail("GET /api/drive/items", 409, "space_not_ready")
        assertEquals("space_not_ready", codeOf { endpoints.driveItems() })
        runCurrent()
        assertEquals(listOf(SpaceError("space_not_found", "space_a"), SpaceError("space_not_ready", null)), reported)
    }

    @Test
    fun `a refused creation is reported with the space of its body`() = runTest {
        collect()
        transport.fail("POST /api/drive/folders", 409, "space_not_ready")
        val body = FolderCreateRequest(name = "Viaje", parentId = null, spaceId = "space_a")
        assertEquals("space_not_ready", codeOf { endpoints.createFolder(body) })
        runCurrent()
        assertEquals(listOf(SpaceError("space_not_ready", "space_a")), reported)
    }

    @Test
    fun `only good answers of the watched space are told`() = runTest {
        val recovered = mutableListOf<String>()
        errors.recovered.onEach { recovered += it }.launchIn(backgroundScope)
        runCurrent()
        transport.on("GET /api/photos/albums") { """{"items":[],"next_cursor":null}""" }
        endpoints.listAlbums(space = "space_a")
        runCurrent()
        assertTrue(recovered.isEmpty())
        errors.watch("space_a")
        endpoints.listAlbums(space = "space_b")
        endpoints.listAlbums(space = "space_a")
        runCurrent()
        assertEquals(listOf("space_a"), recovered)
    }

    @Test
    fun `other errors and the spaces routes are left to their screens`() = runTest {
        collect()
        transport.fail("GET /api/drive/items", 404, "folder_not_found")
        transport.fail("GET /api/spaces/space_a", 404, "space_not_found")
        assertEquals("folder_not_found", codeOf { endpoints.driveItems(space = "space_a") })
        assertEquals("space_not_found", codeOf { endpoints.spaceDetail("space_a") })
        runCurrent()
        assertTrue(reported.isEmpty())
    }
}
