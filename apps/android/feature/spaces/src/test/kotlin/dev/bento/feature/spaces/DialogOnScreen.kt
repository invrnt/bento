package dev.bento.feature.spaces

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp

/** A question where its window would be, for screenshots. */
@Composable
internal fun DialogOnScreen(
    title: String,
    actions: @Composable () -> Unit,
    status: (@Composable () -> Unit)? = null,
    body: @Composable () -> Unit
) = Box(Modifier.fillMaxSize().padding(24.dp), contentAlignment = Alignment.Center) {
    SpaceDialogCard(title, actions, status, body)
}
