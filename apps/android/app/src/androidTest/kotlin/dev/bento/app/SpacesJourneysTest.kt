package dev.bento.app

import android.Manifest
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isEnabled
import androidx.compose.ui.test.junit4.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.rule.GrantPermissionRule
import dev.bento.api.generated.BackupSourceResponse
import dev.bento.api.generated.SpaceLinkRequest
import dev.bento.api.generated.SpaceResponse
import dev.bento.api.generated.SpaceUpdateRequest
import dev.bento.app.navigation.Route
import dev.bento.data.Invalidations
import dev.bento.data.SpaceValues
import dev.bento.feature.settings.BackupRepository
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
 * Shared-space journeys S12 and S12b (testing/android-journeys.md): the phone is Carlos's and the host desktop, on the
 * same fake cloud, is Ana's. Run by `feature/spaces/e2e/run_journeys.sh`, with a fresh cloud per journey and shared
 * spaces turned on for both through their debug settings. Joining is S1's subject, so here the phone asks through its
 * own API; the backup folder is always changed on screen.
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
    private val backup = BackupRepository(journey.phone, Invalidations())
    private val media = MediaSeeder(journey.context)
    private val run = java.lang.Long.toString(System.currentTimeMillis() % 1_000_000, 36)

    @After
    fun close() {
        journey.scenario?.close()
        media.cleanup()
    }

    // Journeys ------------------------------------------------------------------------------------------------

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
        changeDestination(from = "Elige un espacio", to = "Mi espacio", confirm = "Guardar en tu espacio")
        awaitValue("the photo that waited", UPLOAD_MS) { isBackedUp(late) }
    }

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

    /** Ana creates "Familia" and lets Carlos in; returns its id once the phone can use it. */
    private fun joinFamily(): String {
        ana.ensureVault()
        awaitValue("Ana can create a space", SETTLE_MS) { ana.call("GET", "/spaces").getBoolean("can_create") }
        val family = ana.call("POST", "/spaces", """{"name":"Familia","color":"green"}""").getString("id")
        val invite = awaitValue("an invitation", SETTLE_MS, stepMs = 1_000) {
            nudge()
            ana.call("POST", "/spaces/$family/invites")
        }
        awaitValue("the phone asks to join", SETTLE_MS, stepMs = 1_000) {
            runBlocking { journey.phone.startSpaceJoin(SpaceLinkRequest(link = invite.getString("link"))) }
        }
        val inviteId = invite.getString("id")
        val asked = awaitValue("Carlos's request on Ana's device", SETTLE_MS, stepMs = 1_000) {
            nudge()
            ana.call("GET", "/spaces/$family/invites").getJSONArray("items").objects().firstOrNull {
                it.getString("id") == inviteId && it.getJSONArray("requests").length() > 0
            }
        }
        // Somebody new usually shows their keys once they are in: the ones of the request, if it came with any.
        val keys = asked.getJSONArray("introduced").objects().firstOrNull { it.getLong("user_id") == CARLOS }
        val approval = JSONObject()
            .put("user_id", CARLOS)
            .put("sign_pub", keys?.getString("sign_pub") ?: JSONObject.NULL)
            .put("emojis_match", false)
        ana.call("POST", "/spaces/$family/invites/$inviteId/approve", approval.toString())
        awaitValue("Familia on the phone", SETTLE_MS, stepMs = 1_000) {
            nudge()
            spaceOnPhone(family)?.let { it.state == SpaceValues.ACTIVE && it.bootstrap == null && it.error == null }
        }
        return family
    }

    /** Points "Family photos" at "Familia", which is [family]. */
    private fun saveFolderInFamily(family: String) {
        openChooser()
        changeDestination(from = "Mi espacio", to = "Familia", confirm = "Guardar en Familia")
        assertEquals("the engine has it", family, familySource()?.spaceId)
    }

    /** Ajustes › Respaldo › Elige qué respaldar, with "Family photos" in sight. */
    private fun openChooser() {
        journey.navigate(Route.Settings("Backup"))
        press(hasText("Elige qué respaldar") and hasClickAction())
        journey.waitFor(hasContentDescription("Camera,", substring = true), 60_000)
        journey.reveal(FAMILY_FOLDER)
    }

    private fun changeDestination(from: String, to: String, confirm: String) {
        press(hasContentDescription(destination(from)))
        // The other folders' rows also say "Mi espacio": the choice is the one that is not a "Guardar en".
        val picker = hasContentDescription("Cambiar de espacio", substring = true)
        press(hasText(to) and hasClickAction() and picker.not())
        val button = hasText(confirm) and hasClickAction() and isEnabled()
        journey.waitFor(button, 60_000, merged = true)
        compose.onNode(button).performClick()
        journey.waitFor(hasContentDescription(destination(to)), 60_000)
    }

    private fun destination(space: String) = "Guardar «$FAMILY_FOLDER» en $space. Cambiar de espacio"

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

    private fun familyOnAna(space: String): List<JSONObject> =
        ana.call("GET", "/photos/timeline?space=$space&limit=200").getJSONArray("groups").objects()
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
        const val FAMILY_FOLDER = "Family photos"
        const val FAMILY_PATH = "Pictures/$FAMILY_FOLDER/"
        const val SETTLE_MS = 240_000L
        const val UPLOAD_MS = 300_000L
        const val QUIET_MS = 10_000L

        /** Ten minutes of refusals, one a minute at most, and room for a slow emulator. */
        const val REMOVAL_MS = 18 * 60_000L
    }
}
