package dev.bento.background

import android.Manifest
import android.app.Application
import android.app.Notification
import android.app.NotificationManager
import android.content.Context
import android.content.Intent
import android.service.quicksettings.Tile
import androidx.core.app.NotificationCompat
import androidx.test.core.app.ApplicationProvider
import dev.bento.engine.bridge.EngineEvent
import java.io.File
import javax.xml.parsers.DocumentBuilderFactory
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/** Notification content and actions for every Notifier event (product/android.md §8). */
@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "es")
class NotificationsTest {
    private val context: Context = ApplicationProvider.getApplicationContext()

    @Before
    fun setUp() {
        BentoNotifications.launchIntent = { Intent(Intent.ACTION_MAIN).setPackage(it.packageName) }
    }

    private fun Notification.title() = extras.getCharSequence(NotificationCompat.EXTRA_TITLE)?.toString()

    private fun Notification.text() = extras.getCharSequence(NotificationCompat.EXTRA_TEXT)?.toString()

    private fun Notification.target(): OpenTarget? =
        OpenTargets.decode(shadowOf(contentIntent).savedIntent.getStringExtra(OpenTargets.EXTRA))

    private fun Notification.actionTitles() = actions.orEmpty().map { it.title.toString() }

    @Test
    fun onlyIntentsForwardedByBentoOpenAScreen() {
        val target = OpenTarget.PairingRequest("req_1")
        assertEquals(target, OpenTargets.from(OpenTargets.forward(Intent(Intent.ACTION_MAIN), target)))
        // Another app can set the extra or the action on the exported MainActivity, but not this process's token.
        val forged = Intent(Intent.ACTION_MAIN).putExtra(OpenTargets.EXTRA, OpenTargets.encode(target))
        assertNull(OpenTargets.from(forged))
        assertNull(OpenTargets.from(forged.putExtra(OpenTargets.EXTRA_TOKEN, "0".repeat(64))))
        assertNull(OpenTargets.from(Intent(OpenTargets.ACTION_ADD_DEVICE)))
        assertEquals(OpenTarget.Search, OpenTargets.from(Intent(OpenTargets.ACTION_SEARCH)))
        assertEquals(OpenTarget.Backup, OpenTargets.from(Intent(OpenTargets.ACTION_QS_TILE_PREFERENCES)))
        // The non-exported trampoline trusts what reaches it: the shortcut action and notification extras.
        assertEquals(OpenTarget.AddDevice, OpenTargets.fromBento(Intent(OpenTargets.ACTION_ADD_DEVICE)))
        assertEquals(target, OpenTargets.fromBento(Intent().putExtra(OpenTargets.EXTRA, OpenTargets.encode(target))))
    }

    @Test
    fun notificationIntentsNeverCarryTheProcessToken() {
        val n = BentoNotifications.pairingRequest(context, "req_1", "Pixel")
        assertNull(shadowOf(n.contentIntent).savedIntent.getStringExtra(OpenTargets.EXTRA_TOKEN))
    }

    @Test
    fun transferProgressIsOneOngoingSilentNotificationWithPause() {
        val n = BentoNotifications.transfer(
            context,
            EngineEvent.TransferProgress(EngineEvent.TransferKind.BACKUP, 1240, 18000, 12_000_000, 40_000_000, false)
        )
        assertEquals("Respaldando fotos", n.title())
        assertEquals("1.240 de 18.000 archivos", n.text())
        assertEquals(NotificationCompat.CATEGORY_PROGRESS, n.category)
        assertTrue(n.flags and Notification.FLAG_ONGOING_EVENT != 0)
        assertEquals(BentoNotifications.CHANNEL_TRANSFERS, n.channelId)
        assertEquals(listOf("Pausar"), n.actionTitles())
        assertEquals(OpenTarget.Activity, n.target())
        assertEquals(300, n.extras.getInt(NotificationCompat.EXTRA_PROGRESS))
    }

