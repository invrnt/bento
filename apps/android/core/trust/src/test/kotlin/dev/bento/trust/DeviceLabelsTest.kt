package dev.bento.trust

import dev.bento.strings.R as StringsR
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class DeviceLabelsTest {
    @Test
    fun displayNameAppendsThePlatformUnlessTheNameAlreadyEndsWithIt() {
        assertEquals("Portátil de Ana · Linux", DeviceLabels.displayName("  Portátil de Ana ", "Linux"))
        assertEquals("Ana linux", DeviceLabels.displayName("Ana linux", "Linux"))
        assertEquals("Linux", DeviceLabels.displayName("   ", "Linux"))
    }

    @Test
    fun onlyDesktopPlatformsAreComputers() {
        assertTrue(DeviceLabels.isComputer("MacOS"))
        assertTrue(DeviceLabels.isComputer("windows"))
        assertFalse(DeviceLabels.isComputer("android"))
        assertFalse(DeviceLabels.isComputer(null))
    }

    @Test
    fun unknownPlatformsFallBackToOther() {
        assertEquals(StringsR.string.pairing_platform_android, DeviceLabels.platformRes("Android"))
        assertEquals(StringsR.string.pairing_platform_other, DeviceLabels.platformRes("plan9"))
        assertEquals(StringsR.string.pairing_platform_other, DeviceLabels.platformRes(null))
    }
}
