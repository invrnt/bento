package dev.bento.app

import android.content.Context
import android.content.Intent
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import dev.bento.background.ShortcutActivity
import dev.bento.engine.bridge.BridgeException
import dev.bento.engine.bridge.PlayServicesStatus
import dev.bento.engine.di.PlatformEntryPoint
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

/**
 * What needs Google Play services says so at once on a phone without it. Runs on an AOSP image only (the
 * `no-play-services` lane of android-journeys.yml passes `bento.noPlayServices`).
 */
@RunWith(AndroidJUnit4::class)
class NoPlayServicesTest {
    private val context: Context = ApplicationProvider.getApplicationContext()
    private val platform = PlatformEntryPoint.get(context)

    @Before
    fun onlyWithoutPlayServices() {
        assumeTrue(InstrumentationRegistry.getArguments().getString("bento.noPlayServices") == "true")
        assertEquals(PlayServicesStatus.Missing, platform.playServices().status())
    }

    @Test
    fun ocrIsUnavailableAndDoesNotHang() {
        val started = System.nanoTime()
        assertFalse(platform.ocr().available())
        val failure = assertThrows(BridgeException::class.java) { platform.ocr().recognize("/none.jpg", 2048) }
        assertEquals(BridgeException.UNSUPPORTED, failure.code)
        assertTrue("answered at once", System.nanoTime() - started < 5_000_000_000)
    }

    @Test
    fun theScanShortcutOpensTheAppInstead() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val main = instrumentation.addMonitor(MainActivity::class.java.name, null, false)
        context.startActivity(
            Intent(context, ShortcutActivity::class.java)
                .setAction(ShortcutActivity.ACTION_SCAN_DOCUMENT)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        )
        val opened = instrumentation.waitForMonitorWithTimeout(main, 30_000)
        assertNotNull("Bento opened", opened)
        instrumentation.runOnMainSync { opened.finish() }
    }
}
