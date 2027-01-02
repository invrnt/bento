import BentoAPI
import BentoDesign
import SwiftUI
import UIKit

/// The recovery code and its QR, to save away from this phone, then confirmed by typing it back
/// (`POST /api/vault/recovery-kit/confirm`). Shown after a device removal (the keys changed) and from
/// Ajustes › Cuenta y nube › Kit de recuperación. The code is never logged and leaves the clipboard after a minute.
struct RecoveryKitSheet: View {
    let code: String
    let qr: QrMatrix
    var title: LocalizedStringKey = "Guarda tu kit de recuperación"
    var message: LocalizedStringKey = "Si pierdes todos tus dispositivos, tu Telegram y este código son la única forma de recuperar tu nube."
    let api: BentoEndpoints?
    var onSaved: () -> Void = {}
    @Environment(\.dismiss) private var dismiss
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var confirming = false
    @State private var typed = ""
    @State private var submitting = false
    @State private var mismatch = false
    @State private var confirmFailed = false
    @State private var copied = false

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: BentoSpacing.s5) {
                    if confirming { confirmStep.transition(.bentoSettle(reduceMotion: reduceMotion)) } else {
                        codeStep.transition(.bentoSettle(reduceMotion: reduceMotion))
                    }
                }
                .padding(BentoSpacing.s5)
                .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: confirming)
            }
            .background(BentoColor.raised)
            .navigationTitle(Text(title))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Más tarde") { dismiss() }
                }
            }
        }
        .interactiveDismissDisabled(submitting)
        .presentationDetents([.large])
        .presentationDragIndicator(.visible)
        .presentationCornerRadius(BentoRadius.xl)
    }

    // MARK: Code

    private var codeStep: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s5) {
            Text(message).bentoFont(.body).foregroundStyle(BentoColor.inkMuted)
            VStack(spacing: BentoSpacing.s4) {
                QrMatrixView(matrix: qr)
                    .frame(width: 200, height: 200)
                    .padding(BentoSpacing.s3)
                    .background(Color.white, in: BentoShape.rounded(BentoRadius.lg))
                    .accessibilityHidden(true)
                Text(verbatim: RecoveryCode.grouped(code))
                    .bentoFont(.monoLarge)
                    .foregroundStyle(BentoColor.ink)
                    .multilineTextAlignment(.center)
                    .textSelection(.enabled)
                    .accessibilityLabel(Text("Código de recuperación: \(RecoveryCode.spoken(code))"))
            }
            .frame(maxWidth: .infinity)
            .padding(BentoSpacing.s4)
            .background(BentoColor.sunken, in: BentoShape.card)

            HStack(spacing: BentoSpacing.s2) {
                BentoButton(copied ? "Copiado" : "Copiar", icon: copied ? .check : .copy, variant: .secondary) {
                    copy()
                }
                ShareLink(item: RecoveryCode.grouped(code)) {
                    Label("Compartir", systemImage: "square.and.arrow.up")
                        .bentoFont(.labelStrong)
                        .padding(.horizontal, BentoSpacing.s4)
                        .frame(minHeight: 44)
                        .background(BentoColor.subtle, in: Capsule())
                        .foregroundStyle(BentoColor.ink)
                }
            }
            BentoCallout(tone: .warning,
                         message: "Guárdalo fuera de este teléfono. Cualquiera que tenga tu Telegram y este código puede abrir tu nube.")
            BentoButton("Ya lo guardé", variant: .primary, size: .large, fullWidth: true) { confirming = true }
                .accessibilityIdentifier("recovery-saved")
        }
    }

    // MARK: Confirm

    private var confirmStep: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s4) {
            Text("Escribe el código desde donde lo guardaste: el papel, el PDF o tu gestor de contraseñas. Así sabemos que está bien copiado antes de que lo necesites.")
                .bentoFont(.body)
                .foregroundStyle(BentoColor.inkMuted)
            BentoTextField("Código de recuperación", text: $typed, prompt: "XXXX-XXXX-…",
                           hint: "Escribe los 36 caracteres, tal como los guardaste.",
                           error: mismatch ? String(localized: "Ese código no coincide con el de tu kit. Revisa cada grupo.") : nil,
                           autofocus: true, onSubmit: { submit() })
                .textInputAutocapitalization(.characters)
                .autocorrectionDisabled()
                .font(.system(.body, design: .monospaced))
            if confirmFailed {
                BentoCallout(tone: .danger, message: "No se pudo confirmar. Inténtalo otra vez.",
                             announce: String(localized: "No se pudo confirmar. Inténtalo otra vez."))
            }
            BentoButton("Confirmar", variant: .primary, size: .large, fullWidth: true, isLoading: submitting,
                        action: { submit() })
                .disabled(RecoveryCode.normalized(typed).count < RecoveryCode.normalized(code).count)
            BentoButton("Ver el código otra vez", variant: .ghost, fullWidth: true) {
                mismatch = false
                confirming = false
            }
        }
        .onChange(of: typed) { mismatch = false }
    }

    private func submit() {
        guard !submitting else { return }
        guard RecoveryCode.normalized(typed) == RecoveryCode.normalized(code) else {
            mismatch = true
            BentoHaptics.perform(.reject)
            return
        }
        guard let api else { return }
        submitting = true
        confirmFailed = false
        Task {
            do {
                _ = try await api.confirmRecoveryKit(body: RecoveryCodeRequest(recoveryCode: code))
                BentoHaptics.perform(.confirm)
                onSaved()
                dismiss()
            } catch {
                confirmFailed = true
                BentoHaptics.perform(.reject)
            }
            submitting = false
        }
    }

    private func copy() {
        let expiry = Date.now.addingTimeInterval(60)
        UIPasteboard.general.setItems([[UIPasteboard.typeAutomatic: RecoveryCode.grouped(code)]],
                                      options: [.expirationDate: expiry, .localOnly: true])
        BentoHaptics.perform(.confirm)
        withBentoAnimation(.pop) { copied = true }
    }
}

