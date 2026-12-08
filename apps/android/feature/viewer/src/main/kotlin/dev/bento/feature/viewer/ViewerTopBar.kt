package dev.bento.feature.viewer

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import dev.bento.api.generated.AssetResponse
import dev.bento.designsystem.component.BentoFilterChip
import dev.bento.designsystem.component.BentoIconButton
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.feature.photos.MediaFormat
import dev.bento.strings.R as StringsR

/** The fading top chrome: back, date and file name, and the `Movimiento` toggle when [motion] is not null. */
@Composable
internal fun ViewerTopBar(
    visible: Boolean,
    asset: AssetResponse?,
    onBack: () -> Unit,
    motion: Boolean?,
    onMotion: (Boolean) -> Unit,
    modifier: Modifier = Modifier
) {
    AnimatedVisibility(
        visible,
        enter = BentoTheme.motion.fadeIn,
        exit = BentoTheme.motion.fadeOut,
        modifier = modifier
    ) {
        TopChrome(asset, onBack = onBack, motion = motion, onMotion = onMotion)
    }
}

@Composable
private fun TopChrome(asset: AssetResponse?, onBack: () -> Unit, motion: Boolean?, onMotion: (Boolean) -> Unit) {
    val c = BentoTheme.colors
    val locale = LocalConfiguration.current.locales[0]
    Row(
        Modifier
            .fillMaxWidth()
            .background(c.black.copy(alpha = 0.35f))
            .windowInsetsPadding(WindowInsets.statusBars)
            .heightIn(min = 56.dp)
            .padding(horizontal = 4.dp)
            .testTag(ViewerTestTags.Chrome),
        verticalAlignment = Alignment.CenterVertically
    ) {
        BentoIconButton(BentoIcons.ArrowLeft, stringResource(StringsR.string.viewer_close), onBack, tint = c.white)
        if (asset != null) {
            Column(Modifier.padding(start = 4.dp).weight(1f)) {
                Text(
                    MediaFormat.longDate(MediaFormat.dayOf(asset), locale),
                    color = c.white,
                    style = BentoTheme.typography.labelStrong
                )
                Text(
                    asset.filename,
                    color = c.white.copy(alpha = 0.8f),
                    style = BentoTheme.typography.metadata,
                    maxLines = 1
                )
            }
        }
        if (motion != null) {
            // A checkbox-role toggle: TalkBack reads "Movimiento, casilla, marcada/no marcada".
            BentoFilterChip(
                stringResource(StringsR.string.viewer_motion),
                selected = motion,
                onSelectedChange = onMotion,
                leadingIcon = BentoIcons.Film,
                modifier = Modifier.padding(end = 8.dp).testTag(ViewerTestTags.MotionToggle)
            )
        }
    }
}
