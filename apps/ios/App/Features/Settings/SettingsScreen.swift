import BentoAPI
import BentoDesign
import SwiftUI

/// Where Ajustes leads outside itself. The shell fills it: routes push on the current tab's stack; flows another
/// part of the app owns (connecting Telegram, adding a device, importing from Telegram) arrive as closures.
struct SettingsNavigation {
    var open: (AppRoute) -> Void = { _ in }
    var onReconnect: () -> Void = {}
    var onAddDevice: () -> Void = {}
    var onImportTelegram: () -> Void = {}
}

/// Ajustes (Android's `SettingsHome`): the account card, then the sections in Android's order. Reached from the
/// account sheet, never a tab.
struct SettingsScreen: View {
    let model: AppModel
    let navigation: SettingsNavigation
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var settings: SettingsModel { model.settings }

    var body: some View {
        SettingsPageScaffold(title: "Ajustes", onRefresh: { await settings.load() }) {
            AccountCard(settings: settings, overview: model.activity.overview)
                .bentoAppear(order: 0)

            BentoSection {
                section(.general, "General", "Tema, idioma, fotos y bloqueo de la app", "circle.lefthalf.filled")
                BentoRowDivider(inset: 66)
                section(.backup, "Respaldo del teléfono", "Carpetas, Wi-Fi y liberar espacio", "icloud.and.arrow.up",
                        value: backupValue)
                BentoRowDivider(inset: 66)
                section(.storage, "Espacio en este teléfono", "Caché y elementos sin conexión", "internaldrive")
            }
            .bentoAppear(order: 1)

            BentoSection {
                section(.account, "Cuenta y nube", "Telegram y kit de recuperación", "cloud")
                BentoRowDivider(inset: 66)
                SettingsRow(title: "Dispositivos", summary: "Tus dispositivos y añadir uno nuevo",
                            symbol: "laptopcomputer.and.iphone", value: devicesValue) {
                    navigation.open(.devices)
                }
                .accessibilityIdentifier("settings-devices")
                BentoRowDivider(inset: 66)
                section(.search, "Búsqueda", "Texto en fotos y documentos", "magnifyingglass")
                BentoRowDivider(inset: 66)
                section(.telegram, "Telegram", "Bandeja, importar y enviar", "paperplane")
            }
            .bentoAppear(order: 2)

            BentoSection {
                section(.advanced, "Avanzado", "Diagnóstico, emparejamiento y restablecer", "wrench.and.screwdriver")
                BentoRowDivider(inset: 66)
                section(.about, "Acerca de", "Versión, privacidad y licencias", "info.circle")
            }
            .bentoAppear(order: 3)
        }
        .task { await settings.load() }
        .task(id: model.activity.syncVersion) { await settings.load() }
    }

    private func section(_ page: SettingsPage, _ title: LocalizedStringKey, _ summary: LocalizedStringKey,
                         _ symbol: String, value: LocalizedStringKey? = nil) -> some View {
        SettingsRow(title: title, summary: summary, symbol: symbol, value: value) {
            navigation.open(.settingsPage(page))
        }
        .accessibilityIdentifier("settings-\(page.rawValue)")
    }

    private var devicesValue: LocalizedStringKey? {
        guard let count = settings.vault?.devicesCount, count > 0 else { return nil }
        return "\(count)"
    }

    private var backupValue: LocalizedStringKey? {
        let overview = model.activity.overview
        guard overview.loaded else { return nil }
        if !overview.backupOn { return "Apagado" }
        return overview.paused ? "En pausa" : "Activado"
    }
}

/// Avatar initials, name and "1,2 TB en tu nube · 3 dispositivos".
private struct AccountCard: View {
    let settings: SettingsModel
    let overview: ActivityOverview

    var body: some View {
        let name = settings.account?.displayName ?? String(localized: "Este teléfono")
        HStack(spacing: 14) {
            BentoAvatar(name: name, status: overview.avatar, progress: overview.progress, size: 52)
            VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: name)
                    .bentoFont(.sectionTitle)
                    .foregroundStyle(BentoColor.ink)
                    .lineLimit(1)
                Text(verbatim: usage)
                    .bentoFont(.metadata)
                    .foregroundStyle(BentoColor.inkMuted)
                    .contentTransition(.numericText())
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(BentoSpacing.s4)
        .background(BentoColor.raised, in: BentoShape.card)
        .accessibilityElement(children: .combine)
    }

    private var usage: String {
        if let vault = settings.vault, !["local_only", "signed_out", "no_vault"].contains(vault.state) {
            let devicesText = vault.devicesCount == 1 ? String(localized: "1 dispositivo")
                : String(localized: "\(vault.devicesCount) dispositivos")
            return String(localized: "\(SettingsFormat.bytes(vault.usage.bytes)) en tu nube · \(devicesText)")
        }
        if !settings.loaded || settings.signedIn { return String(localized: "Cargando…") }
        return String(localized: "Solo en este teléfono")
    }
}

/// One page of Ajustes, pushed from the home list (or straight from a notification or the account sheet).
struct SettingsPageScreen: View {
    let page: SettingsPage
    let model: AppModel
    let navigation: SettingsNavigation

    var body: some View {
        Group {
            switch page {
            case .general: GeneralSettingsPage(settings: model.settings)
            case .backup: BackupSettingsPage(model: model)
            case .storage: StorageSettingsPage(model: model)
            case .account: AccountSettingsPage(model: model, navigation: navigation)
            case .search: SearchSettingsPage(model: model)
            case .telegram: TelegramSettingsPage(navigation: navigation)
            case .advanced: AdvancedSettingsPage(model: model, navigation: navigation)
            case .about: AboutSettingsPage(settings: model.settings, navigation: navigation)
            case .licenses: LicensesPage()
            }
        }
        .task { await model.settings.load() }
    }
}
