import BentoAPI
import BentoDesign
import BentoEngine
import SwiftUI

/// What Buscar por significado shows, from `GET /api/smart-search` (Android's `SmartSearchPhase`).
enum SmartSearchPhase: Equatable {
    case unknown, unsupported, off, downloading, waiting, paused, verifying, preparing, ready, error

    static func of(_ status: SmartSearchStatusResponse?) -> SmartSearchPhase {
        guard let status else { return .unknown }
        if status.state == "off" && !status.deviceSupported { return .unsupported }
        switch status.state {
        case "off": return .off
        case "downloading": return status.waitingNetwork ? .waiting : .downloading
        case "paused": return .paused
        case "verifying": return .verifying
        case "starting", "indexing": return .preparing
        case "ready": return .ready
        case "error": return .error
        default: return .unknown
        }
    }

    var on: Bool { ![.unknown, .unsupported, .off].contains(self) }
    /// The status moves on its own: poll it.
    var moving: Bool { [.downloading, .waiting, .verifying, .preparing].contains(self) }
}

/// Buscar por significado (Android's `SmartSearchViewModel`): the phone downloads the same model as the desktop and
/// only embeds search queries with it.
@MainActor
@Observable
final class SmartSearchModel {
    private(set) var status: SmartSearchStatusResponse?
    private(set) var busy = false
    private(set) var failed = false
    var confirmActivate = false
    var confirmRemove = false
    private(set) var metered = false

    @ObservationIgnored private let api: BentoEndpoints?
    @ObservationIgnored private let conditions: IOSDeviceConditions?

    init(api: BentoEndpoints?, conditions: IOSDeviceConditions? = nil) {
        self.api = api
        self.conditions = conditions
    }

    var phase: SmartSearchPhase { SmartSearchPhase.of(status) }

    /// Free space the activation needs: the model plus 10 %, as the engine checks it.
    var requiredBytes: Int {
        guard let size = status?.model.sizeBytes else { return 0 }
        return size + (size + 9) / 10
    }

    /// Reads the status, then follows it every second while it moves (cancelled with the view's task).
    func follow() async {
        guard let api else { return }
        while !Task.isCancelled {
            if let value = try? await api.smartSearchStatus() { status = value }
            try? await Task.sleep(for: phase.moving ? .seconds(1) : .seconds(10))
        }
    }

    func toggle(_ on: Bool) {
        switch (on, phase) {
        case (true, .off):
            failed = false
            metered = NetworkCheck.isExpensive(conditions)
            confirmActivate = true
        case (false, .downloading), (false, .waiting), (false, .paused):
            // Still downloading: cancel drops the partial file, nothing to confirm.
            act { try await $0.cancelSmartSearch() }
        case (false, let current) where current.on:
            failed = false
            confirmRemove = true
        default:
            break
        }
    }

    func activate() {
        confirmActivate = false
        act { try await $0.activateSmartSearch(body: SmartSearchActivateRequest()) }
    }

    func remove() {
        confirmRemove = false
        act { try await $0.removeSmartSearchModel() }
    }

    func pause() { act { try await $0.pauseSmartSearch() } }
    func resume() { act { try await $0.resumeSmartSearch() } }
    func retry() { act { try await $0.retrySmartSearch() } }
    func cancel() { act { try await $0.cancelSmartSearch() } }

    private func act(_ call: @escaping @MainActor (BentoEndpoints) async throws -> SmartSearchStatusResponse) {
        guard let api, !busy else { return }
        busy = true
        failed = false
        Task {
            do {
                status = try await call(api)
            } catch {
                failed = true
                // A 409 means the status moved meanwhile (or the phone cannot run it): show the current one.
                if let value = try? await api.smartSearchStatus() { status = value }
            }
            busy = false
        }
    }
}

/// Whether the phone is on an expensive network (mobile data, a hotspot), from the engine's conditions bridge.
enum NetworkCheck {
    static func isExpensive(_ conditions: IOSDeviceConditions?) -> Bool {
        guard let json = try? conditions?.snapshot(), let data = json.data(using: .utf8),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { return false }
        return object["metered"] as? Bool ?? false
    }
}

/// Ajustes › Búsqueda (Android's `SearchPage`): Buscar por significado and the text read from photos.
struct SearchSettingsPage: View {
    let model: AppModel
    @State private var smart: SmartSearchModel
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    init(model: AppModel) {
        self.model = model
        _smart = State(initialValue: SmartSearchModel(api: model.activity.api, conditions: model.conditions))
    }

