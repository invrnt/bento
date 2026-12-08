package dev.bento.feature.settings

import dev.bento.designsystem.component.CalloutTone
import dev.bento.strings.R as StringsR
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Pure decisions behind the Ajustes home and its small pages (navigation, labels, enabled states). */
class SettingsSectionsLogicTest {
    @Test
    fun sectionsOpenTheirPagesAndDevicesSharesAccount() {
        assertEquals(SettingsPageKey.Account, pageOf(SettingsSection.Devices))
        assertEquals(SettingsPageKey.Account, pageOf(SettingsSection.Account))
        assertEquals(SettingsPageKey.About, pageOf(SettingsSection.About))
        SettingsSection.entries.filter { it != SettingsSection.Devices }.forEach { section ->
            assertEquals(section.name, pageOf(section).name)
        }
    }

    @Test
    fun backFromLicensesReturnsToAboutElseHome() {
        assertEquals(SettingsPageKey.About, parentPageOf(SettingsPageKey.Licenses))
        SettingsPageKey.entries.filter { it != SettingsPageKey.Licenses }.forEach { assertNull(parentPageOf(it)) }
    }

    @Test
    fun selectionHighlightsTheOpenPageButNeverDevices() {
        assertTrue(isSectionSelected(SettingsSection.Account, SettingsPageKey.Account))
        assertFalse(isSectionSelected(SettingsSection.Devices, SettingsPageKey.Account))
        assertFalse(isSectionSelected(SettingsSection.General, null))
        assertFalse(isSectionSelected(SettingsSection.General, SettingsPageKey.Backup))
    }

    @Test
    fun devicesBadgeHidesUnknownAndZero() {
        assertNull(devicesBadge(null))
        assertNull(devicesBadge(0))
        assertEquals(3, devicesBadge(3))
    }

    @Test
    fun sectionTextsPairTitleWithSummary() {
        assertEquals(
            StringsR.string.settings_section_devices to StringsR.string.settings_section_devices_summary,
            sectionTexts(SettingsSection.Devices)
        )
        assertEquals(SettingsSection.entries.size, SettingsSection.entries.map { sectionTexts(it).first }.toSet().size)
    }

    @Test
    fun accountCardAndRows() {
        assertEquals(StringsR.string.common_state_loading, accountUsageFallback(loading = true, signedIn = false))
        assertEquals(StringsR.string.common_state_loading, accountUsageFallback(loading = false, signedIn = true))
        assertEquals(StringsR.string.settings_account_local, accountUsageFallback(loading = false, signedIn = false))
        assertEquals("@ana · +57 •••• 4567", accountSupporting("ana", "+57 •••• 4567"))
        assertEquals("+57 •••• 4567", accountSupporting(null, "+57 •••• 4567"))
        assertNull(accountSupporting(null, null))
    }

    @Test
    fun recoverySummaryFollowsTheKit() {
        assertNull(recoverySummary(stale = null, saved = null))
        assertEquals(StringsR.string.settings_recovery_stale, recoverySummary(stale = true, saved = true))
        assertEquals(StringsR.string.settings_recovery_saved, recoverySummary(stale = false, saved = true))
        assertEquals(StringsR.string.settings_recovery_pending, recoverySummary(stale = false, saved = false))
    }

    @Test
    fun lockSwitchStaysUsableWhileOn() {
        assertEquals(StringsR.string.settings_lock_summary, lockSummary(true))
        assertEquals(StringsR.string.settings_lock_unavailable, lockSummary(false))
        assertTrue(lockSwitchEnabled(lockAvailable = false, lockEnabled = true))
        assertFalse(lockSwitchEnabled(lockAvailable = false, lockEnabled = false))
    }

    @Test
    fun advancedAndAboutLabels() {
        assertEquals(CalloutTone.Success, diagnosticTone(DiagnosticResult.Saved))
        assertEquals(CalloutTone.Danger, diagnosticTone(DiagnosticResult.Failed))
        assertEquals(StringsR.string.settings_diagnostic_saved, diagnosticMessage(DiagnosticResult.Saved))
        assertEquals(StringsR.string.common_error_generic, diagnosticMessage(DiagnosticResult.Failed))
        assertNull(customRelayUrl(null))
        assertNull(customRelayUrl(PhoneSettings(revision = 1, relayUrl = " ")))
        assertEquals(
            "wss://relay.bento.example",
            customRelayUrl(PhoneSettings(revision = 1, relayUrl = "wss://relay.bento.example"))
        )
        assertEquals(StringsR.string.settings_storage_mode_local, storageModeText("local"))
        assertEquals(StringsR.string.settings_storage_mode_fake, storageModeText("fake"))
        assertEquals(StringsR.string.common_state_loading, storageModeText(null))
        assertEquals(StringsR.string.settings_storage_mode_telegram, storageModeText("telegram"))
        assertNull(termsUrl(" "))
        assertEquals("https://bento.example/terms", termsUrl("https://bento.example/"))
    }

    @Test
    fun relayInput() {
        assertFalse(relayInputInvalid(""))
        assertFalse(relayInputInvalid("wss://relay.bento.example"))
        assertTrue(relayInputInvalid("https://relay.bento.example"))
        assertEquals("wss://", relayPlaceholder(""))
        assertEquals("wss://relay.bento.example", relayPlaceholder("wss://relay.bento.example"))
    }
}
