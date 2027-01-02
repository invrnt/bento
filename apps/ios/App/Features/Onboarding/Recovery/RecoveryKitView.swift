import BentoAPI
import BentoDesign
import Observation
import SwiftUI

/// Why the kit is shown: first run (with `Más tarde`), after removing a device or rotating (mandatory).
enum RecoveryKitOccasion: Equatable {
    case firstRun, newAfterRemoval, rotated
}

/// Arguments of the recovery-kit screen (Android `RecoveryKitRequest`). Other areas (Ajustes › Dispositivos after
/// removing a device) show a new kit with this.
struct RecoveryKitRequest {
    let code: String
    let qr: QrMatrix?
    let occasion: RecoveryKitOccasion
    var accountName: String?
    var vaultCreatedAt: String?
    let onConfirmed: () -> Void
    var onLater: (() -> Void)?
    var onBack: (() -> Void)?
}

enum RecoveryKitConfirmError: Equatable {
    case mismatch(group: Int?)
    case failed
}

enum RecoveryKitNotice: Equatable {
    case copied, copyFailed, pdfSaved, pdfFailed, printFailed
}

/// Confirmation of a freshly shown kit by typing the whole code back (`POST /vault/recovery-code/confirm`).
@MainActor
@Observable
final class RecoveryKitModel {
    var typed = ""
    var checking = false
    private(set) var confirming = false
    private(set) var error: RecoveryKitConfirmError?
    private(set) var confirmed = false
    var notice: RecoveryKitNotice?

    @ObservationIgnored private let api: BentoEndpoints

    init(api: BentoEndpoints) {
        self.api = api
    }

    func clearError() {
        if error != nil { withBentoAnimation(.color) { error = nil } }
    }

    func confirm(code: String) {
        guard !confirming else { return }
        guard RecoveryCodes.matches(code, typed: typed) else {
            withBentoAnimation(.settle) {
                error = .mismatch(group: RecoveryCodes.firstMismatchedGroup(code, typed: typed))
            }
            BentoHaptics.perform(.reject)
            return
        }
        confirming = true
        error = nil
        let body = RecoveryCodeRequest(recoveryCode: RecoveryCodes.format(typed))
        Task {
            switch await trustCall({ try await self.api.confirmRecoveryKit(body: body) }) {
            case .ok:
                confirming = false
                typed = ""
                BentoHaptics.perform(.confirm)
                confirmed = true
            case let .failed(problem):
                confirming = false
                let mismatch = ["recovery_code_invalid", "recovery_code_mismatch", "validation_failed"]
                    .contains(problem.code)
                withBentoAnimation(.settle) { error = mismatch ? .mismatch(group: nil) : .failed }
            case .cancelled:
                confirming = false
            }
        }
    }
}

/// Guarda tu kit de recuperación (Android `RecoveryKitScreen`): the code in 9 groups, save as PDF, print, copy,
/// then "Ya lo guardé" asks for the whole code back. Hidden while the screen is recorded or mirrored.
struct RecoveryKitView: View {
    let request: RecoveryKitRequest
    @State private var model: RecoveryKitModel
    @State private var exporting = false
    @State private var pdf: RecoveryKitPDF?

    init(request: RecoveryKitRequest, services: TrustServices) {
        self.request = request
        _model = State(initialValue: RecoveryKitModel(api: services.api))
    }

    private var document: RecoveryKitDocument {
        RecoveryKitDocument(code: request.code, qr: request.qr, accountName: request.accountName,
                            vaultCreatedAt: request.vaultCreatedAt)
    }

    private var title: LocalizedStringKey {
        request.occasion == .firstRun ? "Guarda tu kit de recuperación" : "Guarda tu nuevo kit de recuperación"
    }

    private var message: LocalizedStringKey {
        if model.checking {
            return """
            Escribe el código desde donde lo guardaste: el papel, el PDF o tu gestor de contraseñas. Así sabemos que \
            está bien copiado antes de que lo necesites.
            """
        }
        switch request.occasion {
        case .firstRun:
            return "Si pierdes todos tus dispositivos, tu Telegram y este código son la única forma de recuperar tu nube."
        case .newAfterRemoval:
            return """
            Las claves de tu nube cambiaron al quitar el dispositivo, así que tu código anterior ya no funciona. \
            Guarda este.
            """
        case .rotated:
            return "Tu código anterior ya no funciona. Guarda este para poder recuperar tu nube."
        }
    }

    private var errorText: String? {
        switch model.error {
        case let .mismatch(group)?:
            if let group { return String(localized: "El grupo \(group) no coincide con el de tu kit. Revísalo.") }
            return String(localized: "Ese código no coincide con el de tu kit. Revisa cada grupo.")
        case .failed?: return String(localized: "No se pudo confirmar. Inténtalo otra vez.")
        case nil: return nil
        }
    }

