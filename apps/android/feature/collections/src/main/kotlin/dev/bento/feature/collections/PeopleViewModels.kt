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

    /** Opens the merge picker and loads the other people (named first, as the server lists them). */
    fun requestMerge(person: PersonResponse) {
        _dialog.value = PersonDialog.Merge(person, null)
        scope.launch {
            val others = try {
                people.list().items.filter { it.id != person.id }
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

    /** Names a group or renames a person; an empty name is refused before any call. */
    fun rename(person: PersonResponse, name: String) {
        val clean = name.trim()
        if (clean.isEmpty()) return
        if (clean == person.name) {
            _dialog.value = null
            return
        }
        busy {
            val named = people.rename(person.id, clean)
            _dialog.value = null
            onChanged(person.id, named)
            _notice.value = PeopleNotice(UiText(StringsR.string.people_named, listOf(named.name ?: clean)))
        }
    }

    /** Merges [PersonDialog.ConfirmMerge]; two named people can be pulled apart again. */
    fun confirmMerge() {
        val pending = _dialog.value as? PersonDialog.ConfirmMerge ?: return
        val (person, target) = pending
        busy {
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
    }

    fun setHidden(person: PersonResponse, hidden: Boolean) {
        busy {
            val changed = people.setHidden(person.id, hidden)
            onChanged(person.id, changed)
            if (hidden) {
                val name = person.name
                _notice.value = PeopleNotice(
                    if (name != null) {
                        UiText(StringsR.string.people_hidden, listOf(name))
                    } else {
                        UiText(StringsR.string.people_hidden_unnamed)
                    },
                    undo = { onChanged(person.id, people.setHidden(person.id, false)) }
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

/** Personas: the people and groups desktop found, with the analysis progress. */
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
    val manage = PersonActionsModel(people, viewModelScope)

    init {
        load()
        invalidations.topics.filter { Topic.PEOPLE in it }.onEach { load() }.launchIn(viewModelScope)
    }

    fun load() {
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
                    manage.show(PeopleNotice(UiText(StringsR.string.people_remove_none)))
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
                            StringsR.plurals.people_removed_unnamed,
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
