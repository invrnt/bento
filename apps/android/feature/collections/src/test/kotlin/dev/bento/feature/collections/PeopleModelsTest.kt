package dev.bento.feature.collections

import androidx.test.core.app.ApplicationProvider
import dev.bento.api.BentoJson
import dev.bento.api.generated.PeopleListResponse
import dev.bento.api.generated.PeopleSuggestionResponse
import dev.bento.api.generated.PeopleSuggestionsResponse
import dev.bento.api.generated.PersonResponse
import dev.bento.data.Invalidations
import dev.bento.data.PeopleRepository
import dev.bento.feature.photos.UiText
import dev.bento.feature.photos.fakeImageLoader
import dev.bento.strings.R as StringsR
import dev.bento.testing.FakeApiTransport
import dev.bento.testing.MainDispatcherRule
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

private const val ANSWER = "POST /api/people/suggestions/answer"
private const val UNDO = "POST /api/people/suggestions/undo"
private const val SUGGESTIONS = "GET /api/people/suggestions"

private fun json(person: PersonResponse) = BentoJson.encodeToString(PersonResponse.serializer(), person)

private fun FakeApiTransport.onList(vararg items: PersonResponse) = on("GET /api/people") {
    BentoJson.encodeToString(
        PeopleListResponse.serializer(),
        PeopleListResponse(items = items.toList(), status = PeopleSamples.status())
    )
}

private fun FakeApiTransport.onSuggestions(items: () -> List<PeopleSuggestionResponse>) = on(SUGGESTIONS) {
    BentoJson.encodeToString(PeopleSuggestionsResponse.serializer(), PeopleSuggestionsResponse(items = items()))
}

class PeopleSectionsTest {
    private val ana = PeopleSamples.person("person_ana", "Ana", 9)
    private val stranger = PeopleSamples.person("grp_1", null, 5)
    private val cat = PeopleSamples.person("grp_2", null, 7, kind = "cat")
    private val all = listOf(ana, PeopleSamples.luna, cat, stranger)

    @Test
    fun `sections are named people, pets and unnamed people`() {
        assertEquals(
            listOf(
                PeopleSection(PeopleSectionKind.People, listOf(ana)),
                PeopleSection(PeopleSectionKind.Pets, listOf(PeopleSamples.luna, cat)),
                PeopleSection(PeopleSectionKind.Unnamed, listOf(stranger))
            ),
            peopleSections(all, PeopleFilter.All)
        )
    }

    @Test
    fun `empty sections are left out and the filter keeps one side`() {
        assertEquals(listOf(PeopleSectionKind.Pets), peopleSections(all, PeopleFilter.Pets).map { it.kind })
        assertEquals(
            listOf(PeopleSectionKind.People, PeopleSectionKind.Unnamed),
            peopleSections(all, PeopleFilter.People).map { it.kind }
        )
        assertTrue(hasPeopleAndPets(all))
        assertFalse(hasPeopleAndPets(listOf(cat, PeopleSamples.luna)))
    }

    @Test
    fun `names are the same without case, accents or spare spaces`() {
        assertTrue(sameName("  LÚNA ", "luna"))
        assertTrue(sameName("Ana  María", "ana maria"))
        assertFalse(sameName("Luna", "Luna 2"))
        assertFalse(sameName(null, "Luna"))
    }
}

class PeopleQuestionsModelTest {
    private val transport = FakeApiTransport()
    private val people = PeopleRepository(transport.endpoints(), Invalidations())
    private val notices = mutableListOf<PeopleNotice>()
    private val first = PeopleSamples.suggestion("grp_1", PeopleSamples.luna)
    private val second = PeopleSamples.suggestion("grp_2", PeopleSamples.luna, PeopleSamples.sol)
    private var items = listOf(first, second)

    init {
        transport.onSuggestions { items }
        transport.on(ANSWER) { "null" }
        transport.on(UNDO) { "null" }
    }

