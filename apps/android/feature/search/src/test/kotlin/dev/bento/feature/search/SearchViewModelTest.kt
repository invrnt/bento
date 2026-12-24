package dev.bento.feature.search

import dev.bento.data.CurrentSpace
import dev.bento.data.DriveRepository
import dev.bento.data.Invalidations
import dev.bento.data.SpacesRepository
import dev.bento.data.UiCache
import dev.bento.feature.files.Destination
import dev.bento.feature.files.FilesRepository
import dev.bento.feature.files.InMemoryFilesPreferences
import dev.bento.testing.FakeApiTransport
import dev.bento.testing.MainDispatcherRule
import dev.bento.testing.SpaceFixtures
import java.nio.file.Files
import java.time.LocalDate
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test

class SearchViewModelTest {
    @get:Rule
    val main = MainDispatcherRule()

    private val tmp = Files.createTempDirectory("search").toFile()
    private val recents = RecentSearches()
    private val preferences =
        InMemoryFilesPreferences(recent = listOf(Destination("f_work", "Trabajo"), Destination(null, "Archivos")))

    private val api = FakeApiTransport().apply {
        on("GET /api/photos/timeline/index") {
            """{"months":[{"month":"2026-11","count":3,"first_cursor":"c0"},""" +
                """{"month":"2024-02","count":3,"first_cursor":"c"}]}"""
        }
        on("GET /api/photos/albums") { """{"items":[],"next_cursor":null}""" }
        on("GET /api/search") { call ->
            when (call.query["q"]) {
                "nada" -> SearchFixtures.page()

                else -> SearchFixtures.page(
                    SearchFixtures.hit("d1", "document", "Factura.pdf", "Coincidio por OCR"),
                    SearchFixtures.hit(
                        "d2",
                        "document",
                        "Factura.xlsx",
                        "Coincidio por nombre de archivo",
                        state = "ocr_pending"
                    ),
                    next = "c2"
                )
            }
        }
    }

    private val current = CurrentSpace()

    private fun TestScope.vm(spaces: SpacesRepository? = null): SearchViewModel {
        val endpoints = api.endpoints()
        val cache = UiCache(tmp, "1")
        val files =
            FilesRepository(
                endpoints,
                null,
                DriveRepository(endpoints, Invalidations(), cache, backgroundScope),
                Invalidations(),
                cache,
                current
            )
        return SearchViewModel(endpoints, recents, files, preferences, spaces).also {
            it.today = { LocalDate.of(2026, 11, 24) }
        }
    }

    private fun TestScope.settle(ms: Long = 1_000) {
        testScheduler.advanceTimeBy(ms)
        testScheduler.runCurrent()
    }

    @Test
    fun debouncesTypingAndGroups() = runTest(main.dispatcher) {
        val vm = vm()
        vm.start("", null)
        settle()
        assertEquals(listOf(2024), vm.state.value.suggestions.years)
        assertEquals(listOf("Trabajo"), vm.state.value.suggestions.folders.map { it.name })
        vm.setQuery("f")
        settle(50)
        vm.setQuery("fa")
        settle(50)
        vm.setQuery("factura")
        settle(100)
        assertEquals(0, api.count("GET /api/search"))
        settle(60)
        assertEquals(1, api.count("GET /api/search"))
        assertEquals("factura", api.calls.last().query["q"])
        assertEquals(2, vm.state.value.results.size)
        assertTrue(vm.state.value.indexing)
    }

    @Test
    fun filtersMapToQueryParameters() = runTest(main.dispatcher) {
        val vm = vm()
        vm.start("factura", null)
        settle()
        vm.setKind(SearchKind.Pdf)
        settle()
        vm.thisMonth()
        settle()
        vm.setFolder(Destination("f_work", "Trabajo"))
        settle()
        val query = api.calls.last { it.path == "/api/search" }.query
        assertEquals("document", query["type"])
        assertEquals("2026-11-01", query["date_from"])
        assertEquals("2026-11-30", query["date_to"])
        assertEquals("f_work", query["folder_id"])
        // PDF narrows the `document` hits to .pdf names.
        assertEquals(listOf("d1"), vm.state.value.results.map { it.id })
        vm.clearFilters()
        settle()
        assertTrue(
            api.calls.last { it.path == "/api/search" }.query.keys.none {
                it in
                    setOf("type", "date_from", "folder_id")
            }
        )
    }