    private var settings: SettingsModel { model.settings }

    var body: some View {
        let phone = settings.phone
        SettingsPageScaffold(title: "Búsqueda", onRefresh: { await settings.load() }) {
            if smart.phase != .unknown {
                SmartSearchSection(smart: smart)
                    .bentoAppear(order: 0)
            }

            VStack(alignment: .leading, spacing: BentoSpacing.s2) {
                BentoSection {
                    SettingsSwitchRow(title: "Texto en fotos y documentos",
                                      summary: "Se lee en el teléfono, solo mientras carga y no lo usas.",
                                      symbol: "text.viewfinder",
                                      isOn: Binding(get: { phone?.ocrEnabled ?? true },
                                                    set: { on in Task { await settings.setOcr(on) } }),
                                      enabled: phone != nil && phone?.isLocked(PhoneSettings.ocrProviderKey) != true)
                }
                SettingsNote("Bento lee el texto de tus fotos y PDF en este teléfono para que puedas buscarlo. Nada sale del teléfono sin cifrar. El cambio se aplica la próxima vez que se abra Bento.")
            }
            .bentoAppear(order: 1)

            if settings.failed { SettingsFailure() }
        }
        .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: smart.phase)
        .task { await smart.follow() }
    }
}

/// The Buscar por significado group: switch, state line with progress, the buttons of the state, and its sheets.
struct SmartSearchSection: View {
    let smart: SmartSearchModel
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let phase = smart.phase
        let locked = smart.status?.locked == true
        VStack(alignment: .leading, spacing: BentoSpacing.s2) {
            BentoSection("Buscar por significado") {
                SettingsSwitchRow(title: "Buscar por significado", summary: "\(summary)",
                                  symbol: "sparkle.magnifyingglass",
                                  isOn: Binding(get: { phase.on }, set: { smart.toggle($0) }),
                                  enabled: phase != .unsupported && !locked && !smart.busy)
                    .accessibilityIdentifier("settings-smart-search")
                if let progress {
                    BentoProgressBar(progress: progress, tone: phase == .paused ? .neutral : .accent)
                        .padding(.horizontal, BentoSpacing.s4)
                        .padding(.bottom, BentoSpacing.s3)
                        .transition(.opacity)
                } else if [.verifying, .preparing].contains(phase) {
                    BentoProgressBar(progress: nil)
                        .padding(.horizontal, BentoSpacing.s4)
                        .padding(.bottom, BentoSpacing.s3)
                        .transition(.opacity)
                }
                if !buttons.isEmpty {
                    HStack(spacing: BentoSpacing.s2) {
                        ForEach(buttons) { button in
                            BentoButton(button.title, variant: .secondary, size: .small) { run(button) }
                                .disabled(smart.busy)
                        }
                        BentoButton("Cancelar", variant: .ghost, size: .small) { smart.cancel() }
                            .disabled(smart.busy)
                    }
                    .padding(.horizontal, BentoSpacing.s4)
                    .padding(.bottom, BentoSpacing.s3)
                    .transition(.bentoSettle(reduceMotion: reduceMotion))
                }
            }
            .animation(BentoMotion.state.animation(reduceMotion: reduceMotion), value: phase)
            SettingsNote(note(locked: locked, phase: phase))
            if smart.failed {
                BentoCallout(tone: .danger, message: "No se pudo completar la acción. Inténtalo otra vez.",
                             announce: String(localized: "No se pudo completar la acción. Inténtalo otra vez."))
            }
        }
        .sheet(isPresented: Binding(get: { smart.confirmActivate }, set: { smart.confirmActivate = $0 })) {
            if let status = smart.status {
                SmartSearchActivateSheet(status: status, metered: smart.metered, required: smart.requiredBytes,
                                         onConfirm: { smart.activate() })
            }
        }
        .confirmationDialog("¿Quitar la búsqueda por significado?",
                            isPresented: Binding(get: { smart.confirmRemove }, set: { smart.confirmRemove = $0 }),
                            titleVisibility: .visible) {
            Button("Quitar", role: .destructive) { smart.remove() }
        } message: {
            Text("Se borra el modelo y se liberan \(SettingsFormat.bytes(smart.status?.model.sizeBytes ?? 0)). La búsqueda por nombre, fecha y texto sigue funcionando, y puedes volver a activarla cuando quieras.")
        }
    }

    private func note(locked: Bool, phase: SmartSearchPhase) -> LocalizedStringKey {
        if locked { return "Esta opción la controla la configuración de este teléfono." }
        if phase == .unsupported {
            return "No disponible en este iPhone: necesita más memoria y un procesador más reciente."
        }
        return "El teléfono entiende lo que escribes con un modelo que guarda aquí. Tus fotos y documentos los describe Bento en tu computador, con esta función activada allí; el teléfono solo recibe esa descripción, cifrada. Lo que buscas no sale del teléfono."
    }

    private var summary: String {
        guard let status = smart.status else { return "" }
        let done = SettingsFormat.bytes(status.download.bytesDone)
        let total = SettingsFormat.bytes(status.download.bytesTotal)
        switch smart.phase {
        case .downloading: return String(localized: "Descargando… \(done) de \(total)")
        case .waiting: return String(localized: "Esperando conexión · se reanudará sola")
        case .paused: return String(localized: "En pausa · \(done) de \(total)")
        case .verifying: return String(localized: "Comprobando el archivo…")
        case .preparing: return String(localized: "Preparando…")
        case .ready: return String(localized: "Activada · \(SettingsFormat.bytes(status.model.sizeBytes)) en este teléfono")
        case .error:
            switch status.errorCode {
            case "checksum": return String(localized: "El archivo descargado no es correcto y se borró.")
            case "space": return String(localized: "No hay espacio suficiente en este teléfono.")
            case "runtime": return String(localized: "El modelo no pudo iniciar en este teléfono.")
            default: return String(localized: "No se pudo descargar el modelo.")
            }
        default:
            return String(localized: "Encuentra fotos y documentos aunque no recuerdes las palabras exactas.")
        }
    }

    private var progress: Double? {
        guard let status = smart.status, [.downloading, .paused].contains(smart.phase),
              status.download.bytesTotal > 0 else { return nil }
        return min(1, Double(status.download.bytesDone) / Double(status.download.bytesTotal))
    }

    private var buttons: [SmartSearchButton] {
        switch smart.phase {
        case .downloading: [.pause]
        case .waiting, .error: [.retry]
        case .paused: [.resume]
        default: []
        }
    }

    private func run(_ button: SmartSearchButton) {
        switch button {
        case .pause: smart.pause()
        case .resume: smart.resume()
        case .retry: smart.retry()
        }
    }
}

