package dev.bento.feature.search

import dev.bento.designsystem.component.FileKind
import dev.bento.feature.files.Destination
import dev.bento.feature.files.FileKinds
import dev.bento.feature.search.SearchFixtures.d
import dev.bento.feature.search.SearchFixtures.hit
import dev.bento.strings.R as StringsR
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class SearchUiLogicTest {
    private fun result(id: String) = SearchFixtures.results.first { it.id == id }

    @Test
    fun textReasonsQuoteTheQueryAndPreferThePage() {
        assertEquals(
            ReasonCopy(StringsR.string.search_reason_page_text, page = 2, quotesQuery = true),
            reasonCopy(MatchReason.ImageText, result("d1"))
        )
        assertEquals(
            ReasonCopy(StringsR.string.search_reason_page_text, page = 2, quotesQuery = true),
            reasonCopy(MatchReason.DocumentText, result("d1"))
        )
        assertEquals(
            ReasonCopy(StringsR.string.search_reason_image_text, quotesQuery = true),
            reasonCopy(MatchReason.ImageText, result("o1"))
        )
        assertEquals(
            ReasonCopy(StringsR.string.search_reason_image_text, quotesQuery = true),
            reasonCopy(MatchReason.ImageText, d(hit("x", "photo", "IMG_1.jpg", "r")))
        )
        assertEquals(
            ReasonCopy(StringsR.string.search_reason_document_text, quotesQuery = true),
            reasonCopy(MatchReason.ImageText, d(hit("y", "document", "Contrato.pdf", "r")))
        )
        assertEquals(
            ReasonCopy(StringsR.string.search_reason_document_text, quotesQuery = true),
            reasonCopy(MatchReason.DocumentText, result("d2"))
        )
    }

    @Test
    fun plainReasonsHaveNoArguments() {
        val item = result("d2")
        assertEquals(ReasonCopy(StringsR.string.search_reason_name), reasonCopy(MatchReason.Name, item))
        assertEquals(ReasonCopy(StringsR.string.search_reason_folder_plain), reasonCopy(MatchReason.Folder, item))
        assertEquals(ReasonCopy(StringsR.string.search_reason_capture_date), reasonCopy(MatchReason.CaptureDate, item))
        assertEquals(ReasonCopy(StringsR.string.search_reason_generic), reasonCopy(MatchReason.Meaning, item))
        assertEquals(ReasonCopy(StringsR.string.search_reason_generic), reasonCopy(MatchReason.Generic, item))
        MatchReason.entries.filter { it != MatchReason.ImageText && it != MatchReason.DocumentText }.forEach {
            assertFalse(reasonCopy(it, item).quotesQuery)
        }
    }

    @Test
    fun resultRowKindAndSupportingLine() {
        assertEquals(FileKind.Folder, resultKind(result("f1")))
        assertEquals(FileKind.Image, resultKind(d(hit("a", "album", "Viaje", "r"))))
        assertEquals(FileKinds.fileKind(null, "Facturas 2026.xlsx"), resultKind(result("d2")))

        assertEquals(StringsR.string.search_result_folder, resultTypeLabelRes(result("f1")))
        assertEquals(StringsR.string.search_result_album, resultTypeLabelRes(d(hit("a", "album", "Viaje", "r"))))
        assertNull(resultTypeLabelRes(result("d2")))

        assertEquals("Nov 2026", resultSubtitle(result("d2")))
        assertNull(resultSubtitle(result("o1")))
        assertNull(resultSubtitle(result("d1")))
        assertNull(resultSubtitle(d(hit("n", "document", "a.pdf", "r", subtitle = null))))
    }

    @Test
    fun photoStripLabelsAndGroupTitles() {
        assertEquals(StringsR.string.search_result_video, photoHitLabelRes(result("p2")))
        assertEquals(StringsR.string.search_result_photo, photoHitLabelRes(result("p1")))
        assertEquals(ResultGroup.entries.size, ResultGroup.entries.map { groupTitleRes(it) }.toSet().size)
        assertEquals(StringsR.string.search_group_photos, groupTitleRes(ResultGroup.Photos))
    }

    @Test
    fun everyKindAndOriginHasItsOwnLabel() {
        assertEquals(SearchKind.entries.size, SearchKind.entries.map { kindLabelRes(it) }.toSet().size)
        assertEquals(OriginFilter.entries.size, OriginFilter.entries.map { originLabelRes(it) }.toSet().size)
        assertEquals(StringsR.string.search_origin_telegram, originLabelRes(OriginFilter.Telegram))
        assertFalse(SearchKind.Folders in SUGGESTED_KINDS)
        assertFalse(SearchKind.Albums in SUGGESTED_KINDS)
    }

    @Test
    fun activeDeviceStaysPickableWhenTheFacetDropsIt() {
        val pixel = SearchDevice("d1", "Pixel")
        val mac = SearchDevice("d2", "MacBook")
        assertEquals(listOf(pixel, mac), deviceRows(listOf(pixel, mac), null))
        assertEquals(listOf(pixel, mac), deviceRows(listOf(pixel, mac), SearchDevice("d2", null)))
        assertEquals(
            listOf(SearchDevice("d3", "Tablet"), pixel),
            deviceRows(listOf(pixel), SearchDevice("d3", "Tablet"))
        )
        assertTrue(deviceRows(emptyList(), null).isEmpty())
    }

    @Test
    fun searchEverywhereOnlyForAScopedSearchStillInItsFolder() {
        val folder = Destination("f1", "Facturas")
        assertTrue(canSearchEverywhere(SearchState(scope = folder, filters = SearchFilters(folder = folder))))
        assertFalse(canSearchEverywhere(SearchState(scope = folder)))
        assertFalse(canSearchEverywhere(SearchState(filters = SearchFilters(folder = folder))))
    }

    @Test
    fun locationIsTheResultsFolderAndItsItem() {
        val file = d(hit("o2", "ocr_block", "Recibo.jpg", "r", assetId = "a_rec", folderId = "f_tax"))
        assertEquals(FileLocation("f_tax", "a_rec"), fileLocation(file))
        val folder = d(hit("f2", "folder", "Facturas", "r", assetId = null, folderId = null))
        assertEquals(FileLocation(null, "f2"), fileLocation(folder))
        assertNull(fileLocation(d(hit("al", "album", "Viaje", "r", assetId = null))))
        assertNull(fileLocation(d(hit("x", "document", "Sin asset", "r", assetId = null))))
        assertEquals(StringsR.string.search_open_folder_location, openLocationLabelRes(folder))
        assertEquals(StringsR.string.search_open_file_location, openLocationLabelRes(file))
    }
}
