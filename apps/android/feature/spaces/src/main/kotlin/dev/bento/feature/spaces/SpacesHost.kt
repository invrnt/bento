package dev.bento.feature.spaces

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.compose.LifecycleResumeEffect
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import dev.bento.data.SpaceNotice
import dev.bento.data.SpaceRef
import dev.bento.data.SpacesState
import dev.bento.data.hasEnded
import dev.bento.designsystem.component.BentoSheet
import dev.bento.designsystem.component.BentoSnackbarHost
import dev.bento.designsystem.component.BentoSnackbarHostState
import dev.bento.designsystem.component.LocalInSharedSpaces
import dev.bento.designsystem.component.LocalSharedSpace
import dev.bento.designsystem.component.LocalSpaceSlots
import dev.bento.designsystem.component.LocalTopBarContent
import dev.bento.designsystem.component.SpaceSlots
import dev.bento.strings.R as StringsR

/** Where the shared-space screens lead; the shell decides (`SpacesDestinations.kt`). */
data class SpacesNavigation(
    val create: () -> Unit = {},
    val people: (spaceId: String) -> Unit = {},
    val invite: (spaceId: String) -> Unit = {},
    val admit: (spaceId: String) -> Unit = {},
    /** What was copied or moved: a folder, Archivos or Fotos of a space that was just switched to. */
    val library: (spaceId: String, folderId: String?, files: Boolean) -> Unit = { _, _, _ -> },
    /** A file of the space on screen that is not a photo, in its folder. */
    val file: (assetId: String, folderId: String?) -> Unit = { _, _ -> },
    val activity: () -> Unit = {}
)

/**
 * Wraps the shell: gives its screens the switcher of the top bar, the shared space on screen and the slots the library
 * fills, and hands [content] the id of the space to show. Without shared spaces it provides nothing, so every screen
 * renders as it did before them.
 */
@Composable
fun SpacesHost(
    navigation: SpacesNavigation,
    viewModel: SpacesViewModel = hiltViewModel(),
    library: SpaceLibraryViewModel? = hiltViewModel<SpaceLibraryViewModel>(),
    content: @Composable (spaceId: String) -> Unit
) {
    val visible by viewModel.visible.collectAsStateWithLifecycle()
    val current by viewModel.current.collectAsStateWithLifecycle()
    val notice by viewModel.notice.collectAsStateWithLifecycle()
    val spaces = viewModel.state.collectAsStateWithLifecycle()
    val member by remember { derivedStateOf { spaces.value.hasMounted } }
    var open by rememberSaveable { mutableStateOf(false) }
    val snackbar = remember { BentoSnackbarHostState() }
    LifecycleResumeEffect(viewModel) {
        viewModel.refresh()
        onPauseOrDispose { }
    }
    val topBar: @Composable () -> Unit = remember(viewModel) {
        {
            val state by viewModel.state.collectAsStateWithLifecycle()
            val space by viewModel.current.collectAsStateWithLifecycle()
            val status by viewModel.notice.collectAsStateWithLifecycle()
            SpaceTopBar(space, state, status, onOpen = { open = true }, onRetry = viewModel::retry)
        }
    }
    Box(Modifier.fillMaxSize()) {
        CompositionLocalProvider(
            LocalTopBarContent provides topBar.takeIf { visible },
            LocalInSharedSpaces provides (visible && member),
            LocalSharedSpace provides if (visible) current.label() else null,
            LocalSpaceSlots provides
                if (visible) rememberSpaceSlots(current, snackbar, library, navigation) else NO_SLOTS
        ) {
            content(current.id)
        }
        if (visible && library != null) {
            SpaceLibraryOverlay(library, current, snackbar, navigation, viewModel::select)
        }
        SpokenNotice(notice, snackbar, viewModel::noticeShown)
        BentoSnackbarHost(snackbar, Modifier.align(Alignment.BottomCenter).fillMaxWidth().navigationBarsPadding())
    }
    if (open && visible) SpaceSheet(viewModel, current, navigation) { open = false }
}

private val NO_SLOTS = SpaceSlots()

private val SpacesState.hasMounted: Boolean
    get() = (this as? SpacesState.Ready)?.shared.orEmpty().any { !it.hasEnded }

/** Said once: the space on screen ended and the app went back to Mi espacio, or another one could not be opened. */
@Composable
private fun SpokenNotice(notice: SpaceNotice?, snackbar: BentoSnackbarHostState, onShown: () -> Unit) {
    if (notice == null) return
    val text = when (notice) {
        is SpaceNotice.Unavailable -> StringsR.string.spaces_unavailable
        is SpaceNotice.CannotOpen -> StringsR.string.spaces_cannot_open
        is SpaceNotice.NotReady -> return
    }
    val message = stringResource(text, notice.name ?: stringResource(StringsR.string.spaces_unnamed))
    LaunchedEffect(notice) {
        snackbar.show(message)
        onShown()
    }
}

@Composable
private fun SpaceSheet(
    viewModel: SpacesViewModel,
    current: SpaceRef,
    navigation: SpacesNavigation,
    onClose: () -> Unit
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    BentoSheet(onDismissRequest = onClose, title = stringResource(StringsR.string.spaces_sheet_title)) {
        SpaceSheetBody(
            state,
            current,
            SpaceSwitcherActions(
                onSelect = {
                    onClose()
                    viewModel.select(it)
                },
                onCreate = {
                    onClose()
                    navigation.create()
                },
                onPeople = {
                    onClose()
                    navigation.people(it)
                },
                onDismiss = viewModel::dismiss
            )
        )
    }
}
