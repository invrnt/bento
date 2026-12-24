package dev.bento.feature.spaces

import android.graphics.BitmapFactory
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.dp
import dev.bento.designsystem.theme.BentoShapes
import dev.bento.designsystem.theme.BentoTheme

/** A person's Telegram photo (a small JPEG), or the initial of their name. Decorative: the name is next to it. */
@Composable
internal fun PersonPhoto(name: String, photo: ByteArray?) {
    val image = remember(photo) {
        photo?.let { runCatching { BitmapFactory.decodeByteArray(it, 0, it.size) }.getOrNull() }?.asImageBitmap()
    }
    Box(
        Modifier.size(40.dp).clip(BentoShapes.full).background(BentoTheme.colors.subtle).clearAndSetSemantics {},
        contentAlignment = Alignment.Center
    ) {
        if (image != null) {
            Image(image, null, Modifier.fillMaxSize(), contentScale = ContentScale.Crop)
        } else {
            Text(initial(name), color = BentoTheme.colors.inkMuted, style = BentoTheme.typography.labelStrong)
        }
    }
}

/** First character of [name], whole when it is an emoji. */
internal fun initial(name: String): String {
    val text = name.trim()
    if (text.isEmpty()) return "·"
    return String(Character.toChars(text.codePointAt(0))).uppercase()
}