    @Test
    fun scopedNoResultsCanSearchEverywhere() = runTest(main.dispatcher) {
        val vm = vm()
        vm.start("nada", Destination("f_work", "Trabajo"))
        settle()
        assertTrue(vm.state.value.noResults)
        assertEquals("f_work", api.calls.last { it.path == "/api/search" }.query["folder_id"])
        vm.searchEverywhere()
        settle()
        assertEquals(null, vm.state.value.scope)
        assertEquals(null, api.calls.last { it.path == "/api/search" }.query["folder_id"])
    }

    @Test
    fun recentsAndOpening() = runTest(main.dispatcher) {
        api.on("GET /api/assets/d1") {
            """{"id":"d1","filename":"Factura.pdf","mime_type":"application/pdf","size_bytes":1,"folder_id":null,""" +
                """"favorite":false,"kind":"pdf","mode":"vault","processing_state":"indexed","sha256":"x",""" +
                """"created_at":"2026-11-01T00:00:00+00:00","updated_at":"2026-11-01T00:00:00+00:00"}"""
        }
        val vm = vm()
        val effects = mutableListOf<SearchEffect>()
        backgroundScope.launch { vm.effect.collect { effects += it } }
        vm.start("", null)
        vm.setQuery("factura")
        vm.submit()
        settle()
        assertEquals(listOf("factura"), recents.items.value)
        vm.open(vm.state.value.results.first())
        vm.open(SearchFixtures.d(SearchFixtures.hit("f1", "folder", "Facturas", "r", assetId = null)))
        vm.open(SearchFixtures.d(SearchFixtures.hit("p1", "photo", "a.jpg", "r")))
        settle()
        assertEquals(
            listOf(
                SearchEffect.OpenFolder("f1"),
                SearchEffect.OpenViewer("p1"),
                SearchEffect.OpenDocument("d1")
            ).toSet(),
            effects.toSet()
        )
        vm.pickRecent("factura")
        settle()
        assertEquals("factura", vm.state.value.query)
    }

    @Test
    fun loadMoreAppendsWithoutDuplicates() = runTest(main.dispatcher) {
        val vm = vm()
        vm.start("factura", null)
        settle()
        vm.loadMore()
        settle()
        assertEquals("c2", api.calls.last().query["cursor"])
        assertEquals(2, vm.state.value.results.size)
    }

    @Test
    fun originFilterIsSentToTheBackendAndCanBeRemoved() = runTest(main.dispatcher) {
        val vm = vm()
        vm.start("factura", null)
        settle()
        assertEquals(null, api.calls.last { it.path == "/api/search" }.query["origin"])
        vm.setOrigin(OriginFilter.Telegram)
        settle()
        assertEquals("telegram", api.calls.last { it.path == "/api/search" }.query["origin"])
        assertTrue(vm.state.value.filters.active)
        vm.setOrigin(OriginFilter.OtherDevices)
        settle()
        assertEquals("peer", api.calls.last { it.path == "/api/search" }.query["origin"])
        vm.setOrigin(null)
        settle()
        assertEquals(null, api.calls.last { it.path == "/api/search" }.query["origin"])
    }

    @Test
    fun deviceFilterUsesTheFacetAndIsSentAsDeviceId() = runTest(main.dispatcher) {
        api.on("GET /api/search") {
            SearchFixtures.page(
                SearchFixtures.hit("p1", "photo", "IMG_1.jpg", "Coincidio por fecha"),
                devices = listOf("dev_pixel" to "Pixel de Ana", "dev_mac" to null)
            )
        }
        val vm = vm()
        vm.start("playa", null)
        settle()
        assertEquals(
            listOf(SearchDevice("dev_pixel", "Pixel de Ana"), SearchDevice("dev_mac", null)),
            vm.state.value.devices
        )
        vm.showSheet(FilterSheet.Device)
        settle()
        assertEquals(0, api.count("GET /api/devices"))
        vm.setDevice(vm.state.value.devices.first())
        settle()
        assertEquals("dev_pixel", api.calls.last { it.path == "/api/search" }.query["device_id"])
        assertEquals(null, vm.state.value.sheet)
        vm.setDevice(null)
        settle()
        assertEquals(null, api.calls.last { it.path == "/api/search" }.query["device_id"])
    }

    @Test
    fun deviceSheetFallsBackToTheDeviceListWithoutAFacet() = runTest(main.dispatcher) {
        api.on("GET /api/devices") {
            """{"items":[""" +
                """{"id":"dev_a","name":"Pixel","platform":"android","current":true,""" +
                """"added_at":"2026-01-01T00:00:00Z",""" +
                """"last_seen_at":null,"removed_at":null},""" +
                """{"id":"dev_b","name":"Viejo","platform":"desktop","current":false,""" +
                """"added_at":"2026-01-01T00:00:00Z",""" +
                """"last_seen_at":null,"removed_at":"2026-02-01T00:00:00Z"}]}"""
        }
        val vm = vm()
        vm.start("", null)
        settle()
        vm.showSheet(FilterSheet.Device)
        settle()
        assertEquals(1, api.count("GET /api/devices"))
        assertEquals(listOf(SearchDevice("dev_a", "Pixel")), vm.state.value.devices)
    }

