package dev.bento.feature.search

import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp
import dev.bento.designsystem.component.BentoIconButton
import dev.bento.designsystem.component.BentoTextField
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.strings.R as StringsR
import kotlinx.coroutines.flow.dropWhile

@Composable
internal fun SearchField(state: SearchState, actions: SearchActions, autoFocus: Boolean) {
    val field = rememberTextFieldState(state.query)
    val focus = remember { FocusRequester() }
    LaunchedEffect(Unit) { if (autoFocus) runCatching { focus.requestFocus() } }
    LaunchedEffect(field) {
        // Until something is written, an empty field must not erase the query Buscar was opened with.
        snapshotFlow { field.text.toString() }.dropWhile { it.isEmpty() }.collect(actions.onQuery)
    }
    LaunchedEffect(state.query) {
        if (field.text.toString() !=
            state.query
        ) {
            field.setTextAndPlaceCursorAtEnd(state.query)
        }
    }
    val label =
        state.scope?.let { stringResource(StringsR.string.search_field_scoped, it.name) }
            ?: stringResource(StringsR.string.search_field)
    Row(
        Modifier.fillMaxWidth().padding(start = 4.dp, end = 12.dp, top = 8.dp, bottom = 4.dp),
        verticalAlignment = Alignment.CenterVertically
    ) {
        BentoIconButton(BentoIcons.ArrowLeft, stringResource(StringsR.string.common_action_back), actions.onBack)
        BentoTextField(
            field,
            label,
            Modifier.weight(1f).focusRequester(focus),
            hideLabel = true,
            placeholder = label,
            leadingIcon = BentoIcons.Search,
            keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
            onKeyboardAction = { actions.onSubmit() },
            trailing = if (state.query.isNotEmpty()) {
                {
                    BentoIconButton(BentoIcons.X, stringResource(StringsR.string.search_clear), {
                        field.setTextAndPlaceCursorAtEnd("")
                    }, dense = true)
                }
            } else {
                null
            }
        )
    }
}
