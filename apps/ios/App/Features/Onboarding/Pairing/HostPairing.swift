import BentoAPI
import BentoDesign
import Observation
import SwiftUI

enum HostPairingPhase: Equatable {
    case loading, relayUnavailable, startFailed, code, scan, connecting, approve, approving, guestLogin
    case completed, rejected, expired, failed
}

/// The scan mode (reverse relay flow, telegram-first.md § Reverse relay flow).
struct HostPairingScan: Equatable {
    var entryMode: JoinEntryMode = ScannerCameraAccess.current == .unavailable ? .type : .scan
    var adding = false
    var problem: PairingProblem?
}

/// "Añadir dispositivo" from Ajustes › Dispositivos (Android `HostPairingViewModel`). Default: scan the code the
/// new device shows; "Mostrar mi código" opens the classic flow where this phone shows a code.
@MainActor
@Observable
final class HostPairingModel {
    private(set) var pairing: PairingResponse?
    private(set) var starting = false
    private(set) var startProblem: PairingProblem?
    private(set) var acting = false
    private(set) var actionFailed = false
    private(set) var secondsLeft: Int?
    private(set) var scan: HostPairingScan? = HostPairingScan()
    /// `pairing` came from `/pairing/add-device`: it never has a code to show.
    private(set) var reverse = false
    var typedCode = ""

    @ObservationIgnored private let api: BentoEndpoints
    @ObservationIgnored private var polling: Task<Void, Never>?
    @ObservationIgnored private var countdown: Task<Void, Never>?
    @ObservationIgnored private var closed = false

    init(api: BentoEndpoints) {
        self.api = api
    }

    var phase: HostPairingPhase {
        if starting { return .loading }
        if scan != nil { return .scan }
        if startProblem == .relayUnavailable { return .relayUnavailable }
        guard startProblem == nil, let pairing else { return .startFailed }
        switch pairing.state {
        case "awaiting_approval": return .approve
        case "approving", "bootstrapping": return .approving
        case "needs_telegram_login": return .guestLogin
        case "completed": return .completed
        case "rejected", "cancelled": return .rejected
        case "expired": return .expired
        case "failed":
            return PairingProblem(code: pairing.error?.code) == .relayUnavailable ? .relayUnavailable : .failed
        default:
            if secondsLeft == 0 { return .expired }
            return reverse ? .connecting : .code
        }
    }

    var peerName: String {
        guard let peer = pairing?.peer else { return "" }
        return TrustDeviceLabels.displayName(peer.deviceName, platform: peer.platform)
    }

    /// Retry after a failure: scan again after a scanned code, else a fresh code of this phone.
    func retry() { reverse ? scanAgain() : start() }

    func showMyCode() { start() }

    func start() {
        stop()
        closed = false
        withBentoStepAnimation {
            scan = nil
            pairing = nil
            reverse = false
            startProblem = nil
            starting = true
            secondsLeft = nil
        }
        Task {
            switch await trustCall({ try await self.api.hostPairing() }) {
            case let .ok(value):
                withBentoStepAnimation {
                    starting = false
                    pairing = value
                }
                follow()
            case let .failed(problem):
                withBentoStepAnimation {
                    starting = false
                    startProblem = PairingProblem(code: problem.code)
                }
            case .cancelled:
                starting = false
            }
        }
    }

    func decide(approve: Bool) {
        guard let current = pairing, !acting else { return }
        acting = true
        actionFailed = false
        Task {
            let result = await trustCall {
                if approve {
                    return try await self.api.approvePairing(pairingId: current.id, body: PairingApproveRequest())
                }
                return try await self.api.rejectPairing(pairingId: current.id)
            }
            acting = false
            switch result {
            case let .ok(value): withBentoStepAnimation { pairing = value }
            case .failed:
                actionFailed = true
                BentoHaptics.perform(.reject)
            case .cancelled: break
            }
        }
    }