    @Test
    fun `yes moves on before the server answers, and undo brings the question back`() = runTest {
        val model = PeopleQuestionsModel(people, this) { notices += it }
        model.load()
        advanceUntilIdle()
        assertEquals(PeopleQuestion(first, 1, 2), model.question.value)
        model.answer(first, PeopleSamples.luna)
        assertEquals(PeopleQuestion(second, 2, 2), model.question.value)
        assertEquals(0, transport.count(ANSWER))
        advanceUntilIdle()
        assertEquals(
            """{"different":[],"faces":["a_grp_1:1000","b_grp_1:1001"],"same":"person_luna"}""",
            transport.calls.last().body
        )
        assertEquals(UiText(StringsR.string.people_question_done_is, listOf("Luna")), notices.single().text)
        notices.single().undo!!()
        assertEquals(
            """{"faces":["a_grp_1:1000","b_grp_1:1001"],"people":["person_luna"]}""",
            transport.calls.last().body
        )
        assertEquals(PeopleQuestion(first, 1, 2), model.question.value)
    }

    @Test
    fun `neither says it is not any of the candidates`() = runTest {
        items = listOf(second)
        val model = PeopleQuestionsModel(people, this) { notices += it }
        model.load()
        advanceUntilIdle()
        model.answer(second, null)
        advanceUntilIdle()
        assertTrue(transport.calls.last().body.orEmpty().contains(""""different":["person_luna","person_sol"]"""))
        assertEquals(UiText(StringsR.string.people_question_done_none, listOf("Luna", "Sol")), notices.single().text)
        assertNull(model.question.value)
    }

    @Test
    fun `an answer that was not saved puts the question back`() = runTest {
        transport.fail(ANSWER, 503, "unavailable")
        val model = PeopleQuestionsModel(people, this) { notices += it }
        model.load()
        advanceUntilIdle()
        model.answer(first, null)
        assertEquals("grp_2", model.question.value?.suggestion?.id)
        advanceUntilIdle()
        assertEquals(PeopleQuestion(first, 1, 2), model.question.value)
        assertEquals(UiText(StringsR.string.common_error_generic), notices.single().text)
        assertNull(notices.single().undo)
    }

    @Test
    fun `skipped and answered questions are not asked again in this visit`() = runTest {
        val model = PeopleQuestionsModel(people, this) { notices += it }
        model.load()
        advanceUntilIdle()
        model.later(first)
        model.answer(second, PeopleSamples.sol)
        model.answer(second, PeopleSamples.luna)
        advanceUntilIdle()
        assertEquals(1, transport.count(ANSWER))
        model.load()
        advanceUntilIdle()
        assertNull(model.question.value)
    }

    @Test
    fun `new questions do not move the one on screen`() = runTest {
        val model = PeopleQuestionsModel(people, this) { notices += it }
        model.load()
        advanceUntilIdle()
        items = listOf(PeopleSamples.suggestion("grp_3", PeopleSamples.sol), second, first)
        model.load()
        advanceUntilIdle()
        assertEquals(PeopleQuestion(first, 1, 3), model.question.value)
    }

    @Test
    fun `nothing is shown or said when the questions cannot be read`() = runTest {
        transport.fail(SUGGESTIONS, 500, "internal")
        val model = PeopleQuestionsModel(people, this) { notices += it }
        model.load()
        advanceUntilIdle()
        assertNull(model.question.value)
        assertTrue(notices.isEmpty())
    }
}

class PersonActionsModelTest {
    private val transport = FakeApiTransport()
    private val people = PeopleRepository(transport.endpoints(), Invalidations())
    private val cat = PeopleSamples.person("grp_2", null, 7, kind = "cat")
    private val lunaPerson = PeopleSamples.person("person_moon", "Luna", 3)

    @Test
    fun `a name that another pet has asks before naming`() = runTest {
        transport.onList(lunaPerson, PeopleSamples.luna, cat)
        transport.on("POST /api/people/grp_2/merge") { json(PeopleSamples.luna) }
        val model = PersonActionsModel(people, this)
        model.requestName(cat)
        model.rename(cat, " lúna ")
        advanceUntilIdle()
        assertEquals(PersonDialog.SameName(cat, PeopleSamples.luna, "lúna"), model.dialog.value)
        model.mergeSameName()
        advanceUntilIdle()
        assertEquals("""{"into":"person_luna"}""", transport.calls.last().body)
        assertNull(model.dialog.value)
        assertEquals(UiText(StringsR.string.people_merged), model.notice.value?.text)
    }

