package dev.bento.feature.files

import dev.bento.data.CurrentSpace
import dev.bento.data.DriveRepository
import dev.bento.data.InMemorySpaceStore
import dev.bento.data.Invalidations
import dev.bento.data.SpaceRef
import dev.bento.data.UiCache
import dev.bento.data.upload.ContentHandles
import dev.bento.data.upload.ImportFailureLog
import dev.bento.data.upload.PickedContent
import dev.bento.data.upload.TransferControl
import dev.bento.data.upload.UploadCoordinator
import dev.bento.strings.R as StringsR
import dev.bento.testing.FakeApiTransport
import dev.bento.testing.MainDispatcherRule
import java.nio.file.Files
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

@RunWith(RobolectricTestRunner::class)
class FilesViewModelTest {
    @get:Rule
    val main = MainDispatcherRule()

    private val tmp = Files.createTempDirectory("files").toFile()
    private val preferences = InMemoryFilesPreferences()
    private var online = true

    class FakeAudio : AudioControls {
        private val _state = MutableStateFlow(AudioState())
        override val state: StateFlow<AudioState> = _state
        var played: String? = null

        override fun play(assetId: String, title: String) {
            played = assetId
            _state.value = AudioState(assetId, title, playing = true)
        }

        override fun toggle() = Unit

        override fun seekTo(positionMs: Long) = Unit

        override fun tick() = Unit

        override fun close() {
            _state.value = AudioState()
        }
    }

    private val audio = FakeAudio()

    private val api = FakeApiTransport().apply {
        on("GET /api/drive/items") { call ->
            when (call.query["folder_id"]) {
                null -> FilesFixtures.items(
                    *backendSorted(FilesFixtureJson.root, call.query["sort"], call.query["order"]).toTypedArray()
                )

                "f_work" -> FilesFixtures.items(
                    FilesFixtures.file("a_in", "Contrato.pdf", folderId = "f_work"),
                    crumbs = listOf("f_work" to "Trabajo")
                )

                else -> FilesFixtures.items()
            }
        }
    }

    /** The fake backend sorts like `GET /drive/items?sort=&order=` (folders first). */
    private fun backendSorted(items: List<String>, sort: String?, order: String?): List<String> {
        val field = when (sort) {
            "modified" -> SortField.Modified
            "size" -> SortField.Size
            "kind" -> SortField.Type
            else -> SortField.Name
        }
        val byId = items.associateBy { FilesFixtures.d(it).id }
        return FolderSort(field, order == "desc").apply(items.map(FilesFixtures::d), java.util.Locale("es")).map {
            byId.getValue(it.id)
        }
    }

    private object FilesFixtureJson {
        val root = listOf(
            FilesFixtures.file("a_b", "b.pdf", size = 10),
            FilesFixtures.folder("f_work", "Trabajo"),
            FilesFixtures.file("a_a", "a.zip", mime = "application/zip", size = 99),
            FilesFixtures.file("a_t", "notas.txt", mime = "text/plain", size = 30),
            FilesFixtures.file("a_s", "voz.m4a", mime = "audio/mp4", size = 40),
            FilesFixtures.file("a_i", "foto.jpg", mime = "image/jpeg", size = 50)
        )
    }

    private fun TestScope.vm(shared: FilesRepository? = null): FilesViewModel {
        val endpoints = api.endpoints()
        val invalidations = Invalidations()
        val cache = UiCache(tmp, "1")
        val repo =
            shared
                ?: FilesRepository(
                    endpoints,
                    null,
                    DriveRepository(endpoints, invalidations, cache, backgroundScope),
                    invalidations,
                    cache
                )
        val uploads = UploadCoordinator(
            endpoints,
            object : ContentHandles {
                override fun register(uri: String) = ContentHandles.Registered(1, "n", "x", 1)
            },
            object : TransferControl {
                override fun start(estimatedBytes: Long) = Unit

                override fun stop() = Unit
            },
            ImportFailureLog(tmp),
            invalidations,
            backgroundScope
        )
        val content =
            ContentFiles(
                dev.bento.api.BentoHttp(okhttp3.OkHttpClient(), {
                    throw dev.bento.api.ApiException.EngineUnavailable()
                }),
                tmp
            )
        return FilesViewModel(
            repo,
            preferences,
            content,
            uploads,
            audio,
            { online },
            invalidations,
            object : TreeReader {
                override fun rootName(treeUri: String) = "r"

                override fun children(treeUri: String, documentUri: String?) = emptyList<TreeNode>()
            }
        )
    }

