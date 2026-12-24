package dev.bento.app

import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsNode
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.text.TextLayoutResult
import dev.bento.strings.R as StringsR
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue

/** What a person compares: the [emojis] in reading order, and the [names] TalkBack says for them. */
internal data class SafetyEmojisOnScreen(val emojis: List<String>, val names: List<String>)

/** Reads the emojis of the page or dialog on screen, and fails when someone could not: cut off, tiny or unnamed. */
internal fun Journey.readSafetyEmojis(): SafetyEmojisOnScreen {
    val label = string(StringsR.string.spaces_safety_label, "")
    val group = hasContentDescription(label, substring = true)
    waitFor(group)
    compose.onNode(group).performScrollTo()
    compose.waitForIdle()
    // TalkBack gets the group as one thing; the emojis inside are only in the unmerged tree.
    val node = compose.onNode(group, useUnmergedTree = true).fetchSemanticsNode()
    return compose.runOnUiThread {
        val spoken = node.config[SemanticsProperties.ContentDescription].single()
        val names = spoken.substringAfter(label).split(", ")
        assertEquals("a name for each: $spoken", EMOJIS, names.size)
        assertTrue("names, not symbols: $spoken", names.all { name -> name.all { it.isLetter() || it == ' ' } })
        val glyphs = node.withText().sortedWith(compareBy({ it.positionInRoot.y }, { it.positionInRoot.x }))
        assertEquals("emojis drawn", EMOJIS, glyphs.size)
        glyphs.forEach { it.assertReadable() }
        SafetyEmojisOnScreen(glyphs.map { it.text() }, names)
    }
}

private fun SemanticsNode.withText(): List<SemanticsNode> =
    children.flatMap { child -> if (child.text().isEmpty()) child.withText() else listOf(child) }

private fun SemanticsNode.text(): String = config.getOrNull(SemanticsProperties.Text).orEmpty().joinToString("")

private fun SemanticsNode.assertReadable() {
    val visible = boundsInRoot
    assertEquals("${text()} is not cut at the sides", size.width.toFloat(), visible.width, 1f)
    assertEquals("${text()} is not cut above or below", size.height.toFloat(), visible.height, 1f)
    val minimum = with(layoutInfo.density) { MIN_DP * density }
    assertTrue("${text()} is big enough", size.height >= minimum)
    val layouts = mutableListOf<TextLayoutResult>()
    config.getOrNull(SemanticsActions.GetTextLayoutResult)?.action?.invoke(layouts)
    val layout = layouts.single()
    assertEquals("${text()} on one line", 1, layout.lineCount)
    // Not `didOverflowWidth`: the layout given to tests is as wide as the cell, so it always says yes.
    val drawn = layout.getLineRight(0) - layout.getLineLeft(0)
    assertTrue("${text()} fits: $drawn px in ${size.width}", drawn <= size.width + 1f)
}

private const val EMOJIS = 10
private const val MIN_DP = 24
