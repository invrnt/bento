package dev.bento.feature.viewer.editor

import android.graphics.Bitmap
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawscope.Stroke as DrawStroke
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.bento.api.generated.AssetResponse
import dev.bento.designsystem.component.BentoButton
import dev.bento.designsystem.component.BentoButtonSize
import dev.bento.designsystem.component.BentoButtonVariant
import dev.bento.designsystem.component.BentoDialog
import dev.bento.designsystem.component.BentoIconButton
import dev.bento.designsystem.component.BentoSheet
import dev.bento.designsystem.component.BentoTextField
import dev.bento.designsystem.component.LoadingState
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoShapes
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR
import java.util.UUID
import kotlin.math.min
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** Test tags of the editor (JVM UI tests and screenshots). */
object EditorTestTags {
    const val Root = "editor"
    const val Canvas = "editor-canvas"
    const val Save = "editor-save"
}

/** What the editor needs from the app: the photo to edit and where the copy goes. */
class PhotoEditorHooks(
    /** The photo decoded upright (EXIF applied), at most a few thousand pixels on its longer side; null on failure. */
    val load: suspend (AssetResponse) -> Bitmap?,
    /** Stores the edited copy (`POST /photos/{id}/edited-copy`); true when it was saved. */
    val save: suspend (AssetResponse, ByteArray, String, String) -> Boolean
)

private val ToolIcons = listOf(
    Tool.SELECT to BentoIcons.MousePointer2,
    Tool.CROP to BentoIcons.Crop,
    Tool.ARROW to BentoIcons.ArrowUpRight,
    Tool.LINE to BentoIcons.Minus,
    Tool.RECT to BentoIcons.Square,
    Tool.ELLIPSE to BentoIcons.Circle,
    Tool.PEN to BentoIcons.PenLine,
    Tool.HIGHLIGHTER to BentoIcons.Highlighter,
    Tool.TEXT to BentoIcons.Type,
    Tool.MARKER to BentoIcons.Hash,
    Tool.REDACT to BentoIcons.EyeOff
)

private fun toolLabel(tool: Tool): Int = when (tool) {
    Tool.SELECT -> StringsR.string.editor_tool_select
    Tool.CROP -> StringsR.string.editor_tool_crop
    Tool.ARROW -> StringsR.string.editor_tool_arrow
    Tool.LINE -> StringsR.string.editor_tool_line
    Tool.RECT -> StringsR.string.editor_tool_rect
    Tool.ELLIPSE -> StringsR.string.editor_tool_ellipse
    Tool.PEN -> StringsR.string.editor_tool_pen
    Tool.HIGHLIGHTER -> StringsR.string.editor_tool_highlighter
    Tool.TEXT -> StringsR.string.editor_tool_text
    Tool.MARKER -> StringsR.string.editor_tool_marker
    Tool.REDACT -> StringsR.string.editor_tool_redact
}

private val ColorLabels = listOf(
    StringsR.string.editor_color_0,
    StringsR.string.editor_color_1,
    StringsR.string.editor_color_2,
    StringsR.string.editor_color_3,
    StringsR.string.editor_color_4,
    StringsR.string.editor_color_5,
    StringsR.string.editor_color_6
)

/** Editor options picked in the bars (and applied to the selected layer). */
data class ToolOptions(
    val color: Long = EditorColors[0],
    val size: Int = 1,
    val filled: Boolean = false,
    val redact: RedactStyle = RedactStyle.SOLID
)

private sealed interface Gesture {
    data class Draw(var layer: Layer) : Gesture

    data class Move(val layer: Layer, val start: Pt) : Gesture

    data class End(val layer: TwoPoint, val toEnd: Boolean) : Gesture

    data class Crop(val handle: CropHandle, val start: Pt, val crop: Box) : Gesture
}

/**
 * Full-screen photo editor (docs/design/photo-editor.md): the desktop editor's tools for touch. Saving writes a new
 * photo next to the original; the original never changes.
 */
