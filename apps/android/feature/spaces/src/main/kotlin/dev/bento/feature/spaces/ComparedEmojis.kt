package dev.bento.feature.spaces

import javax.inject.Inject
import javax.inject.Singleton
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update

/**
 * What the person said about the emojis of each request, for every screen that shows it: "No coinciden" in Personas
 * counts in Solicitudes and in Invitar too. An answer belongs to one key, and it stays when that key changes, so the
 * request can say so. In memory only.
 */
@Singleton
class ComparedEmojis @Inject constructor() {
    private val _answers = MutableStateFlow<Map<RequestKey, Boolean>>(emptyMap())
    val answers: StateFlow<Map<RequestKey, Boolean>> = _answers.asStateFlow()

    fun answer(request: RequestKey, same: Boolean) = _answers.update { it + (request to same) }
}
