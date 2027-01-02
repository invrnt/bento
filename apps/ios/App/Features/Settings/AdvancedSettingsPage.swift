import BentoAPI
import BentoDesign
import SwiftUI
import UIKit

/// Ajustes › Avanzado (Android's `AdvancedPage`): diagnostics, the pairing server, the storage mode and reset.
struct AdvancedSettingsPage: View {
    let model: AppModel
    let navigation: SettingsNavigation
    @State private var exporting = false
    @State private var report: DiagnosticReport?
    @State private var exportFailed = false
    @State private var editingRelay = false
    @State private var confirmingReset = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var settings: SettingsModel { model.settings }

    var body: some View {
        SettingsPageScaffold(title: "Avanzado", onRefresh: { await settings.load() }) {
            if exportFailed {
                BentoCallout(tone: .danger, message: "No se pudo completar la acción. Inténtalo otra vez.",
                             announce: String(localized: "No se pudo completar la acción. Inténtalo otra vez."))
                    .transition(.bentoSettle(reduceMotion: reduceMotion))
            }

            BentoSection {
                SettingsRow(title: "Exportar diagnóstico", summary: "Un archivo de texto sin datos personales ni claves.",
                            symbol: "doc.text.magnifyingglass", showsChevron: false, isLoading: exporting) {
                    export()
                }
                .accessibilityIdentifier("settings-diagnostic")
                if settings.phone?.isHidden(PhoneSettings.relayURLKey) != true {
                    BentoRowDivider(inset: 66)
                    SettingsRow(title: "Servidor de emparejamiento", summary: relaySummary, symbol: "server.rack") {
                        editingRelay = true
                    }
                    .disabled(settings.phone == nil || settings.phone?.isLocked(PhoneSettings.relayURLKey) == true)
                }
                BentoRowDivider(inset: 66)
                SettingsInfoRow("Modo de almacenamiento", summary: "\(SettingsCopy.storageMode(settings.storageBackend))",
                                symbol: "internaldrive")
            }
            .bentoAppear(order: 0)

            BentoSection {
                SettingsRow(title: "Restablecer Bento en este teléfono",
                            summary: "Borra los datos y claves de este teléfono.",
                            symbol: "exclamationmark.triangle", showsChevron: false, destructive: true) {
                    confirmingReset = true
                }
                .accessibilityIdentifier("settings-reset")
            }
            .bentoAppear(order: 1)

            if settings.failed { SettingsFailure() }
        }
        .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: exportFailed)
        .sheet(item: $report) { report in
            DiagnosticShareSheet(url: report.url)
        }
        .sheet(isPresented: $editingRelay) {
            RelaySheet(current: settings.phone?.relayURL ?? "", onSave: { url in
                Task { await settings.setRelayURL(url) }
            })
        }
        .sheet(isPresented: $confirmingReset) {
            ResetSheet(onReset: {
                Task {
                    await PhoneReset.wipe(engine: model.engine)
                    withBentoAnimation(.layer) { settings.resetDone = true }
                }
            })
        }
    }

    private var relaySummary: LocalizedStringKey {
        if let custom = settings.phone?.relayURL, !custom.isEmpty { return "\(custom)" }
        return "Predeterminado"
    }

    private func export() {
        guard !exporting else { return }
        exporting = true
        exportFailed = false
        Task {
            let url = await Diagnostics.export(api: settings.api, engine: model.engine,
                                               storageBackend: settings.storageBackend)
            exporting = false
            if let url {
                report = DiagnosticReport(url: url)
            } else {
                exportFailed = true
                BentoHaptics.perform(.reject)
            }
        }
    }
}

private struct DiagnosticReport: Identifiable {
    let url: URL
    var id: String { url.path }
}

/// The system share sheet for the report file (save to Files, AirDrop, mail…).
private struct DiagnosticShareSheet: UIViewControllerRepresentable {
    let url: URL

    func makeUIViewController(context: Context) -> UIActivityViewController {
        UIActivityViewController(activityItems: [url], applicationActivities: nil)
    }

    func updateUIViewController(_ controller: UIActivityViewController, context: Context) {}
}

/// Servidor de emparejamiento: a wss:// address, or the default.
struct RelaySheet: View {
    let current: String
    let onSave: (String) -> Void
    @State private var text: String
    @Environment(\.dismiss) private var dismiss

    init(current: String, onSave: @escaping (String) -> Void) {
        self.current = current
        self.onSave = onSave
        _text = State(initialValue: current)
    }

