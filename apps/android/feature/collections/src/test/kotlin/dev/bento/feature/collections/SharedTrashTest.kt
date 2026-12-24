package dev.bento.feature.collections

import android.content.Context
import androidx.compose.runtime.remember
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isDialog
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ApplicationProvider
import coil3.ImageLoader
import dev.bento.api.generated.ApiTransport
import dev.bento.api.generated.BentoEndpoints
import dev.bento.data.CurrentSpace
import dev.bento.data.InMemorySpaceStore
import dev.bento.data.Invalidations
import dev.bento.data.SpaceRef
import dev.bento.data.SpacesRepository
import dev.bento.data.TimelineRepository
import dev.bento.data.TrashRepository
import dev.bento.data.UiCache
import dev.bento.designsystem.component.BentoSnackbarHostState
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR
import dev.bento.testing.FakeApiTransport
import dev.bento.testing.MainDispatcherRule
import dev.bento.testing.SpaceFixtures
import dev.bento.testing.SpaceFixtures.FAMILY
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.KSerializer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

private const val ME = 8L
private const val CARLOS = 9L

/** 2024-03-20T12:00:00Z */
internal const val TRASH_NOW = 1_710_936_000_000

internal fun sharedItem(id: String, name: String, addedBy: Long?, deletedBy: String? = "Carlos") = TrashItem(
    id = id,
    type = "asset",
    name = name,
    sizeBytes = 2_400_000,
    deletedAt = "2024-03-18T11:00:00Z",
    purgeAt = "2024-04-17T11:00:00Z",
    hasThumbnail = false,
    deletedBy = deletedBy,
    addedBy = addedBy
)

@OptIn(ExperimentalCoroutinesApi::class)
@RunWith(RobolectricTestRunner::class)
class SharedTrashTest {
    @get:Rule
    val main = MainDispatcherRule()

    @get:Rule
    val temp = TemporaryFolder()

    private val api = FakeApiTransport().apply {
        on("GET /api/spaces") { SpaceFixtures.list(SpaceFixtures.space(role = "member")) }
        on("GET /api/spaces/joins") { SpaceFixtures.joins() }
        on("GET /api/spaces/$FAMILY/members") { """{"items":[${member(CARLOS, false)},${member(ME, true)}]}""" }
        on("GET /api/trash") {
            """{"items":[${item("mine", ME)},${item("theirs", CARLOS)},${item("nobody", null)}],"next_cursor":null}"""
        }
    }

    private fun member(id: Long, me: Boolean) =
        """{"user_id":$id,"name":"P$id","username":null,"role":"member","me":$me,"added_at":"2024-01-01T00:00:00Z",""" +
            """"removed_at":null,"left_at":null,"verified":false,"safety_emojis":null,"key_changed":false}"""

    private fun item(id: String, addedBy: Long?): String {
        val added = addedBy?.let { ""","added_by":{"user_id":$it,"name":"P$it"}""" }.orEmpty()
        return """{"id":"$id","type":"asset","name":"$id.jpg","size_bytes":1000,"thumbnail_url":null$added,""" +
            """"deleted_at":"2024-03-18T11:00:00Z","purge_at":"2024-04-17T11:00:00Z"}"""
    }

    private suspend fun TestScope.vm(
        space: SpaceRef = SpaceRef(FAMILY, "Familia"),
        transport: ApiTransport = api
    ): TrashViewModel {
        val current = CurrentSpace(InMemorySpaceStore(space, enabled = true))
        val invalidations = Invalidations()
        val cache = UiCache(temp.root, "1")
        val endpoints = BentoEndpoints(transport)
        val spaces = SpacesRepository(endpoints, current, invalidations, cache, backgroundScope)
        spaces.refresh()
        val context = ApplicationProvider.getApplicationContext<Context>()
        return TrashViewModel(
            TrashRepository(endpoints, invalidations, backgroundScope, current),
            TimelineRepository(endpoints, invalidations, cache, backgroundScope, current),
            spaces,
            current,
            ImageLoader.Builder(context).build()
        ).also { runCurrent() }
    }

