package dev.bento.app

import android.Manifest
import android.app.Notification
import android.app.NotificationManager
import android.service.notification.StatusBarNotification
import androidx.annotation.StringRes
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isEnabled
import androidx.compose.ui.test.junit4.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.rule.GrantPermissionRule
import androidx.test.uiautomator.By
import androidx.test.uiautomator.UiDevice
import androidx.test.uiautomator.Until
import dev.bento.api.generated.BackupSourceResponse
import dev.bento.api.generated.SpaceLinkRequest
import dev.bento.api.generated.SpaceResponse
import dev.bento.api.generated.SpaceUpdateRequest
import dev.bento.app.navigation.Route
import dev.bento.background.AndroidSpaceNewsPoster
import dev.bento.background.BackgroundEntryPoint
import dev.bento.background.BentoNotifications
import dev.bento.data.Invalidations
import dev.bento.data.SpaceValues
import dev.bento.feature.settings.BackupRepository
import dev.bento.strings.R as StringsR
import kotlinx.coroutines.runBlocking
import org.json.JSONArray
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Shared-space journeys S1, S2, S4, S11, S12 and S12b (testing/android-journeys.md): the phone is Carlos's; on the same
 * fake cloud, one host desktop is Ana's and another is Carlos's too. Run by `feature/spaces/e2e/run_journeys.sh`,
 * with a fresh cloud per journey and shared spaces turned on for everyone through their debug settings. Joining on
 * screen is the subject of S1 and S11; in the others the phone asks through its own API.
 */
@RunWith(AndroidJUnit4::class)
class SpacesJourneysTest {
    @get:Rule
    val compose = createEmptyComposeRule()

    @get:Rule
    val permissions: GrantPermissionRule = GrantPermissionRule.grant(
        Manifest.permission.POST_NOTIFICATIONS,
        Manifest.permission.READ_MEDIA_IMAGES,
        Manifest.permission.READ_MEDIA_VIDEO,
        Manifest.permission.ACCESS_MEDIA_LOCATION
    )

    private val journey = Journey(compose)
    private val ana = HostDevice.desktop
    private val carlosDesktop = HostDevice.desktop2
    private val device = UiDevice.getInstance(InstrumentationRegistry.getInstrumentation())
    private val backup = BackupRepository(journey.phone, Invalidations())
    private val media = MediaSeeder(journey.context)
    private val notifications = journey.context.getSystemService(NotificationManager::class.java)
    private val kitTitle = string(StringsR.string.activity_notif_kit_title)
    private val personal = string(StringsR.string.spaces_personal)
    private val waiting = string(StringsR.string.spaces_join_waiting_title, "Familia")
    private val removedTitle = string(StringsR.string.spaces_notif_removed_title)
    private val removedRow = string(StringsR.string.spaces_ended_removed, ANA_NAME, "Familia")
    private val run = java.lang.Long.toString(System.currentTimeMillis() % 1_000_000, 36)

    @After
    fun close() {
        journey.close()
        fontScale(1f)
        media.cleanup()
    }

    // Journeys ------------------------------------------------------------------------------------------------

    /** S1. Carlos opens the invitation link, asks and waits; once Ana lets him in the space is there by itself. */
    @Test
    fun s1_joinByInvitation() {
        journey.firstRunWithoutBackup(CARLOS_NUMBER)
        val invitation = inviteToFamily()
        val name = photoOfAna(invitation.space)
        askToJoin(invitation)
        journey.readSafetyEmojis()
        journey.capture("s1-waiting")

        admitCarlos(invitation)
        val open = hasText(string(StringsR.string.spaces_join_open, "Familia")) and hasClickAction()
        journey.waitFor(open, SETTLE_MS, merged = true)
        journey.capture("s1-inside")
        compose.onNode(open).performClick()
        journey.waitFor(switcher("Familia"))
        openTile(awaitAsset(name, invitation.space))
        journey.openViewerInfo()
        val addedBy = hasText(string(StringsR.string.spaces_added_by, ANA_NAME), substring = true)
        journey.waitFor(addedBy, 30_000)
        compose.onNode(addedBy).performScrollTo().assertIsDisplayed()
        journey.capture("s1-added-by")
    }

