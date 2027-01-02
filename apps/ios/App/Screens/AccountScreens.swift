import BentoDesign
import BentoEngine
import SwiftUI

/// Cuenta y actividad (product/android.md §7): who is signed in, the one status line, and the way to Dispositivos,
/// Papelera and Ajustes. Half height first, full on drag.
struct AccountSheet: View {
    let model: AppModel
    let onOpen: (AppRoute) -> Void
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: BentoSpacing.s4) {
                HStack(spacing: BentoSpacing.s3) {
                    BentoAvatar(name: "Bento", status: status, size: 48)
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Cuenta y actividad")
                            .bentoFont(.sectionTitle)
                            .foregroundStyle(BentoColor.ink)
                            .accessibilityAddTraits(.isHeader)
                        statusLine
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    BentoIconButton(.close, label: "Cerrar", variant: .secondary, dense: true) { dismiss() }
                }
                .padding(.top, BentoSpacing.s6)
                .bentoAppear(order: 0)

                BentoCallout(tone: .accent, title: "Vincula este iPhone",
                             message: "Pronto podrás vincularlo con tu Telegram o con otro dispositivo de Bento.",
                             icon: .link)
                    .bentoAppear(order: 1)

                BentoSection {
                    BentoSettingsRow("Dispositivos", icon: .devices) { onOpen(.devices) }
                    BentoRowDivider(inset: 66)
                    BentoSettingsRow("Papelera", icon: .trash) { onOpen(.collection(.trash)) }
                    BentoRowDivider(inset: 66)
                    BentoSettingsRow("Ajustes", icon: .settings) { onOpen(.settings) }
                        .accessibilityIdentifier("account-settings")
                }
                .bentoAppear(order: 2)
            }
            .bentoGutters()
            .padding(.bottom, BentoSpacing.s6)
        }
        .background(BentoColor.raised)
        .bentoSheetStyle()
    }

    private var status: BentoAvatarStatus {
        switch model.engine?.state {
        case .ready: .idle
        case .starting: .syncing
        case .degraded: .attention
        case .stopped, nil: .offline
        }
    }

    @ViewBuilder
    private var statusLine: some View {
        HStack(spacing: 6) {
            BentoStatusDot(tone: status == .idle ? .success : status == .attention ? .warning : .neutral,
                           pulse: status == .syncing)
            switch status {
            case .idle: Text("Todo al día")
            case .syncing: Text("Preparando tu nube…")
            case .attention: Text("Bento tuvo un problema al iniciar.")
            case .offline, .paused: Text("Sin conexión. Se reanudará solo.")
            }
        }
        .bentoFont(.metadata)
        .foregroundStyle(BentoColor.inkMuted)
        .accessibilityElement(children: .combine)
    }
}

/// Ajustes: reached from the account sheet, never a tab. Apariencia works today; the rest arrives with stage 4.
struct SettingsScreen: View {
    let model: AppModel
    @AppStorage("bento.theme") private var theme: AppTheme = .system
    @Environment(BentoSnackbarCenter.self) private var snackbar
    @State private var wifiOnly = true

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: BentoSpacing.s6) {
                VStack(alignment: .leading, spacing: BentoSpacing.s2) {
                    BentoSectionHeader("Apariencia").padding(.horizontal, -BentoSpacing.s4 + 4)
                    BentoSegmentedControl([
                        BentoSegment(AppTheme.system, title: "Automático", icon: .themeSystem),
                        BentoSegment(AppTheme.light, title: "Claro", icon: .themeLight),
                        BentoSegment(AppTheme.dark, title: "Oscuro", icon: .themeDark),
                    ], selection: $theme, tickHaptic: true)
                    .accessibilityIdentifier("settings-theme")
                }
                .bentoAppear(order: 0)

                BentoSection("Respaldo", footer: "Las fotos viajan cifradas a tu Telegram; nadie más puede verlas.") {
                    BentoSwitchRow("Solo con Wi-Fi", summary: "No usa datos móviles", icon: .wifi, isOn: $wifiOnly)
                    BentoRowDivider(inset: 66)
                    BentoSettingsRow("Qué respaldar", summary: "Fotos y videos de este teléfono", icon: .photos) {
                        snackbar.showComingSoon()
                    }
                }
                .bentoAppear(order: 1)

                BentoSection("Privacidad y seguridad") {
                    BentoSettingsRow("Kit de recuperación", summary: "Para volver a entrar si pierdes tus dispositivos",
                                     icon: .key) { snackbar.showComingSoon() }
                    BentoRowDivider(inset: 66)
                    BentoSettingsRow("Estadísticas de uso", summary: "Solo contadores, sin contenido",
                                     icon: .activity) { snackbar.showComingSoon() }
                }
                .bentoAppear(order: 2)

                BentoSection("Acerca de") {
                    BentoListRow("Versión") {
                        EmptyView()
                    } trailing: {
                        Text(verbatim: appVersion).bentoFont(.numeric).foregroundStyle(BentoColor.inkMuted)
                    }
                    BentoRowDivider()
                    BentoListRow("Motor") {
                        EmptyView()
                    } trailing: {
                        engineValue.bentoFont(.numeric).foregroundStyle(BentoColor.inkMuted)
                    }
                }
                .bentoAppear(order: 3)
            }
            .bentoGutters()
            .padding(.vertical, BentoSpacing.s4)
        }
        .background(BentoColor.tray.ignoresSafeArea())
        .navigationTitle("Ajustes")
        .navigationBarTitleDisplayMode(.large)
    }

    private var appVersion: String {
        let info = Bundle.main.infoDictionary
        let version = info?["CFBundleShortVersionString"] as? String ?? "—"
        let build = info?["CFBundleVersion"] as? String ?? "—"
        return "\(version) (\(build))"
    }

    private var engineValue: Text {
        if let port = model.engine?.endpoint?.port {
            Text("Listo · puerto \(port)")
        } else {
            Text("Sin iniciar")
        }
    }
}

/// Dispositivos: this phone and the ones linked to the same cloud (stage 4).
struct DevicesScreen: View {
    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: BentoSpacing.s5) {
                BentoSection("Este teléfono") {
                    BentoListRow("iPhone", supporting: "Aún no vinculado") {
                        BentoRowIcon(.thisPhone, tint: BentoColor.accentInk, background: BentoColor.accentSoft)
                    }
                }
                .bentoAppear(order: 0)
                BentoEmptyState("Sin otros dispositivos",
                                message: "Cuando vincules Bento en tu computadora u otro teléfono, aparecerá aquí.",
                                icon: .devices, compact: true)
                    .bentoAppear(order: 1)
            }
            .bentoGutters()
            .padding(.vertical, BentoSpacing.s4)
        }
        .background(BentoColor.tray.ignoresSafeArea())
        .navigationTitle("Dispositivos")
        .navigationBarTitleDisplayMode(.large)
    }
}
