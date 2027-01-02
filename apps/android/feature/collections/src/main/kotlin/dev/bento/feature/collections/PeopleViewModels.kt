package dev.bento.feature.collections

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import androidx.paging.PagingData
import androidx.paging.cachedIn
import coil3.ImageLoader
import dagger.assisted.Assisted
import dagger.assisted.AssistedFactory
import dagger.assisted.AssistedInject
import dagger.hilt.android.lifecycle.HiltViewModel
import dev.bento.api.ApiException
import dev.bento.api.generated.PeopleListResponse
import dev.bento.api.generated.PersonResponse
import dev.bento.data.Invalidations
import dev.bento.data.PeopleRepository
import dev.bento.data.TimelineEntry
import dev.bento.data.TimelineFilter
import dev.bento.data.TimelineRepository
import dev.bento.data.Topic
import dev.bento.data.isPet
import dev.bento.feature.photos.GridCell
import dev.bento.feature.photos.MediaActions
import dev.bento.feature.photos.UiText
import dev.bento.feature.photos.ViewerSessions
import dev.bento.feature.photos.toGridCells
import dev.bento.strings.R as StringsR
import javax.inject.Inject
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.filter
import kotlinx.coroutines.flow.flatMapLatest
import kotlinx.coroutines.flow.launchIn
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.onEach
import kotlinx.coroutines.launch

/** A snackbar line, with an undo when the change can be taken back. */
class PeopleNotice(val text: UiText, val undo: (suspend () -> Unit)? = null)

/** The sheets and confirmations of a person's actions. */
sealed interface PersonDialog {
    data class Name(val person: PersonResponse) : PersonDialog

    data class Merge(val person: PersonResponse, val others: List<PersonResponse>?) : PersonDialog

    data class ConfirmMerge(val person: PersonResponse, val target: PersonResponse) : PersonDialog

    /** [name] is already the name of [other], of the same side: are they the same? */
    data class SameName(val person: PersonResponse, val other: PersonResponse, val name: String) : PersonDialog
}

/**
 * Name, merge and hide (docs/design/people.md "Correcting"), shared by Personas and a person's page. [onChanged]
 * gets the id the action started from and the server's answer: naming a group gives it a new id.
 */
