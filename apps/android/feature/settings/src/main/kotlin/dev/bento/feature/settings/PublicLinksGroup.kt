package dev.bento.feature.settings

import android.content.ClipData
import android.content.ClipboardManager
import androidx.compose.foundation.layout.Row
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import dev.bento.api.generated.PublicLinkResponse
import dev.bento.data.PublicLinksRepository
import dev.bento.designsystem.component.BentoButton
import dev.bento.designsystem.component.BentoButtonSize
import dev.bento.designsystem.component.BentoButtonVariant
import dev.bento.designsystem.component.BentoIcon
import dev.bento.designsystem.component.BentoIconButton
import dev.bento.designsystem.component.ListRow
import dev.bento.designsystem.component.SettingsGroup
import dev.bento.designsystem.component.SettingsNote
import dev.bento.designsystem.format.publicLinkExpiry
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR
import kotlinx.coroutines.launch

/** General › Enlaces públicos: the live links this phone made, to copy again or delete before they expire. */
@Composable
internal fun PublicLinksGroup(links: List<PublicLinkResponse>, onDelete: suspend (String) -> Boolean) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var confirming by rememberSaveable { mutableStateOf<String?>(null) }
    var copied by rememberSaveable { mutableStateOf<String?>(null) }
    SettingsGroup(title = stringResource(StringsR.string.public_links_title)) {
        if (links.isEmpty()) {
            ListRow(
                stringResource(StringsR.string.public_links_empty),
                leading = { BentoIcon(BentoIcons.Link, null, tint = BentoTheme.colors.inkMuted) }
            )
        }
        links.forEach { link ->
            // Photos say their size; videos and albums say what they are.
            val label = stringResource(
                when {
                    link.kind == PublicLinksRepository.KIND_VIDEO -> StringsR.string.public_links_kind_video
                    link.kind == PublicLinksRepository.KIND_ALBUM -> StringsR.string.public_links_kind_album
                    link.quality == "original" -> StringsR.string.public_link_quality_original
                    else -> StringsR.string.public_link_quality_standard
                }
            )
            val icon = when (link.kind) {
                PublicLinksRepository.KIND_VIDEO -> BentoIcons.Video
                PublicLinksRepository.KIND_ALBUM -> BentoIcons.LayoutGrid
                else -> BentoIcons.Images
            }
            ListRow(
                link.filename,
                supporting = "$label · ${publicLinkExpiry(link.expiresAt, withMoment = false)}",
                leading = { BentoIcon(icon, null, tint = BentoTheme.colors.inkMuted) },
                trailing = {
                    if (confirming == link.id) {
                        BentoButton(
                            stringResource(StringsR.string.public_link_delete_confirm),
                            {
                                scope.launch {
                                    onDelete(link.id)
                                    confirming = null
                                }
                            },
                            variant = BentoButtonVariant.Danger,
                            size = BentoButtonSize.Small
                        )
                    } else {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            BentoIconButton(
                                if (copied == link.id) BentoIcons.Check else BentoIcons.Copy,
                                stringResource(StringsR.string.public_link_copy),
                                {
                                    val manager = context.getSystemService(ClipboardManager::class.java)
                                    val ok = runCatching {
                                        manager?.setPrimaryClip(ClipData.newPlainText("Bento", link.url))
                                    }.isSuccess
                                    if (ok) copied = link.id
                                }
                            )
                            BentoIconButton(
                                BentoIcons.Trash2,
                                stringResource(StringsR.string.public_link_delete),
                                { confirming = link.id }
                            )
                        }
                    }
                }
            )
        }
    }
    SettingsNote(stringResource(StringsR.string.public_links_body))
}
