import BentoAPI
import BentoDesign
import Observation
import SwiftUI

/// Kit status in Ajustes › Cuenta y nube.
enum RecoveryKitStatus: Equatable {
    case saved, notSaved, stale

    init(_ vault: VaultStatusResponse) {
        if vault.recoveryKitStale {
            self = .stale
        } else if vault.recoveryKitSaved {
            self = .saved
        } else {
            self = .notSaved
        }
    }
}

enum RecoveryVerifyResult: Equatable {
    case valid, invalid, failed
}

/// Android `RecoveryManageViewModel`: status, `Generar nuevo código` (shows the new kit), `Verificar código`.
@MainActor
@Observable
final class RecoveryManageModel {
    private(set) var loading = true
    private(set) var loadFailed = false
    private(set) var status: RecoveryKitStatus?
    private(set) var rotating = false
    private(set) var rotateFailed = false
    /// The new code, in memory only, until its kit is confirmed.
    private(set) var fresh: PendingRecoveryKit?
    private(set) var verifying = false
    private(set) var verifyResult: RecoveryVerifyResult?
    var verifyCode = ""

    @ObservationIgnored private let api: BentoEndpoints
    @ObservationIgnored private var createdAt: String?

    init(api: BentoEndpoints) {
        self.api = api
    }

    func load() {
        loading = true
        loadFailed = false
        Task {
            switch await trustCall({ try await self.api.vaultStatus() }) {
            case let .ok(vault):
                createdAt = vault.createdAt
                withBentoAnimation(.settle) {
                    loading = false
                    status = RecoveryKitStatus(vault)
                }
            case .failed, .cancelled:
                withBentoAnimation(.settle) {
                    loading = false
                    loadFailed = true
                }
            }
        }
    }

    func rotate() {
        guard !rotating else { return }
        rotating = true
        rotateFailed = false
        Task {
            switch await trustCall({ try await self.api.rotateRecoveryCode() }) {
            case let .ok(value):
                rotating = false
                withBentoStepAnimation {
                    fresh = PendingRecoveryKit(code: value.recoveryCode, qr: value.recoveryQr, createdAt: createdAt)
                }
            case .failed:
                rotating = false
                withBentoAnimation(.settle) { rotateFailed = true }
                BentoHaptics.perform(.reject)
            case .cancelled:
                rotating = false
            }
        }
    }

    /// The new kit was confirmed: forget the code and show the saved status.
    func kitDone() {
        withBentoStepAnimation { fresh = nil }
        load()
    }

    func verify() {
        let normalized = CrockfordCode.normalize(verifyCode)
        guard normalized.count == RecoveryCodes.length, !verifying else { return }
        verifying = true
        verifyResult = nil
        let body = RecoveryCodeRequest(recoveryCode: RecoveryCodes.format(normalized))
        Task {
            let result = await trustCall { try await self.api.verifyRecoveryCode(body: body) }
            verifying = false
            let outcome: RecoveryVerifyResult? = switch result {
            case let .ok(value): value.valid ? .valid : .invalid
            case let .failed(problem): RecoveryCodes.isChecksumProblem(problem.code) ? .invalid : .failed
            case .cancelled: nil
            }
            withBentoAnimation(.settle) { verifyResult = outcome }
            if outcome == .valid { BentoHaptics.perform(.confirm) }
            if outcome == .invalid { BentoHaptics.perform(.reject) }
        }
    }

    func clearVerify() {
        verifyCode = ""
        verifyResult = nil
    }
}

/// Kit de recuperación (Ajustes › Cuenta y nube). Push it in a navigation stack; `onBack` pops it.
struct RecoveryManageView: View {
    let services: TrustServices
    var onBack: (() -> Void)?
    @State private var model: RecoveryManageModel
    @State private var confirmRotate = false
    @State private var verifyOpen = false

    init(services: TrustServices, onBack: (() -> Void)? = nil) {
        self.services = services
        self.onBack = onBack
        _model = State(initialValue: RecoveryManageModel(api: services.api))
    }

    var body: some View {
        ZStack {
            if let fresh = model.fresh {
                RecoveryKitView(
                    request: RecoveryKitRequest(code: fresh.code, qr: fresh.qr, occasion: .rotated,
                                                vaultCreatedAt: fresh.createdAt, onConfirmed: model.kitDone),
                    services: services
                )
                .transition(.move(edge: .trailing).combined(with: .opacity))
            } else {
                manage
                    .transition(.move(edge: .leading).combined(with: .opacity))
            }
        }
        .bentoAnimation(.settle, value: model.fresh)
        .background(BentoColor.surface.ignoresSafeArea())
        .toolbar(.hidden, for: .navigationBar)
        .task { if model.status == nil { model.load() } }
    }

