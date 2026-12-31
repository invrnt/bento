package dev.bento.designsystem

import dev.bento.designsystem.format.initialsOf
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** Robolectric for `android.icu` (ICU4J), which the phone's initials use. */
@RunWith(RobolectricTestRunner::class)
class InitialsTest {
    @Test
    fun takesTheFirstLetterOfTheFirstTwoWords() {
        assertEquals("AG", initialsOf("Ana García"))
        assertEquals("ÁÑ", initialsOf("  álvaro   ñúñez  pérez "))
        assertEquals("J", initialsOf("juan"))
    }

    @Test
    fun keepsWholeCharactersOutsideTheBasicPlane() {
        assertEquals("𝓙G", initialsOf("𝓙uan Grisales"))
        assertEquals("😀J", initialsOf("😀 Juan"))
    }

    @Test
    fun keepsEmojiSequencesAndCombiningMarksTogether() {
        assertEquals("👩‍💻", initialsOf("👩‍💻"))
        assertEquals("👍🏽", initialsOf("👍🏽"))
        assertEquals("🇨🇴J", initialsOf("🇨🇴 Juan"))
        assertEquals("E\u0301", initialsOf("e\u0301lia"))
    }

    @Test
    fun fallsBackWhenThereAreNoWords() {
        assertEquals("·", initialsOf(""))
        assertEquals("B", initialsOf("   ", fallback = "B"))
    }
}
