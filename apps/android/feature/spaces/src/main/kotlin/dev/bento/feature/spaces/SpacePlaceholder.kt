package dev.bento.feature.spaces

import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import dev.bento.designsystem.component.EmptyState
import dev.bento.designsystem.component.SettingsPage
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.strings.R as StringsR

/** Stand-in of a screen the next wave writes: its title, a way back and a plain sentence. */
@Composable
internal fun SpacePlaceholder(title: String, onBack: () -> Unit, modifier: Modifier = Modifier) {
    SettingsPage(title, onBack, modifier) {
        EmptyState(
            title = title,
            body = stringResource(StringsR.string.spaces_screen_pending),
            icon = BentoIcons.Users,
            modifier = Modifier.fillMaxWidth().padding(16.dp)
        )
    }
}
