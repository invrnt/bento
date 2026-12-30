package dev.bento.feature.settings

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.runtime.Composable
import androidx.compose.ui.test.junit4.createComposeRule
import dev.bento.api.BentoJson
import dev.bento.api.generated.FreeUpSpaceItemResponse
import dev.bento.api.generated.FreeUpSpacePreviewResponse
import dev.bento.api.generated.LocalStorageResponse
import dev.bento.api.generated.TelegramAccountResponse
import dev.bento.api.generated.VaultStatusResponse
import dev.bento.testing.BentoScreenshots
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** Roborazzi goldens of every settings/backup state (light, dark, 200 %, compact, expanded). */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(qualifiers = BentoScreenshots.QUALIFIERS)
class SettingsScreenshotTest {
    @get:Rule
    val compose = createComposeRule()

    private fun shot(name: String, content: @Composable () -> Unit) = BentoScreenshots.capture(
        compose,
        "screenshots",
        name,
        content
    )

    private val now = java.time.Instant.parse("2026-11-24T10:00:00Z").toEpochMilli()
    private fun folder(id: String, name: String, kind: BucketKind, count: Int, bytes: Long) =
        BucketRow(id, id, name, kind, count, sizeBytes = bytes, recommended = kind == BucketKind.Camera)

    private val buckets = listOf(
        folder(
            "b_cam",
            "Cámara",
            BucketKind.Camera,
            1240,
            6_400_000_000
        ).copy(sourceId = "s1", enabled = true, pending = 340),
        folder(
            "b_shots",
            "Capturas de pantalla",
            BucketKind.Screenshots,
            96,
            120_000_000
        ).copy(sourceId = "s2", enabled = true),
        folder("b_wa", "WhatsApp Images", BucketKind.Messaging, 3012, 2_400_000_000)
    )

    /** The mockup of docs/design/photo-backup.md §1. */
    private val chooserFolders = listOf(
        folder("b_cam", "Cámara", BucketKind.Camera, 3412, 18_200_000_000),
        folder("b_shots", "Capturas de pantalla", BucketKind.Screenshots, 880, 1_100_000_000),
        folder("b_wa", "WhatsApp Images", BucketKind.Messaging, 6104, 4_900_000_000),
        folder("b_tg", "Telegram", BucketKind.Messaging, 410, 600_000_000),
        folder("b_dl", "Descargas", BucketKind.Downloads, 95, 200_000_000),
        folder("b_ig", "Instagram", BucketKind.Apps, 61, 100_000_000).copy(isNew = true),
        folder("b_snap", "Snapseed", BucketKind.Apps, 40, 90_000_000),
        folder("b_pin", "Pinterest", BucketKind.Apps, 22, 30_000_000),
        folder("b_cap", "CapCut", BucketKind.Apps, 9, 400_000_000),
        folder("b_doc", "Documentos", BucketKind.Other, 4, 2_000_000)
    )
    private val chooserState = BackupUiState(
        loading = false,
        access = MediaAccess.Full,
        location = true,
        buckets = chooserFolders,
        settings = PhoneSettings(revision = 1),
        policy = BackupPolicy(),
        unmetered = false,
        chooser = BackupChooser.initial(chooserFolders, BackupPolicy())
    )
    private val base = BackupUiState(
        loading = false,
        access = MediaAccess.Full,
        location = true,
        buckets = buckets,
        settings = PhoneSettings(revision = 1),
        status = BackupStatus(
            pending = 340,
            waiting = mapOf("wifi" to 340),
            lastBackupAt = "2026-11-24T09:57:00+00:00"
        ),
        policy = BackupPolicy()
    )
    private val account =
        TelegramAccountResponse("Ana García", "+57 •••• 4567", premium = false, userId = 1, username = "ana")
    private val vault = BentoJson.decodeFromString(
        VaultStatusResponse.serializer(),
        """{"created_at":"2026-01-01T00:00:00+00:00","devices_count":3,"other_vaults":0,"recovery_kit_saved":true,
        "state":"ready",
        "usage":{"bytes":1320000000000,"files":18000},"vault_id":"v1"}"""
    )
    private val settings = SettingsUiState(
        loading = false,
        account = account,
        signedIn = true,
        vault = vault,
        phone = PhoneSettings(revision = 1),
        storageBackend = "telegram",
        lockAvailable = true,
        appVersion = "0.1.0"
    )

    @Test fun backupWaitingWifi() = shot("backup-waiting-wifi") {
        BackupSettingsContent(base, BackupActions(), now, onBack = {})
    }