    var body: some View {
        SetupScaffold(title, message: message, hero: .icon("lifepreserver"), onBack: request.onBack) {
            if model.checking {
                CrockfordCodeField(
                    label: "Código de recuperación",
                    code: $model.typed,
                    length: RecoveryCodes.length,
                    hint: "Escribe los 36 caracteres, tal como los guardaste.",
                    error: errorText,
                    autofocus: true,
                    onComplete: { _ in model.confirm(code: request.code) }
                )
                .disabled(model.confirming)
                .transition(.opacity.combined(with: .move(edge: .trailing)))
                .accessibilityIdentifier("kit-confirm-code")
            } else {
                VStack(alignment: .leading, spacing: BentoSpacing.s3) {
                    RecoveryCodeGroups(code: request.code)
                    ViewThatFits(in: .horizontal) {
                        HStack(spacing: BentoSpacing.s2) { kitActions }
                        VStack(alignment: .leading, spacing: BentoSpacing.s2) { kitActions }
                    }
                    if let notice = model.notice {
                        NoticeLine(notice: notice)
                            .id(notice)
                            .transition(.opacity)
                    }
                    BentoCallout(tone: .warning, message: """
                    Guárdalo fuera de este teléfono. Cualquiera que tenga tu Telegram y este código puede abrir tu \
                    nube.
                    """, icon: .shield)
                        .padding(.top, BentoSpacing.s2)
                }
                .transition(.opacity.combined(with: .move(edge: .leading)))
            }
        } actions: {
            if model.checking {
                BentoButton("Confirmar", variant: .primary, size: .large, fullWidth: true,
                            isLoading: model.confirming) { model.confirm(code: request.code) }
                    .disabled(CrockfordCode.normalize(model.typed).count != RecoveryCodes.length)
                    .accessibilityHint(Text("Escribe los 36 caracteres, tal como los guardaste."))
                    .accessibilityIdentifier("kit-confirm")
                BentoButton("Ver el código otra vez", variant: .ghost, fullWidth: true) {
                    withBentoAnimation(.settle) { model.checking = false }
                    model.clearError()
                }
            } else {
                BentoButton("Ya lo guardé", variant: .primary, size: .large, fullWidth: true) {
                    withBentoAnimation(.settle) { model.checking = true }
                }
                .accessibilityIdentifier("kit-saved")
            }
            if let onLater = request.onLater {
                BentoButton("Más tarde", variant: .ghost, fullWidth: true, action: onLater)
                    .accessibilityIdentifier("kit-later")
            }
        }
        .bentoSensitive()
        .bentoAnimation(.settle, value: model.notice)
        .onChange(of: model.typed) { _, _ in model.clearError() }
        .onChange(of: model.confirmed) { _, confirmed in
            if confirmed { request.onConfirmed() }
        }
        .fileExporter(isPresented: $exporting, document: pdf, contentType: .pdf,
                      defaultFilename: RecoveryKitDocument.fileName) { result in
            model.notice = (try? result.get()) != nil ? .pdfSaved : .pdfFailed
            pdf = nil
        }
        .onChange(of: exporting) { _, open in
            if !open { pdf = nil }
        }
    }

    @ViewBuilder private var kitActions: some View {
        BentoButton("Guardar PDF", icon: .download, size: .small) {
            pdf = RecoveryKitPDF(data: document.pdfData())
            exporting = true
        }
        .accessibilityIdentifier("kit-pdf")
        BentoButton("Imprimir", icon: .document, size: .small) {
            if !RecoveryKitPrint.print(document) { model.notice = .printFailed }
        }
        BentoButton("Copiar", icon: .copy, size: .small) {
            model.notice = TrustClipboard.copy(RecoveryCodes.format(request.code)) ? .copied : .copyFailed
        }
    }
}

private struct NoticeLine: View {
    let notice: RecoveryKitNotice

    var body: some View {
        switch notice {
        case .copied:
            BentoCallout(tone: .warning, message: """
            Copiado. Se borrará del portapapeles en 1 minuto; pégalo ya donde lo vayas a guardar.
            """, announce: String(localized: """
            Copiado. Se borrará del portapapeles en 1 minuto; pégalo ya donde lo vayas a guardar.
            """))
        case .copyFailed:
            BentoCallout(tone: .danger, message: "No se pudo copiar. Guarda el PDF o escríbelo a mano.",
                         announce: String(localized: "No se pudo copiar. Guarda el PDF o escríbelo a mano."))
        case .pdfSaved:
            BentoCallout(tone: .success, message: "PDF guardado.", announce: String(localized: "PDF guardado."))
        case .pdfFailed:
            BentoCallout(tone: .danger, message: "No se pudo guardar el PDF. Inténtalo otra vez.",
                         announce: String(localized: "No se pudo guardar el PDF. Inténtalo otra vez."))
        case .printFailed:
            BentoCallout(tone: .danger, message: "No se pudo abrir la impresión. Guarda el PDF en su lugar.",
                         announce: String(localized: "No se pudo abrir la impresión. Guarda el PDF en su lugar."))
        }
    }
}

#Preview("Kit") {
    RecoveryKitView(
        request: RecoveryKitRequest(code: "ABCD1234EFGH5678JKMN9012PQRS3456TVWX", qr: QrMatrix.previewMatrix,
                                    occasion: .firstRun, accountName: "Ana", onConfirmed: {}, onLater: {}),
        services: .preview
    )
}
