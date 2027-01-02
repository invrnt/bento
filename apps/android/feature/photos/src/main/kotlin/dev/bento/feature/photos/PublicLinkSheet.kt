package dev.bento.feature.photos

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import dagger.hilt.android.lifecycle.HiltViewModel
import dev.bento.api.ApiException
import dev.bento.api.generated.AssetResponse
import dev.bento.api.generated.PublicLinkResponse
import dev.bento.data.PublicLinksRepository
import dev.bento.designsystem.component.BentoButton
import dev.bento.designsystem.component.BentoButtonVariant
import dev.bento.designsystem.component.BentoSheet
import dev.bento.designsystem.component.Callout
import dev.bento.designsystem.component.CalloutTone
import dev.bento.designsystem.component.LoadingState
import dev.bento.designsystem.component.SegmentOption
import dev.bento.designsystem.component.SegmentedButtons
import dev.bento.designsystem.component.Thumbnail
import dev.bento.designsystem.component.rememberBentoSheetState
import dev.bento.designsystem.format.publicLinkExpiry
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoShapes
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR
import java.time.Instant
import java.util.Locale
import javax.inject.Inject
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

/** What a link shares: one photo or video, or a whole album. */
sealed interface PublicLinkTarget {
    val key: String

    data class Item(val asset: AssetResponse) : PublicLinkTarget {
        override val key: String get() = asset.id
    }

    data class Album(
        val albumId: String,
        val title: String,
        val assetIds: List<String>,
        val coverAssetId: String?
    ) : PublicLinkTarget {
        override val key: String get() = "album:$albumId"
    }
}

/** What the sheet shows: looking for a live link, choosing, or the link itself. */
data class PublicLinkUi(
    val loading: Boolean = true,
    val link: PublicLinkResponse? = null,
    val busy: Boolean = false,
    val deleting: Boolean = false,
    val deleted: Boolean = false,
    val error: Int? = null
)

@HiltViewModel
class PublicLinkViewModel @Inject constructor(private val links: PublicLinksRepository) : ViewModel() {
    private val _state = MutableStateFlow(PublicLinkUi())
    val state: StateFlow<PublicLinkUi> = _state.asStateFlow()
    private var target: PublicLinkTarget? = null

    fun load(target: PublicLinkTarget) {
        if (this.target?.key == target.key) return
        this.target = target
        _state.value = PublicLinkUi()
        viewModelScope.launch {
            val live = runCatching {
                when (target) {
                    is PublicLinkTarget.Item -> links.list(assetId = target.asset.id)
                    is PublicLinkTarget.Album -> links.list(albumId = target.albumId)
                }.items.firstOrNull()
            }.getOrNull()
            _state.update { it.copy(loading = false, link = live) }
        }
    }

    fun create(original: Boolean, days: Int, english: Boolean) {
        val target = target ?: return
        _state.update { it.copy(busy = true, error = null) }
        viewModelScope.launch {
            _state.value = try {
                val made = when (target) {
                    is PublicLinkTarget.Item -> links.create(target.asset.id, original, days, english)

                    is PublicLinkTarget.Album ->
                        links.createAlbum(target.albumId, target.title, target.assetIds, days, english)
                }
                _state.value.copy(busy = false, link = made)
            } catch (error: ApiException) {
                _state.value.copy(busy = false, error = createError(error))
            }
        }
    }

    fun delete() {
        val link = _state.value.link ?: return
        _state.update { it.copy(deleting = true, error = null) }
        viewModelScope.launch {
            _state.value = try {
                links.delete(link.id)
                _state.value.copy(deleting = false, deleted = true)
            } catch (error: ApiException) {
                _state.value.copy(deleting = false, error = StringsR.string.public_link_error_delete)
            }
        }
    }

