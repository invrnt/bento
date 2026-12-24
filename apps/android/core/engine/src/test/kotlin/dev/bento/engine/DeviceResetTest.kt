package dev.bento.engine

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.Context
import dev.bento.engine.bridge.KeyWrapping
import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment

@RunWith(RobolectricTestRunner::class)
class DeviceResetTest {
    private val context: Context = RuntimeEnvironment.getApplication()

    @Test
    fun `nothing of the old library stays, not even its notifications`() {
        val catalog = File(context.noBackupFilesDir, "bento/catalog.db").apply {
            parentFile?.mkdirs()
            writeText("x")
        }
        val notifications = context.getSystemService(NotificationManager::class.java)
        val channel = NotificationChannel("old", "old", NotificationManager.IMPORTANCE_LOW)
        notifications.createNotificationChannel(channel)
        val old = Notification.Builder(context, "old").setSmallIcon(android.R.drawable.ic_dialog_info).build()
        notifications.notify(1, old)
        assertEquals(1, notifications.activeNotifications.size)
        var keyGone = false
        val keys = object : KeyWrapping {
            override fun deviceWrappingKey() = ByteArray(0)

            override fun reset() {
                keyGone = true
            }
        }
        DeviceReset(context, keys).wipe()
        assertTrue(keyGone)
        assertFalse(catalog.exists())
        assertEquals(0, notifications.activeNotifications.size)
    }
}
