package dev.bento.feature.spaces

import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import dev.bento.data.SpaceRef
import dev.bento.designsystem.component.BentoSnackbarHostState
import dev.bento.designsystem.component.SpaceSlots

/**
 * What shared spaces add to Fotos, Archivos, the viewer, Ajustes › Respaldo and Compartir (design/shared-spaces.md,
 * Stage 38; owner: the Library writer). Every slot is empty today, so those screens show nothing new; filling one here
 * makes it appear where it is already wired:
 *
 * - `newsStrip`: `PhotosContent`, under the top bar.
 * - `transferActions`: menus of the viewer, the photo selection (whole months too, as `selectionIds`), an Archivos item
 *   and the Archivos selection.
 * - `addedBy`: the information panel of the viewer.
 * - `backupDestination`: each folder of the backup folder chooser.
 * - `shareDestination`: the share sheet, above its destination folder.
 *
 * `messages` is already there: results and undo of all of them, over whatever screen is open.
 */
@Composable
internal fun rememberSpaceSlots(current: SpaceRef, messages: BentoSnackbarHostState): SpaceSlots =
    remember(current, messages) { SpaceSlots(messages = messages) }

/** Compartir con Bento runs in its own activity, always in Mi espacio until `shareDestination` lets people choose. */
@Composable
fun ShareSpaceSlots(content: @Composable () -> Unit) = content()
