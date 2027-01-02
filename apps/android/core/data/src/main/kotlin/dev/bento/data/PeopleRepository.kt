package dev.bento.data

import dev.bento.api.generated.BentoEndpoints
import dev.bento.api.generated.PeopleListResponse
import dev.bento.api.generated.PeopleSuggestionAnswerRequest
import dev.bento.api.generated.PeopleSuggestionResponse
import dev.bento.api.generated.PeopleSuggestionUndoRequest
import dev.bento.api.generated.PersonFacesRequest
import dev.bento.api.generated.PersonMergeRequest
import dev.bento.api.generated.PersonPatchRequest
import dev.bento.api.generated.PersonResponse
import dev.bento.api.generated.PhotoFaceResponse

/**
 * People (api/people-contract.md): the faces desktop found, grouped by person. The phone never analyzes photos; it
 * lists, names, merges, hides and corrects. People are of the personal library only. Pets (docs/design/pets.md) are
 * people whose `kind` is `cat` or `dog` ([isPet]) and go through the same calls.
 */
class PeopleRepository(private val api: BentoEndpoints, private val invalidations: Invalidations) {
    suspend fun list(includeHidden: Boolean = false): PeopleListResponse = api.listPeople(hidden = includeHidden)

    suspend fun person(id: String): PersonResponse = api.personDetail(id)

    /** Names a group (it becomes a person with a new id: use the answer's) or renames a person. */
    suspend fun rename(id: String, name: String): PersonResponse =
        api.updatePerson(id, PersonPatchRequest(name = name)).also { changed() }

    suspend fun setHidden(id: String, hidden: Boolean): PersonResponse =
        api.updatePerson(id, PersonPatchRequest(hidden = hidden)).also { changed() }

    suspend fun merge(id: String, into: String): PersonResponse =
        api.mergePerson(id, PersonMergeRequest(into = into)).also { changed() }

    suspend fun unmerge(id: String): PersonResponse = api.unmergePerson(id).also { changed() }

    /** The faces of the photo, with the person or group each is in. */
    suspend fun photoFaces(assetId: String): List<PhotoFaceResponse> = api.photoFaces(assetId).items

    /** The faces of person [id] in [assetIds], as `asset_id:idx` keys. */
    suspend fun facesOf(id: String, assetIds: List<String>): List<String> = assetIds.flatMap { assetId ->
        photoFaces(assetId).filter { it.personId == id }.map { faceKey(assetId, it.idx) }
    }

    /** "No es esta persona" for [faces]; undone with [restoreFaces]. */
    suspend fun removeFaces(id: String, faces: List<String>): PersonResponse =
        api.removeFaces(id, PersonFacesRequest(faces = faces)).also { changed() }

    suspend fun restoreFaces(id: String, faces: List<String>): PersonResponse =
        api.restoreFaces(id, PersonFacesRequest(faces = faces)).also { changed() }

    /** The unnamed groups that may be someone with a name, to ask about (only pets for now). */
    suspend fun suggestions(): List<PeopleSuggestionResponse> = api.peopleSuggestions().items

    /** Says that [faces] are the person [same], or (null) that they are none of [different]. */
    suspend fun answerSuggestion(faces: List<String>, same: String?, different: List<String> = emptyList()) {
        api.answerPeopleSuggestion(PeopleSuggestionAnswerRequest(different = different, faces = faces, same = same))
        changed()
    }

    /** Takes back an answer about [people] (the ones it named). */
    suspend fun undoSuggestion(faces: List<String>, people: List<String>) {
        api.undoPeopleSuggestion(PeopleSuggestionUndoRequest(faces = faces, people = people))
        changed()
    }

    private fun changed() = invalidations.invalidate(Topic.PEOPLE, Topic.TIMELINE_CONTENT)

    companion object {
        fun faceKey(assetId: String, idx: Long): String = "$assetId:$idx"
    }
}

/** A person and a pet never mix: not in a section, a merge or a list of choices. */
val PersonResponse.isPet: Boolean get() = isPetKind(kind)
val PhotoFaceResponse.isPet: Boolean get() = isPetKind(kind)
val PeopleSuggestionResponse.isPet: Boolean get() = isPetKind(kind)

private fun isPetKind(kind: String): Boolean = kind != "person"
