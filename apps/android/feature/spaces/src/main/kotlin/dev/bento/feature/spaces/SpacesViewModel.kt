package dev.bento.feature.spaces

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import dagger.hilt.android.lifecycle.HiltViewModel
import dev.bento.data.CurrentSpace
import dev.bento.data.SpaceNotice
import dev.bento.data.SpaceRef
import dev.bento.data.SpacesRepository
import dev.bento.data.SpacesState
import dev.bento.data.attempt
import javax.inject.Inject
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch

/** The switcher: what the chip, its sheet, the banner of the space on screen and Ajustes › Espacios show. */
@HiltViewModel
class SpacesViewModel @Inject constructor(private val repository: SpacesRepository, current: CurrentSpace) :
    ViewModel() {
    val state: StateFlow<SpacesState> = repository.state
    val visible: StateFlow<Boolean> = repository.visible
    val notice: StateFlow<SpaceNotice?> = repository.notice
    val current: StateFlow<SpaceRef> = current.space

    fun refresh() {
        viewModelScope.launch { repository.refresh() }
    }

    fun select(spaceId: String): Boolean = repository.select(spaceId)

    /** [select] for a space that may have arrived after the list was read; [onOpened] runs once it is on screen. */
    fun open(spaceId: String, onOpened: () -> Unit) {
        viewModelScope.launch { if (repository.open(spaceId)) onOpened() }
    }

    fun retry() = repository.retryCurrent()

    fun noticeShown() = repository.noticeShown()

    /** `Entendido` on a space that ended. If it fails the row stays and can be tried again. */
    fun dismiss(spaceId: String) {
        viewModelScope.launch { attempt { repository.dismiss(spaceId) } }
    }
}
