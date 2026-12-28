package dev.bento.feature.viewer.editor

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Shader
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.test.junit4.createComposeRule
import dev.bento.designsystem.theme.BentoMediaTheme
import dev.bento.feature.photos.MediaSamples
import dev.bento.feature.photos.ScreenState
import dev.bento.feature.photos.captureVariants
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** A flat landscape (sky, sea, sand) so the goldens stay deterministic. */
private fun samplePhoto(): Bitmap {
    val bitmap = Bitmap.createBitmap(1200, 800, Bitmap.Config.ARGB_8888)
    val canvas = Canvas(bitmap)
    val paint = Paint(Paint.ANTI_ALIAS_FLAG)
    paint.shader = LinearGradient(0f, 0f, 0f, 520f, 0xFF7FB2E5.toInt(), 0xFFE9D7B8.toInt(), Shader.TileMode.CLAMP)
    canvas.drawRect(0f, 0f, 1200f, 520f, paint)
    paint.shader = null
    paint.color = 0xFF2F6F8F.toInt()
    canvas.drawRect(0f, 520f, 1200f, 640f, paint)
    paint.color = 0xFFD9C29A.toInt()
    canvas.drawRect(0f, 640f, 1200f, 800f, paint)
    paint.color = 0xFFF6E27A.toInt()
    canvas.drawCircle(900f, 220f, 90f, paint)
    return bitmap
}

private val sampleLayers = listOf(
    TwoPoint("l1", Tool.ARROW, Pt(260f, 560f), Pt(780f, 260f), EditorColors[0], 1),
    TwoPoint("l2", Tool.RECT, Pt(790f, 110f), Pt(1010f, 330f), EditorColors[0], 1),
    Marker("l3", Pt(230f, 600f), 1, EditorColors[3], 1),
    TextLayer("l4", Pt(70f, 80f), "Atardecer", 0xFFFFFFFF, 2),
    TwoPoint("l5", Tool.REDACT, Pt(60f, 680f), Pt(420f, 760f), 0xFF111111, 1)
)

@Composable
private fun Editor(tool: Tool) {
    val photo = remember { samplePhoto() }
    BentoMediaTheme(reducedMotion = true) {
        PhotoEditorScreen(
            asset = MediaSamples.library[0],
            hooks = PhotoEditorHooks(load = { photo }, save = { _, _, _, _ -> true }),
            onClose = {},
            onSaved = {},
            initialBitmap = photo,
            initialLayers = sampleLayers,
            initialTool = tool
        )
    }
}

/** The photo editor (docs/design/photo-editor.md): annotating and cropping, `screenshots/<state>/<variant>.png`. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(qualifiers = "es-w840dp-h1800dp-xhdpi")
class PhotoEditorScreenshotTest {
    @get:Rule
    val compose = createComposeRule()

    @Test
    fun annotate() = compose.captureVariants(ScreenState("viewer-editor") { Editor(Tool.ARROW) })

    @Test
    fun crop() = compose.captureVariants(ScreenState("viewer-editor-crop") { Editor(Tool.CROP) })
}
