package dev.bento.feature.activity

import dev.bento.api.BentoJson
import dev.bento.api.generated.SpaceResponse
import dev.bento.data.SpacesState
import dev.bento.designsystem.component.AvatarStatus
import dev.bento.engine.DegradedReason
import dev.bento.engine.EngineState
import dev.bento.feature.settings.BackupPolicy
import dev.bento.feature.settings.BackupStatus
import dev.bento.feature.settings.WaitReason
import dev.bento.testing.SpaceFixtures
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Status line and avatar ring for every state of product/android.md §7 (pure). */
class ActivityLogicTest {
    private val f = ActivityFixtures

    @Test
    fun allSyncedHasNoRing() {
        val o = f.overview()
        assertEquals(AvatarStatus.Idle, o.avatar)
        assertEquals(StatusLine.UpToDate, o.status)
        assertNull(o.progress)
    }

    @Test
    fun uploadingIsADeterminateArcWithEta() {
        val o = f.overview(ActivityFixtures.UPLOADING)
        assertEquals(AvatarStatus.Syncing, o.avatar)
        assertEquals(0.3f, o.progress!!, 0.001f)
        assertEquals(StatusLine.Uploading(12, 170), o.status)
    }

    @Test
    fun liveSpeedIsReadAndTransfersAreFollowedOnlyWhileSomethingMoves() {
        val o = f.overview(ActivityFixtures.UPLOADING.replace("\"eta_seconds\":170", "\"bytes_per_second\":2400000"))
        assertEquals(2_400_000L, o.activity.uploads.bytesPerSecond)
        assertNull(f.overview(ActivityFixtures.UPLOADING).activity.uploads.bytesPerSecond)
        assertTrue(o.transferring)
        assertFalse(f.overview().transferring)
        assertTrue(f.overview(backup = BackupStatus(pending = 3)).transferring)
    }

    @Test
    fun aFirstSendToTelegramIsFollowedUntilItFails() {
        val sending = f.overview(
            """{"summary":"uploading","telegram_sends":[{"id":"s1","asset_id":"a1","filename":"paseo.mp4",
            "state":"sending","bytes_done":25,"bytes_total":100,"error_code":null}]}"""
        )
        assertEquals(StatusLine.SendingToTelegram(1), sending.status)
        assertTrue(sending.transferring)
        assertEquals(0.25f, sending.activity.telegramSends.single().fraction!!, 0.001f)

        val failed = f.overview(
            """{"summary":"up_to_date","telegram_sends":[{"id":"s1","filename":"paseo.mp4","state":"failed",
            "error_code":"flood_wait"}]}"""
        )
        assertEquals(StatusLine.UpToDate, failed.status)
        assertFalse(failed.transferring)
        assertTrue(failed.activity.telegramSends.single().failed)
    }

    @Test
    fun attentionIsAWarningDotWithOneActionEach() {
        val o = f.overview(ActivityFixtures.ATTENTION, imports = listOf(ActivityFixtures.failure))
        assertEquals(AvatarStatus.Attention, o.avatar)
        assertEquals(StatusLine.Attention(6), o.status)
        val actions = o.attention.map { (it as? AttentionEntry.Backend)?.action }
        assertEquals(
            listOf(
                null,
                AttentionAction.Reconnect,
                AttentionAction.SaveKit,
                AttentionAction.ReviewDevice,
                AttentionAction.None,
                null
            ),
            actions
        )
        assertEquals(AttentionEntry.UploadsFailed(1, listOf("j1")), o.attention.first())
        assertEquals(AttentionEntry.ImportsFailed(listOf(ActivityFixtures.failure)), o.attention.last())
    }

    @Test
    fun failuresReportedPerFileAreOneNoticeEach() {
        val o = f.overview(ActivityFixtures.FAILURES, imports = listOf(f.failure, f.laterFailure))
        assertEquals(
            listOf(
                AttentionEntry.UploadsFailed(3, listOf("j1", "j2", "j3")),
                "recovery_kit",
                AttentionEntry.InboxFailed(2),
                "upload_failed",
                AttentionEntry.ImportsFailed(listOf(f.laterFailure, f.failure))
            ),
            o.attention.map { (it as? AttentionEntry.Backend)?.item?.kind ?: it }
        )
        // A backup source's failures keep their own notice: they name the folder and retry its scan.
        val source = o.attention[3] as AttentionEntry.Backend
        assertEquals("Cámara" to AttentionAction.Retry, source.item.string("label") to source.action)
        assertEquals(StatusLine.Attention(5), o.status)
        assertEquals(o.attention.size, o.attention.map { it.key }.toSet().size)
    }