    @Test
    fun pausedTransferOffersResume() {
        val n = BentoNotifications.transfer(
            context,
            EngineEvent.TransferProgress(EngineEvent.TransferKind.IMPORT, 1, 3, 0, 0, true)
        )
        assertEquals("Importando archivos", n.title())
        assertEquals("En pausa", n.text())
        assertEquals(listOf("Reanudar"), n.actionTitles())
        assertEquals(TransferActionReceiver.ACTION_RESUME, shadowOf(n.actions.single().actionIntent).savedIntent.action)
    }

    @Test
    fun aTransferThatWaitsSaysWhyInsteadOfFreezingOnItsLastNumbers() {
        val progress =
            EngineEvent.TransferProgress(EngineEvent.TransferKind.BACKUP, 8, 10, 19_900_000, 25_400_000, false)
        val n = BentoNotifications.transfer(context, progress, etaSeconds = 60, waitingFor = "battery")
        assertEquals("Respaldando fotos", n.title())
        assertEquals("Respaldo en pausa por batería", n.text())
        assertNull(n.extras.getCharSequence(NotificationCompat.EXTRA_SUB_TEXT))
        assertEquals(listOf("Pausar"), n.actionTitles())
        assertEquals("En pausa", BentoNotifications.transfer(context, progress, waitingFor = "something_new").text())
    }

    @Test
    fun theTransferNotificationFollowsTheRunningTransferOnly() {
        shadowOf(context as Application).grantPermissions(Manifest.permission.POST_NOTIFICATIONS)
        val manager = context.getSystemService(NotificationManager::class.java)
        var now = 0L
        val driver = NotificationDriver(context, NotificationPolicy { now }, clock = { now })
        val progress =
            EngineEvent.TransferProgress(EngineEvent.TransferKind.BACKUP, 8, 10, 19_900_000, 25_400_000, false)
        fun shown() = manager.activeNotifications.singleOrNull { it.id == BentoNotifications.ID_TRANSFER }?.notification

        driver.handle(progress)
        assertNull("no transfer runs", shown())

        TransferState.begin()
        try {
            now += NotificationPolicy.PROGRESS_INTERVAL_MS
            driver.handle(progress)
            assertEquals("8 de 10 archivos", shown()?.text())
            driver.waiting("battery")
            assertEquals("Respaldo en pausa por batería", shown()?.text())
            driver.moving()
            assertEquals("8 de 10 archivos", shown()?.text())
        } finally {
            TransferState.end()
            driver.ended()
        }
        assertNull("the next transfer does not start on these numbers", driver.lastProgress)
        manager.cancel(BentoNotifications.ID_TRANSFER) // the system takes it down with the job
        now += NotificationPolicy.PROGRESS_INTERVAL_MS
        driver.handle(progress.copy(done = 9))
        driver.waiting("battery")
        assertNull("a late sample never brings it back", shown())
    }

    @Test
    fun preparingWhenNothingIsKnownYet() {
        val n = BentoNotifications.transfer(context, null)
        assertEquals("Preparando…", n.text())
        assertTrue(n.extras.getBoolean(NotificationCompat.EXTRA_PROGRESS_INDETERMINATE))
    }

    @Test
    fun transferFinishedSummaryOpensBackup() {
        val n = BentoNotifications.backupSummary(context, 18000)
        assertEquals("Listo: 18.000 fotos respaldadas", n.title())
        assertEquals(OpenTarget.Backup, n.target())
        assertTrue(n.flags and Notification.FLAG_AUTO_CANCEL != 0)
    }