class PersonActionsModel(
    private val people: PeopleRepository,
    private val scope: CoroutineScope,
    private val onChanged: (previousId: String, person: PersonResponse) -> Unit = { _, _ -> }
) {
    private val _dialog = MutableStateFlow<PersonDialog?>(null)
    val dialog: StateFlow<PersonDialog?> = _dialog.asStateFlow()
    private val _busy = MutableStateFlow(false)
    val busy: StateFlow<Boolean> = _busy.asStateFlow()
    private val _notice = MutableStateFlow<PeopleNotice?>(null)
    val notice: StateFlow<PeopleNotice?> = _notice.asStateFlow()

    fun requestName(person: PersonResponse) {
        _dialog.value = PersonDialog.Name(person)
    }

    /** Opens the merge picker and loads the others of the same side (named first, as the server lists them). */
    fun requestMerge(person: PersonResponse) {
        _dialog.value = PersonDialog.Merge(person, null)
        scope.launch {
            val others = try {
                people.list().items.filter { it.id != person.id && it.isPet == person.isPet }
            } catch (error: ApiException) {
                emptyList()
            }
            if ((_dialog.value as? PersonDialog.Merge)?.person?.id == person.id) {
                _dialog.value = PersonDialog.Merge(person, others)
            }
        }
    }

    fun pickMergeTarget(person: PersonResponse, target: PersonResponse) {
        _dialog.value = PersonDialog.ConfirmMerge(person, target)
    }

    fun dismiss() {
        if (!_busy.value) _dialog.value = null
    }

    fun noticeShown() {
        _notice.value = null
    }

    fun show(notice: PeopleNotice) {
        _notice.value = notice
    }

    /**
     * Names a group or renames a person; an empty name is refused before any call. A name that another one of the same
     * side already has asks first whether they are the same ([PersonDialog.SameName]).
     */
    fun rename(person: PersonResponse, name: String) {
        val clean = name.trim()
        if (clean.isEmpty()) return
        if (clean == person.name) {
            _dialog.value = null
            return
        }
        busy {
            val other = people.list().items.firstOrNull {
                it.id != person.id && it.isPet == person.isPet && sameName(it.name, clean)
            }
            if (other != null) {
                _dialog.value = PersonDialog.SameName(person, other, clean)
            } else {
                saveName(person, clean)
            }
        }
    }

    /** "No, es otra": two can have the same name. */
    fun keepSameName() {
        val pending = _dialog.value as? PersonDialog.SameName ?: return
        busy { saveName(pending.person, pending.name) }
    }

    /** "Sí, unirlas": into the one that already had the name. */
    fun mergeSameName() {
        val pending = _dialog.value as? PersonDialog.SameName ?: return
        busy { merge(pending.person, pending.other) }
    }

    private suspend fun saveName(person: PersonResponse, name: String) {
        val named = people.rename(person.id, name)
        _dialog.value = null
        onChanged(person.id, named)
        _notice.value = PeopleNotice(UiText(StringsR.string.people_named, listOf(named.name ?: name)))
    }

    /** Merges [PersonDialog.ConfirmMerge]; two named people can be pulled apart again. */
    fun confirmMerge() {
        val pending = _dialog.value as? PersonDialog.ConfirmMerge ?: return
        busy { merge(pending.person, pending.target) }
    }

    private suspend fun merge(person: PersonResponse, target: PersonResponse) {
        val merged = people.merge(person.id, target.id)
        _dialog.value = null
        onChanged(person.id, merged)
        val undo: (suspend () -> Unit)? = if (person.named && target.named) {
            {
                val back = people.unmerge(person.id)
                onChanged(merged.id, merged)
                onChanged(person.id, back)
            }
        } else {
            null
        }
        _notice.value = PeopleNotice(UiText(StringsR.string.people_merged), undo)
    }

    /** Hides or shows. Hiding an unnamed pet is "No es una mascota". A group gets a new id when it is hidden. */
    fun setHidden(person: PersonResponse, hidden: Boolean) {
        busy {
            val changed = people.setHidden(person.id, hidden)
            _dialog.value = null
            onChanged(person.id, changed)
            if (hidden) {
                val name = person.name
                _notice.value = PeopleNotice(
                    if (name != null) {
                        UiText(StringsR.string.people_hidden, listOf(name))
                    } else {
                        UiText(
                            if (person.isPet) {
                                StringsR.string.people_pet_hidden
                            } else {
                                StringsR.string.people_hidden_unnamed
                            }
                        )
                    },
                    undo = { onChanged(changed.id, people.setHidden(changed.id, false)) }
                )
            }
        }
    }

    private fun busy(block: suspend () -> Unit) {
        if (_busy.value) return
        _busy.value = true
        scope.launch {
            try {
                block()
            } catch (error: ApiException) {
                _notice.value = PeopleNotice(UiText(StringsR.string.common_error_generic))
            } finally {
                _busy.value = false
            }
        }
    }
}

/** Personas y mascotas: who desktop found, what it asks about them and the analysis progress. */
@HiltViewModel
class PeopleViewModel @Inject constructor(
    private val people: PeopleRepository,
    invalidations: Invalidations,
    val imageLoader: ImageLoader
) : ViewModel() {
    private val _state = MutableStateFlow<Loadable<PeopleListResponse>>(Loadable.Loading)
    val state: StateFlow<Loadable<PeopleListResponse>> = _state.asStateFlow()
    private val _showHidden = MutableStateFlow(false)
    val showHidden: StateFlow<Boolean> = _showHidden.asStateFlow()
    private val _filter = MutableStateFlow(PeopleFilter.All)
    val filter: StateFlow<PeopleFilter> = _filter.asStateFlow()
    val manage = PersonActionsModel(people, viewModelScope)
    val questions = PeopleQuestionsModel(people, viewModelScope, manage::show)

    init {
        load()
        invalidations.topics.filter { Topic.PEOPLE in it }.onEach { load() }.launchIn(viewModelScope)
    }

    fun setFilter(filter: PeopleFilter) {
        _filter.value = filter
    }

    fun load() {
        questions.load()
        viewModelScope.launch {
            _state.value = try {
                Loadable.Ready(people.list(includeHidden = _showHidden.value))
            } catch (error: ApiException) {
                if (_state.value is Loadable.Ready) _state.value else Loadable.Failed
            }
        }
    }

    fun setShowHidden(show: Boolean) {
        _showHidden.value = show
        load()
    }
}

