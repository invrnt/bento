package dev.bento.feature.spaces

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.res.stringResource
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import dagger.hilt.android.lifecycle.HiltViewModel
import dev.bento.data.CurrentSpace
import dev.bento.data.SpaceRef
import dev.bento.data.SpacesRepository
import dev.bento.data.SpacesState
import dev.bento.strings.R as StringsR
import javax.inject.Inject
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch

/** "Guardar en" of Compartir con Bento, which runs in its own activity. */
@HiltViewModel
class SpaceShareViewModel @Inject constructor(
    private val repository: SpacesRepository,
    private val current: CurrentSpace
) : ViewModel() {
    val visible: StateFlow<Boolean> = repository.visible
    val state: StateFlow<SpacesState> = repository.state

    /** What was picked here, else the space of the last share: named before the list answers. Saving remembers it. */
    var last: SpaceRef = current.shareSpace
        private set

    init {
        if (repository.visible.value) viewModelScope.launch { repository.refresh() }
    }

    fun pick(space: SpaceRef) {
        last = space
    }

    /** [spaceId] ended: a remembered one is not offered again. */
    fun gone(spaceId: String) {
        if (current.shareSpace.id == spaceId) current.shareSpace = SpaceRef.PERSONAL
    }
}

/**
 * The space a share is saved to. One that ended, or shared spaces that were turned off, bring it back to Mi espacio,
 * and it says so: that is the only way it ever changes by itself.
 */
@Composable
internal fun ShareDestination(
    visible: Boolean,
    state: SpacesState,
    last: SpaceRef,
    selected: String,
    onGone: (spaceId: String) -> Unit = {},
    onSelect: (SpaceRef) -> Unit
) {
    var lost by rememberSaveable { mutableStateOf<String?>(null) }
    val spaces = state.destinations()
    val listed = spaces.firstOrNull { it.id == selected }
    val chosen = listed ?: last.takeIf { it.id == selected } ?: SpaceRef(selected)
    val gone = !chosen.isPersonal && state != SpacesState.Unknown && listed == null
    val name = spaceTitle(chosen)
    LaunchedEffect(gone) {
        if (gone) {
            lost = name
            onGone(selected)
            onSelect(SpaceRef.PERSONAL)
        }
    }
    LaunchedEffect(listed) {
        // Renamed since the last share: the button says it too.
        if (listed != null && listed.id == last.id && listed != last) onSelect(listed)
    }
    val missing = lost
    if (!visible) return
    SpacePicker(
        label = stringResource(StringsR.string.spaces_share_label),
        description = stringResource(StringsR.string.spaces_share_change, name),
        value = name,
        current = chosen,
        spaces = spaces,
        note = when {
            !chosen.isPersonal -> stringResource(StringsR.string.spaces_share_visible, name)
            missing != null -> stringResource(StringsR.string.spaces_share_gone, missing)
            else -> null
        },
        warning = chosen.isPersonal && missing != null,
        onPick = {
            lost = null
            onSelect(it)
        }
    )
}
