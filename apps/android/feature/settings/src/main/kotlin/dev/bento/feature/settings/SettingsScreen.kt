package dev.bento.feature.settings

import android.content.Intent
import android.net.Uri
import android.os.Build
import android.provider.Settings
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.core.net.toUri
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.feature.recovery.findActivity
import dev.bento.strings.R as StringsR
import dev.bento.trust.DeviceAuth
import java.time.LocalDate

/** Where Ajustes leads outside its own pages (the shell decides the routes). */
data class SettingsNavigation(
    val onBack: () -> Unit = {},
    val onDevices: () -> Unit = {},
    val onRecovery: () -> Unit = {},
    val onReconnect: () -> Unit = {},
    val onImportTelegram: () -> Unit = {},
    val onSignedOut: () -> Unit = {},
    /** The Espacios group (feature/spaces); empty while shared spaces are off. */
    val spacesRow: @Composable () -> Unit = {},
    /** How each space syncs, in Avanzado (feature/spaces); empty without shared spaces. */
    val spacesSync: @Composable () -> Unit = {}
)

/** Every interaction of the Ajustes pages; defaults are no-ops for previews and screenshots. */
data class SettingsActions(
    val onTheme: (ThemeChoice) -> Unit = {},
    val onLock: (Boolean) -> Unit = {},
    val onLockTimeout: (LockTimeout) -> Unit = {},
    val onHideRecents: (Boolean) -> Unit = {},
    val onMemories: (Boolean) -> Unit = {},
    val onDeletePublicLink: suspend (String) -> Boolean = { true },
    val onTelemetry: (Boolean) -> Unit = {},
    val onLanguage: (String) -> Unit = {},
    val onSystemLanguage: () -> Unit = {},
    val onOcr: (Boolean) -> Unit = {},
    val onAskSignOut: (Boolean) -> Unit = {},
    val onSignOut: () -> Unit = {},
    val onExportDiagnostics: () -> Unit = {},
    val onClearDiagnostic: () -> Unit = {},
    val onEditRelay: (Boolean) -> Unit = {},
    val onRelay: (String) -> Unit = {},
    val onAskReset: (Boolean) -> Unit = {},
    val onReset: () -> Unit = {},
    val onOpenUrl: (String) -> Unit = {}
)

/**
 * Ajustes (product/android.md §9): account card, then the sections. Compact windows drill in (shared-axis X by the
 * shell's predictive back); ≥ 840 dp is list-detail. Dispositivos and the recovery kit are agent 38's screens.
 */
@Composable
fun SettingsScreen(
    navigation: SettingsNavigation,
    modifier: Modifier = Modifier,
    initialSection: SettingsSection? = null,
    siteUrl: String = "",
    updateRow: @Composable () -> Unit = {},
    viewModel: SettingsViewModel = hiltViewModel()
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    val context = LocalContext.current
    val activity = context.findActivity()
    androidx.lifecycle.compose.LifecycleEventEffect(androidx.lifecycle.Lifecycle.Event.ON_RESUME) {
        viewModel.refresh()
    }
    val diagnostics = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("text/plain")) { uri ->
        uri?.let(viewModel::exportDiagnostics)
    }
    val lockTitle = stringResource(StringsR.string.settings_lock_prompt_title)
    val lockSubtitle = stringResource(StringsR.string.settings_lock_prompt_subtitle)
    val actions = SettingsActions(
        onTheme = viewModel::setTheme,
        onLock = { enable ->
            if (!enable || activity == null) {
                viewModel.setLockEnabled(enable)
            } else {
                DeviceAuth.prompt(activity, lockTitle, lockSubtitle) { ok -> if (ok) viewModel.setLockEnabled(true) }
            }
        },
        onLockTimeout = viewModel::setLockTimeout,
        onHideRecents = viewModel::setHideInRecents,
        onMemories = viewModel::setMemoriesEnabled,
        onDeletePublicLink = viewModel::deletePublicLink,
        onTelemetry = viewModel::setTelemetry,
        onLanguage = { tag ->
            viewModel.setLanguage(tag)
            activity?.recreate()
        },
        onSystemLanguage = {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                context.startActivity(
                    Intent(Settings.ACTION_APP_LOCALE_SETTINGS, Uri.fromParts("package", context.packageName, null))
                        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                )
            }
        },
        onOcr = viewModel::setOcr,
        onAskSignOut = viewModel::askSignOut,
        onSignOut = { viewModel.signOut(navigation.onSignedOut) },
        onExportDiagnostics = { diagnostics.launch("bento-diagnostico-${LocalDate.now()}.txt") },
        onClearDiagnostic = viewModel::clearDiagnostic,
        onEditRelay = viewModel::editRelay,
        onRelay = viewModel::setRelayUrl,
        onAskReset = viewModel::askReset,
        onReset = viewModel::reset,
        onOpenUrl = { url ->
            context.startActivity(Intent(Intent.ACTION_VIEW, url.toUri()).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        }
    )
    SettingsContent(state, actions, navigation, modifier, initialSection, siteUrl, updateRow = updateRow)
}