    var body: some View {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        let invalid = RelayURLs.inputInvalid(trimmed)
        VStack(alignment: .leading, spacing: BentoSpacing.s4) {
            BentoSheetHeader("Servidor de emparejamiento", onClose: { dismiss() })
            BentoTextField("Dirección del servidor", text: $text, prompt: "wss://",
                           hint: "Solo se usa mientras emparejas un dispositivo y nunca ve tus datos sin cifrar. Se aplica la próxima vez que se abra Bento.",
                           error: invalid ? String(localized: "Usa una dirección wss://") : nil,
                           icon: .link, contentType: .URL, keyboard: .URL, submitLabel: .done, autofocus: true,
                           onSubmit: { save(trimmed) })
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
            Spacer(minLength: 0)
            BentoButton("Guardar", variant: .primary, size: .large, fullWidth: true) { save(trimmed) }
                .disabled(invalid || trimmed == current)
            if !current.isEmpty {
                BentoButton("Usar el predeterminado", variant: .ghost, fullWidth: true) {
                    onSave("")
                    dismiss()
                }
            }
        }
        .padding(BentoSpacing.s5)
        .background(BentoColor.raised)
        .bentoSheetStyle(detents: [.medium])
    }

    private func save(_ url: String) {
        guard !RelayURLs.inputInvalid(url) else { return }
        onSave(url)
        dismiss()
    }
}

/// "Restablecer este teléfono": what is erased, what stays, and the typed word.
struct ResetSheet: View {
    let onReset: () -> Void
    @State private var typed = ""
    @State private var resetting = false
    @Environment(\.dismiss) private var dismiss

    private var word: String { String(localized: "RESTABLECER") }

    var body: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s4) {
            BentoSheetHeader("Restablecer Bento en este teléfono", onClose: { dismiss() })
            BentoCallout(tone: .danger,
                         message: "Se borran de este teléfono la biblioteca, las claves y la sesión de Telegram. Para volver a usar Bento tendrás que unirte de nuevo.")
            Text("Tu nube y tus otros dispositivos no cambian.")
                .bentoFont(.body)
                .foregroundStyle(BentoColor.inkMuted)
            BentoTextField("Escribe \(word) para confirmar", text: $typed, prompt: "\(word)",
                           autofocus: false)
                .textInputAutocapitalization(.characters)
                .autocorrectionDisabled()
            Spacer(minLength: 0)
            BentoButton("Restablecer este teléfono", variant: .danger, size: .large, fullWidth: true,
                        isLoading: resetting) {
                resetting = true
                BentoHaptics.perform(.longPress)
                onReset()
            }
            .disabled(!PhoneReset.confirmed(typed, expected: word) || resetting)
            .accessibilityIdentifier("settings-reset-confirm")
        }
        .padding(BentoSpacing.s5)
        .background(BentoColor.raised)
        .interactiveDismissDisabled(resetting)
        .bentoSheetStyle(detents: [.medium, .large])
    }
}

/// After the reset: nothing of this phone's Bento is left; the app closes when it leaves the screen.
///
/// The process has to end before the welcome can show: the engine is configured once per process (its configuration
/// carries the Keychain key that was just deleted, and a different one is refused until the process restarts) and
/// its services keep the deleted catalog open. The engine is already stopped and its files are gone; the next launch
/// is a clean first run. (Android ends its process too.)
struct ResetDoneView: View {
    @Environment(\.scenePhase) private var scenePhase

    var body: some View {
        VStack(spacing: BentoSpacing.s4) {
            Spacer()
            Image(systemName: "checkmark.circle.fill")
                .font(.system(size: 48, weight: .semibold))
                .foregroundStyle(BentoColor.success)
                .accessibilityHidden(true)
            Text("Bento se restableció en este teléfono")
                .bentoFont(.pageTitle)
                .foregroundStyle(BentoColor.ink)
                .multilineTextAlignment(.center)
                .accessibilityAddTraits(.isHeader)
            Text("Cierra Bento y vuelve a abrirlo para empezar de nuevo. Tu nube y tus otros dispositivos no cambiaron.")
                .bentoFont(.body)
                .foregroundStyle(BentoColor.inkMuted)
                .multilineTextAlignment(.center)
            Spacer()
        }
        .padding(BentoSpacing.s6)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(BentoColor.tray.ignoresSafeArea())
        .onChange(of: scenePhase) { _, phase in
            // The engine and its files are gone; the next launch must be a clean first run.
            if phase == .background { exit(0) }
        }
    }
}