@Suppress("LongMethod", "CyclomaticComplexMethod")
@Composable
fun PhotoEditorScreen(
    asset: AssetResponse,
    hooks: PhotoEditorHooks,
    onClose: () -> Unit,
    onSaved: () -> Unit,
    modifier: Modifier = Modifier,
    // Previews and screenshot tests: a decoded photo, layers already drawn and the tool picked.
    initialBitmap: Bitmap? = null,
    initialLayers: List<Layer> = emptyList(),
    initialTool: Tool = Tool.ARROW
) {
    val c = BentoTheme.colors
    val scope = rememberCoroutineScope()
    val initialTurns = Math.floorMod((asset.rotation / 90).toInt(), 4)
    var bitmap by remember { mutableStateOf(initialBitmap) }
    var failed by remember { mutableStateOf(false) }
    var history by remember {
        mutableStateOf(
            initialBitmap?.let { bitmap ->
                val start = EditorDoc.start(ImageSize(bitmap.width, bitmap.height), initialTurns)
                History.of(start.copy(layers = initialLayers))
            }
        )
    }
    var preview by remember { mutableStateOf<EditorDoc?>(null) }
    var tool by remember { mutableStateOf(initialTool) }
    var options by remember { mutableStateOf(ToolOptions()) }
    var aspect by remember { mutableStateOf(Aspect.FREE) }
    var selectedId by remember { mutableStateOf<String?>(null) }
    var typing by remember { mutableStateOf<Pt?>(null) }
    var saving by remember { mutableStateOf(false) }
    var saveFailed by remember { mutableStateOf(false) }
    var confirmDiscard by remember { mutableStateOf(false) }
    val suffix = stringResource(StringsR.string.editor_filename_suffix)

    LaunchedEffect(asset.id) {
        if (bitmap != null) return@LaunchedEffect
        val loaded = runCatching { hooks.load(asset) }.getOrNull()
        if (loaded == null) {
            failed = true
        } else {
            bitmap = loaded
            history = History.of(EditorDoc.start(ImageSize(loaded.width, loaded.height), initialTurns))
        }
    }

    val doc = history?.present
    val edited = doc?.isEdited(initialTurns) == true
    val selected = doc?.layers?.firstOrNull { it.id == selectedId }

    fun edit(change: (EditorDoc) -> EditorDoc) {
        history = history?.let { it.commit(change(it.present)) }
    }

    fun close() = if (edited) confirmDiscard = true else onClose()

    BackHandler { if (selectedId != null) selectedId = null else close() }

    fun save() {
        val source = bitmap ?: return
        val current = doc ?: return
        if (saving) return
        saving = true
        saveFailed = false
        scope.launch {
            val mime = outputMime(asset.mimeType)
            val ok = runCatching {
                val bytes = withContext(Dispatchers.Default) { EditorRender.export(source, current, mime) }
                hooks.save(asset, bytes, editedFilename(asset.filename, suffix, mime), mime)
            }.getOrDefault(false)
            saving = false
            if (ok) onSaved() else saveFailed = true
        }
    }

    Column(
        modifier
            .fillMaxSize()
            .background(c.surface)
            .testTag(EditorTestTags.Root)
    ) {
        // Lacquer bar: Cancel, title, Undo, Redo, Guardar copia (ink).
        Row(
            Modifier
                .fillMaxWidth()
                .background(c.lacquer)
                .windowInsetsPadding(WindowInsets.statusBars)
                .heightIn(min = 56.dp)
                .padding(horizontal = 4.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            BentoIconButton(BentoIcons.X, stringResource(StringsR.string.editor_cancel), {
                close()
            }, tint = c.onLacquer)
            Column(Modifier.weight(1f).padding(horizontal = 4.dp)) {
                Text(
                    stringResource(StringsR.string.editor_title),
                    color = c.onLacquer,
                    style = BentoTheme.typography.bodyStrong,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
                Text(
                    asset.filename,
                    color = c.onLacquerMuted,
                    style = BentoTheme.typography.caption,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
            }
            BentoIconButton(
                BentoIcons.Undo2,
                stringResource(StringsR.string.editor_undo),
                { history = history?.undo().also { selectedId = null } },
                enabled = history?.canUndo == true,
                tint = c.onLacquer
            )
            BentoIconButton(
                BentoIcons.Redo2,
                stringResource(StringsR.string.editor_redo),
                { history = history?.redo() },
                enabled = history?.canRedo == true,
                tint = c.onLacquer
            )
            BentoButton(
                stringResource(if (saving) StringsR.string.editor_saving else StringsR.string.editor_save),
                { save() },
                variant = BentoButtonVariant.Primary,
                size = BentoButtonSize.Small,
                enabled = edited && !saving,
                loading = saving,
                modifier = Modifier.padding(start = 4.dp, end = 8.dp).testTag(EditorTestTags.Save)
            )
        }
        if (saveFailed) {
            Text(
                stringResource(StringsR.string.editor_save_error),
                color = c.dangerInk,
                style = BentoTheme.typography.caption,
                modifier = Modifier.fillMaxWidth().background(c.lacquer).padding(horizontal = 16.dp, vertical = 6.dp)
            )
        }

        Box(Modifier.weight(1f).fillMaxWidth()) {
            val source = bitmap
            if (source != null && doc != null) {
                EditorCanvas(
                    source = source,
                    doc = doc,
                    preview = preview,
                    tool = tool,
                    aspect = doc.aspectValue(aspect),
                    selectedId = selectedId,
                    onBegin = { point, hit ->
                        when (tool) {
                            Tool.SELECT -> {
                                selectedId = hit?.id
                                hit?.let { Gesture.Move(it, point) }
                            }

                            Tool.CROP -> null

                            Tool.TEXT -> {
                                val size = fontSize(options.size, doc.working)
                                typing = Pt(point.x, point.y - size * 0.6f)
                                null
                            }

                            Tool.MARKER -> {
                                edit {
                                    it.add(
                                        Marker(newId(), point, nextMarkerNumber(it.layers), options.color, options.size)
                                    )
                                }
                                null
                            }

                            Tool.PEN, Tool.HIGHLIGHTER -> {
                                selectedId = null
                                Gesture.Draw(
                                    Stroke(
                                        newId(),
                                        tool == Tool.HIGHLIGHTER,
                                        listOf(point),
                                        options.color,
                                        options.size
                                    )
                                )
                            }

                            else -> {
                                selectedId = null
                                Gesture.Draw(
                                    TwoPoint(
                                        newId(),
                                        tool,
                                        point,
                                        point,
                                        if (tool == Tool.REDACT) 0xFF111111 else options.color,
                                        options.size,
                                        filled = options.filled,
                                        redact = options.redact
                                    )
                                )
                            }
                        }
                    },
                    onPreview = { preview = it },
                    onCommit = { next ->
                        preview = null
                        val present = history?.present
                        val added = next.layers.firstOrNull { layer ->
                            present?.layers?.none { it.id == layer.id } ==
                                true
                        }
                        if (added == null || !isDegenerate(added)) edit { next }
                    }
                )
            } else if (failed) {
                Text(
                    stringResource(StringsR.string.editor_load_error),
                    color = c.inkMuted,
                    style = BentoTheme.typography.body,
                    modifier = Modifier.align(Alignment.Center).padding(24.dp)
                )
            } else {
                LoadingState(Modifier.align(Alignment.Center), label = stringResource(StringsR.string.editor_loading))
            }
        }

        if (doc != null) {
            EditorBars(
                tool = tool,
                options = options,
                aspect = aspect,
                selected = selected,
                onTool = {
                    tool = it
                    if (it != Tool.SELECT) selectedId = null
                },
                onOptions = { change ->
                    options = change
                    selected?.let { layer ->
                        val restyled = when (layer) {
                            is TwoPoint -> layer.copy(
                                color = if (layer.kind == Tool.REDACT) layer.color else change.color,
                                size = change.size,
                                filled = change.filled,
                                redact = change.redact
                            )

                            else -> layer.restyle(change.color, change.size)
                        }
                        edit { it.replace(restyled) }
                    }
                },
                onAspect = { next ->
                    aspect = next
                    edit { it.copy(crop = it.cropFor(it.aspectValue(next))) }
                },
                onRotate = { direction -> edit { it.rotate(direction) } },
                onFlip = { edit { it.flip() } },
                onResetCrop = {
                    aspect = Aspect.FREE
                    edit { it.copy(crop = it.cropFor(null)) }
                },
                onDelete = {
                    selectedId?.let { id -> edit { it.remove(id) } }
                    selectedId = null
                }
            )
        }
    }

    typing?.let { at ->
        TextSheet(
            onDone = { text ->
                typing = null
                if (text.isNotBlank()) edit { it.add(TextLayer(newId(), at, text, options.color, options.size)) }
            },
            onDismiss = { typing = null }
        )
    }

    if (confirmDiscard) {
        BentoDialog(
            title = stringResource(StringsR.string.editor_discard_title),
            consequence = stringResource(StringsR.string.editor_discard_body),
            confirmLabel = stringResource(StringsR.string.editor_discard),
            dismissLabel = stringResource(StringsR.string.editor_keep_editing),
            icon = BentoIcons.X,
            onConfirm = {
                confirmDiscard = false
                onClose()
            },
            onDismissRequest = { confirmDiscard = false }
        )
    }
}

/** Annotation colours are content: the same values are drawn into the saved photo, so they ignore the theme. */
@Suppress("BentoNoRawColor")
private fun annotationColor(value: Long): Color = Color(value)

private fun newId(): String = "layer-${UUID.randomUUID()}"

@Composable
private fun TextSheet(onDone: (String) -> Unit, onDismiss: () -> Unit) {
    val state = rememberTextFieldState()
    BentoSheet(onDismissRequest = onDismiss, title = stringResource(StringsR.string.editor_text_title)) {
        BentoTextField(
            state = state,
            label = stringResource(StringsR.string.editor_tool_text),
            placeholder = stringResource(StringsR.string.editor_text_placeholder),
            singleLine = false,
            modifier = Modifier.fillMaxWidth()
        )
        BentoButton(
            stringResource(StringsR.string.editor_text_done),
            { onDone(state.text.toString().trimEnd()) },
            variant = BentoButtonVariant.Primary,
            modifier = Modifier.fillMaxWidth().padding(top = 12.dp, bottom = 16.dp)
        )
    }
}

private const val HANDLE_DP = 24f

@Suppress("LongMethod", "CyclomaticComplexMethod", "LongParameterList")
@Composable
private fun EditorCanvas(
    source: Bitmap,
    doc: EditorDoc,
    preview: EditorDoc?,
    tool: Tool,
    aspect: Float?,
    selectedId: String?,
    onBegin: (Pt, Layer?) -> Gesture?,
    onPreview: (EditorDoc?) -> Unit,
    onCommit: (EditorDoc) -> Unit
) {
    val shown = preview ?: doc
    val image = shown.working
    val cropping = tool == Tool.CROP
    val base = remember(source, shown.turns, shown.flipped) { EditorRender.working(source, shown) }
    val latestDoc by rememberUpdatedState(doc)
    val latestShown by rememberUpdatedState(shown)
    val latestTool by rememberUpdatedState(tool)
    val latestAspect by rememberUpdatedState(aspect)
    val latestSelected by rememberUpdatedState(selectedId)
    val latestBegin by rememberUpdatedState(onBegin)
    val accent = BentoTheme.colors.accent
    BoxWithConstraints(Modifier.fillMaxSize().testTag(EditorTestTags.Canvas)) {
        val density = androidx.compose.ui.platform.LocalDensity.current
        val margin = with(density) { (if (cropping) 28.dp else 12.dp).toPx() }
        val stageW = constraints.maxWidth.toFloat()
        val stageH = constraints.maxHeight.toFloat()
        val region = if (cropping) Box(0f, 0f, image.width.toFloat(), image.height.toFloat()) else shown.crop
        val scale = min(
            (stageW - 2 * margin) / region.width,
            (stageH - 2 * margin) / region.height
        ).coerceAtLeast(0.0001f)
        val left = (stageW - region.width * scale) / 2
        val top = (stageH - region.height * scale) / 2
        val view = View(region, scale, left, top)
        val latestView by rememberUpdatedState(view)
        val handle = with(density) { HANDLE_DP.dp.toPx() }
        Canvas(
            Modifier
                .fillMaxSize()
                .pointerInput(Unit) {
                    awaitEachGesture {
                        val down = awaitFirstDown()
                        val v = latestView
                        val slack = handle / v.scale
                        val start = v.toWorking(down.position)
                        val current = latestShown
                        val gesture: Gesture = when {
                            latestTool == Tool.CROP -> cropHandleAt(current.crop, start, slack)?.let {
                                Gesture.Crop(it, start, current.crop)
                            }

                            latestTool == Tool.SELECT -> {
                                val sel = current.layers.firstOrNull { it.id == latestSelected } as? TwoPoint
                                when {
                                    sel != null && sel.to.distanceTo(start) <= slack -> Gesture.End(sel, true)

                                    sel != null && sel.from.distanceTo(start) <= slack -> Gesture.End(sel, false)

                                    else -> latestBegin(
                                        start,
                                        layerAt(current.layers, start, image, slack, EditorRender::measure)
                                    )
                                }
                            }

                            else -> latestBegin(
                                start,
                                layerAt(current.layers, start, image, slack, EditorRender::measure)
                            )
                        } ?: return@awaitEachGesture
                        down.consume()
                        var last = start
                        var pressed = true
                        while (pressed) {
                            val change = awaitPointerEvent().changes.firstOrNull { it.id == down.id }
                            pressed = change?.pressed == true
                            if (change != null) {
                                last = v.toWorking(change.position)
                                change.consume()
                            }
                            if (pressed) onPreview(applyGesture(gesture, latestDoc, last, image, latestAspect, v.scale))
                        }
                        onCommit(applyGesture(gesture, latestDoc, last, image, latestAspect, v.scale))
                    }
                }
        ) {
            drawIntoCanvas { canvas ->
                val native = canvas.nativeCanvas
                native.save()
                native.clipRect(left, top, left + region.width * scale, top + region.height * scale)
                native.translate(left, top)
                native.scale(scale, scale)
                native.translate(-region.x, -region.y)
                EditorRender.draw(native, base, shown)
                native.restore()
            }
            if (cropping) {
                val tl = view.toScreen(Pt(shown.crop.x, shown.crop.y))
                val br = view.toScreen(Pt(shown.crop.right, shown.crop.bottom))
                val dim = Color.Black.copy(alpha = 0.55f)
                drawRect(dim, Offset(0f, 0f), Size(size.width, tl.y))
                drawRect(dim, Offset(0f, br.y), Size(size.width, size.height - br.y))
                drawRect(dim, Offset(0f, tl.y), Size(tl.x, br.y - tl.y))
                drawRect(dim, Offset(br.x, tl.y), Size(size.width - br.x, br.y - tl.y))
                drawRect(Color.White, tl, Size(br.x - tl.x, br.y - tl.y), style = DrawStroke(2f))
                for (i in 1..2) {
                    val x = tl.x + (br.x - tl.x) * i / 3
                    val y = tl.y + (br.y - tl.y) * i / 3
                    drawLine(Color.White.copy(alpha = 0.35f), Offset(x, tl.y), Offset(x, br.y), 1f)
                    drawLine(Color.White.copy(alpha = 0.35f), Offset(tl.x, y), Offset(br.x, y), 1f)
                }
                cropHandles(shown.crop).forEach { (_, at) ->
                    drawCircle(Color.White, radius = 7.dp.toPx(), center = view.toScreen(at))
                }
            } else {
                shown.layers.firstOrNull { it.id == selectedId }?.let { layer ->
                    val bounds = layerBounds(layer, image, EditorRender::measure)
                    val tl = view.toScreen(Pt(bounds.x, bounds.y))
                    val br = view.toScreen(Pt(bounds.right, bounds.bottom))
                    val pad = 6.dp.toPx()
                    drawRect(
                        Color.White,
                        Offset(tl.x - pad, tl.y - pad),
                        Size(br.x - tl.x + 2 * pad, br.y - tl.y + 2 * pad),
                        style = DrawStroke(1.5f, pathEffect = PathEffect.dashPathEffect(floatArrayOf(10f, 8f)))
                    )
                    if (layer is TwoPoint) {
                        listOf(layer.from, layer.to).forEach {
                            drawCircle(Color.White, 8.dp.toPx(), view.toScreen(it))
                            drawCircle(accent, 8.dp.toPx(), view.toScreen(it), style = DrawStroke(3.dp.toPx()))
                        }
                    }
                }
            }
        }
    }
}

private data class View(val region: Box, val scale: Float, val left: Float, val top: Float) {
    fun toWorking(offset: Offset) = Pt((offset.x - left) / scale + region.x, (offset.y - top) / scale + region.y)

    fun toScreen(point: Pt) = Offset(left + (point.x - region.x) * scale, top + (point.y - region.y) * scale)
}

private fun cropHandleAt(crop: Box, point: Pt, slack: Float): CropHandle? =
    cropHandles(crop).firstOrNull { (_, at) -> at.distanceTo(point) <= slack }?.first
        ?: if (crop.contains(point)) CropHandle.MOVE else null

@Suppress("LongParameterList")
private fun applyGesture(
    gesture: Gesture,
    doc: EditorDoc,
    point: Pt,
    image: ImageSize,
    aspect: Float?,
    scale: Float
): EditorDoc =
    when (gesture) {
        is Gesture.Crop -> doc.copy(
            crop = dragCrop(
                gesture.crop,
                gesture.handle,
                point - gesture.start,
                image,
                if (gesture.handle == CropHandle.MOVE) null else aspect
            )
        )

        is Gesture.Move -> doc.replace(gesture.layer.moved(point - gesture.start))

        is Gesture.End -> doc.replace(
            if (gesture.toEnd) gesture.layer.copy(to = point) else gesture.layer.copy(from = point)
        )

        is Gesture.Draw -> {
            val layer = gesture.layer
            val drawn = when (layer) {
                is Stroke -> {
                    val lastPoint = layer.points.last()
                    if (lastPoint.distanceTo(point) * scale >= 2f) layer.copy(points = layer.points + point) else layer
                }

                is TwoPoint -> layer.copy(to = point)

                else -> layer
            }
            gesture.layer = drawn
            doc.add(drawn)
        }
    }

@Suppress("LongMethod", "LongParameterList", "CyclomaticComplexMethod")
@Composable
private fun EditorBars(
    tool: Tool,
    options: ToolOptions,
    aspect: Aspect,
    selected: Layer?,
    onTool: (Tool) -> Unit,
    onOptions: (ToolOptions) -> Unit,
    onAspect: (Aspect) -> Unit,
    onRotate: (Int) -> Unit,
    onFlip: () -> Unit,
    onResetCrop: () -> Unit,
    onDelete: () -> Unit
) {
    val c = BentoTheme.colors
    val shown = if (tool == Tool.SELECT) (selected as? TwoPoint)?.kind ?: selected?.let { kindOf(it) } else tool
    Column(
        Modifier
            .fillMaxWidth()
            .background(c.lacquer)
            .windowInsetsPadding(WindowInsets.navigationBars)
            .padding(vertical = 6.dp)
    ) {
        // Options of the current tool (or of the selected layer).
        Row(
            Modifier.fillMaxWidth().horizontalScroll(
                rememberScrollState()
            ).padding(horizontal = 12.dp).heightIn(min = 48.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp)
        ) {
            when {
                tool == Tool.CROP -> {
                    listOf(
                        Aspect.FREE to stringResource(StringsR.string.editor_crop_free),
                        Aspect.ORIGINAL to stringResource(StringsR.string.editor_crop_original),
                        Aspect.SQUARE to stringResource(StringsR.string.editor_crop_square),
                        Aspect.FOUR_THREE to "4:3",
                        Aspect.SIXTEEN_NINE to "16:9"
                    ).forEach { (value, label) -> Chip(label, aspect == value) { onAspect(value) } }
                    BentoIconButton(BentoIcons.RotateCcw, stringResource(StringsR.string.editor_rotate_left), {
                        onRotate(-1)
                    }, tint = c.onLacquer)
                    BentoIconButton(BentoIcons.RotateCw, stringResource(StringsR.string.editor_rotate_right), {
                        onRotate(1)
                    }, tint = c.onLacquer)
                    BentoIconButton(
                        BentoIcons.FlipHorizontal,
                        stringResource(StringsR.string.editor_flip),
                        onFlip,
                        tint = c.onLacquer
                    )
                    Chip(stringResource(StringsR.string.editor_crop_reset), false, onResetCrop)
                }

                shown == Tool.REDACT -> {
                    Chip(stringResource(StringsR.string.editor_redact_solid), options.redact == RedactStyle.SOLID) {
                        onOptions(options.copy(redact = RedactStyle.SOLID))
                    }
                    Chip(
                        stringResource(StringsR.string.editor_redact_pixelate),
                        options.redact == RedactStyle.PIXELATE
                    ) {
                        onOptions(options.copy(redact = RedactStyle.PIXELATE))
                    }
                }

                shown != null && shown != Tool.SELECT -> {
                    EditorColors.forEachIndexed { index, color ->
                        val label = stringResource(ColorLabels[index])
                        Box(
                            Modifier
                                .size(30.dp)
                                .clip(CircleShape)
                                .background(annotationColor(color))
                                .border(
                                    if (options.color == color) 3.dp else 1.dp,
                                    if (options.color == color) Color.White else Color.White.copy(alpha = 0.3f),
                                    CircleShape
                                )
                                .clickable { onOptions(options.copy(color = color)) }
                                .semantics {
                                    contentDescription = label
                                    role = Role.RadioButton
                                    this.selected = options.color == color
                                }
                        )
                    }
                    Spacer(Modifier.width(4.dp))
                    listOf(
                        StringsR.string.editor_size_0,
                        StringsR.string.editor_size_1,
                        StringsR.string.editor_size_2
                    ).forEachIndexed { index, label ->
                        SizeChip(index, stringResource(label), options.size == index) {
                            onOptions(options.copy(size = index))
                        }
                    }
                    if (shown == Tool.RECT || shown == Tool.ELLIPSE) {
                        Chip(stringResource(StringsR.string.editor_fill), options.filled) {
                            onOptions(options.copy(filled = !options.filled))
                        }
                    }
                }
            }
            if (tool == Tool.SELECT && selected != null) {
                BentoIconButton(
                    BentoIcons.Trash2,
                    stringResource(StringsR.string.editor_delete),
                    onDelete,
                    tint = c.onLacquer
                )
            }
        }
        Row(
            Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(horizontal = 8.dp),
            horizontalArrangement = Arrangement.spacedBy(2.dp)
        ) {
            ToolIcons.forEach { (item, icon) ->
                BentoIconButton(
                    icon,
                    stringResource(toolLabel(item)),
                    { onTool(item) },
                    selected = tool == item,
                    tint = if (tool == item) c.accentInk else c.onLacquer
                )
            }
        }
    }
}

private fun kindOf(layer: Layer): Tool = when (layer) {
    is TwoPoint -> layer.kind
    is Stroke -> if (layer.highlighter) Tool.HIGHLIGHTER else Tool.PEN
    is TextLayer -> Tool.TEXT
    is Marker -> Tool.MARKER
}

@Composable
private fun Chip(label: String, active: Boolean, onClick: () -> Unit) {
    val c = BentoTheme.colors
    Text(
        label,
        color = if (active) c.accentInk else c.onLacquer,
        style = BentoTheme.typography.label,
        modifier = Modifier
            .clip(BentoShapes.md)
            .background(if (active) c.accentSoft else Color.Transparent)
            .clickable(onClick = onClick)
            .semantics {
                role = Role.Button
                selected = active
            }
            .padding(horizontal = 12.dp, vertical = 10.dp)
    )
}

@Composable
private fun SizeChip(index: Int, label: String, active: Boolean, onClick: () -> Unit) {
    val c = BentoTheme.colors
    Box(
        Modifier
            .size(40.dp)
            .clip(BentoShapes.md)
            .background(if (active) c.accentSoft else Color.Transparent)
            .clickable(onClick = onClick)
            .semantics {
                contentDescription = label
                role = Role.RadioButton
                selected = active
            },
        contentAlignment = Alignment.Center
    ) {
        Box(
            Modifier
                .width(18.dp)
                .height((2 + index * 3).dp)
                .clip(CircleShape)
                .background(if (active) c.accentInk else c.onLacquer)
        )
    }
}