/// Formatting of the 36-character code: 9 groups of 4.
enum RecoveryCode {
    static func normalized(_ text: String) -> String {
        text.uppercased().filter { $0.isLetter || $0.isNumber }
    }

    static func grouped(_ code: String) -> String {
        let clean = Array(normalized(code))
        return stride(from: 0, to: clean.count, by: 4)
            .map { String(clean[$0..<min($0 + 4, clean.count)]) }
            .joined(separator: "-")
    }

    /// Character by character, group by group, for VoiceOver.
    static func spoken(_ code: String) -> String {
        grouped(code).split(separator: "-").map { $0.map(String.init).joined(separator: " ") }.joined(separator: ", ")
    }
}

/// Draws the engine's QR matrix (rows of "1"/"0") with the Bento mark's quiet zone left by `logoModules`.
struct QrMatrixView: View {
    let matrix: QrMatrix

    var body: some View {
        Canvas { context, size in
            let count = max(matrix.size, matrix.rows.count, 1)
            let module = min(size.width, size.height) / CGFloat(count)
            let logoStart = (count - matrix.logoModules) / 2
            let logoRange = matrix.logoModules > 0 ? logoStart..<(logoStart + matrix.logoModules) : 0..<0
            var path = Path()
            for (y, row) in matrix.rows.enumerated() {
                for (x, cell) in row.enumerated() where cell == "1" {
                    if logoRange.contains(x) && logoRange.contains(y) { continue }
                    path.addRect(CGRect(x: CGFloat(x) * module, y: CGFloat(y) * module, width: module + 0.5,
                                        height: module + 0.5))
                }
            }
            context.fill(path, with: .color(.black))
            if matrix.logoModules > 0 {
                let side = CGFloat(matrix.logoModules) * module
                let origin = CGFloat(logoStart) * module
                let rect = CGRect(x: origin, y: origin, width: side, height: side).insetBy(dx: module, dy: module)
                context.fill(Path(roundedRect: rect, cornerRadius: module * 1.5), with: .color(BentoColor.accent))
            }
        }
    }
}