    /// Opens the scan mode. The code this phone shows is cancelled right away: nobody sees it any more, and a session
    /// left open could otherwise be approved without the person looking at it.
    func openScan() {
        guard phase == .code else { return }
        let current = pairing
        stop()
        withBentoStepAnimation {
            pairing = nil
            secondsLeft = nil
            acting = false
            actionFailed = false
            scan = HostPairingScan()
        }
        cancelInEngine(current)
    }

    private func scanAgain() {
        stop()
        closed = false
        typedCode = ""
        withBentoStepAnimation {
            pairing = nil
            reverse = false
            startProblem = nil
            scan = HostPairingScan()
        }
    }

    func setScanMode(_ mode: JoinEntryMode) {
        withBentoAnimation(.settle) {
            scan?.entryMode = mode
            scan?.problem = nil
        }
    }

    func clearScanProblem() {
        if scan?.problem != nil { withBentoAnimation(.color) { scan?.problem = nil } }
    }

    /// Joins the room of the new device that shows `raw` (scanned `bento://add` link or typed code). Only reachable
    /// from the in-app scanner and field, never from a link opened from outside.
    func addDevice(_ raw: String) {
        guard let current = scan, !current.adding else { return }
        let code = raw.contains("://")
            ? PairingCodes.forAddDevice(raw)
            : Optional(CrockfordCode.normalize(raw)).flatMap { $0.count == PairingCodes.length ? $0 : nil }
        guard let code else {
            withBentoAnimation(.settle) { scan?.problem = .wrongCode }
            return
        }
        typedCode = code
        withBentoAnimation(.settle) {
            scan?.entryMode = .type
            scan?.adding = true
            scan?.problem = nil
        }
        Task {
            switch await trustCall({ try await self.api.addDeviceByCode(
                body: PairingJoinRequest(code: PairingCodes.format(code))) }) {
            case let .ok(value):
                if closed || scan == nil {
                    // The person left the scan mode (or the screen) meanwhile: no session nobody follows.
                    cancelInEngine(value)
                    return
                }
                withBentoStepAnimation {
                    scan = nil
                    reverse = true
                    pairing = value
                    secondsLeft = nil
                }
                follow()
            case let .failed(problem):
                withBentoAnimation(.settle) {
                    scan?.adding = false
                    scan?.problem = PairingProblem(code: problem.code)
                }
                BentoHaptics.perform(.reject)
            case .cancelled:
                scan?.adding = false
            }
        }
    }

    /// Leaving the screen cancels a session that is still open.
    func close() {
        let current = pairing
        stop()
        guard !closed else { return }
        closed = true
        cancelInEngine(current)
    }

    private func cancelInEngine(_ pairing: PairingResponse?) {
        guard let pairing, !PairingSession.isTerminal(pairing) else { return }
        let api = api
        // Not tied to this screen: the session must still end in the engine.
        Task.detached { _ = try? await api.cancelPairing(pairingId: pairing.id) }
    }

    private func follow() {
        startCountdown()
        guard let id = pairing?.id else { return }
        let api = api
        polling = Task { [weak self] in
            await PairingSession.follow(api, id: id, current: { self?.pairing }) { next in
                guard let self else { return }
                let before = self.phase
                withBentoStepAnimation { self.pairing = next }
                if before != self.phase, self.phase == .completed { BentoHaptics.perform(.confirm) }
            }
        }
    }

    private func startCountdown() {
        countdown?.cancel()
        guard let left = TrustDates.secondsUntil(pairing?.expiresAt) else { return }
        countdown = Task { [weak self] in
            var remaining = max(left, 0)
            while !Task.isCancelled {
                self?.secondsLeft = remaining
                if remaining == 0 { break }
                await trustPause(milliseconds: 1_000)
                remaining -= 1
            }
        }
    }

    private func stop() {
        polling?.cancel()
        countdown?.cancel()
        polling = nil
        countdown = nil
    }
}

/// "Añadir dispositivo": present it in a sheet or full screen; `onClose` dismisses it. Leaving cancels an open
/// session.
struct HostPairingView: View {
    @State private var model: HostPairingModel
    let onClose: () -> Void

