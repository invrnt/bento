package dev.bento.background

import android.content.Context
import android.content.Intent
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.test.core.app.ApplicationProvider
import dev.bento.background.BackupPrefsMirror.Snapshot
import dev.bento.engine.bridge.EngineEvent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

class EtaEstimatorTest {
    @Test
    fun `no estimate before two minutes of data`() {
        val eta = EtaEstimator()
        eta.record(0, 0)
        eta.record(60_000, 60_000_000)
        assertNull(eta.etaSeconds(1_000_000, 119_999))
    }

    @Test
    fun `estimate from the window throughput`() {
        val eta = EtaEstimator()
        // 1 MB/s for two minutes.
        for (s in 0..120 step 10) eta.record(s * 1000L, s * 1_000_000L)
        assertEquals(180L, eta.etaSeconds(180_000_000, 120_000))
    }

    @Test
    fun `old samples leave the rolling window`() {
        val eta = EtaEstimator()
        // Fast first (10 MB/s for 2 min), then 1 MB/s for the last 2 min.
        for (s in 0..120 step 10) eta.record(s * 1000L, s * 10_000_000L)
        val base = 1_200_000_000L
        for (s in 130..240 step 10) eta.record(s * 1000L, base + (s - 120) * 1_000_000L)
        assertEquals(60L, eta.etaSeconds(60_000_000, 240_000))
    }

    @Test
    fun `zero throughput gives no estimate`() {
        val eta = EtaEstimator()
        eta.record(0, 500)
        eta.record(130_000, 500)
        assertNull(eta.etaSeconds(1_000, 130_000))
    }

    @Test
    fun `a counter going back starts over`() {
        val eta = EtaEstimator()
        eta.record(0, 0)
        eta.record(130_000, 130_000_000)
        eta.record(131_000, 10)
        assertNull(eta.etaSeconds(1_000, 132_000))
    }

    @Test
    fun `a small dip keeps the window`() {
        val eta = EtaEstimator()
        for (s in 0..120 step 10) eta.record(s * 1000L, s * 1_000_000L)
        eta.record(125_000, 110_000_000) // in-flight bytes handed over to the confirmed count
        assertEquals(180L, eta.etaSeconds(180_000_000, 120_000))
    }

    @Test
    fun `reset clears the window`() {
        val eta = EtaEstimator()
        eta.record(0, 0)
        eta.record(130_000, 130_000_000)
        eta.reset()
        assertNull(eta.etaSeconds(1_000, 130_000))
    }

    @Test
    fun `compact format`() {
        assertEquals("1 min", EtaEstimator.format(0))
        assertEquals("1 min", EtaEstimator.format(30))
        assertEquals("3 min", EtaEstimator.format(180))
        assertEquals("4 min", EtaEstimator.format(181))
        assertEquals("1 h", EtaEstimator.format(3600))
        assertEquals("1 h 20 min", EtaEstimator.format(80 * 60))
    }
}

class BackupGateTest {
    @Test
    fun `runs only when enabled with sources`() {
        assertTrue(BackupGate.shouldRun(Snapshot(enabled = true, sourceCount = 2)))
        assertFalse(BackupGate.shouldRun(Snapshot(enabled = true, sourceCount = 0)))
        assertFalse(BackupGate.shouldRun(Snapshot(enabled = false, sourceCount = 3)))
    }

    @Test
    fun `unknown mirror never blocks backup`() {
        assertTrue(BackupGate.shouldRun(Snapshot(enabled = false, sourceCount = 0, known = false)))
        assertTrue(BackupGate.shouldRearm(Snapshot(enabled = false, sourceCount = 0, known = false)))
    }

    @Test
    fun `trigger is re-armed only while enabled`() {
        assertTrue(BackupGate.shouldRearm(Snapshot(enabled = true, sourceCount = 0)))
        assertFalse(BackupGate.shouldRearm(Snapshot(enabled = false, sourceCount = 4)))
    }
}

class BootPlannerTest {
    private val on = Snapshot(enabled = true, sourceCount = 1)
    private val u = Build.VERSION_CODES.UPSIDE_DOWN_CAKE

    @Test
    fun `unknown mirror only schedules sync`() {
        assertEquals(BootAction.SyncOnly, BootPlanner.decide(Snapshot(false, 0, known = false), true, u, false))
    }

    @Test
    fun `nothing pending or backup off is a normal boot`() {
        assertEquals(BootAction.Normal, BootPlanner.decide(on, false, u, false))
        assertEquals(BootAction.Normal, BootPlanner.decide(Snapshot(false, 1), true, u, false))
        assertEquals(BootAction.Normal, BootPlanner.decide(Snapshot(true, 0), true, 30, false))
    }

    @Test
    fun `unfinished initial backup resumes`() {
        assertEquals(BootAction.StartTransfer, BootPlanner.decide(on, true, u - 1, false))
        assertEquals(BootAction.Normal, BootPlanner.decide(on, true, u, persistedJobPending = true))
        assertEquals(BootAction.EnqueueBackupRun, BootPlanner.decide(on, true, u, persistedJobPending = false))
    }
}

@RunWith(RobolectricTestRunner::class)
class BackupPrefsMirrorTest {
    private val context: Context = ApplicationProvider.getApplicationContext()

    @Test
    fun `unknown until written, then round-trips`() = runTest {
        assertEquals(Snapshot(enabled = false, sourceCount = 0, known = false), BackupPrefsMirror.read(context))
        BackupPrefsMirror.write(context, enabled = true, sourceCount = 3)
        assertEquals(Snapshot(enabled = true, sourceCount = 3), BackupPrefsMirror.read(context))
        BackupPrefsMirror.write(context, enabled = false, sourceCount = -1)
        assertEquals(Snapshot(enabled = false, sourceCount = 0), BackupPrefsMirror.read(context))
    }

    @Test
    fun `transfer pending flag`() {
        assertFalse(BackupPrefsMirror.isTransferPending(context))
        BackupPrefsMirror.setTransferPending(context, true)
        assertTrue(BackupPrefsMirror.isTransferPending(context))
    }
}

@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "es")
class EtaNotificationTest {
    private val context: Context = ApplicationProvider.getApplicationContext()

    @Test
    fun `running backup shows the eta`() {
        BentoNotifications.launchIntent = { Intent(Intent.ACTION_MAIN).setPackage(it.packageName) }
        val progress = EngineEvent.TransferProgress(
            EngineEvent.TransferKind.BACKUP,
            1240,
            18000,
            12_000_000,
            40_000_000,
            false
        )
        val n = BentoNotifications.transfer(context, progress, etaSeconds = 80 * 60L)
        assertEquals(
            "Respaldando 1.240 de 18.000 · faltan unos 1 h 20 min",
            n.extras.getCharSequence(NotificationCompat.EXTRA_TEXT)?.toString()
        )
    }

    @Test
    fun `no eta keeps the plain progress text`() {
        val progress = EngineEvent.TransferProgress(
            EngineEvent.TransferKind.BACKUP,
            1240,
            18000,
            12_000_000,
            40_000_000,
            false
        )
        assertEquals("1.240 de 18.000 archivos", NotificationContent.transfer(context, progress).text)
    }
}