    /** S2. Carlos's desktop is in "Familia" already: his new phone shows the space and what it has by itself. */
    @Test
    fun s2_newPhoneBringsSpace() {
        carlosDesktop.ensureVault("+57$CARLOS_NUMBER")
        val invitation = inviteToFamily()
        val name = photoOfAna(invitation.space)
        awaitValue("Carlos's desktop asks to join", SETTLE_MS, stepMs = 1_000) {
            carlosDesktop.call("POST", "/spaces/joins", JSONObject().put("link", invitation.link).toString())
        }
        admitCarlos(invitation)
        awaitValue("Familia and its photo on Carlos's desktop", UPLOAD_MS, stepMs = 1_000) {
            timelineOf(carlosDesktop, invitation.space).any { it.getString("filename") == name }
        }

        journey.joinByCode(carlosDesktop)
        enter("Familia")
        val shared = awaitAsset(name, invitation.space)
        journey.waitFor(tile(shared), UPLOAD_MS)
        journey.capture("s2-familia")
    }

    /**
     * S4. Ana removes Carlos while his phone is in the background: its own background syncs find out (ten minutes of
     * refusals) and tell him once. "Familia" and what it had are gone from every screen; "Mi espacio" stays as it was.
     */
    @Test
    fun s4_removedInBackground() {
        val own = listOf(photo(MediaSeeder.CAMERA, "own_cam"), photo(FAMILY_PATH, "own_family"))
        backUpBothFolders(own)
        val family = joinFamily()
        val shared = photoOfAna(family)
        val list = "lista$run"
        ana.upload("$list.txt", "pan y leche $run".toByteArray(), "text/plain", inFamily(family, "drive"))
        val sharedId = awaitAsset(shared, family)
        enter("Familia")
        journey.waitFor(tile(sharedId), UPLOAD_MS)
        journey.navigate(Route.Files())
        journey.waitText("$list.txt", UPLOAD_MS)
        journey.navigate(Route.Search(query = list))
        journey.waitText("$list.txt")
        journey.navigate(Route.Photos)
        journey.waitFor(tile(sharedId))
        journey.capture("s4-before")

        device.pressHome()
        clearNotices()
        awaitValue("Ana removes Carlos", SETTLE_MS, stepMs = 1_000) {
            ana.call("DELETE", "/spaces/$family/members/$CARLOS")
        }
        val notice = awaitValue("the notice of the removal", REMOVAL_MS, stepMs = SYNC_EVERY_MS) {
            removalNotice().also { if (it == null) syncInBackground() }
        }
        repeat(2) {
            syncInBackground()
            Thread.sleep(QUIET_MS)
        }
        assertEquals("the only notice about spaces", listOf(removedTitle), spaceNotices().map { it.title() })
        assertEquals("told once", notice.postTime, removalNotice()?.postTime)

        device.openNotification()
        val card = device.wait(Until.findObject(By.text(removedTitle)), 30_000)
        checkNotNull(card) { "the notice is not in the shade" }.click()
        assertTrue("Bento opens", device.wait(Until.hasObject(By.pkg(journey.context.packageName).depth(0)), 30_000))
        journey.waitText(removedRow, 90_000)
        assertEquals("said once", 1, compose.onAllNodes(hasText(removedRow)).fetchSemanticsNodes().size)
        journey.capture("s4-removed")

        journey.navigate(Route.Photos)
        journey.waitFor(switcher(personal))
        val ownIds = own.map { name -> journey.timelineAssets().single { it.filename == name }.id }
        ownIds.forEach { journey.waitFor(tile(it)) }
        assertGone(tile(sharedId))
        journey.navigate(Route.Files())
        journey.waitFor(switcher(personal))
        // The folder where the camera's photos go: the list is there, so what is missing is missing.
        journey.waitFor(hasContentDescription(string(StringsR.string.files_item_options, "Fotos")))
        assertGone(hasText("$list.txt"))
        journey.navigate(Route.Search(query = list))
        journey.waitText(string(StringsR.string.search_empty_title, list))
        assertGone(hasText("$list.txt"))

        journey.navigate(Route.Photos)
        openSwitcher(personal)
        journey.waitText(removedRow)
        assertGone(hasText("Familia"))
        press(hasText(string(StringsR.string.spaces_ended_ok)) and hasClickAction())
        compose.waitUntil(SETTLE_MS) {
            compose.onAllNodes(hasText(removedRow), useUnmergedTree = true).fetchSemanticsNodes().isEmpty()
        }
        journey.capture("s4-dismissed")
        assertEquals("Mi espacio is as it was", own.sorted(), names().sorted())
    }

