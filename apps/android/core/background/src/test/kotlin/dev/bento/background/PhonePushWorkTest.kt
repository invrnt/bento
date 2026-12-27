package dev.bento.background

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class PhonePushWorkTest {
    @Test
    fun onlyTheRelayWakeUpWakesTheEngine() {
        assertTrue(PhonePushWork.isWake("""{"t":"bento_mailbox"}"""))
        assertFalse(PhonePushWork.isWake("""{"t":"other"}"""))
        assertFalse(PhonePushWork.isWake("bento_mailbox"))
    }

    @Test
    fun addressesRoundTripThroughWorkData() {
        val values = mapOf(
            PhonePushWork.KEY_ENDPOINT to "https://push.example/abc",
            PhonePushWork.KEY_P256DH to "key",
            PhonePushWork.KEY_AUTH to "auth"
        )
        assertEquals(
            PushAddress.WebPush("https://push.example/abc", "key", "auth"),
            PhonePushWork.address("webpush", values::get)
        )
        assertEquals(PushAddress.Fcm("tok"), PhonePushWork.address("fcm", mapOf(PhonePushWork.KEY_TOKEN to "tok")::get))
    }

    @Test
    fun incompleteAddressesAreDropped() {
        assertNull(PhonePushWork.address("webpush", mapOf(PhonePushWork.KEY_ENDPOINT to "https://push.example")::get))
        assertNull(PhonePushWork.address("fcm", mapOf(PhonePushWork.KEY_TOKEN to " ")::get))
        assertNull(PhonePushWork.address("apns", emptyMap<String, String>()::get))
    }

    @Test
    fun firebaseNeedsEverySetting() {
        assertNull(FirebaseSettings.of("bento", "1:2:android:3", "", "2"))
        assertEquals("bento", FirebaseSettings.of("bento", "1:2:android:3", "key", "2")?.projectId)
    }
}
