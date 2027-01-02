package dev.bento.feature.collections

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import dev.bento.api.ApiException
import dev.bento.api.generated.PeopleSuggestionResponse
import dev.bento.api.generated.PersonResponse
import dev.bento.data.PeopleRepository
import dev.bento.data.isPet
import dev.bento.designsystem.component.BentoButton
import dev.bento.designsystem.component.BentoButtonVariant
import dev.bento.designsystem.format.formatCount
import dev.bento.designsystem.format.pluralCountResource
import dev.bento.designsystem.theme.BentoShapes
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.feature.photos.UiText
import dev.bento.strings.R as StringsR
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch

/** The question on screen and its place among the ones of this visit ("2 de 5"). */
data class PeopleQuestion(val suggestion: PeopleSuggestionResponse, val position: Int, val total: Int)

/** What the person can do with a question. */
class PeopleQuestionActions(
    /** Who it is, or null for "No" and "Ninguna". */
    val onAnswer: (PeopleSuggestionResponse, PersonResponse?) -> Unit = { _, _ -> },
    val onLater: (PeopleSuggestionResponse) -> Unit = {}
)

/**
 * "¿Es Luna?" (docs/design/pets.md "Questions"): one question at a time. An answer moves on at once and is taken back
 * if it could not be saved. What was answered or skipped is not asked again until the screen is opened again, whatever
 * the server says meanwhile. Everything runs on the main thread, in [scope].
 */
class PeopleQuestionsModel(
    private val people: PeopleRepository,
    private val scope: CoroutineScope,
    private val onNotice: (PeopleNotice) -> Unit
) {
    private var suggestions: List<PeopleSuggestionResponse> = emptyList()
    private val done = mutableSetOf<String>()
    private var loading: Job? = null
    private val _question = MutableStateFlow<PeopleQuestion?>(null)
    val question: StateFlow<PeopleQuestion?> = _question.asStateFlow()

    /** Reads the questions; without an answer from the server nothing new is shown, and nothing is said. */
    fun load() {
        loading?.cancel()
        loading = scope.launch {
            val found = try {
                people.suggestions()
            } catch (error: ApiException) {
                return@launch
            }
            // The one on screen stays: a question must not change under the finger.
            val order = suggestions.withIndex().associate { (index, known) -> known.id to index }
            suggestions = found.filter { it.candidates.isNotEmpty() }.sortedBy { order[it.id] ?: Int.MAX_VALUE }
            publish()
        }
    }

    /** "Sí, es {nombre}" with [same], "No" or "Ninguna" without. */
    fun answer(suggestion: PeopleSuggestionResponse, same: PersonResponse?) {
        if (!done.add(suggestion.id)) return
        publish()
        val asked = suggestion.candidates
        val different = if (same == null) asked.map { it.id } else emptyList()
        scope.launch {
            try {
                people.answerSuggestion(suggestion.faces, same?.id, different)
                onNotice(
                    PeopleNotice(answered(asked, same)) {
                        people.undoSuggestion(suggestion.faces, same?.let { listOf(it.id) } ?: different)
                        putBack(suggestion)
                    }
                )
            } catch (error: ApiException) {
                putBack(suggestion)
                onNotice(PeopleNotice(UiText(StringsR.string.common_error_generic)))
            }
        }
    }

    /** "Ahora no": until the screen is opened again. */
    fun later(suggestion: PeopleSuggestionResponse) {
        if (done.add(suggestion.id)) publish()
    }

    private fun putBack(suggestion: PeopleSuggestionResponse) {
        done -= suggestion.id
        suggestions = listOf(suggestion) + suggestions.filter { it.id != suggestion.id }
        publish()
    }

    private fun publish() {
        val pending = suggestions.filter { it.id !in done }
        _question.value = pending.firstOrNull()?.let { PeopleQuestion(it, done.size + 1, done.size + pending.size) }
    }

    private fun answered(asked: List<PersonResponse>, same: PersonResponse?): UiText {
        val names = (same?.let { listOf(it) } ?: asked).map { it.name.orEmpty() }
        return when {
            same != null -> UiText(StringsR.string.people_question_done_is, names)
            names.size > 1 -> UiText(StringsR.string.people_question_done_none, names.take(2))
            else -> UiText(StringsR.string.people_question_done_not, names)
        }
    }
}

