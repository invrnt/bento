package dev.bento.designsystem.format

import android.icu.text.BreakIterator

private val WORD_SEPARATOR = Regex("\\s+")

/**
 * The initials shown in place of a person's photo: the first character of each of the first two words, upper-cased.
 * A "character" is what a person sees as one (a grapheme cluster), so accented letters, letters outside the Basic
 * Multilingual Plane ("𝓙uan") and emoji with skin tones or joiners ("👩‍💻") are never cut in half. [fallback] when
 * the name has no words. ICU's break iterator, not `java.text`'s: the JDK's only follows extended grapheme clusters
 * from Java 20 on.
 */
public fun initialsOf(name: String, fallback: String = "·"): String =
    name.trim()
        .split(WORD_SEPARATOR)
        .filter { it.isNotEmpty() }
        .take(2)
        .joinToString("") { word -> firstCharacter(word).uppercase() }
        .ifEmpty { fallback }

private fun firstCharacter(word: String): String {
    val characters = BreakIterator.getCharacterInstance()
    characters.setText(word)
    val end = characters.next()
    return if (end == BreakIterator.DONE) word else word.substring(0, end)
}