    /** S11. Carlos and Ana compare the same emojis in the same order, by name with TalkBack and at 200 % font too. */
    @Test
    fun s11_sameEmojisOnBothSides() {
        journey.firstRunWithoutBackup(CARLOS_NUMBER)
        val invitation = inviteToFamily()
        askToJoin(invitation)
        val asking = journey.readSafetyEmojis()
        journey.capture("s11-waiting")

        journey.close()
        fontScale(2f)
        journey.launch(journey.appLink(invitation.link))
        journey.waitText(waiting, 90_000)
        assertEquals("the same at 200 %", asking, journey.readSafetyEmojis())
        journey.capture("s11-waiting-200")

        admitCarlos(invitation, meanwhile = ::nudge)
        awaitOnPhone(invitation.space)
        val onAna = awaitValue("Carlos's emojis on Ana's device", SETTLE_MS, stepMs = 1_000) {
            ana.call("GET", "/spaces/${invitation.space}/members").getJSONArray("items").objects()
                .firstOrNull { it.getLong("user_id") == CARLOS }?.optJSONArray("safety_emojis")
        }
        assertEquals("the ones of the organizer", (0 until onAna.length()).map(onAna::getString), asking.emojis)

        journey.navigate(Route.SpacePeople(invitation.space))
        press(hasContentDescription(string(StringsR.string.spaces_people_menu, ANA_NAME)) and hasClickAction())
        journey.tap(string(StringsR.string.spaces_people_menu_verify))
        journey.waitText(string(StringsR.string.spaces_verify_title, ANA_NAME))
        assertEquals("the same in Personas", asking, journey.readSafetyEmojis())
        journey.capture("s11-verify-200")
    }

    /** S12. A folder pointed at "Familia" sends its new photos there and nowhere else; the old ones stay put. */
    @Test
    fun s12_folderGoesToFamily() {
        val old = listOf(photo(MediaSeeder.CAMERA, "old_cam"), photo(FAMILY_PATH, "old_family"))
        backUpBothFolders(old)
        val family = joinFamily()
        saveFolderInFamily(family)
        journey.capture("s12-destination")

        val shared = photo(FAMILY_PATH, "new_family")
        val own = photo(MediaSeeder.CAMERA, "new_cam")
        val received = awaitValue("the new photo on Ana's device", UPLOAD_MS) {
            nudge()
            familyOnAna(family).firstOrNull { it.getString("filename") == shared && it.has("added_by") }
        }
        assertEquals("added by Carlos", CARLOS, received.getJSONObject("added_by").getLong("user_id"))
        awaitValue("the camera photo in Mi espacio", UPLOAD_MS) { isBackedUp(own) }

        Thread.sleep(QUIET_MS) // anything sent to the wrong place would be on its way
        val inFamily = familyOnAna(family).map { it.getString("filename") }
        assertEquals("only the new one is in Familia", listOf(shared), inFamily)
        assertEquals("Mi espacio has the rest", (old + own).sorted(), names().sorted())
        assertEquals("Familia on the phone", listOf(shared), names(family))
    }

