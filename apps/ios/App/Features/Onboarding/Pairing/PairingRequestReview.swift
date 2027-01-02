import BentoAPI
import BentoDesign
import Observation
import SwiftUI

/// Review of a Sync-channel join request on this phone (Android `PairingRequestViewModel`). A new device that shows a
/// number is approved by typing that number, after Face ID, Touch ID or the passcode; older devices still compare
/// emojis.
@MainActor
@Observable
final class PairingRequestReviewModel {
    private(set) var loading = true
    private(set) var pairing: PairingResponse?
    private(set) var problem: PairingProblem?
    private(set) var acting = false
    private(set) var rejected = false
    var number = ""

    @ObservationIgnored private let api: BentoEndpoints
    @ObservationIgnored private var requestID: String?
    @ObservationIgnored private var polling: Task<Void, Never>?

    init(api: BentoEndpoints) {
        self.api = api
    }

    var peerName: String {
        guard let peer = pairing?.peer else { return "" }
        return TrustDeviceLabels.displayName(peer.deviceName, platform: peer.platform)
    }

    /// Reviewing posts an offer to the other device: once per request.
    func review(_ id: String) {
        guard requestID != id else { return }
        requestID = id
        Task {
            switch await trustCall({ try await self.api.reviewPairingRequest(requestId: id) }) {
            case let .ok(value):
                withBentoStepAnimation {
                    loading = false
                    pairing = value
                }
                follow(value.id)
            case let .failed(problem):
                withBentoStepAnimation {
                    loading = false
                    self.problem = PairingProblem(code: problem.code)
                }
            case .cancelled:
                break
            }
        }
    }

    /// `number`: the one the person typed, when the review asks for the new device's number.
    func decide(approve: Bool, number: Int? = nil) {
        guard let id = requestID, !acting else { return }
        acting = true
        problem = nil
        Task {
            let result = await trustCall {
                if approve {
                    return try await self.api.approvePairingRequest(
                        requestId: id, body: PairingApproveRequest(number: number))
                }
                return try await self.api.rejectPairingRequest(requestId: id)
            }
            acting = false
            switch result {
            case let .ok(value):
                withBentoStepAnimation {
                    pairing = value
                    rejected = !approve
                }
                if approve { BentoHaptics.perform(.confirm) }
            case let .failed(problem):
                withBentoStepAnimation { self.problem = PairingProblem(code: problem.code) }
                BentoHaptics.perform(.reject)
                if self.problem == .numberMismatch { self.number = "" }
            case .cancelled:
                break
            }
        }
    }

    /// Handing over the keys asks for the phone's own lock first, when it has one.
    func approveNumber() {
        guard let value = Int(number), number.count == 2 else { return }
        let reason = String(localized: "Vas a dar acceso a tu nube a «\(peerName)».")
        Task {
            if await DeviceOwnerCheck.confirm(reason: reason) { decide(approve: true, number: value) }
        }
    }

    func stop() {
        polling?.cancel()
        polling = nil
    }

    private func follow(_ pairingID: String) {
        stop()
        let api = api
        polling = Task { [weak self] in
            await PairingSession.follow(api, id: pairingID, current: { self?.pairing }) { next in
                withBentoStepAnimation { self?.pairing = next }
            }
        }
    }
}

/// Opened from the Devices list or a pairing request notification; present it in a sheet or full screen.
struct PairingRequestReviewView: View {
    let requestID: String
    let onClose: () -> Void
    @State private var model: PairingRequestReviewModel

    init(api: BentoEndpoints, requestID: String, onClose: @escaping () -> Void) {
        self.requestID = requestID
        self.onClose = onClose
        _model = State(initialValue: PairingRequestReviewModel(api: api))
    }

    private enum Phase: Hashable {
        case loading, blocked, completed, rejected, ended, approving, number, emojis
    }

    private var phase: Phase {
        let blocking: Set<PairingProblem> = [.requestTaken, .deviceRemoved, .numberMismatch]
        let state = model.pairing?.state
        if model.loading { return .loading }
        if let problem = model.problem, model.pairing == nil || blocking.contains(problem) { return .blocked }
        if state == "completed" { return .completed }
        if model.rejected || state == "rejected" || state == "cancelled" { return .rejected }
        if state == "failed" || state == "expired" { return .ended }
        if state == "approving" || state == "bootstrapping" { return .approving }
        if model.pairing?.numberEntry == true && state == "awaiting_approval" { return .number }
        return .emojis
    }

