package dev.bento.feature.settings

import dev.bento.designsystem.component.CalloutTone
import dev.bento.strings.R as StringsR

/** The page a home section opens; Dispositivos shares the Cuenta page (the shell opens the devices screen itself). */
internal fun pageOf(section: SettingsSection): SettingsPageKey = when (section) {
    SettingsSection.General -> SettingsPageKey.General
    SettingsSection.Backup -> SettingsPageKey.Backup
    SettingsSection.Storage -> SettingsPageKey.Storage
    SettingsSection.Account, SettingsSection.Devices -> SettingsPageKey.Account
    SettingsSection.Search -> SettingsPageKey.Search
    SettingsSection.Telegram -> SettingsPageKey.Telegram
    SettingsSection.Advanced -> SettingsPageKey.Advanced
    SettingsSection.About -> SettingsPageKey.About
}

/** Where back goes from a compact page: Licencias returns to Acerca de, every other page to the home list (null). */
internal fun parentPageOf(page: SettingsPageKey): SettingsPageKey? = if (page ==
    SettingsPageKey.Licenses
) {
    SettingsPageKey.About
} else {
    null
}

/** The list-detail highlight: the row of the open page, never Dispositivos (it leaves Ajustes). */
internal fun isSectionSelected(section: SettingsSection, selected: SettingsPageKey?): Boolean =
    selected != null && section != SettingsSection.Devices && pageOf(section) == selected

/** The device count shown on the Dispositivos row; hidden while unknown or zero. */
internal fun devicesBadge(devices: Int?): Int? = devices?.takeIf { it > 0 }

/** Title and summary string resources of a home section row. */
internal fun sectionTexts(section: SettingsSection): Pair<Int, Int> = when (section) {
    SettingsSection.General ->
        StringsR.string.settings_section_general to
            StringsR.string.settings_section_general_summary

    SettingsSection.Backup -> StringsR.string.settings_section_backup to StringsR.string.settings_section_backup_summary

    SettingsSection.Storage ->
        StringsR.string.settings_section_storage to
            StringsR.string.settings_section_storage_summary

    SettingsSection.Account ->
        StringsR.string.settings_section_account to
            StringsR.string.settings_section_account_summary

    SettingsSection.Devices ->
        StringsR.string.settings_section_devices to
            StringsR.string.settings_section_devices_summary

    SettingsSection.Search -> StringsR.string.settings_section_search to StringsR.string.settings_section_search_summary

    SettingsSection.Telegram ->
        StringsR.string.settings_section_telegram to
            StringsR.string.settings_section_telegram_summary

    SettingsSection.Advanced ->
        StringsR.string.settings_section_advanced to
            StringsR.string.settings_section_advanced_summary

    SettingsSection.About -> StringsR.string.settings_section_about to StringsR.string.settings_section_about_summary
}

/** The account card's second line before the vault status arrives: loading while it may still come, else local. */
internal fun accountUsageFallback(loading: Boolean, signedIn: Boolean): Int =
    if (loading || signedIn) StringsR.string.common_state_loading else StringsR.string.settings_account_local

internal fun initialsOf(name: String): String =
    name.split(' ').filter { it.isNotBlank() }.take(2).joinToString("") { it.first().uppercase() }.ifEmpty { "B" }

/** "@usuario · +57 •••• 4567", or null when Telegram gave neither. */
internal fun accountSupporting(username: String?, phoneMasked: String?): String? =
    listOfNotNull(username?.let { "@$it" }, phoneMasked).joinToString(" · ").ifEmpty { null }

/** Recovery kit summary: none without a vault ([stale] null), else stale, saved or pending. */
internal fun recoverySummary(stale: Boolean?, saved: Boolean?): Int? = when {
    stale == null -> null
    stale -> StringsR.string.settings_recovery_stale
    saved == true -> StringsR.string.settings_recovery_saved
    else -> StringsR.string.settings_recovery_pending
}

internal fun lockSummary(lockAvailable: Boolean): Int =
    if (lockAvailable) StringsR.string.settings_lock_summary else StringsR.string.settings_lock_unavailable

/** The lock switch stays usable while on, so a phone that lost its screen lock can still turn it off. */
internal fun lockSwitchEnabled(lockAvailable: Boolean, lockEnabled: Boolean): Boolean = lockAvailable || lockEnabled

internal fun diagnosticTone(result: DiagnosticResult): CalloutTone =
    if (result == DiagnosticResult.Saved) CalloutTone.Success else CalloutTone.Danger

internal fun diagnosticMessage(result: DiagnosticResult): Int =
    if (result ==
        DiagnosticResult.Saved
    ) {
        StringsR.string.settings_diagnostic_saved
    } else {
        StringsR.string.common_error_generic
    }

/** The relay URL the user set, or null for the default relay. */
internal fun customRelayUrl(phone: PhoneSettings?): String? = phone?.relayUrl?.ifBlank { null }

internal fun storageModeText(backend: String?): Int = when (backend) {
    "local" -> StringsR.string.settings_storage_mode_local
    "fake" -> StringsR.string.settings_storage_mode_fake
    null -> StringsR.string.common_state_loading
    else -> StringsR.string.settings_storage_mode_telegram
}

/** The site's terms page, or null when no public site is configured. */
internal fun termsUrl(siteUrl: String): String? = if (siteUrl.isNotBlank()) "${siteUrl.trimEnd('/')}/terms" else null

/** A typed relay URL is invalid only once something is typed and it is not an allowed relay URL. */
internal fun relayInputInvalid(text: String): Boolean = text.isNotEmpty() && !RelayUrls.valid(text)

internal fun relayPlaceholder(defaultRelayUrl: String): String = defaultRelayUrl.ifBlank { "wss://" }

/** Relay URLs must be `wss://` (or `ws://` to loopback in development); android-runtime.md §10 "relay over wss". */
object RelayUrls {
    fun valid(url: String): Boolean {
        val uri = runCatching { java.net.URI(url) }.getOrNull() ?: return false
        val host = uri.host ?: return false
        return when (uri.scheme) {
            "wss" -> true
            "ws" -> host == "127.0.0.1" || host == "localhost" || host == "10.0.2.2"
            else -> false
        }
    }
}