    /**
     * S12b. Ana removes Carlos: the backup of the folder pauses and says why, a new photo goes nowhere, and it is
     * saved once Carlos chooses again. The phone only believes it was removed after ten minutes of refusals.
     */
    @Test
    fun s12b_removedMemberPausesFolder() {
        val old = listOf(photo(MediaSeeder.CAMERA, "old_cam"), photo(FAMILY_PATH, "old_family"))
        backUpBothFolders(old)
        val family = joinFamily()
        saveFolderInFamily(family)

        awaitValue("Ana removes Carlos", SETTLE_MS, stepMs = 1_000) {
            ana.call("DELETE", "/spaces/$family/members/$CARLOS")
        }
        awaitValue("the phone knows it was removed", REMOVAL_MS, stepMs = 5_000) {
            nudge()
            spaceOnPhone(family)?.state == SpaceValues.REMOVED
        }
        val late = photo(FAMILY_PATH, "after_removal")
        awaitValue("the folder is paused", SETTLE_MS) {
            familySource()?.let { it.error == "space_ended" && it.state == "paused" }
        }
        runBlocking { backup.runNow() }
        Thread.sleep(QUIET_MS)
        assertEquals("Mi espacio is as it was", old.sorted(), names().sorted())
        assertTrue("nothing reached Familia", familyOnAna(family).isEmpty())

        journey.relaunch()
        journey.inLibrary(90_000)
        openChooser()
        val reason = hasText("Ese espacio ya no está", substring = true) or
            hasText("cuando terminó su espacio", substring = true)
        journey.waitFor(reason, 60_000)
        compose.onNode(reason).performScrollTo()
        journey.capture("s12b-paused")
        changeDestination(
            from = string(StringsR.string.spaces_backup_choose),
            to = personal,
            named = string(StringsR.string.spaces_transfer_personal)
        )
        awaitValue("the photo that waited", UPLOAD_MS) { isBackedUp(late) }
    }

    private fun string(@StringRes id: Int, vararg args: Any) = journey.string(id, *args)

    // Steps ---------------------------------------------------------------------------------------------------

    /** Onboarding as Carlos with the camera and "Family photos" on, until [photos] are in "Mi espacio". */
    private fun backUpBothFolders(photos: List<String>) {
        journey.toChooser { signInWithPhone(CARLOS_NUMBER) }
        journey.waitFor(hasContentDescription("Camera,", substring = true), 30_000)
        journey.reveal(FAMILY_FOLDER)
        journey.chooserRow(FAMILY_FOLDER).performClick()
        val total = media.bucketTotals(MediaSeeder.CAMERA).first + media.bucketTotals(FAMILY_PATH).first
        journey.applyChooser(primaryLabel(total))
        journey.finishOnboarding()
        awaitValue("both folders backed up", UPLOAD_MS) { photos.all(::isBackedUp) }
    }

    /** What Ana sends Carlos to let him into [space]. */
    private class Invitation(val space: String, val id: String, val link: String)

    /** Ana creates "Familia" and invites Carlos, who joins from this phone; returns its id once it works here. */
    private fun joinFamily(): String {
        val invitation = inviteToFamily()
        awaitValue("the phone asks to join", SETTLE_MS, stepMs = 1_000) {
            runBlocking { journey.phone.startSpaceJoin(SpaceLinkRequest(link = invitation.link)) }
        }
        admitCarlos(invitation, meanwhile = ::nudge)
        awaitOnPhone(invitation.space)
        return invitation.space
    }

    private fun inviteToFamily(): Invitation {
        ana.ensureVault()
        awaitValue("Ana can create a space", SETTLE_MS) { ana.call("GET", "/spaces").getBoolean("can_create") }
        val family = ana.call("POST", "/spaces", """{"name":"Familia","color":"green"}""").getString("id")
        val invite = awaitValue("an invitation", SETTLE_MS, stepMs = 1_000) {
            ana.call("POST", "/spaces/$family/invites")
        }
        return Invitation(family, invite.getString("id"), invite.getString("link"))
    }

    /** Ana sees that Carlos asks and lets him in. */
    private fun admitCarlos(invitation: Invitation, meanwhile: () -> Unit = {}) {
        val invites = "/spaces/${invitation.space}/invites"
        val asked = awaitValue("Carlos's request on Ana's device", SETTLE_MS, stepMs = 1_000) {
            meanwhile()
            ana.call("GET", invites).getJSONArray("items").objects().firstOrNull {
                it.getString("id") == invitation.id && it.getJSONArray("requests").length() > 0
            }
        }
        // Somebody new usually shows their keys once they are in: the ones of the request, if it came with any.
        val keys = asked.getJSONArray("introduced").objects().firstOrNull { it.getLong("user_id") == CARLOS }
        val approval = JSONObject()
            .put("user_id", CARLOS)
            .put("sign_pub", keys?.getString("sign_pub") ?: JSONObject.NULL)
            .put("emojis_match", false)
        ana.call("POST", "$invites/${invitation.id}/approve", approval.toString())
    }