/** The question card; the next question fades in over the one just answered. */
@Composable
internal fun PeopleQuestionCard(
    question: PeopleQuestion,
    actions: PeopleQuestionActions,
    modifier: Modifier = Modifier
) {
    val c = BentoTheme.colors
    val motion = BentoTheme.motion
    AnimatedContent(
        targetState = question,
        modifier = modifier
            .fillMaxWidth()
            .clip(BentoShapes.lg)
            .background(c.raised)
            .border(1.dp, c.line, BentoShapes.lg)
            .testTag(PeopleTestTags.Question),
        transitionSpec = { motion.fadeIn togetherWith motion.fadeOut },
        contentKey = { it.suggestion.id },
        label = "people-question"
    ) { shown ->
        Column(Modifier.fillMaxWidth().padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            QuestionHeader(shown)
            QuestionSamples(shown.suggestion)
            QuestionButtons(shown.suggestion, actions)
        }
    }
}

@Composable
private fun QuestionHeader(question: PeopleQuestion) {
    val c = BentoTheme.colors
    val suggestion = question.suggestion
    val only = suggestion.candidates.singleOrNull()
    Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        Column(Modifier.weight(1f)) {
            Text(
                if (only != null) {
                    stringResource(StringsR.string.people_question_is, only.name.orEmpty())
                } else {
                    stringResource(StringsR.string.people_question_who)
                },
                color = c.ink,
                style = BentoTheme.typography.sectionTitle,
                modifier = Modifier.semantics {
                    heading()
                    liveRegion = LiveRegionMode.Polite
                }
            )
            Text(
                pluralCountResource(StringsR.plurals.people_photos, suggestion.photoCount.toInt()),
                color = c.inkMuted,
                style = BentoTheme.typography.metadata
            )
        }
        if (question.total > 1) {
            val position = formatCount(question.position)
            val total = formatCount(question.total)
            val label = stringResource(StringsR.string.people_question_progress_label, position, total)
            Text(
                stringResource(StringsR.string.people_question_progress, position, total),
                color = c.inkMuted,
                style = BentoTheme.typography.metadata,
                modifier = Modifier.padding(top = 4.dp).semantics { contentDescription = label }
            )
        }
    }
}

/** Up to four crops of the group, decorative: the title asks and the line below it counts the photos. */
@Composable
private fun QuestionSamples(suggestion: PeopleSuggestionResponse) {
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        suggestion.samples.take(MAX_SAMPLES).forEach { sample ->
            FaceAvatar(
                sample,
                SAMPLE_SIZE,
                Modifier.weight(1f, fill = false).widthIn(max = SAMPLE_SIZE).aspectRatio(1f),
                pet = suggestion.isPet
            )
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun QuestionButtons(suggestion: PeopleSuggestionResponse, actions: PeopleQuestionActions) {
    val only = suggestion.candidates.singleOrNull()
    FlowRow(
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp)
    ) {
        if (only != null) {
            val name = only.name.orEmpty()
            val noLabel = stringResource(StringsR.string.people_question_no_label, name)
            BentoButton(
                stringResource(StringsR.string.people_question_yes, name),
                { actions.onAnswer(suggestion, only) },
                variant = BentoButtonVariant.Primary
            )
            BentoButton(
                stringResource(StringsR.string.people_question_no),
                { actions.onAnswer(suggestion, null) },
                Modifier.semantics { contentDescription = noLabel }
            )
        } else {
            suggestion.candidates.forEach { candidate ->
                BentoButton(candidate.name.orEmpty(), { actions.onAnswer(suggestion, candidate) })
            }
            BentoButton(
                stringResource(StringsR.string.people_question_none),
                { actions.onAnswer(suggestion, null) }
            )
        }
        BentoButton(
            stringResource(StringsR.string.people_question_later),
            { actions.onLater(suggestion) },
            variant = BentoButtonVariant.Ghost
        )
    }
}

private const val MAX_SAMPLES = 4
private val SAMPLE_SIZE = 96.dp