/// Ajustes › Cuenta y nube › Kit de recuperación (Android's recovery management): the kit's status, generating a
/// new code (the old one stops working) and verifying a saved one.
struct RecoveryManageSheet: View {
    let api: BentoEndpoints?
    let vault: VaultStatusResponse?
    var onChanged: () -> Void = {}
    @Environment(\.dismiss) private var dismiss
    @State private var confirmRotate = false
    @State private var rotating = false
    @State private var rotateFailed = false
    @State private var kit: RecoveryCodeResponse?
    @State private var verifyCode = ""
    @State private var verifying = false
    @State private var verifyResult: Bool?
    @State private var verifyFailed = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: BentoSpacing.s5) {
                    Text("Con tu Telegram y este código puedes recuperar tu nube en un dispositivo nuevo.")
                        .bentoFont(.body)
                        .foregroundStyle(BentoColor.inkMuted)
                    if vault?.recoveryKitStale == true {
                        BentoCallout(tone: .warning, title: "Tu kit de recuperación ya no sirve. Genera uno nuevo.",
                                     message: "Las claves de tu nube cambiaron (por ejemplo, al quitar un dispositivo) y el código que guardaste ya no la abre.")
                    } else if vault?.recoveryKitSaved == false {
                        BentoCallout(tone: .accent,
                                     message: "Aún no confirmaste que guardaste tu kit. Genera uno nuevo y guárdalo para no perder el acceso.")
                    }
                    BentoSection {
                        SettingsInfoRow(title: "Estado del kit", symbol: "lifepreserver") {
                            BentoBadge(statusTitle, tone: statusTone)
                        }
                        BentoRowDivider(inset: 66)
                        SettingsRow(title: "Generar nuevo código", symbol: "arrow.triangle.2.circlepath",
                                    showsChevron: false, isLoading: rotating) { confirmRotate = true }
                    }
                    if rotateFailed {
                        BentoCallout(tone: .danger, message: "No se pudo generar un código nuevo. Inténtalo otra vez.")
                    }
                    SettingsNote("Bento no guarda el código: solo lo verás al generarlo.")

                    VStack(alignment: .leading, spacing: BentoSpacing.s3) {
                        BentoSectionHeader("Verificar código").padding(.horizontal, -BentoSpacing.s4 + 4)
                        Text("Asegúrate de que el código que guardaste sigue funcionando. No se cambia nada.")
                            .bentoFont(.metadata)
                            .foregroundStyle(BentoColor.inkMuted)
                        BentoTextField("Código de recuperación", text: $verifyCode, prompt: "XXXX-XXXX-…",
                                       hideLabel: true, onSubmit: { verify() })
                            .textInputAutocapitalization(.characters)
                            .autocorrectionDisabled()
                        if let verifyResult {
                            BentoCallout(tone: verifyResult ? .success : .danger,
                                         message: verifyResult ? "Este código es válido para tu nube."
                                             : "Este código no abre tu nube. Si lo perdiste, genera uno nuevo.")
                                .transition(.bentoSettle(reduceMotion: reduceMotion))
                        }
                        if verifyFailed {
                            BentoCallout(tone: .danger, message: "No se pudo comprobar el código. Inténtalo otra vez.")
                        }
                        BentoButton("Verificar", variant: .secondary, fullWidth: true, isLoading: verifying,
                                    action: { verify() })
                            .disabled(RecoveryCode.normalized(verifyCode).count < 36)
                    }
                    .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: verifyResult)
                }
                .padding(BentoSpacing.s5)
            }
            .background(BentoColor.raised)
            .navigationTitle("Kit de recuperación")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cerrar") { dismiss() } }
            }
        }
        .confirmationDialog("¿Generar un nuevo código?", isPresented: $confirmRotate, titleVisibility: .visible) {
            Button("Generar código", role: .destructive) { rotate() }
        } message: {
            Text(vault?.recoveryKitSaved == true
                ? "Tu código actual dejará de funcionar y tendrás que guardar el kit nuevo. También cambian las claves de tu nube y de tus espacios compartidos; tus otros equipos se actualizan solos."
                : "Bento creará un código nuevo para tu kit y cualquier código anterior dejará de funcionar. También cambian las claves de tu nube y de tus espacios compartidos; tus otros equipos se actualizan solos.")
        }
        .sheet(item: Binding(get: { kit.map(IdentifiedKit.init) }, set: { if $0 == nil { kit = nil } })) { item in
            RecoveryKitSheet(code: item.kit.recoveryCode, qr: item.kit.recoveryQr,
                             title: "Guarda tu nuevo kit de recuperación",
                             message: "Tu código anterior ya no funciona. Guarda este para poder recuperar tu nube.",
                             api: api, onSaved: onChanged)
        }
        .presentationDragIndicator(.visible)
        .presentationCornerRadius(BentoRadius.xl)
    }

    private var statusTitle: LocalizedStringKey {
        if vault?.recoveryKitStale == true { return "Ya no sirve" }
        return vault?.recoveryKitSaved == true ? "Guardado" : "Sin guardar"
    }

    private var statusTone: BentoTone {
        if vault?.recoveryKitStale == true { return .danger }
        return vault?.recoveryKitSaved == true ? .success : .warning
    }

    private func rotate() {
        guard let api else { return }
        rotating = true
        rotateFailed = false
        Task {
            do {
                kit = try await api.rotateRecoveryCode()
                onChanged()
            } catch {
                rotateFailed = true
            }
            rotating = false
        }
    }

    private func verify() {
        guard let api, !verifying else { return }
        verifying = true
        verifyFailed = false
        verifyResult = nil
        Task {
            do {
                let result = try await api.verifyRecoveryCode(body: RecoveryCodeRequest(
                    recoveryCode: RecoveryCode.grouped(verifyCode)))
                verifyResult = result.valid
                BentoHaptics.perform(result.valid ? .confirm : .reject)
            } catch {
                verifyFailed = true
            }
            verifying = false
        }
    }
}

/// A freshly generated kit, presented once.
private struct IdentifiedKit: Identifiable {
    let kit: RecoveryCodeResponse
    var id: String { kit.recoveryCode }
}

#Preview("Kit") {
    RecoveryKitSheet(code: "ABCD1234EFGH5678IJKL9012MNOP3456QRST",
                     qr: QrMatrix(logoModules: 5, rows: Array(repeating: "101101110010110111001011101", count: 25),
                                 size: 25),
                     api: nil)
}