    @Test fun backupDone() = shot("backup-done") {
        BackupSettingsContent(
            base.copy(
                status = BackupStatus(lastBackupAt = "2026-11-24T09:57:00+00:00")
            ),
            BackupActions(),
            now,
            onBack = {
            }
        )
    }

    @Test fun backupPartial() = shot("backup-partial") {
        BackupSettingsContent(
            base.copy(
                access = MediaAccess.Partial,
                visibleCount = 12,
                showLocationNotice = true
            ),
            BackupActions(),
            now,
            onBack = {
            }
        )
    }

    @Test fun backupRevoked() = shot("backup-revoked") {
        BackupSettingsContent(base.copy(access = MediaAccess.Denied), BackupActions(), now, onBack = {})
    }

    @Test fun backupPausedLowBatteryStalled() = shot("backup-paused-stalled") {
        BackupSettingsContent(
            base.copy(
                policy = BackupPolicy(effectivePaused = true),
                stalled = true
            ),
            BackupActions(),
            now,
            onBack = {
            }
        )
    }

    @Test fun backupOffDenied() = shot("backup-off-denied") {
        BackupSettingsContent(
            base.copy(
                access = MediaAccess.Denied,
                deniedThisSession = true,
                buckets = buckets.map {
                    it.copy(enabled = false)
                }
            ),
            BackupActions(),
            now,
            onBack = {}
        )
    }

    @Test fun backupLoading() = shot("backup-loading") {
        BackupSettingsContent(BackupUiState(), BackupActions(), now, onBack = {})
    }

    @Test fun backupError() = shot("backup-error") {
        BackupSettingsContent(BackupUiState(loading = false, loadFailed = true), BackupActions(), now, onBack = {})
    }

    @Test fun setupStep() = shot("setup") {
        BackupSetupContent(BackupUiState(loading = false, settings = PhoneSettings(revision = 1)), BackupActions())
    }

    @Test fun setupDenied() = shot("setup-denied") {
        BackupSetupContent(
            BackupUiState(loading = false, deniedThisSession = true, settings = PhoneSettings(revision = 1)),
            BackupActions()
        )
    }

    @Test fun chooser() = shot("chooser") { BackupChooserContent(chooserState, BackupActions(), onBack = {}) }

    @Test fun chooserEmptyCamera() = shot("chooser-empty-camera") {
        val rows = listOf(
            BucketRow(BucketRow.CAMERA_KEY, null, "Cámara", BucketKind.Camera, 0, recommended = true),
            folder("b_wa", "WhatsApp Images", BucketKind.Messaging, 6104, 4_900_000_000)
        )
        BackupChooserContent(
            chooserState.copy(buckets = rows, unmetered = true, chooser = BackupChooser.initial(rows, BackupPolicy())),
            BackupActions(),
            onBack = {}
        )
    }

    @Test fun chooserSincePrompt() = shot("chooser-since") {
        Column { SinceSheetBody(chooserFolders[2], BackupActions()) }
    }

    @Test fun backupNewFolder() = shot("backup-new-folder") {
        val snapseed = folder("b_snap", "Snapseed", BucketKind.Apps, 40, 90_000_000).copy(isNew = true)
        BackupSettingsContent(base.copy(buckets = buckets + snapseed), BackupActions(), now, onBack = {})
    }

    @Test fun freeUpPreview() = shot("free-up-preview") {
        FreeUpSheetBody(
            FreeUpState.Preview(
                FreeUpSpacePreviewResponse(
                    count = 860,
                    items = List(860) { FreeUpSpaceItemResponse("a$it", "$it", 3_720_930) },
                    totalBytes = 3_200_000_000
                )
            ),
            BackupActions()
        )
    }

    @Test fun freeUpDone() = shot("free-up-done") {
        FreeUpSheetBody(FreeUpState.Done(860, 3_200_000_000), BackupActions())
    }

    @Test fun storage() = shot("storage") {
        StorageContent(
            StorageUiState(
                loading = false,
                usage = LocalStorageResponse(1_100_000_000, 420, 2_000_000_000, 300_000_000, 12, 250_000_000),
                offline = listOf(OfflineItem("a1", "Contrato 2026.pdf"), OfflineItem("a2", "Pasaporte.jpg"))
            ),
            StorageActions(),
            onBack = {}
        )
    }

    @Test fun home() = shot("home") {
        SettingsContent(settings, SettingsActions(), SettingsNavigation(), backupPage = {}, storagePage = {})
    }

    @Test fun general() = shot("general") {
        GeneralPage(
            settings.copy(
                prefs = LocalPrefs(lockEnabled = true, lockTimeout = LockTimeout.FiveMinutes)
            ),
            SettingsActions(),
            onBack = {
            }
        )
    }

