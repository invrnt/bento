package dev.bento.feature.viewer

import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.bento.api.generated.AssetResponse
import dev.bento.feature.photos.MediaSheet

/** Which viewer-only sheet is open. */
internal sealed interface ViewerSheet {
    data object Info : ViewerSheet

    data object Rename : ViewerSheet

    data object Speed : ViewerSheet

    data object EditDate : ViewerSheet
}

/**
 * The viewer screen's UI state: chrome, open sheets, the offline notice, playback speed and the Motion Photo
 * toggle.
 */
@Stable
internal class ViewerScreenState(initialChrome: ViewerChrome) {
    var chrome by mutableStateOf(initialChrome)
        private set
    var mediaSheet by mutableStateOf<MediaSheet?>(null)
    var viewerSheet by mutableStateOf<ViewerSheet?>(if (initialChrome.infoOpen) ViewerSheet.Info else null)
    var offlineNotice by mutableStateOf(false)
    var speed by mutableFloatStateOf(1f)

    /** The photo open in the editor, which covers the viewer until it closes. */
    var editing by mutableStateOf<AssetResponse?>(null)

    // Motion Photo: the `Movimiento` toggle plays the clip looped; a long-press plays it while held.
    var motionOn by mutableStateOf(false)
    var motionHeld by mutableStateOf(false)

    fun dispatch(intent: ViewerIntent) {
        chrome = ViewerReducer.reduce(chrome, intent)
    }

    /** A new page settled: the chrome resets, and the offline notice and motion playback belong to the old page. */
    fun onPageSettled() {
        dispatch(ViewerIntent.PageChanged)
        offlineNotice = false
        motionOn = false
        motionHeld = false
    }

    /** Swipe up or `Detalles`: the info pane/sheet opens. */
    fun openInfo() {
        dispatch(ViewerIntent.SwipeUp)
        viewerSheet = ViewerSheet.Info
    }

    /** The info sheet closed by the user (dismiss), which also tells the chrome. */
    fun closeInfo() {
        viewerSheet = null
        dispatch(ViewerIntent.CloseInfo)
    }
}