    @Test
    fun `only the organizer or who added it deletes it forever`() {
        val member = SharedTrash("Familia", "Ana", me = ME, meAsked = true)
        assertTrue(member.canPurge(ME))
        assertTrue("nobody is recorded: the engine decides", member.canPurge(null))
        assertFalse(member.canPurge(CARLOS))
        assertTrue(member.copy(organizing = true).canPurge(CARLOS))
        val asking = SharedTrash("Familia", "Ana")
        assertFalse(asking.canPurge(CARLOS))
        assertTrue("the list failed: the engine decides", asking.knowing(null).canPurge(CARLOS))
    }

    @Test
    fun `emptying counts what goes and what stays, and names the space`() = runTest(main.dispatcher) {
        val vm = vm()
        vm.loadSummary()
        runCurrent()
        assertEquals(TrashRepository.Summary(count = 2, bytes = 2000, stays = 1), vm.summary.value)
        assertEquals(1, vm.shared.value?.stays)
        api.on("POST /api/trash/empty") { """{"purged":2,"deferred":[],"kept":1}""" }
        vm.empty()
        runCurrent()
        assertEquals(FAMILY, api.calls.last { it.path == "/api/trash/empty" }.query["space"])
        assertEquals(StringsR.plurals.spaces_trash_kept, vm.message.value?.res)
        assertEquals(1, vm.message.value?.quantity)
    }

    @Test
    fun `asked before the people are known, it waits for them and then counts`() = runTest(main.dispatcher) {
        val answer = CompletableDeferred<Unit>()
        val waiting = object : ApiTransport by api {
            override suspend fun <B, R> call(
                method: String,
                path: String,
                query: List<Pair<String, String?>>,
                body: B?,
                bodySerializer: KSerializer<B>?,
                responseSerializer: KSerializer<R>
            ): R {
                if (path.endsWith("/members")) answer.await()
                return api.call(method, path, query, body, bodySerializer, responseSerializer)
            }
        }
        val vm = vm(transport = waiting)
        vm.loadSummary()
        runCurrent()
        assertNull("nothing to confirm yet", vm.summary.value)
        assertNull(vm.shared.value?.stays)
        assertFalse(vm.shared.value!!.countFailed)
        assertEquals(0, api.count("GET /api/trash"))
        answer.complete(Unit)
        runCurrent()
        assertEquals(TrashRepository.Summary(count = 2, bytes = 2000, stays = 1), vm.summary.value)
        assertEquals(1, vm.shared.value?.stays)
    }

    @Test
    fun `without the people or the items there is no number, and it can be tried again`() = runTest(main.dispatcher) {
        api.fail("GET /api/spaces/$FAMILY/members", 503, "storage_unavailable")
        val vm = vm()
        vm.loadSummary()
        runCurrent()
        assertTrue(vm.shared.value!!.countFailed)
        assertNull(vm.summary.value)
        assertEquals(0, api.count("GET /api/trash"))
        api.on("GET /api/spaces/$FAMILY/members") { """{"items":[${member(ME, true)}]}""" }
        val items = """{"items":[${item("mine", ME)},${item("theirs", CARLOS)}],"next_cursor":null}"""
        api.fail("GET /api/trash", 503, "storage_unavailable")
        vm.loadSummary()
        runCurrent()
        assertTrue(vm.shared.value!!.countFailed)
        api.on("GET /api/trash") { items }
        vm.loadSummary()
        runCurrent()
        assertFalse(vm.shared.value!!.countFailed)
        assertEquals(TrashRepository.Summary(count = 1, bytes = 1000, stays = 1), vm.summary.value)
    }