    private fun awaitOnPhone(space: String) = awaitValue("Familia on the phone", SETTLE_MS, stepMs = 1_000) {
        nudge()
        spaceOnPhone(space)?.let { it.state == SpaceValues.ACTIVE && it.bootstrap == null && it.error == null }
    }

    /** Opens the link Ana sent, up to the page that waits for her. */
    private fun askToJoin(invitation: Invitation) {
        journey.close()
        journey.launch(journey.appLink(invitation.link))
        journey.waitText(string(StringsR.string.spaces_join_title, ANA_NAME, "Familia"), 90_000)
        press(hasText(string(StringsR.string.spaces_join_ask)) and hasClickAction())
        journey.waitText(waiting, SETTLE_MS)
    }

    /** Ana adds a photo to [space]; returns its name. */
    private fun photoOfAna(space: String): String = "IMG_ana_$run.jpg".also {
        ana.upload(it, media.jpeg(it), "image/jpeg", inFamily(space, "photos"))
    }

    private fun inFamily(space: String, mode: String) = mapOf("space_id" to space, "mode" to mode)

    /** Switches to [space] with the switcher of the top bar, once it is there. */
    private fun enter(space: String) {
        openSwitcher(personal)
        val row = hasText(space) and hasClickAction()
        journey.waitFor(row, SETTLE_MS, merged = true)
        compose.onNode(row).performClick()
        journey.waitFor(switcher(space))
    }

    private fun openSwitcher(current: String) {
        journey.waitFor(switcher(current))
        compose.onNode(switcher(current)).performClick()
        journey.waitText(string(StringsR.string.spaces_sheet_title))
    }

    private fun switcher(current: String) =
        hasContentDescription(string(StringsR.string.spaces_switch_label, current), substring = true)

    private fun tile(assetId: String) = hasTestTag("photos:tile:$assetId")

    private fun openTile(assetId: String) {
        journey.waitFor(tile(assetId), UPLOAD_MS)
        compose.onNode(tile(assetId)).performClick()
    }

    private fun assertGone(what: SemanticsMatcher) = assertTrue(
        "still on screen: ${what.description}",
        compose.onAllNodes(what, useUnmergedTree = true).fetchSemanticsNodes().isEmpty()
    )

    /** The text size of the whole phone, as Ajustes of the system changes it. */
    private fun fontScale(scale: Float) {
        shellCommand("settings put system font_scale $scale")
        awaitValue("text at $scale") { journey.context.resources.configuration.fontScale == scale }
    }

    /** The app's own background sync, which a phone runs about once an hour, now. */
    private fun syncInBackground() = BackgroundEntryPoint.get(journey.context).scheduler().enqueueFlush()

    /**
     * Carlos clears what was there from before: the recovery kit's reminder, which the first sync in the background
     * brings, and what is new in the space. With two notices at a time Android folds them into a bundle of its own,
     * which opens Bento and not what the notice is about.
     */
    private fun clearNotices() {
        awaitValue("the notice of the recovery kit", SETTLE_MS, stepMs = SYNC_EVERY_MS) {
            spaceNotices().any { it.title() == kitTitle }.also { if (!it) syncInBackground() }
        }
        awaitValue("a sync that brings no notices", SETTLE_MS, stepMs = 2 * QUIET_MS) {
            val left = spaceNotices().map { it.title() }
            if (left.isNotEmpty()) {
                notifications.cancelAll()
                syncInBackground()
            }
            check(left.isEmpty()) { "still there: $left" }
            true
        }
    }

    /** The notices of the channels where the ones about spaces come out. */
    private fun spaceNotices(): List<StatusBarNotification> = notifications.activeNotifications.filter {
        it.notification.channelId in setOf(BentoNotifications.CHANNEL_ATTENTION, AndroidSpaceNewsPoster.CHANNEL)
    }

    private fun removalNotice() = spaceNotices().firstOrNull { it.title() == removedTitle }

    private fun StatusBarNotification.title(): String =
        notification.extras.getCharSequence(Notification.EXTRA_TITLE).toString()

    /** Points "Family photos" at "Familia", which is [family]. */
    private fun saveFolderInFamily(family: String) {
        openChooser()
        changeDestination(from = personal, to = "Familia")
        assertEquals("the engine has it", family, familySource()?.spaceId)
    }

