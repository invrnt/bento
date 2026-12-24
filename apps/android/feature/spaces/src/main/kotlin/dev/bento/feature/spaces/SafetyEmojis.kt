package dev.bento.feature.spaces

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.bento.designsystem.theme.BentoShapes
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR

/**
 * The ten emojis two people compare, in rows of five. TalkBack reads them as one group, by name and in order. They
 * stay on one line per row at any font size: the order is part of what is compared.
 */
@Composable
internal fun SafetyEmojis(emojis: List<String>, modifier: Modifier = Modifier) {
    val names = emojis.map { safetyEmojiName(it) }.joinToString(", ")
    val label = stringResource(StringsR.string.spaces_safety_label, names)
    val size = (EMOJI_DP / LocalDensity.current.fontScale).sp
    Column(
        modifier
            .fillMaxWidth()
            .background(BentoTheme.colors.subtle, BentoShapes.lg)
            .padding(vertical = 12.dp, horizontal = 8.dp)
            .clearAndSetSemantics { contentDescription = label },
        verticalArrangement = Arrangement.spacedBy(8.dp)
    ) {
        emojis.chunked(PER_ROW).forEach { row ->
            Row(Modifier.fillMaxWidth()) {
                row.forEach { emoji ->
                    Box(Modifier.weight(1f), contentAlignment = Alignment.Center) {
                        Text(emoji, fontSize = size, lineHeight = size * LINE)
                    }
                }
            }
        }
    }
}

/** "Pulpo"; the emoji itself when a newer engine sends one this version does not know. */
@Composable
internal fun safetyEmojiName(emoji: String): String =
    safetyEmojiNames[emoji.replace("\uFE0F", "")]?.let { stringResource(it) } ?: emoji

private const val PER_ROW = 5
private const val EMOJI_DP = 32
private const val LINE = 1.3f

/** The 64 emojis of `SAS_EMOJIS` in the engine, in its order, with the name people say aloud. */
internal val safetyEmojiNames: Map<String, Int> = mapOf(
    "🐶" to StringsR.string.spaces_safety_dog,
    "🐱" to StringsR.string.spaces_safety_cat,
    "🦁" to StringsR.string.spaces_safety_lion,
    "🐴" to StringsR.string.spaces_safety_horse,
    "🦄" to StringsR.string.spaces_safety_unicorn,
    "🐷" to StringsR.string.spaces_safety_pig,
    "🐘" to StringsR.string.spaces_safety_elephant,
    "🐰" to StringsR.string.spaces_safety_rabbit,
    "🐼" to StringsR.string.spaces_safety_panda,
    "🐓" to StringsR.string.spaces_safety_rooster,
    "🐧" to StringsR.string.spaces_safety_penguin,
    "🐢" to StringsR.string.spaces_safety_turtle,
    "🐟" to StringsR.string.spaces_safety_fish,
    "🐙" to StringsR.string.spaces_safety_octopus,
    "🦋" to StringsR.string.spaces_safety_butterfly,
    "🌷" to StringsR.string.spaces_safety_tulip,
    "🌳" to StringsR.string.spaces_safety_tree,
    "🌵" to StringsR.string.spaces_safety_cactus,
    "🍄" to StringsR.string.spaces_safety_mushroom,
    "🌍" to StringsR.string.spaces_safety_globe,
    "🌙" to StringsR.string.spaces_safety_moon,
    "🌈" to StringsR.string.spaces_safety_rainbow,
    "🔥" to StringsR.string.spaces_safety_fire,
    "🍌" to StringsR.string.spaces_safety_banana,
    "🍎" to StringsR.string.spaces_safety_apple,
    "🍓" to StringsR.string.spaces_safety_strawberry,
    "🌽" to StringsR.string.spaces_safety_corn,
    "🍕" to StringsR.string.spaces_safety_pizza,
    "🎂" to StringsR.string.spaces_safety_cake,
    "🍩" to StringsR.string.spaces_safety_doughnut,
    "🐝" to StringsR.string.spaces_safety_bee,
    "🤖" to StringsR.string.spaces_safety_robot,
    "🎩" to StringsR.string.spaces_safety_hat,
    "👓" to StringsR.string.spaces_safety_glasses,
    "🔧" to StringsR.string.spaces_safety_wrench,
    "🌻" to StringsR.string.spaces_safety_sunflower,
    "🐸" to StringsR.string.spaces_safety_frog,
    "🌂" to StringsR.string.spaces_safety_umbrella,
    "⌛" to StringsR.string.spaces_safety_hourglass,
    "⏰" to StringsR.string.spaces_safety_alarm,
    "🎁" to StringsR.string.spaces_safety_gift,
    "💡" to StringsR.string.spaces_safety_bulb,
    "📕" to StringsR.string.spaces_safety_book,
    "🍇" to StringsR.string.spaces_safety_grapes,
    "📎" to StringsR.string.spaces_safety_paperclip,
    "⭐" to StringsR.string.spaces_safety_star,
    "🔒" to StringsR.string.spaces_safety_lock,
    "🔑" to StringsR.string.spaces_safety_key,
    "🔨" to StringsR.string.spaces_safety_hammer,
    "📞" to StringsR.string.spaces_safety_phone,
    "⛵" to StringsR.string.spaces_safety_sailboat,
    "🚂" to StringsR.string.spaces_safety_train,
    "🚲" to StringsR.string.spaces_safety_bicycle,
    "🚗" to StringsR.string.spaces_safety_car,
    "🚀" to StringsR.string.spaces_safety_rocket,
    "🏆" to StringsR.string.spaces_safety_trophy,
    "⚽" to StringsR.string.spaces_safety_ball,
    "🎸" to StringsR.string.spaces_safety_guitar,
    "🎺" to StringsR.string.spaces_safety_trumpet,
    "🔔" to StringsR.string.spaces_safety_bell,
    "⚓" to StringsR.string.spaces_safety_anchor,
    "🎧" to StringsR.string.spaces_safety_headphones,
    "📁" to StringsR.string.spaces_safety_folder,
    "📌" to StringsR.string.spaces_safety_pin
)
