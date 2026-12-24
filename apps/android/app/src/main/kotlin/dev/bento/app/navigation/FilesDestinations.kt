package dev.bento.app.navigation

import androidx.compose.runtime.Composable
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import dev.bento.feature.files.FilesScreen
import dev.bento.feature.search.SearchScreen
import dev.bento.feature.spaces.SpacesViewModel

/** Navigation glue for Archivos, Buscar and Compartir: features expose callbacks, the shell decides where they lead. */
@Composable
internal fun FilesDestination(navigator: Navigator, key: Route.Files) {
    FilesScreen(
        folderId = key.folderId,
        revealId = key.revealId,
        onOpenViewer = { navigator.navigate(Route.Viewer(it)) },
        onOpenDocument = { navigator.navigate(Route.Document(it)) },
        onSearch = { folderId, folderName ->
            navigator.navigate(Route.Search(folderId = folderId, folderName = folderName))
        },
        onAccount = { navigator.navigate(Route.Activity) },
        // The real status avatar opening Cuenta y actividad.
        avatar = { AccountAvatarFor(navigator) }
    )
}

@Composable
internal fun SearchDestination(navigator: Navigator, key: Route.Search) {
    val spaces = hiltViewModel<SpacesViewModel>()
    SearchScreen(
        query = key.query,
        scopeFolderId = key.folderId,
        scopeFolderName = key.folderName,
        onBack = { navigator.back() },
        onOpenViewer = { navigator.navigate(Route.Viewer(it)) },
        onOpenDocument = { navigator.navigate(Route.Document(it)) },
        onOpenFolder = { navigator.navigate(Route.Files(it)) },
        onOpenAlbum = { navigator.navigate(Route.Album(it)) },
        onOpenLocation = { location ->
            if (navigator.enterSpace(spaces, location.spaceId, from = key)) {
                navigator.navigate(Route.Files(location.folderId, location.itemId))
            }
        },
        onSwitchSpace = { spaceId -> navigator.enterSpace(spaces, spaceId, from = key) }
    )
}