    @Test
    fun noticesAboutSpacesLeadWhereTheEngineSays() {
        val o = f.overview(ActivityFixtures.SPACES)
        fun actions(entries: List<AttentionEntry>) =
            entries.map { it as AttentionEntry.Backend }.associate { it.item.kind to it.action }
        assertEquals(
            mapOf(
                "space_join_request" to AttentionAction.OpenSpacePeople,
                "space_removed" to AttentionAction.DismissSpace,
                "space_closed" to AttentionAction.DismissSpace,
                "space_key_changed" to AttentionAction.OpenSpacePeople,
                "space_keys_unreadable" to AttentionAction.OpenSpacePeople,
                "space_something_new" to AttentionAction.None
            ),
            actions(o.attention)
        )
        assertEquals(
            mapOf(
                "space_joined" to AttentionAction.OpenSpace,
                "space_member_joined" to AttentionAction.OpenSpacePeople,
                "space_bulk_trash" to AttentionAction.OpenSpaceTrash
            ),
            actions(o.news)
        )
        assertEquals(StatusLine.Attention(6), o.status)
        val lost = ActivityFixtures.SPACES.replace("space_id", "space")
        val nowhere = f.overview(lost)
        assertEquals(setOf(AttentionAction.None), actions(nowhere.attention + nowhere.news).values.toSet())
    }

    @Test
    fun newsOfASpaceDoNotAskForAttention() {
        val o = f.overview(ActivityFixtures.SPACE_NEWS)
        assertEquals(AvatarStatus.Idle, o.avatar)
        assertEquals(StatusLine.UpToDate, o.status)
        assertEquals(1, o.news.size)
        assertTrue("they do not use the warning colour", o.news.all { it.isNews })
    }

    @Test
    fun offlineDimsTheAvatar() {
        assertEquals(AvatarStatus.Offline, f.overview("""{"summary":"offline"}""").avatar)
        assertEquals(StatusLine.Offline, f.overview("""{"summary":"offline"}""").status)
        val degraded = f.overview(engine = EngineState.Degraded(DegradedReason.STALLED))
        assertEquals(AvatarStatus.Offline, degraded.avatar)
    }

    @Test
    fun pausedShowsThePauseGlyph() {
        val o = f.overview(policy = BackupPolicy(paused = true))
        assertEquals(AvatarStatus.Paused, o.avatar)
        assertEquals(StatusLine.Paused(lowBattery = false), o.status)
        assertEquals(
            StatusLine.Paused(lowBattery = true),
            f.overview(policy = BackupPolicy(effectivePaused = true)).status
        )
    }

    @Test
    fun telegramWaitIsTheStatusLineNotAnAttentionItem() {
        val o = f.overview(ActivityFixtures.FLOOD)
        assertEquals(StatusLine.FloodWait(4), o.status)
        assertEquals(emptyList<AttentionEntry>(), o.attention)
        assertEquals(AvatarStatus.Syncing, o.avatar)
    }

    @Test
    fun waitingForWifiIsSaidOnlyWhenBackupIsOn() {
        val waiting = BackupStatus(pending = 340, waiting = mapOf("wifi" to 340))
        assertEquals(StatusLine.Waiting(340, WaitReason.Wifi), f.overview(backup = waiting).status)
        assertEquals(StatusLine.UpToDate, f.overview(backup = waiting, backupOn = false).status)
    }

    @Test
    fun aFailedEntendidoIsOnlySaidWhileThatSpaceIsListed() {
        fun listing(vararg ids: String) = SpacesState.Ready(
            spaces = ids.map {
                BentoJson.decodeFromString(SpaceResponse.serializer(), SpaceFixtures.space(it, state = "removed"))
            },
            limit = 4,
            canCreate = true,
            joins = emptyList()
        )
        assertTrue(listing("space_family", "space_trip").lists("space_family"))
        assertFalse("another device took it off", listing("space_trip").lists("space_family"))
        assertFalse("nothing failed", listing("space_family").lists(null))
        assertFalse(SpacesState.Disabled.lists("space_family"))
    }

    @Test
    fun beforeTheEngineAnswersItSaysStarting() {
        assertEquals(StatusLine.Starting, ActivityOverview(engine = EngineState.Starting).status)
    }

    @Test
    fun malformedActivityFallsBackToUpToDate() {
        assertEquals(ActivityDto(), ActivityFixtures.activity("""{"summary":12,"attention":"x"}"""))
    }
}
