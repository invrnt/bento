import BentoAPI
import BentoDesign
import LocalAuthentication
import SwiftUI
import UIKit

/// Keys other parts of the app read (the photos timeline shows memories only while this is on).
enum GeneralPrefs {
    static let memoriesKey = "bento.memories.enabled"
}

/// Ajustes › General (Android's `GeneralPage`): theme, language, memories, public links and the app lock.
struct GeneralSettingsPage: View {
    let settings: SettingsModel
    @AppStorage("bento.theme") private var theme: AppTheme = .system
    @AppStorage(GeneralPrefs.memoriesKey) private var memories = true
    @AppStorage(AppLockPrefs.enabledKey) private var lockEnabled = false
    @AppStorage(AppLockPrefs.timeoutKey) private var lockTimeout = 0
    @AppStorage(AppLockPrefs.hideKey) private var hideInSwitcher = true
    @State private var lockAvailable = AppLockPrefs.available
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        SettingsPageScaffold(title: "General", onRefresh: { await settings.load() }) {
            VStack(alignment: .leading, spacing: BentoSpacing.s2) {
                BentoSectionHeader("Tema").padding(.horizontal, -BentoSpacing.s4 + 4)
                BentoSegmentedControl([
                    BentoSegment(AppTheme.system, title: "Automático", icon: .themeSystem),
                    BentoSegment(AppTheme.light, title: "Claro", icon: .themeLight),
                    BentoSegment(AppTheme.dark, title: "Oscuro", icon: .themeDark),
                ], selection: $theme, tickHaptic: true)
                .accessibilityIdentifier("settings-theme")
            }
            .bentoAppear(order: 0)

            BentoSection("Idioma") {
                SettingsRow(title: "Idioma", summary: "Se elige en los ajustes del teléfono.", symbol: "globe",
                            value: "\(currentLanguage)") {
                    SystemLinks.appSettings()
                }
            }
            .bentoAppear(order: 1)

            BentoSection("Fotos") {
                SettingsSwitchRow(title: "Mostrar recuerdos",
                                  summary: "Una tarjeta discreta con fotos de este día en años anteriores.",
                                  symbol: "clock.arrow.circlepath", isOn: $memories)
            }
            .bentoAppear(order: 2)

            if let links = settings.publicLinks, links.available {
                PublicLinksSection(links: links.items, onDelete: settings.deletePublicLink)
                    .bentoAppear(order: 3)
            }

            VStack(alignment: .leading, spacing: BentoSpacing.s2) {
                BentoSection("Bloqueo de la app") {
                    SettingsSwitchRow(title: "Bloqueo de la app", summary: lockSummary, symbol: lockSymbol,
                                      isOn: lockBinding, enabled: lockAvailable || lockEnabled)
                    if lockEnabled {
                        BentoRowDivider()
                        VStack(alignment: .leading, spacing: BentoSpacing.s2) {
                            Text("Bloquear después de")
                                .bentoFont(.label)
                                .foregroundStyle(BentoColor.inkMuted)
                            BentoSegmentedControl([
                                BentoSegment(0, title: "Al salir"),
                                BentoSegment(60, title: "1 min"),
                                BentoSegment(300, title: "5 min"),
                                BentoSegment(900, title: "15 min"),
                            ], selection: $lockTimeout, tickHaptic: true)
                        }
                        .padding(.horizontal, BentoSpacing.s4)
                        .padding(.vertical, BentoSpacing.s3)
                        .transition(.bentoSettle(reduceMotion: reduceMotion))
                    }
                    BentoRowDivider(inset: 66)
                    SettingsSwitchRow(title: "Ocultar contenido en el selector de apps",
                                      summary: "Funciona con el bloqueo de la app.", symbol: "eye.slash",
                                      isOn: $hideInSwitcher, enabled: lockEnabled)
                }
                .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: lockEnabled)
                SettingsNote("Con la app bloqueada, el respaldo y la sincronización siguen funcionando.")
            }
            .bentoAppear(order: 4)
        }
        .onReceive(NotificationCenter.default.publisher(for: UIApplication.didBecomeActiveNotification)) { _ in
            lockAvailable = AppLockPrefs.available
        }
    }

    private var currentLanguage: String {
        let code = Locale.current.language.languageCode?.identifier ?? "es"
        return Locale.current.localizedString(forLanguageCode: code)?.localizedCapitalized ?? code
    }

    private var lockSummary: LocalizedStringKey {
        lockAvailable ? "Face ID, Touch ID o el código del teléfono."
            : "Configura un código en el teléfono para usarlo."
    }

    private var lockSymbol: String {
        switch LocalAuthenticationKind.current {
        case .faceID: "faceid"
        case .touchID: "touchid"
        case .passcode: "lock"
        }
    }

    /// Turning the lock on asks to confirm it is the owner first; turning it off is immediate.
    private var lockBinding: Binding<Bool> {
        Binding(
            get: { lockEnabled },
            set: { on in
                guard on else {
                    lockEnabled = false
                    return
                }
                Task {
                    let reason = String(localized: "Confirma que eres tú para activar el bloqueo.")
                    if await AppLockPrefs.authenticate(reason: reason) {
                        lockEnabled = true
                        BentoHaptics.perform(.confirm)
                    }
                }
            }
        )
    }
}