    @Test
    fun newsOfASpaceOpenThatSpace() {
        val poster = AndroidSpaceNewsPoster(context)
        val photos = poster.build(SpaceNews("space_family", "Familia", "ev_1", "Carlos", 24, 24))
        assertEquals("Carlos añadió 24 fotos a Familia", photos.title())
        assertEquals(OpenTarget.SpaceNews("space_family"), photos.target())
        assertEquals(AndroidSpaceNewsPoster.CHANNEL, photos.channelId)
        val mixed = poster.build(SpaceNews("space_family", "Familia", "ev_1", null, 3, 1))
        assertEquals("Alguien añadió 3 elementos a Familia", mixed.title())
        assertEquals(Notification.VISIBILITY_PRIVATE, photos.visibility)
        assertEquals("Hay novedades en un espacio compartido", photos.publicVersion.title())
    }

    @Test
    fun newsOfASpaceThatEndedAreTakenAway() {
        shadowOf(context as Application).grantPermissions(Manifest.permission.POST_NOTIFICATIONS)
        val poster = AndroidSpaceNewsPoster(context)
        poster.post(SpaceNews("space_family", "Familia", "added:9:2026-12-20", "Carlos", 24, 24))
        poster.post(SpaceNews("space_trip", "Viaje", "added:9:2026-12-20", "Carlos", 2, 2))
        val manager = context.getSystemService(NotificationManager::class.java)
        assertEquals(2, manager.activeNotifications.size)
        poster.keepOnly(setOf("space_trip"))
        assertEquals(listOf("space_trip:added:9:2026-12-20"), manager.activeNotifications.map { it.tag })
    }

    @Test
    fun attentionHasOneActionAndTheRightDestinationPerCode() {
        val cases = mapOf(
            "session_revoked" to Triple("Bento se desconectó de Telegram", "Volver a conectar", OpenTarget.Reconnect),
            "recovery_kit" to Triple("Guarda tu kit de recuperación", "Guardar kit", OpenTarget.Recovery),
            "device_removed" to Triple("Este teléfono se quitó de tu nube", "Revisar", OpenTarget.DeviceRemoved),
            "storage_full" to Triple("El teléfono no tiene espacio", "Liberar espacio", OpenTarget.Storage),
            "new_device" to Triple("Se añadió un dispositivo a tu nube", "Revisar", OpenTarget.Devices),
            "space_join_request" to Triple("Alguien quiere entrar en tu espacio", "Revisar", OpenTarget.Spaces),
            "space_joined" to Triple("Ya te admitieron", "Abrir", OpenTarget.Activity),
            "space_something_new" to Triple("Bento necesita tu atención", "Revisar", OpenTarget.Activity),
            "something_new" to Triple("Bento necesita tu atención", "Revisar", OpenTarget.Activity)
        )
        cases.forEach { (code, expected) ->
            val n = BentoNotifications.attention(context, code, 1)
            assertEquals(code, expected.first, n.title())
            assertEquals(code, listOf(expected.second), n.actionTitles())
            assertEquals(code, expected.third, n.target())
            assertEquals(BentoNotifications.CHANNEL_ATTENTION, n.channelId)
        }
        assertEquals(
            "3 archivos no se pudieron subir",
            BentoNotifications.attention(context, "upload_failed", 3).title()
        )
    }

    @Test
    fun everythingAboutASpaceAlertsAgainAndHasItsOwnWords() {
        val codes = listOf(
            "space_join_request",
            "space_joined",
            "space_member_joined",
            "space_removed",
            "space_closed",
            "space_key_changed",
            "space_keys_unreadable",
            "space_bulk_trash"
        )
        val all = codes.map { BentoNotifications.attention(context, it, 1) }
        assertEquals(codes.size, all.map { it.title() }.toSet().size)
        // What Ajustes › Espacios does not mention opens in Actividad.
        val inActivity = setOf("space_joined", "space_member_joined", "space_key_changed", "space_bulk_trash")
        codes.zip(all).forEach { (code, it) ->
            assertEquals(code, if (code in inActivity) OpenTarget.Activity else OpenTarget.Spaces, it.target())
            assertEquals(0, it.flags and Notification.FLAG_ONLY_ALERT_ONCE)
        }
        val kit = BentoNotifications.attention(context, "recovery_kit", 1)
        assertTrue(kit.flags and Notification.FLAG_ONLY_ALERT_ONCE != 0)
    }

