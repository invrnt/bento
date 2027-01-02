import BentoDesign
import SwiftUI

/// Ajustes › Acerca de (Android's `AboutPage`): versions, what stays private, usage statistics and licenses.
struct AboutSettingsPage: View {
    let settings: SettingsModel
    let navigation: SettingsNavigation

    var body: some View {
        SettingsPageScaffold(title: "Acerca de", onRefresh: { await settings.load() }) {
            BentoSection {
                SettingsInfoRow(title: "Versión", summary: "\(SettingsCopy.appVersion)", symbol: "shippingbox") {
                    EmptyView()
                }
                if let engine = settings.engineVersion {
                    BentoRowDivider(inset: 66)
                    SettingsInfoRow("Motor", summary: "\(engine)", symbol: "cpu")
                }
            }
            .bentoAppear(order: 0)

            BentoSection("Privacidad") {
                SettingsInfoRow("Todo se cifra en tu teléfono antes de salir.", symbol: "lock")
                BentoRowDivider(inset: 66)
                SettingsInfoRow("Telegram solo guarda datos cifrados: no puede ver tus fotos ni tus archivos.",
                                symbol: "paperplane")
                BentoRowDivider(inset: 66)
                SettingsInfoRow("El servidor de emparejamiento solo se usa al añadir un dispositivo y tampoco ve tus datos.",
                                symbol: "link")
                BentoRowDivider(inset: 66)
                SettingsInfoRow("Sin anuncios. Estadísticas de uso sin contenido, que puedes apagar abajo.",
                                symbol: "checkmark.shield")
            }
            .bentoAppear(order: 1)

            BentoSection("Estadísticas de uso") {
                SettingsSwitchRow(title: "Enviar estadísticas de uso",
                                  summary: settings.telemetryLocked ? "Esta versión no envía estadísticas."
                                      : "Cada día, cuántas veces usas cada función; cada semana, rangos de tamaño. Con un seudónimo aleatorio, sin archivos, nombres, búsquedas ni tu cuenta.",
                                  symbol: "chart.bar",
                                  isOn: Binding(get: { settings.telemetryOn == true },
                                                set: { on in Task { await settings.setTelemetry(on) } }),
                                  enabled: settings.telemetryOn != nil && !settings.telemetryLocked)
                    .accessibilityIdentifier("settings-telemetry")
                BentoRowDivider(inset: 66)
                SettingsRow(title: "Qué se envía, dato por dato", symbol: "arrow.up.right.square",
                            showsChevron: false) {
                    SystemLinks.open(SettingsCopy.telemetryDetailsURL)
                }
            }
            .bentoAppear(order: 2)

            SettingsNote("Bento usa la API de Telegram y no está afiliado a Telegram.")
                .bentoAppear(order: 3)

            BentoSection {
                SettingsRow(title: "Licencias de código abierto", symbol: "scale.3d") {
                    navigation.open(.settingsPage(.licenses))
                }
                if let terms = SettingsCopy.termsURL(settings.siteURL) {
                    BentoRowDivider(inset: 66)
                    SettingsRow(title: "Términos", symbol: "arrow.up.right.square", showsChevron: false) {
                        SystemLinks.open(terms)
                    }
                }
            }
            .bentoAppear(order: 4)

            if settings.failed { SettingsFailure() }
        }
    }
}

/// Licencias de código abierto: what the iPhone app and its engine are built on.
struct LicensesPage: View {
    private struct Entry: Identifiable {
        let name: String
        let license: String
        var id: String { name }
    }

    private let entries: [Entry] = [
        Entry(name: "Rust engine (Bento)", license: "AGPL-3.0"),
        Entry(name: "UniFFI", license: "MPL-2.0"),
        Entry(name: "Tokio, Axum, Tower, Hyper", license: "MIT"),
        Entry(name: "grammers", license: "MIT / Apache-2.0"),
        Entry(name: "SQLite", license: String(localized: "Dominio público")),
        Entry(name: "rusqlite, sqlite-vec", license: "MIT / Apache-2.0"),
        Entry(name: "RustCrypto (AES-GCM, HKDF), x25519-dalek, ed25519-dalek, spake2", license: "MIT / Apache-2.0 / BSD-3-Clause"),
        Entry(name: "rustls, reqwest, tokio-tungstenite", license: "MIT / Apache-2.0 / ISC"),
        Entry(name: "serde, image, qrcode, kamadak-exif", license: "MIT / Apache-2.0 / BSD-2-Clause"),
        Entry(name: "llama.cpp", license: "MIT"),
        Entry(name: "Geist, Geist Mono", license: "SIL Open Font License 1.1"),
    ]

    var body: some View {
        SettingsPageScaffold(title: "Licencias de código abierto") {
            BentoSection {
                ForEach(Array(entries.enumerated()), id: \.element.id) { index, entry in
                    if index > 0 { BentoRowDivider() }
                    SettingsInfoRow("\(entry.name)", summary: "\(entry.license)")
                }
            }
            .bentoAppear(order: 0)
            SettingsNote("Los iconos son SF Symbols de Apple, usados según sus condiciones. El resto de bibliotecas y sus avisos están en el repositorio de Bento.")
                .bentoAppear(order: 1)
        }
    }
}
