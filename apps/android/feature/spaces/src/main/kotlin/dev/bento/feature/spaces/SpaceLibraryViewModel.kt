package dev.bento.feature.spaces

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import dagger.hilt.android.lifecycle.HiltViewModel
import dev.bento.data.Invalidations
import dev.bento.data.SpaceRef
import dev.bento.data.SpacesRepository
import dev.bento.data.SpacesState
import dev.bento.feature.files.FilesPreferences
import dev.bento.feature.files.FilesRepository
import dev.bento.feature.files.FolderBrowser
import javax.inject.Inject
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/** What shared spaces add to the library's screens, for as long as the activity lives. Asks nothing by itself. */
@HiltViewModel
class SpaceLibraryViewModel @Inject constructor(
    repository: SpacesRepository,
    val transfers: SpaceTransfers,
    files: FilesRepository,
    preferences: FilesPreferences,
    invalidations: Invalidations
) : ViewModel() {
    val spaces: StateFlow<SpacesState> = repository.state
    val news = SpaceNews(repository, files::asset, invalidations, viewModelScope)
    val backup = SpaceBackupChoices(viewModelScope)
    val folders = FolderBrowser(files, preferences, viewModelScope, space = SpaceRef.PERSONAL)
    private val _picking = MutableStateFlow(false)

    /** The folder of the target is being chosen. */
    val picking: StateFlow<Boolean> = _picking.asStateFlow()
    private val _undoing = MutableStateFlow(false)

    /** "Deshacer movimientos…" is open. */
    val undoing: StateFlow<Boolean> = _undoing.asStateFlow()

    fun pickFolder() {
        val target = transfers.draft.value?.target ?: return
        folders.bind(target)
        folders.open(transfers.draft.value?.folder?.id)
        _picking.value = true
    }

    fun folderPicked() {
        _picking.value = false
    }

    fun showMoves(show: Boolean) {
        _undoing.value = show
        if (show) transfers.refresh()
    }

    override fun onCleared() = transfers.leave()
}