    @Test
    fun whatWasAnsweredIsTakenDownAndNothingElse() {
        val manager = context.getSystemService(NotificationManager::class.java)
        BentoNotifications.createChannels(context)
        listOf("space_join_request", "space_removed", "recovery_kit").forEach {
            manager.notify(BentoNotifications.attentionId(it), BentoNotifications.attention(context, it, 1))
        }
        BentoNotifications.clearAttention(context, listOf("space_join_request", "space_closed"))
        assertEquals(
            setOf("space_removed", "recovery_kit").map(BentoNotifications::attentionId).toSet(),
            manager.activeNotifications.map { it.id }.toSet()
        )
    }

    @Test
    fun pairingRequestAndNewDeviceOpenTheirReview() {
        val request = BentoNotifications.pairingRequest(context, "req_1", "Pixel 9")
        assertEquals("¿Estás entrando en Bento?", request.title())
        assertEquals("«Pixel 9» quiere unirse a tu nube. Toca para confirmar que eres tú.", request.text())
        assertEquals(OpenTarget.PairingRequest("req_1"), request.target())
        assertEquals(BentoNotifications.CHANNEL_DEVICES, request.channelId)
        val added = BentoNotifications.deviceAdded(context, "d_9", "Portátil de Ana")
        assertEquals("Se añadió «Portátil de Ana»", added.title())
        assertEquals(OpenTarget.DeviceReview("d_9"), added.target())
        assertEquals(listOf("Revisar"), added.actionTitles())
    }

    @Test
    fun englishCopy() {
        val en = context.createConfigurationContext(
            android.content.res.Configuration(context.resources.configuration).apply {
                setLocale(java.util.Locale.ENGLISH)
            }
        )
        assertEquals("Save your recovery kit", BentoNotifications.attention(en, "recovery_kit", 1).title())
        assertEquals(
            "1 of 3 files",
            NotificationContent.transfer(
                en,
                EngineEvent.TransferProgress(EngineEvent.TransferKind.UPLOAD, 1, 3, 0, 0, false)
            ).text
        )
    }
}

class OpenTargetsTest {
    @Test
    fun encodeDecodeRoundTrip() {
        val all = listOf(
            OpenTarget.Activity, OpenTarget.Backup, OpenTarget.Storage, OpenTarget.Recovery, OpenTarget.Reconnect,
            OpenTarget.Devices,
            OpenTarget.DeviceRemoved, OpenTarget.Search, OpenTarget.AddDevice, OpenTarget.Spaces,
            OpenTarget.PairingRequest(
                "req_1"
            ),
            OpenTarget.DeviceReview("d-9"),
            OpenTarget.SpaceNews("space_family")
        )
        all.forEach { assertEquals(it, OpenTargets.decode(OpenTargets.encode(it))) }
    }

    @Test
    fun malformedValuesOpenNothing() {
        assertNull(OpenTargets.decode(null))
        assertNull(OpenTargets.decode("pairing_request:"))
        assertNull(OpenTargets.decode("device_review:../../x"))
        assertNull(OpenTargets.decode("settings"))
    }

    @Test
    fun shortcutsAndTilePreferences() {
        assertEquals(OpenTarget.Search, OpenTargets.from(OpenTargets.ACTION_SEARCH, null, trusted = false))
        assertEquals(OpenTarget.AddDevice, OpenTargets.from(OpenTargets.ACTION_ADD_DEVICE, null, trusted = true))
        assertEquals(OpenTarget.Backup, OpenTargets.from(OpenTargets.ACTION_QS_TILE_PREFERENCES, null, trusted = false))
        assertEquals(OpenTarget.Recovery, OpenTargets.from("android.intent.action.MAIN", "recovery", trusted = true))
    }