/** Pages Ajustes shows itself (sections plus the licenses list). */
enum class SettingsPageKey { General, Backup, Storage, Account, Search, Telegram, Advanced, About, Licenses }

@Composable
fun SettingsContent(
    state: SettingsUiState,
    actions: SettingsActions,
    navigation: SettingsNavigation,
    modifier: Modifier = Modifier,
    initialSection: SettingsSection? = null,
    siteUrl: String = "",
    backupPage: @Composable (onBack: (() -> Unit)?) -> Unit = { BackupSettingsScreen(it) },
    storagePage: @Composable (onBack: (() -> Unit)?) -> Unit = { StorageScreen(it) },
    updateRow: @Composable () -> Unit = {},
    searchPage: @Composable (SettingsUiState, SettingsActions, (() -> Unit)?) -> Unit = { s, a, back ->
        SearchPageWithSmartSearch(s, a, back)
    }
) {
    var page by rememberSaveable { mutableStateOf(initialSection?.let(::pageOf)) }
    val open: (SettingsSection) -> Unit = { section ->
        if (section == SettingsSection.Devices) navigation.onDevices() else page = pageOf(section)
    }
    val slots = SettingsPageSlots(siteUrl, backupPage, storagePage, updateRow, searchPage)
    BoxWithConstraints(modifier.fillMaxSize().background(BentoTheme.colors.tray)) {
        val wide = maxWidth >= 840.dp
        val current = page
        if (wide) {
            Row(Modifier.fillMaxSize()) {
                Box(Modifier.width(360.dp).fillMaxHeight()) {
                    SettingsHome(
                        state,
                        navigation.onBack,
                        open,
                        selected = current ?: SettingsPageKey.General,
                        spacesRow = navigation.spacesRow
                    )
                }
                Box(Modifier.weight(1f).fillMaxHeight()) {
                    SettingsPageContent(current ?: SettingsPageKey.General, state, actions, navigation, slots, null) {
                        page = it
                    }
                }
            }
        } else if (current == null) {
            SettingsHome(state, navigation.onBack, open, selected = null, spacesRow = navigation.spacesRow)
        } else {
            val back = { page = parentPageOf(current) }
            BackHandler(onBack = back)
            SettingsPageContent(current, state, actions, navigation, slots, back) { page = it }
        }
    }
    SettingsDialogs(state, actions)
}

/** What the host injects into the pages: the site for links, the backup/storage pages and the update row. */
private class SettingsPageSlots(
    val siteUrl: String,
    val backupPage: @Composable (onBack: (() -> Unit)?) -> Unit,
    val storagePage: @Composable (onBack: (() -> Unit)?) -> Unit,
    val updateRow: @Composable () -> Unit,
    val searchPage: @Composable (SettingsUiState, SettingsActions, (() -> Unit)?) -> Unit
)

/** Búsqueda with its search-by-meaning section (its own view model: it polls while the model downloads). */
@Composable
private fun SearchPageWithSmartSearch(
    state: SettingsUiState,
    actions: SettingsActions,
    onBack: (() -> Unit)?,
    smartSearch: SmartSearchViewModel = hiltViewModel()
) {
    val smartState by smartSearch.state.collectAsStateWithLifecycle()
    SearchPage(state, actions, onBack, smartState, smartSearch.actions)
}

@Composable
private fun SettingsPageContent(
    page: SettingsPageKey,
    state: SettingsUiState,
    actions: SettingsActions,
    navigation: SettingsNavigation,
    slots: SettingsPageSlots,
    onBack: (() -> Unit)?,
    onOpen: (SettingsPageKey) -> Unit
) {
    when (page) {
        SettingsPageKey.General -> GeneralPage(state, actions, onBack)

        SettingsPageKey.Backup -> slots.backupPage(onBack)

        SettingsPageKey.Storage -> slots.storagePage(onBack)

        SettingsPageKey.Account -> AccountPage(state, actions, navigation, onBack)

        SettingsPageKey.Search -> slots.searchPage(state, actions, onBack)

        SettingsPageKey.Telegram -> TelegramPage(navigation, onBack)

        SettingsPageKey.Advanced -> AdvancedPage(state, actions, onBack, navigation.spacesSync)

        SettingsPageKey.About -> AboutPage(state, actions, slots.siteUrl, onBack, slots.updateRow) {
            onOpen(SettingsPageKey.Licenses)
        }

        SettingsPageKey.Licenses -> LicensesPage(onBack)
    }
}