    @Test fun account() = shot("account") {
        AccountPage(settings, SettingsActions(), SettingsNavigation(), onBack = {})
    }

    @Test fun search() = shot("search") { SearchPage(settings, SettingsActions(), onBack = {}) }

    private fun smart(json: String) = SmartSearchUiState(
        status = BentoJson.decodeFromString(dev.bento.api.generated.SmartSearchStatusResponse.serializer(), json)
    )

    @Test fun searchSmartOff() = shot("search_smart_off") {
        SearchPage(settings, SettingsActions(), onBack = {}, smartSearch = smart(smartSearchStatus("off")))
    }

    @Test fun searchSmartDownloading() = shot("search_smart_downloading") {
        SearchPage(
            settings,
            SettingsActions(),
            onBack = {},
            smartSearch = smart(smartSearchStatus("downloading", bytesDone = 123_000_000))
        )
    }

    @Test fun searchSmartReady() = shot("search_smart_ready") {
        SearchPage(settings, SettingsActions(), onBack = {}, smartSearch = smart(smartSearchStatus("ready")))
    }

    @Test fun searchSmartUnsupported() = shot("search_smart_unsupported") {
        SearchPage(
            settings,
            SettingsActions(),
            onBack = {},
            smartSearch = smart(smartSearchStatus("off", deviceSupported = false))
        )
    }

    @Test fun searchSmartActivateSheet() = shot("search_smart_activate") {
        Column {
            SmartSearchActivateBody(
                smart(smartSearchStatus("off", freeBytes = 200_000_000)).status!!,
                metered = true,
                SmartSearchActions()
            )
        }
    }

    @Test fun telegram() = shot("telegram") { TelegramPage(SettingsNavigation(), onBack = {}) }

    @Test fun advanced() = shot("advanced") {
        AdvancedPage(settings.copy(diagnostic = DiagnosticResult.Saved), SettingsActions(), onBack = {})
    }

    @Test fun about() = shot("about") {
        AboutPage(settings.copy(telemetryOn = true), SettingsActions(), "https://bento.example", onBack = {}) {}
    }

    @Test fun licenses() = shot("licenses") { LicensesPage(onBack = {}) }

    @Test fun resetSheet() = shot("reset") {
        Column { ResetSheetBody("RESTABLECER", rememberTextFieldState(), SettingsActions()) }
    }

    @Test fun locked() = shot("locked") { LockScreen(onUnlock = {}) }

    private val takeoutFiles = listOf(
        TakeoutFile("content://docs/1", "takeout-20261210T101010Z-001.zip", 2_000_000_000),
        TakeoutFile("content://docs/2", "takeout-20261210T101010Z-002.zip", 1_200_000_000)
    )
    private val takeoutProgress = TakeoutProgress(
        id = "tki_1",
        status = TakeoutStatus.Importing,
        total = 9655,
        imported = 4012,
        duplicates = 1200,
        failed = 3,
        skipped = 40,
        albums = 12,
        current = "Photos from 2019/IMG_20190704_101112.jpg"
    )

    @Test fun takeoutIntro() = shot("takeout-intro") {
        TakeoutImportContent(TakeoutUiState(loading = false), TakeoutActions(), onBack = {})
    }

    @Test fun takeoutPreview() = shot("takeout-preview") {
        TakeoutImportContent(
            TakeoutUiState(
                loading = false,
                files = takeoutFiles,
                preview = TakeoutPreview(8412, 1203, 24, 312, 6120, 52_311_223_344, 40)
            ),
            TakeoutActions(),
            onBack = {}
        )
    }

    @Test fun takeoutImporting() = shot("takeout-importing") {
        TakeoutImportContent(TakeoutUiState(loading = false, progress = takeoutProgress), TakeoutActions(), onBack = {})
    }

    @Test fun takeoutSourceMissing() = shot("takeout-source-missing") {
        TakeoutImportContent(
            TakeoutUiState(loading = false, progress = takeoutProgress.copy(status = TakeoutStatus.SourceMissing)),
            TakeoutActions(),
            onBack = {}
        )
    }

    @Test fun takeoutDone() = shot("takeout-done") {
        TakeoutImportContent(
            TakeoutUiState(
                loading = false,
                progress = takeoutProgress.copy(status = TakeoutStatus.Done, imported = 8412, current = null)
            ),
            TakeoutActions(),
            onBack = {}
        )
    }

    @Test fun takeoutError() = shot("takeout-error") {
        TakeoutImportContent(
            TakeoutUiState(loading = false, error = TakeoutError.NotATakeout),
            TakeoutActions(),
            onBack = {}
        )
    }
}