/// Which biometry the phone has, for the lock row's icon.
enum LocalAuthenticationKind {
    case faceID, touchID, passcode

    static var current: LocalAuthenticationKind {
        let context = LAContext()
        var error: NSError?
        _ = context.canEvaluatePolicy(.deviceOwnerAuthenticationWithBiometrics, error: &error)
        switch context.biometryType {
        case .faceID: return .faceID
        case .touchID: return .touchID
        default: return .passcode
        }
    }
}

/// General › Enlaces públicos: the live links this phone made, to copy again or delete before they expire.
struct PublicLinksSection: View {
    let links: [PublicLinkResponse]
    let onDelete: @MainActor (String) async -> Bool
    @State private var confirming: String?
    @State private var copied: String?
    @State private var deleteFailed = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s2) {
            BentoSection("Enlaces públicos") {
                if links.isEmpty {
                    SettingsInfoRow("Aún no has compartido fotos con un enlace. Créalo desde el menú de una foto.",
                                    symbol: "link")
                }
                ForEach(Array(links.enumerated()), id: \.element.id) { index, link in
                    if index > 0 { BentoRowDivider(inset: 66) }
                    row(link)
                }
            }
            .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: links.map(\.id))
            .animation(BentoMotion.state.animation(reduceMotion: reduceMotion), value: confirming)
            if deleteFailed {
                BentoCallout(tone: .danger,
                             message: "No se pudo borrar el enlace. Revisa tu conexión e inténtalo otra vez.",
                             announce: String(localized: "No se pudo borrar el enlace. Revisa tu conexión e inténtalo otra vez."))
            }
            SettingsNote("Fotos que compartiste con un enlace desde este teléfono. Cada una se ve hasta que caduca o la borras.")
        }
    }

    private func row(_ link: PublicLinkResponse) -> some View {
        SettingsInfoRow(title: "\(link.filename)", summary: "\(supporting(link))",
                        symbol: "photo") {
            if confirming == link.id {
                BentoButton("¿Borrar? Nadie podrá abrirlo", variant: .danger, size: .small) {
                    Task {
                        let ok = await onDelete(link.id)
                        deleteFailed = !ok
                        BentoHaptics.perform(ok ? .confirm : .reject)
                        confirming = nil
                    }
                }
                .transition(.bentoPop(reduceMotion: reduceMotion))
            } else {
                HStack(spacing: 0) {
                    BentoIconButton(copied == link.id ? .checkCircle : .copy, label: "Copiar") {
                        UIPasteboard.general.string = link.url
                        BentoHaptics.perform(.confirm)
                        withBentoAnimation(.pop) { copied = link.id }
                    }
                    BentoIconButton(.trash, label: "Borrar enlace") { confirming = link.id }
                }
            }
        }
    }

    private func supporting(_ link: PublicLinkResponse) -> String {
        let quality = link.quality == "original" ? String(localized: "Original") : String(localized: "Estándar")
        return "\(quality) · \(PublicLinkExpiry.text(link.expiresAt))"
    }
}

/// "Caduca en 3 días" (Android's `publicLinkExpiry`, without the moment).
enum PublicLinkExpiry {
    static func text(_ expiresAt: String, now: Date = .now) -> String {
        guard let expires = SettingsFormat.date(expiresAt) else { return "" }
        let minutes = Int(expires.timeIntervalSince(now) / 60)
        if minutes < 60 { return String(localized: "Caduca en unos minutos") }
        let hours = (minutes + 59) / 60
        if hours < 48 { return String(localized: "Caduca en \(hours) h") }
        let days = (hours + 12) / 24
        return days == 1 ? String(localized: "Caduca en 1 día") : String(localized: "Caduca en \(days) días")
    }
}

#Preview("General") {
    NavigationStack {
        GeneralSettingsPage(settings: SettingsModel(api: nil, engine: nil))
    }
}