    companion object {
        fun createError(error: ApiException): Int = when ((error as? ApiException.Http)?.code) {
            "public_link_daily_limit" -> StringsR.string.public_link_error_daily_limit

            "public_link_storage_full" -> StringsR.string.public_link_error_storage_full

            "public_link_too_large" -> StringsR.string.public_link_error_too_large

            "public_link_too_many_items" -> StringsR.string.public_link_error_too_many_items

            "public_link_video_too_long" -> StringsR.string.public_link_error_video_too_long

            "public_link_video_unsupported" -> StringsR.string.public_link_error_video_unsupported

            "public_link_photos_only", "public_link_original_unsupported" ->
                StringsR.string.public_link_error_unsupported

            "public_link_unavailable" -> StringsR.string.public_link_error_unavailable

            null -> StringsR.string.public_link_error_unavailable

            else -> StringsR.string.public_link_error_generic
        }
    }
}

private const val COVER_PX = 168

object PublicLinkTestTags {
    const val Create = "public-link-create"
    const val Url = "public-link-url"
    const val Share = "public-link-share"
    const val Delete = "public-link-delete"
}

/** "Crear enlace público…": pick size and expiry, then share or copy the link; opens on the live one if any. */
@Composable
fun PublicLinkSheet(asset: AssetResponse, onDeleted: () -> Unit, onDismiss: () -> Unit) =
    PublicLinkSheet(PublicLinkTarget.Item(asset), onDeleted, onDismiss)

/** The same sheet for a photo, a video or a whole album. */
@Composable
fun PublicLinkSheet(target: PublicLinkTarget, onDeleted: () -> Unit, onDismiss: () -> Unit) {
    val vm: PublicLinkViewModel = hiltViewModel(key = "public-link-sheet")
    LaunchedEffect(target.key) { vm.load(target) }
    val state by vm.state.collectAsStateWithLifecycle()
    val context = LocalContext.current
    val shareTitle = stringResource(StringsR.string.public_link_share_title)
    LaunchedEffect(state.deleted) {
        if (state.deleted) {
            onDeleted()
            onDismiss()
        }
    }
    PublicLinkSheetContent(
        target = target,
        state = state,
        onCreate = { original, days ->
            vm.create(original, days, english = Locale.getDefault().language == "en")
        },
        onShare = { url ->
            val send = Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, url)
            runCatching { context.startActivity(Intent.createChooser(send, shareTitle)) }
        },
        onCopy = { url -> copyLink(context, url) },
        onDelete = vm::delete,
        onDismiss = onDismiss
    )
}

private fun copyLink(context: Context, url: String): Boolean {
    val manager = context.getSystemService(ClipboardManager::class.java) ?: return false
    return runCatching { manager.setPrimaryClip(ClipData.newPlainText("Bento", url)) }.isSuccess
}

@Composable
fun PublicLinkSheetContent(
    asset: AssetResponse,
    state: PublicLinkUi,
    onCreate: (original: Boolean, days: Int) -> Unit,
    onShare: (String) -> Unit,
    onCopy: (String) -> Boolean,
    onDelete: () -> Unit,
    onDismiss: () -> Unit,
    now: Instant = Instant.now()
) = PublicLinkSheetContent(PublicLinkTarget.Item(asset), state, onCreate, onShare, onCopy, onDelete, onDismiss, now)

/** What kind of thing the sheet shares, for its copy. */
private enum class LinkKind { Photo, Video, Album }

private fun PublicLinkTarget.kind(): LinkKind = when (this) {
    is PublicLinkTarget.Album -> LinkKind.Album
    is PublicLinkTarget.Item -> if (MediaFormat.isVideo(asset)) LinkKind.Video else LinkKind.Photo
}

