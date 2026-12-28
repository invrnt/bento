package dev.bento.feature.viewer.editor

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

class EditorModelTest {
    private val photo = ImageSize(400, 300)

    private fun arrow(id: String = "a", from: Pt = Pt(10f, 20f), to: Pt = Pt(110f, 70f)) =
        TwoPoint(id, Tool.ARROW, from, to, EditorColors[0], 1)

    @Test
    fun `a new document is not edited and covers the whole photo`() {
        val doc = EditorDoc.start(photo)
        assertFalse(doc.isEdited())
        assertEquals(Box(0f, 0f, 400f, 300f), doc.crop)
        assertEquals(photo, doc.working)
    }

    @Test
    fun `the stored rotation is the starting point, not an edit`() {
        val doc = EditorDoc.start(photo, turns = 1)
        assertEquals(ImageSize(300, 400), doc.working)
        assertFalse(doc.isEdited(initialTurns = 1))
        assertTrue(doc.rotate(1).isEdited(initialTurns = 1))
    }

    @Test
    fun `rotating clockwise moves layers and crop with the photo`() {
        val doc = EditorDoc.start(photo).add(arrow())
        val turned = doc.rotate(1)
        assertEquals(1, turned.turns)
        assertEquals(ImageSize(300, 400), turned.working)
        val moved = turned.layers.single() as TwoPoint
        // (x, y) → (H − y, x) with H = 300.
        assertEquals(Pt(280f, 10f), moved.from)
        assertEquals(Pt(230f, 110f), moved.to)
        assertEquals(Box(0f, 0f, 300f, 400f), turned.crop)
    }

    @Test
    fun `four turns and two flips return to the start`() {
        val doc = EditorDoc.start(photo).add(arrow())
        val back = doc.rotate(1).rotate(1).rotate(-1).rotate(-1).flip().flip()
        assertEquals(doc.layers, back.layers)
        assertEquals(0, back.turns)
        assertFalse(back.flipped)
    }

    @Test
    fun `flipping mirrors layers left to right`() {
        val flipped = EditorDoc.start(photo).add(arrow()).flip()
        assertTrue(flipped.flipped)
        assertEquals(Pt(390f, 20f), (flipped.layers.single() as TwoPoint).from)
    }

    @Test
    fun `aspect crops are centred and follow the photo's orientation`() {
        val doc = EditorDoc.start(photo)
        assertEquals(Box(50f, 0f, 300f, 300f), doc.cropFor(doc.aspectValue(Aspect.SQUARE)))
        assertEquals(4f / 3f, doc.aspectValue(Aspect.FOUR_THREE))
        val portrait = doc.rotate(1)
        assertEquals(3f / 4f, portrait.aspectValue(Aspect.FOUR_THREE))
        assertNull(doc.aspectValue(Aspect.FREE))
    }

    @Test
    fun `dragging a crop edge stays inside the photo`() {
        val crop = Box(0f, 0f, 400f, 300f)
        val dragged = dragCrop(crop, CropHandle.SE, Pt(-100f, -50f), photo, null)
        assertEquals(Box(0f, 0f, 300f, 250f), dragged)
        val moved = dragCrop(dragged, CropHandle.MOVE, Pt(500f, 500f), photo, null)
        assertEquals(400f, moved.right)
        assertEquals(300f, moved.bottom)
    }

    @Test
    fun `markers count up and tiny shapes are dropped`() {
        val layers =
            listOf(Marker("m1", Pt(1f, 1f), 1, EditorColors[0], 1), Marker("m2", Pt(2f, 2f), 4, EditorColors[0], 1))
        assertEquals(5, nextMarkerNumber(layers))
        assertTrue(isDegenerate(arrow(to = Pt(11f, 21f))))
        assertFalse(isDegenerate(arrow()))
    }

    @Test
    fun `the topmost layer under a point is picked`() {
        val below = TwoPoint("r", Tool.RECT, Pt(0f, 0f), Pt(200f, 200f), EditorColors[0], 1, filled = true)
        val above = arrow("a", Pt(0f, 100f), Pt(200f, 100f))
        assertEquals("a", layerAt(listOf(below, above), Pt(100f, 101f), photo, 4f)?.id)
        assertEquals("r", layerAt(listOf(below, above), Pt(50f, 20f), photo, 4f)?.id)
        assertNull(layerAt(listOf(below, above), Pt(390f, 290f), photo, 4f))
    }

    @Test
    fun `history undoes and redoes, and the same document is not a step`() {
        val start = EditorDoc.start(photo)
        val history = History.of(start)
        assertSame(history, history.commit(start))
        val drawn = history.commit(start.add(arrow()))
        assertTrue(drawn.canUndo)
        val undone = drawn.undo()
        assertEquals(start, undone.present)
        assertTrue(undone.canRedo)
        assertEquals(drawn.present, undone.redo().present)
        assertFalse(undone.commit(start.flip()).canRedo)
    }

    @Test
    fun `the copy keeps PNG and names itself after the original`() {
        assertEquals("image/png", outputMime("image/png"))
        assertEquals("image/jpeg", outputMime("image/heic"))
        assertEquals("IMG_0042 (editada).jpg", editedFilename("IMG_0042.HEIC", "editada", "image/jpeg"))
        assertEquals("captura (edited).png", editedFilename("captura.png", "edited", "image/png"))
    }
}