    private var manage: some View {
        SetupScaffold(
            "Kit de recuperación",
            message: "Con tu Telegram y este código puedes recuperar tu nube en un dispositivo nuevo.",
            hero: .icon("lifepreserver"),
            onBack: onBack
        ) {
            Group {
                if model.loading && model.status == nil {
                    BentoLoadingState()
                } else if model.loadFailed {
                    BentoErrorState("No se pudo consultar tu kit de recuperación.", onRetry: model.load)
                } else if let status = model.status {
                    RecoveryKitStatusBlock(status: status)
                }
            }
            .transition(.opacity)
            if model.rotateFailed {
                BentoCallout(tone: .danger, message: "No se pudo generar un código nuevo. Inténtalo otra vez.",
                             announce: String(localized: "No se pudo generar un código nuevo. Inténtalo otra vez."))
                    .padding(.top, BentoSpacing.s3)
            }
        } actions: {
            if let status = model.status {
                BentoButton("Generar nuevo código", icon: .retry, variant: status == .saved ? .secondary : .primary,
                            size: .large, fullWidth: true, isLoading: model.rotating) { confirmRotate = true }
                    .accessibilityIdentifier("kit-rotate")
                BentoButton("Verificar código", icon: .checkCircle, variant: .ghost, fullWidth: true) {
                    verifyOpen = true
                }
                .disabled(status == .stale)
                .accessibilityIdentifier("kit-verify")
            }
        }
        .bentoAnimation(.settle, value: model.status)
        .confirmationDialog("¿Generar un nuevo código?", isPresented: $confirmRotate, titleVisibility: .visible) {
            Button("Generar código", role: .destructive, action: model.rotate)
            Button("Cancelar", role: .cancel) {}
        } message: {
            Text(model.status == .saved
                ? """
                Tu código actual dejará de funcionar y tendrás que guardar el kit nuevo. También cambian las claves \
                de tu nube y de tus espacios compartidos; tus otros equipos se actualizan solos.
                """
                : """
                Bento creará un código nuevo para tu kit y cualquier código anterior dejará de funcionar. También \
                cambian las claves de tu nube y de tus espacios compartidos; tus otros equipos se actualizan solos.
                """)
        }
        .sheet(isPresented: $verifyOpen, onDismiss: model.clearVerify) {
            VerifySheet(model: model)
        }
    }
}

private struct RecoveryKitStatusBlock: View {
    let status: RecoveryKitStatus

    var body: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s3) {
            HStack(spacing: BentoSpacing.s2) {
                Text("Estado del kit")
                    .bentoFont(.bodyStrong)
                    .foregroundStyle(BentoColor.ink)
                switch status {
                case .saved: BentoBadge("Guardado", tone: .success, icon: .checkCircle)
                case .notSaved: BentoBadge("Sin guardar", tone: .warning, icon: .warning)
                case .stale: BentoBadge("Ya no sirve", tone: .danger, icon: .warning)
                }
            }
            .accessibilityElement(children: .combine)
            switch status {
            case .stale:
                BentoCallout(tone: .danger, title: "Tu kit de recuperación ya no sirve. Genera uno nuevo.",
                             message: """
                             Las claves de tu nube cambiaron (por ejemplo, al quitar un dispositivo) y el código que \
                             guardaste ya no la abre.
                             """)
            case .notSaved:
                BentoCallout(tone: .warning, message: """
                Aún no confirmaste que guardaste tu kit. Genera uno nuevo y guárdalo para no perder el acceso.
                """)
            case .saved:
                EmptyView()
            }
            Text("Bento no guarda el código: solo lo verás al generarlo.")
                .bentoFont(.metadata)
                .foregroundStyle(BentoColor.inkMuted)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}

/// Verificar código: checks a saved code without changing anything.
private struct VerifySheet: View {
    @Bindable var model: RecoveryManageModel
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(spacing: 0) {
            BentoSheetHeader("Verificar código",
                             subtitle: "Asegúrate de que el código que guardaste sigue funcionando. No se cambia nada.",
                             onClose: { dismiss() })
            ScrollView {
                VStack(alignment: .leading, spacing: BentoSpacing.s4) {
                    CrockfordCodeField(label: "Código de recuperación", code: $model.verifyCode,
                                       length: RecoveryCodes.length,
                                       hint: "Puedes escribirlo con o sin guiones, pegarlo o escanear el QR del kit.",
                                       autofocus: true, onComplete: { _ in model.verify() })
                        .disabled(model.verifying)
                    if model.verifyCode.isEmpty {
                        CodePasteButton { text in
                            model.verifyCode = RecoveryCodes.fromScan(text)
                                ?? CrockfordCode.fromInput(text, length: RecoveryCodes.length)
                        }
                    }
                    switch model.verifyResult {
                    case .valid?:
                        BentoCallout(tone: .success, message: "Este código es válido para tu nube.",
                                     announce: String(localized: "Este código es válido para tu nube."))
                    case .invalid?:
                        BentoCallout(tone: .danger, message: "Este código no abre tu nube. Si lo perdiste, genera uno nuevo.",
                                     announce: String(localized: "Este código no abre tu nube. Si lo perdiste, genera uno nuevo."))
                    case .failed?:
                        BentoCallout(tone: .danger, message: "No se pudo comprobar el código. Inténtalo otra vez.",
                                     announce: String(localized: "No se pudo comprobar el código. Inténtalo otra vez."))
                    case nil:
                        EmptyView()
                    }
                    BentoButton("Verificar", variant: .primary, size: .large, fullWidth: true,
                                isLoading: model.verifying, action: model.verify)
                        .disabled(CrockfordCode.normalize(model.verifyCode).count != RecoveryCodes.length)
                }
                .padding(BentoSpacing.s5)
            }
        }
        .bentoSensitive()
        .bentoAnimation(.settle, value: model.verifyResult)
        .onChange(of: model.verifyCode) { _, _ in
            if model.verifyResult != nil { model.clearVerifyResult() }
        }
        .background(BentoColor.surface)
        .bentoSheetStyle(detents: [.large])
    }
}

extension RecoveryManageModel {
    func clearVerifyResult() {
        withBentoAnimation(.color) { verifyResult = nil }
    }
}

#Preview("Manage") {
    NavigationStack { RecoveryManageView(services: .preview) }
}