@Composable
fun PublicLinkSheetContent(
    target: PublicLinkTarget,
    state: PublicLinkUi,
    onCreate: (original: Boolean, days: Int) -> Unit,
    onShare: (String) -> Unit,
    onCopy: (String) -> Boolean,
    onDelete: () -> Unit,
    onDismiss: () -> Unit,
    now: Instant = Instant.now()
) {
    val c = BentoTheme.colors
    // A short form whose action sits at the bottom: open at full height so "Crear enlace" is in view.
    val sheetState = rememberBentoSheetState()
    LaunchedEffect(sheetState) { sheetState.expand() }
    BentoSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
        title = stringResource(StringsR.string.public_link_title)
    ) {
        Row(
            Modifier.fillMaxWidth().padding(vertical = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp)
        ) {
            val coverId = when (target) {
                is PublicLinkTarget.Item -> target.asset.id
                is PublicLinkTarget.Album -> target.coverAssetId
            }
            Thumbnail(
                painter = coverId?.let { rememberCoverPainter(it, COVER_PX) },
                contentDescription = null,
                modifier = Modifier.size(56.dp).clip(BentoShapes.md)
            )
            Column(Modifier.weight(1f)) {
                Text(
                    when (target) {
                        is PublicLinkTarget.Item -> target.asset.filename
                        is PublicLinkTarget.Album -> target.title
                    },
                    color = c.ink,
                    style = BentoTheme.typography.bodyStrong,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
                val link = state.link
                if (link != null) {
                    Text(
                        publicLinkExpiry(link.expiresAt, now),
                        color = c.inkMuted,
                        style = BentoTheme.typography.caption
                    )
                } else if (target is PublicLinkTarget.Album) {
                    Text(
                        pluralStringResource(
                            StringsR.plurals.public_link_count_items,
                            target.assetIds.size,
                            target.assetIds.size
                        ),
                        color = c.inkMuted,
                        style = BentoTheme.typography.caption
                    )
                }
            }
        }
        when {
            state.loading -> LoadingState(Modifier.fillMaxWidth().padding(24.dp))
            state.link != null -> ReadyBody(target.kind(), state, state.link, onShare, onCopy, onDelete)
            else -> SetupBody(target, state, onCreate)
        }
        state.error?.let {
            Callout(
                tone = CalloutTone.Danger,
                body = stringResource(it),
                modifier = Modifier.fillMaxWidth().padding(top = 8.dp)
            )
        }
    }
}

@Composable
private fun SetupBody(target: PublicLinkTarget, state: PublicLinkUi, onCreate: (Boolean, Int) -> Unit) {
    val c = BentoTheme.colors
    val kind = target.kind()
    val asset = (target as? PublicLinkTarget.Item)?.asset
    val showable = kind == LinkKind.Photo && asset?.mimeType?.lowercase() in PublicLinksRepository.SHOWABLE_TYPES
    val tooMany = target is PublicLinkTarget.Album && target.assetIds.size > PublicLinksRepository.MAX_ALBUM_ITEMS
    var original by rememberSaveable { mutableStateOf(false) }
    var days by rememberSaveable { mutableStateOf(7) }
    Column(Modifier.fillMaxWidth().padding(top = 8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        if (kind != LinkKind.Photo) {
            // Videos and albums have no size choice: photos go in standard size and videos in 720p.
            Text(
                stringResource(
                    if (kind == LinkKind.Video) {
                        StringsR.string.public_link_video_hint
                    } else {
                        StringsR.string.public_link_album_hint
                    }
                ),
                color = c.inkMuted,
                style = BentoTheme.typography.caption
            )
        } else {
            QualityChoice(showable, original) { original = it }
        }
        Label(stringResource(StringsR.string.public_link_ttl_label), Modifier.padding(top = 8.dp))
        SegmentedButtons(
            options = listOf(
                SegmentOption(1, stringResource(StringsR.string.public_link_ttl_1)),
                SegmentOption(7, stringResource(StringsR.string.public_link_ttl_7))
            ),
            selected = days,
            onSelect = { days = it },
            modifier = Modifier.fillMaxWidth()
        )
        Callout(
            tone = CalloutTone.Info,
            body = stringResource(
                when (kind) {
                    LinkKind.Photo -> StringsR.string.public_link_notice
                    LinkKind.Video -> StringsR.string.public_link_notice_video
                    LinkKind.Album -> StringsR.string.public_link_notice_album
                }
            ),
            icon = BentoIcons.ShieldCheck,
            modifier = Modifier.fillMaxWidth().padding(top = 8.dp)
        )
        if (tooMany) {
            Callout(
                tone = CalloutTone.Warning,
                body = stringResource(StringsR.string.public_link_error_too_many_items),
                modifier = Modifier.fillMaxWidth()
            )
        }
        BentoButton(
            stringResource(StringsR.string.public_link_create),
            { onCreate(showable && original, days) },
            variant = BentoButtonVariant.Primary,
            leadingIcon = BentoIcons.Link,
            enabled = !tooMany,
            loading = state.busy,
            loadingLabel = stringResource(
                when (kind) {
                    LinkKind.Photo -> StringsR.string.public_link_creating
                    LinkKind.Video -> StringsR.string.public_link_creating_video
                    LinkKind.Album -> StringsR.string.public_link_creating_album
                }
            ),
            modifier = Modifier.fillMaxWidth().padding(top = 8.dp).testTag(PublicLinkTestTags.Create)
        )
    }
}

@Composable
private fun QualityChoice(showable: Boolean, original: Boolean, onOriginal: (Boolean) -> Unit) {
    val c = BentoTheme.colors
    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Label(stringResource(StringsR.string.public_link_quality_label))
        if (showable) {
            SegmentedButtons(
                options = listOf(
                    SegmentOption(false, stringResource(StringsR.string.public_link_quality_standard)),
                    SegmentOption(true, stringResource(StringsR.string.public_link_quality_original))
                ),
                selected = original,
                onSelect = onOriginal,
                modifier = Modifier.fillMaxWidth()
            )
        }
        Text(
            stringResource(
                when {
                    !showable -> StringsR.string.public_link_quality_original_unsupported
                    original -> StringsR.string.public_link_quality_original_hint
                    else -> StringsR.string.public_link_quality_standard_hint
                }
            ),
            color = c.inkMuted,
            style = BentoTheme.typography.caption
        )
    }
}

