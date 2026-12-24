package dev.bento.designsystem

import dev.bento.designsystem.component.spaceInitial
import org.junit.Assert.assertEquals
import org.junit.Test

class SpacesTest {
    @Test
    fun `the tile shows one whole character`() {
        assertEquals("F", spaceInitial("  familia"))
        assertEquals("Á", spaceInitial("álbumes"))
        assertEquals("🏠", spaceInitial("🏠 Casa"))
        assertEquals("·", spaceInitial("  "))
    }
}