    @Test
    fun `two can keep the same name`() = runTest {
        transport.onList(PeopleSamples.luna, cat)
        transport.on("PATCH /api/people/grp_2") { json(PeopleSamples.person("person_new", "Luna", 7, kind = "cat")) }
        val model = PersonActionsModel(people, this)
        model.rename(cat, "Luna")
        advanceUntilIdle()
        assertEquals(0, transport.count("PATCH /api/people/grp_2"))
        model.keepSameName()
        advanceUntilIdle()
        assertEquals(1, transport.count("PATCH /api/people/grp_2"))
        assertNull(model.dialog.value)
    }

    @Test
    fun `a person with the same name does not stop a pet from having it`() = runTest {
        transport.onList(lunaPerson, cat)
        transport.on("PATCH /api/people/grp_2") { json(PeopleSamples.person("person_new", "Luna", 7, kind = "cat")) }
        val changes = mutableListOf<Pair<String, String>>()
        val model = PersonActionsModel(people, this) { previous, person -> changes += previous to person.id }
        model.rename(cat, "Luna")
        advanceUntilIdle()
        assertEquals(listOf("grp_2" to "person_new"), changes)
    }

    @Test
    fun `the merge picker offers only the same side`() = runTest {
        transport.onList(lunaPerson, PeopleSamples.luna, PeopleSamples.sol, cat)
        val model = PersonActionsModel(people, this)
        model.requestMerge(cat)
        advanceUntilIdle()
        assertEquals(
            PersonDialog.Merge(cat, listOf(PeopleSamples.luna, PeopleSamples.sol)),
            model.dialog.value
        )
        model.requestMerge(lunaPerson)
        advanceUntilIdle()
        assertEquals(PersonDialog.Merge(lunaPerson, emptyList()), model.dialog.value)
    }

    @Test
    fun `not a pet hides the group, and undo shows it with its new id`() = runTest {
        val hidden = PeopleSamples.person("person_hidden", null, 7, hidden = true, kind = "cat")
        transport.on("PATCH /api/people/grp_2") { json(hidden) }
        transport.on("PATCH /api/people/person_hidden") { json(hidden.copy(hidden = false)) }
        val model = PersonActionsModel(people, this)
        model.requestName(cat)
        model.setHidden(cat, true)
        advanceUntilIdle()
        assertNull(model.dialog.value)
        val notice = model.notice.value
        assertEquals(UiText(StringsR.string.people_pet_hidden), notice?.text)
        notice?.undo!!()
        assertEquals("""{"hidden":false}""", transport.calls.last().body)
        assertEquals("/api/people/person_hidden", transport.calls.last().path)
    }
}

@RunWith(RobolectricTestRunner::class)
class PeopleViewModelTest {
    @get:Rule
    val main = MainDispatcherRule()

    private val transport = FakeApiTransport()
    private val invalidations = Invalidations()

    @Test
    fun `an answer refreshes the people and the questions`() = runTest(main.dispatcher) {
        val suggestion = PeopleSamples.suggestion("grp_1", PeopleSamples.luna)
        transport.onList(PeopleSamples.luna)
        transport.onSuggestions { listOf(suggestion) }
        transport.on(ANSWER) { "null" }
        val vm = PeopleViewModel(
            PeopleRepository(transport.endpoints(), invalidations),
            invalidations,
            fakeImageLoader(ApplicationProvider.getApplicationContext())
        )
        advanceUntilIdle()
        assertTrue(vm.state.value is Loadable.Ready)
        assertEquals(suggestion, vm.questions.question.value?.suggestion)
        vm.questions.answer(suggestion, PeopleSamples.luna)
        advanceUntilIdle()
        assertEquals(2, transport.count("GET /api/people"))
        assertEquals(2, transport.count(SUGGESTIONS))
        assertNull(vm.questions.question.value)
        assertNotNull(vm.manage.notice.value?.undo)
    }

    @Test
    fun `the people are shown even if the questions fail`() = runTest(main.dispatcher) {
        transport.onList(PeopleSamples.luna)
        transport.fail(SUGGESTIONS, 404, "not_found")
        val vm = PeopleViewModel(
            PeopleRepository(transport.endpoints(), invalidations),
            invalidations,
            fakeImageLoader(ApplicationProvider.getApplicationContext())
        )
        advanceUntilIdle()
        assertTrue(vm.state.value is Loadable.Ready)
        assertNull(vm.questions.question.value)
        assertNull(vm.manage.notice.value)
    }
}
