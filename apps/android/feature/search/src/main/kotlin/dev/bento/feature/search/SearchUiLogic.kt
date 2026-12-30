package dev.bento.feature.search

import dev.bento.api.generated.SearchItemResponse
import dev.bento.data.SpaceRef
import dev.bento.designsystem.component.FileKind
import dev.bento.feature.files.FileKinds
import dev.bento.feature.files.OpenKind
import dev.bento.strings.R as StringsR

/** Kinds offered as suggestion chips before typing. */
internal val SUGGESTED_KINDS =
    listOf(SearchKind.Photos, SearchKind.Videos, SearchKind.Pdf, SearchKind.Documents, SearchKind.Sheets)

internal fun kindLabelRes(kind: SearchKind): Int = when (kind) {
    SearchKind.Photos -> StringsR.string.search_kind_photos
    SearchKind.Videos -> StringsR.string.search_kind_videos
    SearchKind.Pdf -> StringsR.string.search_kind_pdf
    SearchKind.Documents -> StringsR.string.search_kind_documents
    SearchKind.Sheets -> StringsR.string.search_kind_sheets
    SearchKind.Folders -> StringsR.string.search_kind_folders
    SearchKind.Albums -> StringsR.string.search_kind_albums
}

internal fun originLabelRes(origin: OriginFilter): Int = when (origin) {
    OriginFilter.ThisPhone -> StringsR.string.search_origin_this_phone
    OriginFilter.OtherDevices -> StringsR.string.search_origin_other_devices
    OriginFilter.Telegram -> StringsR.string.search_origin_telegram
}

internal fun groupTitleRes(group: ResultGroup): Int = when (group) {
    ResultGroup.Photos -> StringsR.string.search_group_photos
    ResultGroup.Folders -> StringsR.string.search_group_folders
    ResultGroup.Files -> StringsR.string.search_group_files
    ResultGroup.Documents -> StringsR.string.search_group_documents
}

/** Content description of a photo strip hit ("Video: x" or "Foto: x"). */
internal fun photoHitLabelRes(item: SearchItemResponse): Int =
    if (item.type == "video") StringsR.string.search_result_video else StringsR.string.search_result_photo

internal fun resultKind(item: SearchItemResponse): FileKind = when (item.type) {
    "folder" -> FileKind.Folder
    "album" -> FileKind.Image
    else -> FileKinds.fileKind(null, item.title)
}

/** Supporting line of a result row: a fixed label for folders and albums, otherwise [resultSubtitle]. */
internal fun resultTypeLabelRes(item: SearchItemResponse): Int? = when (item.type) {
    "folder" -> StringsR.string.search_result_folder
    "album" -> StringsR.string.search_result_album
    else -> null
}

/** The backend subtitle, minus page numbers (shown as the reason) and the bare "OCR" marker. */
internal fun resultSubtitle(
    item: SearchItemResponse
): String? = item.subtitle?.takeUnless { isPage(item) || it == "OCR" }

/** The no-results state offers "search everywhere" only for a scoped search still narrowed to its folder. */
internal fun canSearchEverywhere(state: SearchState): Boolean = state.scope != null && state.filters.folder != null

/** Dispositivo rows: the active filter stays pickable even when the latest facet no longer lists it. */
internal fun deviceRows(devices: List<SearchDevice>, selected: SearchDevice?): List<SearchDevice> =
    if (selected != null && devices.none { it.id == selected.id }) listOf(selected) + devices else devices

/**
 * Copy of one match reason: [res] formatted with [page] and the query when set, or just the query when [quotesQuery].
 */
internal data class ReasonCopy(val res: Int, val page: Int? = null, val quotesQuery: Boolean = false)

// Exhaustive reason → copy table.
internal fun reasonCopy(reason: MatchReason, item: SearchItemResponse): ReasonCopy = when (reason) {
    MatchReason.ImageText -> imageTextCopy(item)

    MatchReason.DocumentText -> pageCopy(item)
        ?: ReasonCopy(StringsR.string.search_reason_document_text, quotesQuery = true)

    MatchReason.Name -> ReasonCopy(StringsR.string.search_reason_name)

    MatchReason.Folder -> ReasonCopy(StringsR.string.search_reason_folder_plain)

    MatchReason.DocumentType -> ReasonCopy(StringsR.string.search_reason_document_type)

    MatchReason.Date -> ReasonCopy(StringsR.string.search_reason_date)

    MatchReason.CaptureDate -> ReasonCopy(StringsR.string.search_reason_capture_date)

    MatchReason.Album -> ReasonCopy(StringsR.string.search_reason_album)

    MatchReason.Details -> ReasonCopy(StringsR.string.search_reason_details)

    MatchReason.Recent -> ReasonCopy(StringsR.string.search_reason_recent)

    MatchReason.Meaning -> ReasonCopy(StringsR.string.search_reason_meaning)

    MatchReason.Generic -> ReasonCopy(StringsR.string.search_reason_generic)
}

private fun pageCopy(item: SearchItemResponse): ReasonCopy? =
    pageOf(item)?.let { ReasonCopy(StringsR.string.search_reason_page_text, page = it, quotesQuery = true) }

private fun imageTextCopy(item: SearchItemResponse): ReasonCopy {
    val image = FileKinds.openKind(null, item.title) == OpenKind.Image || item.type == "ocr_block"
    val res = if (image) StringsR.string.search_reason_image_text else StringsR.string.search_reason_document_text
    return pageCopy(item) ?: ReasonCopy(res, quotesQuery = true)
}

/** Where a result lives in Archivos: the folder that holds it (null = root of its space) and the item to select. */
data class FileLocation(val folderId: String?, val itemId: String, val spaceId: String = SpaceRef.PERSONAL_ID)

/** A file's or folder's location for "Abrir ubicación"; null for albums, which live in no folder. */
fun fileLocation(item: SearchItemResponse): FileLocation? = when (item.type) {
    "album" -> null
    "folder" -> FileLocation(item.folderId, item.id, item.spaceId)
    else -> item.assetId?.let { FileLocation(item.folderId, it, item.spaceId) }
}

internal fun openLocationLabelRes(item: SearchItemResponse): Int = when (item.type) {
    "folder" -> StringsR.string.search_open_folder_location
    else -> StringsR.string.search_open_file_location
}
