package dev.bento.feature.files

import androidx.compose.ui.unit.dp
import dev.bento.strings.R as StringsR
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class FilesScreenLogicTest {
    @Test
    fun folderTreeShowsFromTheExpandedWidth() {
        assertFalse(isExpandedWidth(839.dp))
        assertTrue(isExpandedWidth(840.dp))
        assertTrue(isExpandedWidth(1200.dp))
        assertEquals(160, gridColumnsMin(expanded = true))
        assertEquals(140, gridColumnsMin(expanded = false))
    }

    @Test
    fun fabStaysExpandedOnlyAtTheTopOfTheList() {
        assertTrue(isFabExpanded(0, 0))
        assertTrue(isFabExpanded(0, 23))
        assertFalse(isFabExpanded(0, 24))
        assertFalse(isFabExpanded(1, 0))
    }

    @Test
    fun layoutToggleOffersTheOtherLayout() {
        assertEquals(StringsR.string.files_layout_grid, layoutToggleLabel(FilesLayout.List))
        assertEquals(StringsR.string.files_layout_list, layoutToggleLabel(FilesLayout.Grid))
    }

    @Test
    fun emptyStateTextDependsOnTheRoot() {
        assertEquals(StringsR.string.files_root_empty_title, emptyTitleRes(root = true))
        assertEquals(StringsR.string.files_empty_title, emptyTitleRes(root = false))
        assertEquals(StringsR.string.files_root_empty_body, emptyBodyRes(root = true))
        assertEquals(StringsR.string.files_empty_body, emptyBodyRes(root = false))
    }

    @Test
    fun treeToggleLabelFollowsTheExpansion() {
        assertEquals(StringsR.string.files_tree_collapse, treeToggleLabel(open = true))
        assertEquals(StringsR.string.files_tree_expand, treeToggleLabel(open = false))
    }

    @Test
    fun preparingProgressIsIndeterminateUntilTheSizeIsKnown() {
        assertNull(preparingProgress(Preparing("a.pdf")))
        assertNull(preparingProgress(Preparing("a.pdf", done = 5, total = 0)))
        assertEquals(0.25f, preparingProgress(Preparing("a.pdf", done = 25, total = 100))!!, 0.0001f)
    }

    @Test
    fun detailsLocationJoinsTheRootAndBreadcrumbs() {
        assertEquals("Archivos", detailsLocation("Archivos", emptyList()))
        assertEquals("Archivos › Trabajo › 2026", detailsLocation("Archivos", listOf("Trabajo", "2026")))
    }

    @Test
    fun lowercaseFirstOnlyTouchesTheFirstCharacter() {
        assertEquals("nombre A-Z", "Nombre A-Z".lowercaseFirst())
        assertEquals("", "".lowercaseFirst())
    }
}