    /** Ajustes › Respaldo › Elige qué respaldar, with "Family photos" in sight. */
    private fun openChooser() {
        journey.navigate(Route.Settings("Backup"))
        press(hasText(string(StringsR.string.backup_folders_choose)) and hasClickAction())
        journey.waitFor(hasContentDescription("Camera,", substring = true), 60_000)
        journey.reveal(FAMILY_FOLDER)
    }

    /** [named]: what the question calls [to], "tu espacio" for "Mi espacio". */
    private fun changeDestination(from: String, to: String, named: String = to) {
        press(hasContentDescription(destination(from)))
        // The other folders' rows also say "Mi espacio": the choice is the one that is not a "Guardar en".
        val change = string(StringsR.string.spaces_backup_change, "", "").substringAfter(". ")
        val picker = hasContentDescription(change, substring = true)
        press(hasText(to) and hasClickAction() and picker.not())
        val button = hasText(string(StringsR.string.spaces_backup_confirm, named)) and hasClickAction() and isEnabled()
        journey.waitFor(button, 60_000, merged = true)
        compose.onNode(button).performClick()
        journey.waitFor(hasContentDescription(destination(to)), 60_000)
    }

    private fun destination(space: String) = string(StringsR.string.spaces_backup_change, FAMILY_FOLDER, space)

    private fun press(target: SemanticsMatcher) {
        journey.waitFor(target, 120_000, merged = true)
        compose.onNode(target).performScrollTo().performClick()
    }

    private fun photo(path: String, label: String): String = "IMG_${label}_$run.jpg".also { media.photo(path, it) }

    // What each device has ------------------------------------------------------------------------------------

    private fun isBackedUp(name: String): Boolean =
        journey.timelineAssets().any { it.filename == name && it.remoteState == "remote" }

    /** This run's photos in "Mi espacio", or in [space]. */
    private fun names(space: String? = null): List<String> =
        journey.timelineAssets(space = space).map { it.filename }.filter { run in it }

    /** The id [name] has on this phone, once it got to [space]. */
    private fun awaitAsset(name: String, space: String): String = awaitValue("$name on the phone", UPLOAD_MS) {
        journey.timelineAssets(space = space).firstOrNull { it.filename == name }?.id
    }

    private fun familyOnAna(space: String): List<JSONObject> = timelineOf(ana, space)

    private fun timelineOf(host: HostDevice, space: String): List<JSONObject> =
        host.call("GET", "/photos/timeline?space=$space&limit=200").getJSONArray("groups").objects()
            .flatMap { it.getJSONArray("assets").objects() }

    private fun spaceOnPhone(id: String): SpaceResponse? =
        runBlocking { journey.phone.listSpaces() }.items.firstOrNull { it.id == id }

    private fun familySource(): BackupSourceResponse? =
        runBlocking { backup.sources() }.firstOrNull { it.label == FAMILY_FOLDER }

    /**
     * Has the phone look at its spaces now instead of at its next tick, up to a minute away. It changes nothing: there
     * is no such space. Ana's device cannot be hurried: its API and its worker are separate processes, so it does its
     * part at its own next tick.
     */
    private fun nudge() {
        val nothing = SpaceUpdateRequest(color = null, name = null, notify = true)
        runCatching { runBlocking { journey.phone.updateSpace("none", nothing) } }
    }

    private fun JSONArray.objects(): List<JSONObject> = (0 until length()).map { getJSONObject(it) }

    private companion object {
        /** Carlos of the fake cloud's seeded people: his account and the national part of his number. */
        const val CARLOS = 777000002L
        const val CARLOS_NUMBER = "3000000002"
        const val ANA_NAME = "Ana Demo"
        const val FAMILY_FOLDER = "Family photos"
        const val FAMILY_PATH = "Pictures/$FAMILY_FOLDER/"
        const val SETTLE_MS = 240_000L
        const val UPLOAD_MS = 300_000L
        const val QUIET_MS = 10_000L
        const val SYNC_EVERY_MS = 45_000L

        /** Ten minutes of refusals, one a minute at most, and room for a slow emulator. */
        const val REMOVAL_MS = 18 * 60_000L
    }
}