    @Test
    fun nothingIsUploadedOnceTheAppIsInAnotherSpace() = runTest(main.dispatcher) {
        val current = CurrentSpace(InMemorySpaceStore(enabled = true))
        val endpoints = api.endpoints()
        val cache = UiCache(tmp, "1")
        val drive = DriveRepository(endpoints, Invalidations(), cache, backgroundScope, current)
        val vm = vm(FilesRepository(endpoints, null, drive, Invalidations(), cache, current))
        val effects = mutableListOf<FilesEffect>()
        backgroundScope.launch { vm.effect.collect { effects += it } }
        vm.start(null)
        settle()
        assertEquals("personal", api.calls.last { it.path == "/api/drive/items" }.query["space"])
        // The system picker was open while the app went to another space.
        current.select(SpaceRef("space_family", "Familia"))
        vm.upload(listOf(PickedContent("content://a/1")))
        vm.uploadTree("content://tree/1")
        settle()
        assertEquals(0, api.count("POST /api/android/imports"))
        val text = UiText.of(StringsR.string.spaces_upload_switched)
        val refused = FilesEffect.Message(FilesMessage(text, danger = true))
        assertEquals(listOf<FilesEffect>(refused, refused), effects)
    }

    @Test
    fun theFolderPickerNeverNamesTheFolderItLeft() = runTest(main.dispatcher) {
        val browser = vm().moveBrowser
        browser.open(null)
        settle()
        browser.open("f_work")
        assertTrue(browser.state.value.loading)
        assertEquals("known from the list it was in", "Trabajo", browser.state.value.currentName)
        assertTrue(browser.state.value.folders.isEmpty())
        settle()
        api.fail("GET /api/drive/items", 503, "storage_unavailable")
        browser.open("f_elsewhere")
        assertNull(browser.state.value.currentName)
        settle()
        assertTrue(browser.state.value.failed)
        assertNull(browser.state.value.currentName)
    }

    @Test
    fun listsFoldersFirstAndRemembersSortPerFolder() = runTest(main.dispatcher) {
        val vm = vm()
        vm.start(null)
        settle()
        assertEquals(listOf("f_work", "a_a", "a_b", "a_i", "a_t", "a_s"), vm.state.value.items.map { it.id })
        vm.setSort(FolderSort(SortField.Size, descending = true))
        assertEquals("a_a", vm.state.value.items[1].id)
        vm.navigateTo("f_work")
        settle()
        assertEquals(FolderSort(), vm.state.value.sort)
        assertEquals("Trabajo", vm.state.value.folderName)
        assertTrue(vm.up())
        settle()
        assertEquals(FolderSort(SortField.Size, true), vm.state.value.sort)
        assertFalse(vm.up())
    }

    @Test
    fun sortIsSentToTheBackendAndItsOrderIsKept() = runTest(main.dispatcher) {
        val vm = vm()
        vm.start(null)
        settle()
        val first = api.calls.last { it.path == "/api/drive/items" }
        assertEquals("name", first.query["sort"])
        assertEquals("asc", first.query["order"])
        vm.setSort(FolderSort(SortField.Modified, descending = true))
        settle()
        val sorted = api.calls.last { it.path == "/api/drive/items" }
        assertEquals("modified", sorted.query["sort"])
        assertEquals("desc", sorted.query["order"])
        assertEquals("f_work", vm.state.value.items.first().id)
        val calls = api.count("GET /api/drive/items")
        vm.setSort(FolderSort(SortField.Modified, descending = true))
        settle()
        assertEquals("the same sort does not reload", calls, api.count("GET /api/drive/items"))
    }

    @Test
    fun aRecreatedScreenReopensTheLastFolder() = runTest(main.dispatcher) {
        val endpoints = api.endpoints()
        val cache = UiCache(tmp, "1")
        val repo =
            FilesRepository(
                endpoints,
                null,
                DriveRepository(endpoints, Invalidations(), cache, backgroundScope),
                Invalidations(),
                cache
            )
        val first = vm(repo)
        first.start(null)
        settle()
        first.navigateTo("f_work")
        settle()
        val second = vm(repo)
        second.start(null)
        settle()
        assertEquals("f_work", second.state.value.folderId)
        assertTrue(second.up())
    }