/// The one action of a moving or stopped download, next to Cancelar.
enum SmartSearchButton: String, Identifiable {
    case pause, resume, retry

    var id: String { rawValue }

    var title: LocalizedStringKey {
        switch self {
        case .pause: "Pausar"
        case .resume: "Reanudar"
        case .retry: "Reintentar"
        }
    }
}

/// What turning it on downloads, from where, under which license, and whether it fits.
struct SmartSearchActivateSheet: View {
    let status: SmartSearchStatusResponse
    let metered: Bool
    let required: Int
    let onConfirm: () -> Void
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        let enough = status.freeBytes >= required
        VStack(alignment: .leading, spacing: BentoSpacing.s4) {
            BentoSheetHeader("Activar la búsqueda por significado", onClose: { dismiss() })
            Text("Bento descargará un modelo de \(SettingsFormat.bytes(status.model.sizeBytes)) desde \(status.model.downloadHost) y lo guardará en este teléfono. Después funciona sin internet.")
                .bentoFont(.body)
                .foregroundStyle(BentoColor.ink)
            Text("Para encontrar tus archivos por lo que muestran, actívala también en Bento para computador: allí se describen.")
                .bentoFont(.metadata)
                .foregroundStyle(BentoColor.inkMuted)
            Text("Modelo: \(status.model.displayName) · Licencia \(status.model.licenseSpdx)")
                .bentoFont(.caption)
                .foregroundStyle(BentoColor.inkSubtle)
            if metered {
                BentoCallout(tone: .warning, message: "Estás usando datos móviles. Si prefieres, espera a tener wifi.")
            }
            if !enough {
                BentoCallout(tone: .danger,
                             message: "Necesitas \(SettingsFormat.bytes(required)) libres. Ahora tienes \(SettingsFormat.bytes(status.freeBytes)).")
            }
            Spacer(minLength: 0)
            BentoButton("Descargar y activar", variant: .primary, size: .large, fullWidth: true) {
                onConfirm()
                dismiss()
            }
            .disabled(!enough)
            BentoButton("Cancelar", variant: .ghost, fullWidth: true) { dismiss() }
        }
        .padding(BentoSpacing.s5)
        .background(BentoColor.raised)
        .bentoSheetStyle(detents: [.medium, .large])
    }
}