    var body: some View {
        let phase = phase
        ZStack {
            content(phase)
                .id(phase)
                .transition(.opacity.combined(with: .scale(scale: 0.98)))
        }
        .bentoAnimation(.settle, value: phase)
        .background(BentoColor.surface.ignoresSafeArea())
        .task(id: requestID) { model.review(requestID) }
        .onDisappear { model.stop() }
    }

    @ViewBuilder private func content(_ phase: Phase) -> some View {
        switch phase {
        case .loading:
            SetupScaffold("Un dispositivo nuevo quiere unirse", hero: .loader, onBack: onClose, backIcon: .close)
        case .blocked:
            ended(message: (model.problem ?? .generic).text)
        case .completed:
            SetupScaffold("Dispositivo añadido",
                          message: "«\(model.peerName)» ya forma parte de tu nube y está descargando tu biblioteca.",
                          hero: .icon("checkmark.circle", .success)) {
                EmptyView()
            } actions: {
                doneButton
            }
        case .rejected:
            SetupScaffold("No se añadió el dispositivo", message: "El otro dispositivo no tiene acceso a tu nube.",
                          hero: .icon("checkmark.shield")) {
                EmptyView()
            } actions: {
                doneButton
            }
        case .ended:
            let code = model.pairing?.error?.code ?? (model.pairing?.state == "expired" ? "expired" : nil)
            ended(message: PairingProblem(code: code).text)
        case .approving:
            SetupScaffold("Un dispositivo nuevo quiere unirse", hero: .loader, onBack: onClose, backIcon: .close) {
                SetupStatusLine(text: "Añadiendo «\(model.peerName)»…")
            }
        case .number:
            SetupScaffold("¿Eres tú entrando en «\(model.peerName)»?",
                          message: "Escribe el número que ves en la pantalla de ese equipo.",
                          hero: .icon(TrustDeviceLabels.symbol(model.pairing?.peer?.platform)),
                          onBack: onClose, backIcon: .close) {
                PairingNumberEntry(text: $model.number, onSubmit: model.approveNumber)
                    .disabled(model.acting)
                BentoCallout(tone: .warning, message: """
                Bento nunca te pedirá este número. Si alguien te lo dicta por teléfono o por chat, es una estafa: \
                toca «No fui yo».
                """, icon: .shield)
                    .padding(.top, BentoSpacing.s4)
                problemCallout
            } actions: {
                BentoButton("Aprobar", icon: .check, variant: .primary, size: .large, fullWidth: true,
                            isLoading: model.acting, action: model.approveNumber)
                    .disabled(model.number.count != 2)
                    .accessibilityIdentifier("request-approve")
                BentoButton("No fui yo", variant: .dangerGhost, size: .large, fullWidth: true) {
                    model.decide(approve: false)
                }
                .disabled(model.acting)
            }
        case .emojis:
            SetupScaffold("¿Añadir «\(model.peerName)»?",
                          message: "Compara estos emojis con los que muestra el dispositivo nuevo. Si coinciden, añádelo.",
                          hero: .icon(TrustDeviceLabels.symbol(model.pairing?.peer?.platform)),
                          onBack: onClose, backIcon: .close) {
                if let sas = model.pairing?.sas {
                    SasEmojiRow(emojis: sas)
                } else {
                    SetupStatusLine(text: "Esperando los emojis del dispositivo nuevo…")
                }
                Text("Si no coinciden, elige «No soy yo».")
                    .bentoFont(.metadata)
                    .foregroundStyle(BentoColor.inkMuted)
                    .multilineTextAlignment(.center)
                    .frame(maxWidth: .infinity)
                    .padding(.top, BentoSpacing.s3)
                problemCallout
            } actions: {
                BentoButton("Añadir", icon: .check, variant: .primary, size: .large, fullWidth: true,
                            isLoading: model.acting) { model.decide(approve: true) }
                    .disabled(model.pairing?.sas == nil)
                    .accessibilityIdentifier("request-approve")
                BentoButton("No soy yo", variant: .dangerGhost, size: .large, fullWidth: true) {
                    model.decide(approve: false)
                }
                .disabled(model.acting)
            }
        }
    }

    @ViewBuilder private var problemCallout: some View {
        if let problem = model.problem {
            BentoCallout(tone: .danger, message: problem.text, announce: problem.spoken)
                .padding(.top, BentoSpacing.s3)
        }
    }

    private var doneButton: some View {
        BentoButton("Listo", variant: .primary, size: .large, fullWidth: true, action: onClose)
    }

    private func ended(message: LocalizedStringKey) -> some View {
        SetupScaffold("No se puede revisar esta solicitud", message: message,
                      hero: .icon("exclamationmark.triangle", .warning), onBack: onClose, backIcon: .close) {
            EmptyView()
        } actions: {
            doneButton
        }
    }
}