    init(api: BentoEndpoints, onClose: @escaping () -> Void) {
        _model = State(initialValue: HostPairingModel(api: api))
        self.onClose = onClose
    }

    var body: some View {
        HostPairingContent(model: model, onClose: close)
            .onDisappear { model.close() }
            .background(BentoColor.surface.ignoresSafeArea())
    }

    private func close() {
        model.close()
        onClose()
    }
}

private struct HostPairingContent: View {
    @Bindable var model: HostPairingModel
    let onClose: () -> Void

    var body: some View {
        let phase = model.phase
        ZStack {
            content(phase)
                .id(phase)
                .transition(.opacity.combined(with: .scale(scale: 0.98)))
        }
        .bentoAnimation(.settle, value: phase)
    }

    @ViewBuilder private func content(_ phase: HostPairingPhase) -> some View {
        switch phase {
        case .loading:
            SetupScaffold("Añadir dispositivo", message: "Preparando un código…", hero: .loader, onBack: onClose,
                          backIcon: .close)
        case .code:
            HostCodeView(model: model, onClose: onClose)
        case .scan:
            HostPairingScanView(model: model, onClose: onClose)
        case .connecting:
            SetupScaffold("Añadir dispositivo", hero: .loader, onBack: onClose, backIcon: .close) {
                SetupStatusLine(text: "Conectando con el equipo nuevo…")
            } actions: {
                BentoButton("Cancelar", variant: .ghost, fullWidth: true, action: onClose)
            }
        case .approve:
            SetupScaffold("¿Añadir «\(model.peerName)»?",
                          message: "Comprueba que el otro dispositivo muestra estos mismos emojis.",
                          hero: .icon(TrustDeviceLabels.symbol(model.pairing?.peer?.platform)),
                          onBack: onClose, backIcon: .close) {
                if let sas = model.pairing?.sas { SasEmojiRow(emojis: sas) }
                Text("Si no coinciden, elige «No soy yo».")
                    .bentoFont(.metadata)
                    .foregroundStyle(BentoColor.inkMuted)
                    .frame(maxWidth: .infinity)
                    .padding(.top, BentoSpacing.s3)
                if model.actionFailed {
                    BentoCallout(tone: .danger, message: "No se pudo completar la acción. Inténtalo otra vez.",
                                 announce: String(localized: "No se pudo completar la acción. Inténtalo otra vez."))
                        .padding(.top, BentoSpacing.s4)
                }
            } actions: {
                BentoButton("Añadir", icon: .check, variant: .primary, size: .large, fullWidth: true,
                            isLoading: model.acting) { model.decide(approve: true) }
                    .accessibilityIdentifier("host-approve")
                BentoButton("No soy yo", variant: .dangerGhost, size: .large, fullWidth: true) {
                    model.decide(approve: false)
                }
                .disabled(model.acting)
                .accessibilityIdentifier("host-reject")
            }
        case .approving, .guestLogin:
            SetupScaffold("Añadir dispositivo", hero: .loader, onBack: onClose, backIcon: .close) {
                SetupStatusLine(text: phase == .guestLogin
                    ? "Esperando a que «\(model.peerName)» inicie sesión en Telegram…"
                    : "Añadiendo «\(model.peerName)»…")
            }
        case .completed:
            SetupScaffold("Dispositivo añadido",
                          message: "«\(model.peerName)» ya forma parte de tu nube y está descargando tu biblioteca.",
                          hero: .icon("checkmark.circle", .success)) {
                EmptyView()
            } actions: {
                BentoButton("Listo", variant: .primary, size: .large, fullWidth: true, action: onClose)
                    .accessibilityIdentifier("host-done")
            }
        case .rejected:
            failure("No se añadió el dispositivo", "El otro dispositivo no tiene acceso a tu nube.",
                    hero: .icon("xmark.circle", .neutral))
        case .expired:
            failure("El código caducó", "Genera uno nuevo cuando tengas el otro dispositivo a mano.",
                    hero: .icon("timer", .warning))
        case .relayUnavailable:
            SetupScaffold("El emparejamiento rápido no está disponible",
                          message: "No pudimos conectar con el servicio que une tus dispositivos.",
                          hero: .icon("wifi.exclamationmark", .warning), onBack: onClose, backIcon: .close) {
                BentoCallout(tone: .accent, message: """
                En el otro dispositivo, inicia sesión en Telegram y elige «Pedir acceso a mis otros dispositivos». \
                La solicitud aparecerá en Dispositivos para que la apruebes.
                """)
            } actions: {
                retryActions
            }
        case .startFailed:
            failure("No se pudo añadir el dispositivo", "No se pudo preparar un código. Inténtalo otra vez.",
                    hero: .icon("exclamationmark.triangle", .danger))
        case .failed:
            failure("No se pudo añadir el dispositivo", PairingProblem(code: model.pairing?.error?.code).text,
                    hero: .icon("exclamationmark.triangle", .danger))
        }
    }

