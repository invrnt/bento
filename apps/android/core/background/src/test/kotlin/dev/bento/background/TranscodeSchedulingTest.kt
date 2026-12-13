package dev.bento.background

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import androidx.work.Configuration
import androidx.work.ExistingWorkPolicy
import androidx.work.WorkInfo
import androidx.work.WorkManager
import androidx.work.testing.SynchronousExecutor
import androidx.work.testing.WorkManagerTestInitHelper
import dev.bento.engine.WorkerRunResult
import dev.bento.engine.WorkerRunResult.StopReason
import dev.bento.testing.TestEngineHarness
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

@RunWith(RobolectricTestRunner::class)
class TranscodeSchedulingTest {
    private lateinit var context: Context
    private lateinit var workManager: WorkManager

    @Before
    fun setUp() {
        context = ApplicationProvider.getApplicationContext()
        WorkManagerTestInitHelper.initializeTestWorkManager(
            context,
            Configuration.Builder().setExecutor(SynchronousExecutor()).build()
        )
        workManager = WorkManager.getInstance(context)
    }

    private fun infos(name: String): List<WorkInfo> = workManager.getWorkInfosForUniqueWork(name).get()

    private fun assertChargingConstraints(info: WorkInfo) {
        assertTrue(info.constraints.requiresCharging())
        assertFalse(info.constraints.requiresDeviceIdle())
        assertTrue(info.constraints.requiresBatteryNotLow())
        assertTrue(info.constraints.requiresStorageNotLow())
    }

    @Test
    fun `app start arms the periodic playback-copy run once`() {
        val scheduler = BackgroundScheduler { workManager }
        scheduler.ensureScheduled()
        scheduler.ensureScheduled()
        val periodic = infos(BackgroundScheduler.TRANSCODE_PERIODIC).single()
        assertChargingConstraints(periodic)
        assertEquals(6 * 60 * 60_000L, periodic.periodicityInfo!!.repeatIntervalMillis)
    }

    @Test
    fun `a reboot re-arms the periodic run too`() {
        BackgroundScheduler { workManager }.ensureScheduled(BackupPrefsMirror.read(context))
        assertEquals(1, infos(BackgroundScheduler.TRANSCODE_PERIODIC).size)
    }

    @Test
    fun `a one-time run waits for charging, not for idle, and is kept when already queued`() {
        val scheduler = BackgroundScheduler { workManager }
        scheduler.enqueueTranscode()
        scheduler.enqueueTranscode()
        val pending = infos(BackgroundScheduler.TRANSCODE).single()
        assertChargingConstraints(pending)
        assertEquals(WorkInfo.State.ENQUEUED, pending.state)
    }

    @Test
    fun `follow-ups are appended`() {
        val scheduler = BackgroundScheduler { workManager }
        scheduler.enqueueTranscode()
        scheduler.enqueueTranscode(60_000, ExistingWorkPolicy.APPEND_OR_REPLACE)
        assertEquals(2, infos(BackgroundScheduler.TRANSCODE).size)
    }

    @Test
    fun `the transcode run drains only copies and their uploads`() {
        assertEquals(listOf("video_playback", "remote_upload"), TRANSCODE_KINDS)
    }
}

@OptIn(ExperimentalCoroutinesApi::class)
class HeldRunResultTest {
    @Test
    fun `the raw result is returned and the holder released`() = runTest {
        val h = TestEngineHarness(this)
        h.runtime.runResult = WorkerRunResult(3, 0, null, StopReason.IDLE)
        val result = h.engine.heldRunResult("backup", budgetMs = 1_000, kinds = null) { 0 }
        assertEquals(3, result!!.ran)
        assertTrue(h.engine.activeHolders().isEmpty())
    }

    @Test
    fun `a failing engine gives no result`() = runTest {
        val h = TestEngineHarness(this, dev.bento.testing.FakeEngineRuntime(failStarts = 100))
        assertNull(h.engine.heldRunResult("transcode", budgetMs = 1_000, kinds = TRANSCODE_KINDS) { 0 })
    }
}
