package dev.bento.feature.pairing

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.sizeIn
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.InputTransformation
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.bento.api.generated.PairingVaultResponse
import dev.bento.designsystem.component.BentoIcon
import dev.bento.designsystem.component.ProgressRing
import dev.bento.designsystem.component.SasEmojiRow
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoShapes
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR
import dev.bento.trust.TrustDates

/** The four SAS emojis; TalkBack reads one sentence with every emoji (the system speaks their names). */
@Composable
fun PairingSas(emojis: List<String>, modifier: Modifier = Modifier) {
    SasEmojiRow(emojis, modifier.padding(vertical = 8.dp))
}

/** The two-digit number a new device shows, big, for the person to type on their other device. */
@Composable
fun PairingNumber(number: Long, modifier: Modifier = Modifier) {
    val label = stringResource(StringsR.string.pairing_number_label, number.toString())
    Box(modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
        NumberTile(
            number,
            Modifier.semantics { contentDescription = label }.testTag("pairing-number")
        )
    }
}

/**
 * The new device's number, typed: guessing it blind works once in ninety, where picking among a few would not.
 * Digits only, two at most; [onSubmit] (the keyboard's Done) only with both.
 */
@Composable
fun PairingNumberEntry(
    state: TextFieldState,
    enabled: Boolean,
    onSubmit: () -> Unit,
    modifier: Modifier = Modifier
) {
    val c = BentoTheme.colors
    val label = stringResource(StringsR.string.pairing_host_number_field)
    val focus = remember { FocusRequester() }
    LaunchedEffect(Unit) { focus.requestFocus() }
    Box(modifier.fillMaxWidth().padding(vertical = 8.dp), contentAlignment = Alignment.Center) {
        BasicTextField(
            state = state,
            modifier = Modifier
                .focusRequester(focus)
                .semantics { contentDescription = label }
                .testTag("pairing-number-entry"),
            enabled = enabled,
            inputTransformation = TwoDigits,
            textStyle = BentoTheme.typography.monoLarge.copy(
                color = c.ink,
                fontSize = 52.sp,
                fontWeight = FontWeight.SemiBold,
                fontFeatureSettings = "tnum",
                textAlign = TextAlign.Center
            ),
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.NumberPassword, imeAction = ImeAction.Done),
            onKeyboardAction = { if (state.text.length == 2) onSubmit() },
            lineLimits = TextFieldLineLimits.SingleLine,
            cursorBrush = SolidColor(c.accent),
            decorator = { field ->
                Box(
                    Modifier
                        .clip(BentoShapes.xl)
                        .background(c.subtle)
                        .border(1.dp, c.line, BentoShapes.xl)
                        .width(128.dp)
                        .sizeIn(minHeight = 96.dp)
                        .padding(horizontal = 16.dp),
                    contentAlignment = Alignment.Center
                ) { field() }
            }
        )
    }
}

private val TwoDigits = InputTransformation {
    val digits = asCharSequence().filter(Char::isDigit).take(2).toString()
    if (digits != asCharSequence().toString()) replace(0, length, digits)
}

@Composable
private fun NumberTile(number: Long, modifier: Modifier = Modifier) {
    val c = BentoTheme.colors
    Box(
        modifier
            .clip(BentoShapes.xl)
            .background(c.subtle)
            .border(1.dp, c.line, BentoShapes.xl)
            .sizeIn(minWidth = 128.dp, minHeight = 96.dp)
            .padding(horizontal = 16.dp),
        contentAlignment = Alignment.Center
    ) {
        Text(
            number.toString(),
            color = c.ink,
            style = BentoTheme.typography.monoLarge.copy(
                fontSize = 52.sp,
                fontWeight = FontWeight.SemiBold,
                fontFeatureSettings = "tnum"
            ),
            modifier = Modifier.clearAndSetSemantics {}
        )
    }
}

/** A polite live status line with a small ring ("Esperando la confirmación…"). */
@Composable
fun StatusLine(text: String, modifier: Modifier = Modifier) {
    Row(
        modifier.fillMaxWidth().semantics(mergeDescendants = true) { liveRegion = LiveRegionMode.Polite },
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp, Alignment.CenterHorizontally)
    ) {
        ProgressRing(progress = null, size = 18.dp)
        Text(text, color = BentoTheme.colors.inkMuted, style = BentoTheme.typography.label)
    }
}

/** What a Sync-channel guest shows next to the emojis: the cloud's creation date and the host's device count. */
@Composable
fun VaultSummary(vault: PairingVaultResponse?, modifier: Modifier = Modifier) {
    if (vault == null) return
    val c = BentoTheme.colors
    val created = TrustDates.long(vault.createdAt)
    Column(
        modifier
            .fillMaxWidth()
            .clip(BentoShapes.lg)
            .background(c.subtle)
            .border(1.dp, c.line, BentoShapes.lg)
            .padding(16.dp)
            .semantics(mergeDescendants = true) {},
        verticalArrangement = Arrangement.spacedBy(6.dp)
    ) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            BentoIcon(BentoIcons.Cloud, contentDescription = null, tint = c.accentInk)
            Text(
                stringResource(StringsR.string.pairing_vault_label),
                color = c.ink,
                style = BentoTheme.typography.labelStrong
            )
        }
        if (created !=
            null
        ) {
            Text(
                stringResource(StringsR.string.pairing_vault_created, created),
                color = c.inkMuted,
                style = BentoTheme.typography.body
            )
        }
        vault.devicesCount?.toInt()?.let { count ->
            Text(
                pluralStringResource(StringsR.plurals.pairing_vault_devices, count, count),
                color = c.inkMuted,
                style = BentoTheme.typography.body
            )
        }
    }
}