/**
 * A person's page: their photos through the timeline's `person:<id>` filter, the person's actions and "No es
 * {nombre}" for the selection. The id changes when a group is named or merged; the page follows it.
 */
@OptIn(ExperimentalCoroutinesApi::class)
@HiltViewModel(assistedFactory = PersonViewModel.Factory::class)
class PersonViewModel @AssistedInject constructor(
    @Assisted initialId: String,
    private val people: PeopleRepository,
    timeline: TimelineRepository,
    invalidations: Invalidations,
    val actions: MediaActions,
    val imageLoader: ImageLoader,
    val sessions: ViewerSessions
) : ViewModel() {
    @AssistedFactory
    interface Factory {
        fun create(personId: String): PersonViewModel
    }

    private val id = MutableStateFlow(initialId)
    val personId: StateFlow<String> = id.asStateFlow()
    private val _state = MutableStateFlow<Loadable<PersonResponse>>(Loadable.Loading)
    val state: StateFlow<Loadable<PersonResponse>> = _state.asStateFlow()

    /** The person no longer exists (merged elsewhere, or their photos deleted). */
    private val _gone = MutableStateFlow(false)
    val gone: StateFlow<Boolean> = _gone.asStateFlow()

    val manage = PersonActionsModel(people, viewModelScope) { previous, person -> changed(previous, person) }

    private val pages: Flow<PagingData<TimelineEntry>> =
        id.flatMapLatest { timeline.positionalTimeline(TimelineFilter.Person(it)) }.cachedIn(viewModelScope)
    val cells: Flow<PagingData<GridCell>> = pages.map { it.toGridCells(dayHeaders = true) }.cachedIn(viewModelScope)
    val monthCells: Flow<PagingData<GridCell>> = pages.map {
        it.toGridCells(dayHeaders = false)
    }.cachedIn(viewModelScope)

    init {
        actions.bind(viewModelScope)
        load()
        invalidations.topics.filter { Topic.PEOPLE in it }.onEach { load() }.launchIn(viewModelScope)
    }

    fun load() {
        val current = id.value
        viewModelScope.launch {
            try {
                val person = people.person(current)
                if (current == id.value) {
                    _state.value = Loadable.Ready(person)
                    _gone.value = false
                }
            } catch (error: ApiException) {
                if (current != id.value) return@launch
                if (error is ApiException.Http && error.status == HTTP_NOT_FOUND) {
                    _gone.value = true
                } else if (_state.value !is Loadable.Ready) {
                    _state.value = Loadable.Failed
                }
            }
        }
    }

    private fun changed(previous: String, person: PersonResponse) {
        if (previous != id.value) return
        id.value = person.id
        _state.value = Loadable.Ready(person)
        _gone.value = false
    }

    /** "No es {nombre}": takes this person's faces in [assetIds] off them, with an undo. */
    fun notThisPerson(assetIds: List<String>) {
        val person = (_state.value as? Loadable.Ready)?.value ?: return
        viewModelScope.launch {
            try {
                val faces = people.facesOf(person.id, assetIds)
                if (faces.isEmpty()) {
                    val none =
                        if (person.isPet) StringsR.string.people_pet_remove_none else StringsR.string.people_remove_none
                    manage.show(PeopleNotice(UiText(none)))
                    return@launch
                }
                val photos = faces.map { it.substringBeforeLast(':') }.distinct().size
                val result = people.removeFaces(person.id, faces)
                _state.value = Loadable.Ready(result)
                manage.show(
                    PeopleNotice(
                        person.name?.let { name ->
                            UiText(
                                StringsR.plurals.people_removed,
                                listOf(photos, name),
                                plural = true,
                                quantity = photos
                            )
                        } ?: UiText(
                            if (person.isPet) {
                                StringsR.plurals.people_pet_removed_unnamed
                            } else {
                                StringsR.plurals.people_removed_unnamed
                            },
                            listOf(photos),
                            plural = true,
                            quantity = photos
                        ),
                        undo = { _state.value = Loadable.Ready(people.restoreFaces(person.id, faces)) }
                    )
                )
            } catch (error: ApiException) {
                manage.show(PeopleNotice(UiText(StringsR.string.common_error_generic)))
            }
        }
    }

    private companion object {
        const val HTTP_NOT_FOUND = 404
    }
}