    @Test
    fun `a refused purge says who may do it`() = runTest(main.dispatcher) {
        val vm = vm()
        api.fail("POST /api/trash/purge", 403, "space_purge_not_allowed")
        vm.purge(listOf("nobody"))
        runCurrent()
        assertEquals(StringsR.plurals.spaces_trash_kept, vm.message.value?.res)
    }

    @Test
    fun `in Mi espacio nothing about spaces is asked nor shown`() = runTest(main.dispatcher) {
        val vm = vm(SpaceRef.PERSONAL)
        assertNull(vm.shared.value)
        assertEquals(0, api.count("GET /api/spaces/$FAMILY/members"))
        api.on("POST /api/trash/empty") { """{"purged":3,"deferred":[]}""" }
        vm.empty()
        runCurrent()
        assertEquals(StringsR.string.collections_trash_emptied, vm.message.value?.res)
    }
}

@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "es-w411dp-h891dp")
class SharedTrashUiTest {
    @get:Rule
    val compose = createComposeRule()

    private var asked = 0
    private var emptied = 0

    private fun show(shared: SharedTrash?, summary: Pair<Int, Long>? = null) = compose.setContent {
        BentoTheme(reducedMotion = true) {
            TrashContent(
                items = listOf(sharedItem("a1", "Playa.jpg", CARLOS)),
                loading = false,
                failed = false,
                summary = summary,
                snackbar = remember { BentoSnackbarHostState() },
                onBack = {},
                onRestore = {},
                onPurge = {},
                onAskEmpty = { asked++ },
                onEmpty = { emptied++ },
                onRetry = {},
                nowMs = TRASH_NOW,
                shared = shared
            )
        }
    }

    @Test
    fun whatIsNotYoursSaysWhoCanDeleteItForever() {
        show(SharedTrash("Familia", "Ana", me = ME, meAsked = true))
        compose.onNodeWithText("Eliminado por Carlos", substring = true).assertIsDisplayed()
        compose.onNodeWithText("Playa.jpg").performClick()
        compose.onNodeWithText("Solo quien lo añadió o Ana puede eliminarlo para siempre").assertIsDisplayed()
        compose.onNodeWithText("Eliminar para siempre").assertDoesNotExist()
        compose.onNodeWithText("Restaurar").assertIsDisplayed()
    }

    @Test
    fun emptyingSaysHowManyStay() {
        show(SharedTrash("Familia", "Ana", me = ME, meAsked = true, stays = 3), summary = 2 to 2_000_000L)
        compose.onNodeWithText("Vaciar papelera").performClick()
        compose.onNodeWithText("para todas las personas de Familia", substring = true).assertIsDisplayed()
        compose.onNodeWithText("Se quedarán 3 elementos", substring = true).assertIsDisplayed()
    }

    @Test
    fun untilItIsCountedNothingCanBeConfirmed() {
        show(SharedTrash("Familia", "Ana"))
        compose.onNodeWithText("Vaciar papelera").performClick()
        compose.onNodeWithText("Contando lo que se eliminará…").assertIsDisplayed()
        val confirm = hasText("Vaciar papelera") and hasClickAction() and hasAnyAncestor(isDialog())
        compose.onNode(confirm).assertIsNotEnabled()
        assertEquals(0, emptied)
    }

    @Test
    fun whenItCannotBeCountedItOffersToTryAgain() {
        show(SharedTrash("Familia", "Ana", countFailed = true))
        compose.onNodeWithText("Vaciar papelera").performClick()
        compose.onNodeWithText("No se pudo contar", substring = true).assertExists()
        compose.onNodeWithText("Reintentar").performClick()
        assertEquals(2, asked)
        assertEquals(0, emptied)
    }

    @Test
    fun withNothingOfYoursThereIsNothingToConfirm() {
        show(SharedTrash("Familia", "Ana", me = ME, meAsked = true, stays = 1), summary = 0 to 0L)
        compose.onNodeWithText("Vaciar papelera").performClick()
        compose.onNodeWithText("Aquí no hay nada que puedas eliminar para siempre", substring = true).assertExists()
    }
}
