import BentoAPI
import BentoDesign
import SwiftUI

/// Ajustes › Cuenta y nube (Android's `AccountPage`): the Telegram account with sign out, and the recovery kit.
struct AccountSettingsPage: View {
    let model: AppModel
    let navigation: SettingsNavigation
    @State private var confirmSignOut = false
    @State private var showsRecovery = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var settings: SettingsModel { model.settings }

    var body: some View {
        SettingsPageScaffold(title: "Cuenta y nube", onRefresh: { await settings.load() }) {
            BentoSection("Cuenta de Telegram") {
                if settings.signedIn, let account = settings.account {
                    SettingsInfoRow(title: "\(account.displayName)",
                                    summary: supporting(account),
                                    symbol: "person.crop.circle") {
                        if account.premium {
                            Image(systemName: "star.fill")
                                .foregroundStyle(BentoColor.accent)
                                .accessibilityLabel(Text(verbatim: "Premium"))
                        }
                    }
                    BentoRowDivider(inset: 66)
                    SettingsRow(title: "Cerrar sesión en este teléfono",
                                summary: "Tu nube y tus otros dispositivos no cambian.",
                                symbol: "rectangle.portrait.and.arrow.right", showsChevron: false,
                                destructive: true, isLoading: settings.signingOut) {
                        confirmSignOut = true
                    }
                    .accessibilityIdentifier("settings-sign-out")
                } else if settings.loaded {
                    SettingsRow(title: "Conecta tu cuenta de Telegram", symbol: "paperplane", tone: .accent,
                                action: navigation.onReconnect)
                } else {
                    BentoLoadingState()
                        .frame(maxWidth: .infinity, minHeight: 72)
                }
            }
            .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: settings.signedIn)
            .bentoAppear(order: 0)

            if let summary = SettingsCopy.recoverySummary(settings.vault) {
                BentoSection("Kit de recuperación") {
                    SettingsRow(title: "Ver, generar o verificar el kit", summary: "\(summary)",
                                symbol: "lifepreserver",
                                tone: settings.vault?.recoveryKitStale == true ? .warning : .neutral) {
                        showsRecovery = true
                    }
                    .accessibilityIdentifier("settings-recovery")
                }
                .bentoAppear(order: 1)
            }

            if settings.failed { SettingsFailure() }
        }
        .confirmationDialog("¿Cerrar sesión en este teléfono?", isPresented: $confirmSignOut,
                            titleVisibility: .visible) {
            Button("Cerrar sesión", role: .destructive) {
                Task {
                    let ok = await settings.signOut()
                    BentoHaptics.perform(ok ? .confirm : .reject)
                    model.activity.refresh()
                }
            }
        } message: {
            Text("Este teléfono deja de sincronizar y respaldar hasta que vuelvas a conectar Telegram. Tu nube y tus otros dispositivos siguen igual.")
        }
        .sheet(isPresented: $showsRecovery) {
            RecoveryManageSheet(api: settings.api, vault: settings.vault) {
                Task { await settings.load() }
            }
        }
    }

    private func supporting(_ account: TelegramAccountResponse) -> LocalizedStringKey? {
        SettingsCopy.accountSupporting(account).map { line in "\(line)" }
    }
}

/// Ajustes › Telegram (Android's `TelegramPage`): the Bandeja, importing from chats, and sending copies.
struct TelegramSettingsPage: View {
    let navigation: SettingsNavigation

    var body: some View {
        SettingsPageScaffold(title: "Telegram") {
            BentoSection("Bandeja") {
                SettingsInfoRow("«Bento · Bandeja»",
                                summary: "Reenvía cualquier cosa a «Bento · Bandeja» desde Telegram y aparecerá en Bento.",
                                symbol: "tray.and.arrow.down")
            }
            .bentoAppear(order: 0)

            BentoSection {
                SettingsRow(title: "Importar de Telegram", summary: "Fotos y archivos de tus chats",
                            symbol: "arrow.down.to.line", action: navigation.onImportTelegram)
            }
            .bentoAppear(order: 1)

            BentoSection("Enviar por Telegram") {
                SettingsInfoRow("Enviar por Telegram…",
                                summary: "Envía una copia a un chat. Telegram recibe esa copia sin cifrar.",
                                symbol: "paperplane")
            }
            .bentoAppear(order: 2)

            SettingsNote("Bento usa la API de Telegram y no está afiliado a Telegram.")
                .bentoAppear(order: 3)
        }
    }
}