    @ViewBuilder private var retryActions: some View {
        BentoButton(model.reverse ? "Escanear otra vez" : "Generar otro código", icon: .retry, variant: .primary,
                    size: .large, fullWidth: true, action: model.retry)
        BentoButton("Cerrar", variant: .ghost, fullWidth: true, action: onClose)
    }

    private func failure(_ title: LocalizedStringKey, _ message: LocalizedStringKey, hero: SetupHero) -> some View {
        SetupScaffold(title, message: message, hero: hero, onBack: onClose, backIcon: .close) {
            EmptyView()
        } actions: {
            retryActions
        }
    }
}

/// This phone shows a code: QR, the code itself, the countdown, copy and share.
private struct HostCodeView: View {
    @Bindable var model: HostPairingModel
    let onClose: () -> Void
    @State private var copied = false

    var body: some View {
        let pairing = model.pairing
        let code = pairing?.code ?? ""
        let link = pairing?.webLink ?? pairing?.link
        let spelled = code.filter { $0 != "-" }.map(String.init).joined(separator: " ")
        SetupScaffold(
            "Añadir dispositivo",
            message: "En el otro dispositivo, abre Bento, elige «Ya uso Bento en otro dispositivo» y escanea este código.",
            onBack: onClose,
            backIcon: .close
        ) {
            VStack(spacing: BentoSpacing.s4) {
                if let qr = pairing?.qr {
                    PairingQRCodeView(matrix: qr, label: "Código QR para añadir un dispositivo")
                        .frame(maxWidth: 300)
                }
                Text(verbatim: code)
                    .bentoFont(.monoLarge)
                    .foregroundStyle(BentoColor.ink)
                    .padding(.horizontal, 20)
                    .padding(.vertical, 12)
                    .background(BentoColor.sunken, in: BentoShape.card)
                    .overlay { BentoShape.card.strokeBorder(BentoColor.line, lineWidth: 1) }
                    .textSelection(.disabled)
                    .accessibilityElement(children: .ignore)
                    .accessibilityLabel(Text("Código: \(spelled)"))
                if let left = model.secondsLeft {
                    Text("Caduca en \(trustClock(left))")
                        .bentoFont(.metadata)
                        .monospacedDigit()
                        .foregroundStyle(left <= 30 ? BentoColor.warningInk : BentoColor.inkMuted)
                        .contentTransition(.numericText(countsDown: true))
                        .animation(.default, value: left)
                }
                BentoButton(copied ? "Copiado" : "Copiar código", icon: copied ? .check : .copy, size: .small) {
                    if TrustClipboard.copy(code) {
                        BentoHaptics.perform(.confirm)
                        withBentoAnimation(.state) { copied = true }
                    }
                }
                SetupStatusLine(text: pairing?.state == "connected" ? "Conectando…" : "Esperando al otro dispositivo…")
            }
            .frame(maxWidth: .infinity)
            .bentoSensitive()
        } actions: {
            if let link, let url = URL(string: link) {
                ShareLink(item: url, subject: Text("Enlace para unirse a tu nube de Bento"),
                          message: Text("Enlace para unirse a tu nube de Bento")) {
                    Label("Compartir enlace", systemImage: "square.and.arrow.up")
                        .frame(maxWidth: .infinity)
                }
                .buttonStyle(BentoButtonStyle(variant: .primary, size: .large, fullWidth: true))
            }
            BentoButton("Escanear código del otro equipo", icon: .scan, size: .large, fullWidth: true,
                        action: model.openScan)
            BentoButton("Cancelar", variant: .ghost, fullWidth: true, action: onClose)
        }
    }
}