    @Test
    fun failureShowsRetry() = runTest(main.dispatcher) {
        api.fail("GET /api/search", 503, "unavailable")
        val vm = vm()
        vm.start("factura", null)
        settle()
        assertTrue(vm.state.value.failed)
    }

    private suspend fun TestScope.spaces(): SpacesRepository {
        api.on("GET /api/spaces") {
            SpaceFixtures.list(SpaceFixtures.space(), SpaceFixtures.space("space_old", "Piso", state = "closed"))
        }
        api.on("GET /api/spaces/joins") { SpaceFixtures.joins() }
        return SpacesRepository(
            api.endpoints(),
            current,
            Invalidations(),
            UiCache(tmp, "1"),
            backgroundScope
        ).also { it.refresh() }
    }

    private fun lastSearch() = api.calls.last { it.path == "/api/search" }.query

    @Test
    fun withoutSharedSpacesNothingAboutThemIsSentOrOffered() = runTest(main.dispatcher) {
        val vm = vm()
        vm.start("factura", null)
        settle()
        assertTrue(api.calls.none { "space" in it.query })
        assertTrue(vm.state.value.spaces.isEmpty())
    }

    @Test
    fun looksInTheSpaceOnScreenOrInAllOfThem() = runTest(main.dispatcher) {
        val spaces = spaces()
        val vm = vm(spaces)
        spaces.select(SpaceFixtures.FAMILY)
        vm.start("factura", null)
        settle()
        assertEquals(mapOf(SpaceFixtures.FAMILY to "Familia"), vm.state.value.spaces)
        assertEquals(SpaceFixtures.FAMILY, lastSearch()["space"])
        vm.setAllSpaces(true)
        settle()
        assertEquals("all", lastSearch()["space"])
        // A folder belongs to one space.
        vm.setFolder(Destination("f_work", "Trabajo"))
        settle()
        assertEquals(false, vm.state.value.allSpaces)
        assertEquals("the engine never takes the space from the folder", SpaceFixtures.FAMILY, lastSearch()["space"])
        assertEquals("f_work", lastSearch()["folder_id"])
        vm.setAllSpaces(true)
        settle()
        assertEquals("all", lastSearch()["space"])
        assertEquals(null, lastSearch()["folder_id"])
    }

    @Test
    fun aSwitchUnderTheSearchDropsTheFolderAndAsksAgain() = runTest(main.dispatcher) {
        val spaces = spaces()
        val vm = vm(spaces)
        vm.start("factura", Destination("f_work", "Trabajo"))
        settle()
        assertEquals("personal", lastSearch()["space"])
        assertEquals("f_work", lastSearch()["folder_id"])
        assertEquals(1, vm.state.value.suggestions.folders.size)
        spaces.select(SpaceFixtures.FAMILY)
        settle()
        assertEquals(SpaceFixtures.FAMILY, vm.state.value.spaceId)
        assertEquals(null, vm.state.value.scope)
        assertEquals(null, vm.state.value.filters.folder)
        assertEquals(SpaceFixtures.FAMILY, lastSearch()["space"])
        assertEquals(null, lastSearch()["folder_id"])
        assertTrue("those of the space before are gone", vm.state.value.suggestions.folders.isEmpty())
        assertEquals(
            SpaceFixtures.FAMILY,
            api.calls.last { it.path == "/api/photos/timeline/index" }.query["space"]
        )
    }

    @Test
    fun aHitOfAnotherSpaceSaysWhichOne() = runTest(main.dispatcher) {
        val vm = vm(spaces())
        val effects = mutableListOf<SearchEffect>()
        backgroundScope.launch { vm.effect.collect { effects += it } }
        vm.open(SearchFixtures.d(SearchFixtures.hit("p1", "photo", "a.jpg", "r")))
        vm.open(SearchFixtures.d(SearchFixtures.hit("p2", "photo", "b.jpg", "r", spaceId = SpaceFixtures.FAMILY)))
        settle()
        assertEquals(
            listOf(
                SearchEffect.OpenViewer("p1"),
                SearchEffect.OpenViewer("p2", SpaceFixtures.FAMILY)
            ),
            effects
        )
    }
}
