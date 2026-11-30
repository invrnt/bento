package dev.bento.feature.photos

import android.content.Context
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.datastore.preferences.core.booleanPreferencesKey
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.stringPreferencesKey
import androidx.datastore.preferences.preferencesDataStore
import dagger.hilt.android.qualifiers.ApplicationContext
import dev.bento.api.generated.PhotoMemoryResponse
import dev.bento.designsystem.component.BentoIconButton
import dev.bento.designsystem.component.Thumbnail
import dev.bento.designsystem.format.formatCount
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoShapes
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR
import java.time.LocalDate
import javax.inject.Inject
import javax.inject.Singleton
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.map

private val Context.memoriesPrefs by preferencesDataStore(name = "bento_memories")

/**
 * Recuerdos settings (D6), local to this phone: the off switch (Ajustes › Fotos wires [setEnabled]) and the day the
 * card was last dismissed (it comes back the next day with that day's memory).
 */
@Singleton
class MemoriesPreferences @Inject constructor(@ApplicationContext private val context: Context) {
    val enabled: Flow<Boolean> = context.memoriesPrefs.data.map { it[ENABLED] ?: true }

    /** Local date (`YYYY-MM-DD`) of the last dismiss, or null. */
    val dismissedDay: Flow<String?> = context.memoriesPrefs.data.map { it[DISMISSED_DAY] }

    suspend fun setEnabled(enabled: Boolean) {
        context.memoriesPrefs.edit { it[ENABLED] = enabled }
    }

    suspend fun dismiss(today: LocalDate) {
        context.memoriesPrefs.edit { it[DISMISSED_DAY] = today.toString() }
    }

    companion object {
        /** Preference keys (stable: the Ajustes switch and backups of DataStore read the same names). */
        val ENABLED = booleanPreferencesKey("memories_enabled")
        val DISMISSED_DAY = stringPreferencesKey("memories_dismissed_day")
    }
}

/** Pure choice of the one Recuerdos card (JVM tested). */
object Memories {
    /** The nearest year's memory (the API lists newest year first) unless off or dismissed today. */
    fun pick(items: List<PhotoMemoryResponse>, enabled: Boolean, dismissedDay: String?, today: LocalDate): PhotoMemoryResponse? =
        if (!enabled || dismissedDay == today.toString()) null else items.minByOrNull { it.yearsAgo }
}

object MemoryTestTags {
    const val Card = "photos:memory"
    const val Dismiss = "photos:memory-dismiss"
}

/**
 * Recuerdos (D6): one compact row at the top of the grid — a 40 dp rounded cover, "Hace 3 años · 12 fotos", and a
 * dismiss. Tapping jumps to that day in the timeline.
 */
@Composable
fun MemoryCard(memory: PhotoMemoryResponse, onOpen: () -> Unit, onDismiss: () -> Unit, modifier: Modifier = Modifier) {
    val c = BentoTheme.colors
    val years = memory.yearsAgo.toInt()
    val count = memory.count.toInt()
    val text = stringResource(
        StringsR.string.memories_card,
        androidx.compose.ui.res.pluralStringResource(StringsR.plurals.memories_card_years, years, years),
        androidx.compose.ui.res.pluralStringResource(StringsR.plurals.memories_card_count, count, formatCount(count))
    )
    val openLabel = stringResource(StringsR.string.memories_open)
    val sizePx = with(LocalDensity.current) { 40.dp.roundToPx() }
    Row(
        modifier
            .fillMaxWidth()
            .padding(horizontal = 12.dp, vertical = 6.dp)
            .clip(BentoShapes.lg)
            .background(c.raised)
            .heightIn(min = 56.dp)
            .testTag(MemoryTestTags.Card),
        verticalAlignment = Alignment.CenterVertically
    ) {
        Row(
            Modifier
                .weight(1f)
                .heightIn(min = 56.dp)
                .clickable(onClickLabel = openLabel, role = Role.Button, onClick = onOpen)
                .padding(start = 8.dp, top = 8.dp, bottom = 8.dp)
                .semantics(mergeDescendants = true) { contentDescription = text },
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp)
        ) {
            Thumbnail(
                painter = rememberCoverPainter(memory.coverAssetId, sizePx),
                contentDescription = null,
                modifier = Modifier.size(40.dp).clip(BentoShapes.md)
            )
            Text(
                text,
                color = c.ink,
                style = BentoTheme.typography.labelStrong.copy(fontFeatureSettings = "tnum"),
                maxLines = 2,
                overflow = TextOverflow.Ellipsis
            )
        }
        BentoIconButton(
            BentoIcons.X,
            stringResource(StringsR.string.memories_dismiss),
            onDismiss,
            dense = true,
            modifier = Modifier.testTag(MemoryTestTags.Dismiss)
        )
    }
}
