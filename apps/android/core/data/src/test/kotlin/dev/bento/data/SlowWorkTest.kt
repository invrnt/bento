package dev.bento.data

import kotlinx.coroutines.delay
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Test

class SlowWorkTest {
    @Test
    fun `quick work finishes without the notice`() = runTest {
        var notices = 0
        val result = whileSlow({ notices += 1 }) {
            delay(SLOW_NOTICE_MS - 1)
            "instant"
        }
        assertEquals("instant", result)
        assertEquals(0, notices)
    }

    @Test
    fun `slow work shows the notice once`() = runTest {
        var notices = 0
        val result = whileSlow({ notices += 1 }) {
            delay(SLOW_NOTICE_MS * 10)
            "uploaded"
        }
        assertEquals("uploaded", result)
        assertEquals(1, notices)
    }
}