    @Test
    fun screenTargetsNeedTrust() {
        assertNull(OpenTargets.from(OpenTargets.ACTION_ADD_DEVICE, null, trusted = false))
        assertNull(OpenTargets.from("android.intent.action.MAIN", "recovery", trusted = false))
        assertNull(OpenTargets.from(null, "pairing_request:req_1", trusted = false))
        assertNull(OpenTargets.from("android.intent.action.VIEW", "device_review:d-9", trusted = false))
    }

    @Test
    fun tokenCheck() {
        assertTrue(OpenTargets.isTrusted("abc", expected = "abc"))
        assertFalse(OpenTargets.isTrusted("abd", expected = "abc"))
        assertFalse(OpenTargets.isTrusted("ab", expected = "abc"))
        assertFalse(OpenTargets.isTrusted("", expected = "abc"))
        assertFalse(OpenTargets.isTrusted(null, expected = "abc"))
    }

    @Test
    fun attentionTopics() {
        assertEquals(AttentionTopic.SignIn, AttentionTopic.of("session_revoked"))
        assertEquals(AttentionTopic.UploadFailed, AttentionTopic.of("upload_failed"))
        assertEquals(AttentionTopic.Generic, AttentionTopic.of("clock_skew"))
        assertEquals(AttentionTopic.Space, AttentionTopic.of("space_removed"))
    }

    @Test
    fun tileStates() {
        assertEquals(Tile.STATE_UNAVAILABLE, TileLook.state(null))
        assertEquals(
            Tile.STATE_UNAVAILABLE,
            TileLook.state(BackupTileState(enabled = false, paused = false, subtitle = null))
        )
        assertEquals(
            Tile.STATE_INACTIVE,
            TileLook.state(BackupTileState(enabled = true, paused = true, subtitle = "x"))
        )
        assertEquals(Tile.STATE_ACTIVE, TileLook.state(BackupTileState(enabled = true, paused = false, subtitle = "x")))
    }
}

/** Debug builds must keep the kitchen sink and every real shortcut; release builds must not have the kitchen sink. */
class ShortcutsTest {
    private fun ids(path: String): List<String> {
        val doc = DocumentBuilderFactory.newInstance().newDocumentBuilder().parse(File(path))
        val nodes = doc.getElementsByTagName("shortcut")
        return (0 until nodes.length).map { (nodes.item(it) as org.w3c.dom.Element).getAttribute("android:shortcutId") }
    }

    @Test
    fun releaseHasTheFourProductShortcutsAndDebugAddsTheKitchenSink() {
        val release = ids("src/main/res/xml/bento_shortcuts.xml")
        assertEquals(listOf("search", "upload_photos", "scan_document", "add_device"), release)
        assertEquals(release + "kitchen_sink", ids("../../app/src/debug/res/xml/bento_shortcuts.xml"))
    }

    @Test
    fun addDeviceGoesThroughTheNonExportedTrampoline() {
        val file = File("src/main/res/xml/bento_shortcuts.xml")
        val intents = DocumentBuilderFactory.newInstance().newDocumentBuilder().parse(
            file
        ).getElementsByTagName("intent")
        val targets = (0 until intents.length).map { intents.item(it) as org.w3c.dom.Element }
            .associate { it.getAttribute("android:action") to it.getAttribute("android:targetClass") }
        assertEquals("dev.bento.app.OpenTargetActivity", targets[OpenTargets.ACTION_ADD_DEVICE])
        assertEquals("dev.bento.app.MainActivity", targets[OpenTargets.ACTION_SEARCH])
    }

    @Test
    fun debugEntriesAreIdenticalToRelease() {
        val main = File("src/main/res/xml/bento_shortcuts.xml").readText()
        val debug = File("../../app/src/debug/res/xml/bento_shortcuts.xml").readText()
        val body = Regex("""<shortcut\b[\s\S]*?</shortcut>""")
        assertEquals(
            body.findAll(main).map {
                it.value
            }.toList(),
            body.findAll(debug).map { it.value }.toList().dropLast(1)
        )
    }
}