    @Test
    fun openLocationSelectsTheItemInExactlyThatFolder() = runTest(main.dispatcher) {
        val endpoints = api.endpoints()
        val cache = UiCache(tmp, "1")
        val repo =
            FilesRepository(
                endpoints,
                null,
                DriveRepository(endpoints, Invalidations(), cache, backgroundScope),
                Invalidations(),
                cache
            )
        // The last folder opened from Archivos does not win over the one "Abrir ubicación" asks for.
        val earlier = vm(repo)
        earlier.start(null)
        settle()
        earlier.navigateTo("f_work")
        settle()

        val vm = vm(repo)
        vm.start(null, revealId = "a_t")
        settle()
        assertNull(vm.state.value.folderId)
        assertEquals(setOf("a_t"), vm.state.value.selection)
        assertEquals("a_t", vm.state.value.reveal)
        vm.revealShown()
        assertNull(vm.state.value.reveal)
        assertEquals(setOf("a_t"), vm.state.value.selection)

        // Moving on drops a reveal that never arrived.
        val other = vm(repo)
        other.start("f_work", revealId = "missing")
        settle()
        assertEquals("f_work", other.state.value.folderId)
        assertTrue(other.state.value.selection.isEmpty())
        assertNull(other.state.value.reveal)
    }

    @Test
    fun opensEachKindTheRightWay() = runTest(main.dispatcher) {
        val vm = vm()
        vm.start(null)
        settle()
        val items = vm.state.value.items.associateBy { it.id }
        val effects = mutableListOf<FilesEffect>()
        val collector = backgroundScope.launchCollect(vm, effects)
        vm.open(items.getValue("a_i"))
        vm.open(items.getValue("a_b"))
        vm.open(items.getValue("a_t"))
        vm.open(items.getValue("a_s"))
        settle()
        assertEquals(
            listOf(FilesEffect.OpenViewer("a_i"), FilesEffect.OpenDocument("a_b"), FilesEffect.OpenDocument("a_t")),
            effects.take(3)
        )
        assertEquals("a_s", audio.played)
        // Other types go through the plaintext disclosure first.
        vm.open(items.getValue("a_a"))
        assertTrue(vm.state.value.sheet is FilesSheet.Disclosure)
        vm.open(items.getValue("f_work"))
        settle()
        assertEquals("f_work", vm.state.value.folderId)
        collector.cancel()
    }

    @Test
    fun offlineOpensOnlyPinnedFiles() = runTest(main.dispatcher) {
        val vm = vm()
        vm.start(null)
        settle()
        val pdf = vm.state.value.items.first { it.id == "a_b" }
        online = false
        vm.open(pdf)
        assertEquals(FilesSheet.OfflineUnavailable(pdf), vm.state.value.sheet)
        vm.dismissSheet()
        preferences.setPinned("a_b", true)
        settle()
        val effects = mutableListOf<FilesEffect>()
        val collector = backgroundScope.launchCollect(vm, effects)
        vm.open(pdf)
        settle()
        assertNull(vm.state.value.sheet)
        assertEquals(listOf(FilesEffect.OpenDocument("a_b")), effects)
        // Images open from thumbnails/previews already on the phone (the viewer handles its own offline state).
        vm.open(vm.state.value.items.first { it.id == "a_i" })
        settle()
        assertEquals(FilesEffect.OpenViewer("a_i"), effects.last())
        collector.cancel()
    }

    @Test
    fun pinCallsTheApiAndRollsBackOnFailure() = runTest(main.dispatcher) {
        api.on("PUT /api/assets/a_b/offline") { """{"asset_id":"a_b","pinned":true,"downloading":true}""" }
        val vm = vm()
        vm.start(null)
        settle()
        val pdf = vm.state.value.items.first { it.id == "a_b" }
        vm.setPinned(pdf, true)
        settle()
        assertEquals(setOf("a_b"), vm.state.value.pinned)
        api.fail("DELETE /api/assets/a_b/offline", 503, "unavailable")
        vm.setPinned(pdf, false)
        settle()
        assertEquals(setOf("a_b"), preferences.pinned.value)
    }