@Composable
private fun ReadyBody(
    kind: LinkKind,
    state: PublicLinkUi,
    link: PublicLinkResponse,
    onShare: (String) -> Unit,
    onCopy: (String) -> Boolean,
    onDelete: () -> Unit
) {
    val c = BentoTheme.colors
    var copied by rememberSaveable(link.id) { mutableStateOf(false) }
    var confirming by rememberSaveable(link.id) { mutableStateOf(false) }
    Column(Modifier.fillMaxWidth().padding(top = 8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        SelectionContainer {
            Text(
                link.url,
                color = c.ink,
                style = BentoTheme.typography.mono.copy(fontSize = BentoTheme.typography.caption.fontSize),
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(BentoShapes.md)
                    .background(c.sunken)
                    .padding(horizontal = 12.dp, vertical = 10.dp)
                    .testTag(PublicLinkTestTags.Url)
            )
        }
        Text(
            stringResource(
                when (kind) {
                    LinkKind.Photo -> StringsR.string.public_link_ready_hint
                    LinkKind.Video -> StringsR.string.public_link_ready_hint_video
                    LinkKind.Album -> StringsR.string.public_link_ready_hint_album
                }
            ),
            color = c.inkMuted,
            style = BentoTheme.typography.caption
        )
        Row(Modifier.fillMaxWidth().padding(top = 8.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            BentoButton(
                stringResource(if (copied) StringsR.string.public_link_copied else StringsR.string.public_link_copy),
                { copied = onCopy(link.url) },
                leadingIcon = if (copied) BentoIcons.Check else BentoIcons.Copy,
                modifier = Modifier.weight(1f)
            )
            BentoButton(
                stringResource(StringsR.string.public_link_share),
                { onShare(link.url) },
                variant = BentoButtonVariant.Primary,
                leadingIcon = BentoIcons.Share2,
                modifier = Modifier.weight(1f).testTag(PublicLinkTestTags.Share)
            )
        }
        BentoButton(
            stringResource(
                if (confirming) StringsR.string.public_link_delete_confirm else StringsR.string.public_link_delete
            ),
            { if (confirming) onDelete() else confirming = true },
            variant = if (confirming) BentoButtonVariant.Danger else BentoButtonVariant.DangerGhost,
            leadingIcon = BentoIcons.Trash2,
            loading = state.deleting,
            modifier = Modifier.fillMaxWidth().testTag(PublicLinkTestTags.Delete)
        )
    }
}

@Composable
private fun Label(text: String, modifier: Modifier = Modifier) {
    Text(text, color = BentoTheme.colors.ink, style = BentoTheme.typography.bodyStrong, modifier = modifier)
}