/// "Escanear código del otro equipo": the camera or the code the new device shows under its QR.
private struct HostPairingScanView: View {
    @Bindable var model: HostPairingModel
    let onClose: () -> Void
    @State private var joinCodeSeen = false

    var body: some View {
        let scan = model.scan ?? HostPairingScan()
        let scanning = scan.entryMode == .scan
        let fieldError: String? = switch scan.problem {
        case .wrongCode?: PairingProblem.wrongCode.spoken
        case .notFound?:
            String(localized: "Ningún equipo muestra ese código. Revisa que siga abierto en la otra pantalla.")
        default: nil
        }
        SetupScaffold(
            "Escanear código del otro equipo",
            message: scanning
                ? "En el equipo nuevo, abre Bento, elige «Escanear desde mi móvil» y apunta la cámara al código QR."
                : "Escribe el código que muestra el equipo nuevo debajo del código QR.",
            onBack: onClose,
            backIcon: .close
        ) {
            BentoCallout(tone: .warning, message: "Escanea solo un código que esté en tu propio equipo.",
                         icon: .shield)
                .padding(.bottom, BentoSpacing.s4)
            if scanning {
                VStack(spacing: BentoSpacing.s3) {
                    QRScannerPanel(
                        hint: "Apunta al código QR del equipo nuevo.",
                        rejectedMessage: joinCodeSeen
                            ? """
                            Ese código es para unirse desde un equipo nuevo. Escanea el que muestra el equipo que \
                            quieres añadir.
                            """
                            : "Ese QR no es un código de Bento para añadir dispositivos.",
                        accept: { payload in
                            let scanned = PairingCodes.parse(payload)
                            joinCodeSeen = scanned?.kind == .join
                            return scanned != nil && scanned?.kind != .join
                        },
                        onCode: { payload in
                            if let code = PairingCodes.forAddDevice(payload) { model.addDevice(code) }
                        }
                    )
                    BentoButton("Escribir el código", icon: .edit, fullWidth: true) { model.setScanMode(.type) }
                }
                .transition(.opacity)
            } else {
                VStack(alignment: .leading, spacing: BentoSpacing.s3) {
                    CrockfordCodeField(
                        label: "Código de emparejamiento",
                        code: $model.typedCode,
                        length: PairingCodes.length,
                        hint: "12 caracteres. También puedes pegar el enlace que muestra el equipo nuevo.",
                        error: fieldError,
                        autofocus: model.typedCode.isEmpty,
                        onComplete: { model.addDevice($0) }
                    )
                    .disabled(scan.adding)
                    .bentoSensitive()
                    if ScannerCameraAccess.current != .unavailable {
                        BentoButton("Escanear el código QR", icon: .scan, size: .small) { model.setScanMode(.scan) }
                    }
                }
                .transition(.opacity)
                .onChange(of: model.typedCode) { _, _ in model.clearScanProblem() }
            }
            if let problem = scan.problem, fieldError == nil {
                BentoCallout(tone: problem == .relayUnavailable ? .warning : .danger, message: problem.text,
                             announce: problem.spoken)
                    .padding(.top, BentoSpacing.s4)
            }
        } actions: {
            if !scanning {
                BentoButton("Añadir equipo", variant: .primary, size: .large, fullWidth: true,
                            isLoading: scan.adding) { model.addDevice(model.typedCode) }
                    .disabled(CrockfordCode.normalize(model.typedCode).count != PairingCodes.length)
            }
            BentoButton("Mostrar mi código", icon: .qrCode, variant: .ghost, fullWidth: true,
                        action: model.showMyCode)
        }
        .bentoAnimation(.settle, value: scanning)
    }
}