    @Test
    fun trashHidesAtOnceAndUndoRestores() = runTest(main.dispatcher) {
        api.on("DELETE /api/assets/a_b") { FilesFixtures.asset("a_b", "b.pdf") }
        api.on("POST /api/trash/restore") { "{}" }
        val vm = vm()
        vm.start(null)
        settle()
        val effects = mutableListOf<FilesEffect>()
        val collector = backgroundScope.launchCollect(vm, effects)
        vm.trash(listOf(vm.state.value.items.first { it.id == "a_b" }))
        assertTrue(vm.state.value.items.none { it.id == "a_b" })
        settle()
        val message = (effects.last() as FilesEffect.Message).message
        assertTrue(message.undo != null)
        message.undo!!.undo()
        settle()
        assertEquals(1, api.count("POST /api/trash/restore"))
        assertTrue(vm.state.value.items.any { it.id == "a_b" })
        collector.cancel()
    }

    @Test
    fun moveRefusesCyclesAndRemembersDestination() = runTest(main.dispatcher) {
        api.on("POST /api/drive/items/a_b/move") { FilesFixtures.asset("a_b", "b.pdf", folderId = "f_work") }
        val vm = vm()
        vm.start(null)
        settle()
        val work = vm.state.value.items.first { it.id == "f_work" }
        vm.moveTo(listOf(work), Destination("f_work", "Trabajo"))
        assertTrue(vm.state.value.items.any { it.id == "f_work" })
        vm.moveTo(listOf(vm.state.value.items.first { it.id == "a_b" }), Destination("f_work", "Trabajo"))
        settle()
        assertEquals(1, api.count("POST /api/drive/items/a_b/move"))
        assertEquals(Destination("f_work", "Trabajo"), preferences.recentDestinations.value.first())
    }

    @Test
    fun newFolderValidatesAndReportsConflicts() = runTest(main.dispatcher) {
        api.fail("POST /api/drive/folders", 409, "folder_exists")
        val vm = vm()
        vm.start(null)
        settle()
        vm.showSheet(FilesSheet.NewFolder)
        vm.createFolder("   ")
        assertEquals(UiText.of(dev.bento.strings.R.string.files_new_folder_empty), vm.state.value.newFolderError)
        vm.createFolder("Trabajo")
        settle()
        assertEquals(UiText.of(dev.bento.strings.R.string.files_new_folder_exists), vm.state.value.newFolderError)
        assertEquals(FilesSheet.NewFolder, vm.state.value.sheet)
        api.on("POST /api/drive/folders") { FilesFixtures.folderResponse("f_new", "Facturas") }
        vm.createFolder("Facturas/2026")
        settle()
        assertTrue(api.calls.last { it.path == "/api/drive/folders" }.body!!.contains("Facturas_2026"))
        assertNull(vm.state.value.sheet)
    }

    @Test
    fun selectionAndDisclosureSkip() = runTest(main.dispatcher) {
        val vm = vm()
        vm.start(null)
        settle()
        val zip = vm.state.value.items.first { it.id == "a_a" }
        vm.toggleSelection(zip)
        assertTrue(vm.state.value.selecting)
        vm.open(vm.state.value.items.first { it.id == "a_b" })
        assertEquals(setOf("a_a", "a_b"), vm.state.value.selection)
        vm.selectAll()
        assertEquals(vm.state.value.items.size, vm.state.value.selection.size)
        vm.clearSelection()
        vm.openWith(zip)
        vm.confirmDisclosure(dontShowAgain = true)
        assertTrue(preferences.skipsDisclosure(Disclosure.OpenWith))
        vm.cancelPreparing()
        vm.openWith(zip)
        assertNull(vm.state.value.sheet)
    }

    @Test
    fun loadFailureOfflineKeepsCachedItems() = runTest(main.dispatcher) {
        val vm = vm()
        vm.start(null)
        settle()
        api.fail("GET /api/drive/items", 503, "unavailable")
        online = false
        vm.load()
        settle()
        assertTrue(vm.state.value.offline)
        assertFalse(vm.state.value.loadFailed)
        assertTrue(vm.state.value.items.isNotEmpty())
    }
}

private fun kotlinx.coroutines.CoroutineScope.launchCollect(vm: FilesViewModel, into: MutableList<FilesEffect>) =
    launch { vm.effect.collect { into += it } }
