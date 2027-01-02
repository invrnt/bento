import BentoAPI
import BentoDesign
import SwiftUI

/// Joining an existing cloud (Android `JoinScreen`): scan or type the pairing code of another device, or sign in to
/// Telegram and ask the other devices, or use the recovery kit. Leaves through `model.onExit`.
struct JoinFlow: View {
    @Bindable var model: JoinModel

    var body: some View {
        Group {
            if model.phoneLoginInPairing, let signIn = model.pairingSignIn {
                TelegramSignInView(model: signIn, onExit: model.phoneLoginClosed,
                                   onAuthorized: { _ in model.phoneLoginClosed() })
                    .transition(.move(edge: .trailing).combined(with: .opacity))
            } else {
                SetupStepHost(step: model.step, depth: \.depth, onBack: swipeBack) { step in
                    content(step)
                }
            }
        }
        .bentoAnimation(.settle, value: model.phoneLoginInPairing)
        .background(BentoColor.surface.ignoresSafeArea())
    }

    @ViewBuilder private func content(_ step: JoinStep) -> some View {
        switch step {
        case .checking:
            SetupScaffold("Une este teléfono a tu nube", hero: .loader, onBack: model.exit)
        case .entry:
            JoinEntryStep(model: model)
        case .signIn:
            if model.checkingVault {
                SetupScaffold("Comprobando tu nube…", hero: .loader)
            } else {
                TelegramSignInView(model: model.signIn, onExit: { model.leavePairing(to: .entry) },
                                   onAuthorized: { _ in model.signedIn() })
            }
        case .choose:
            JoinChooseStep(model: model)
        case .recovery:
            RecoveryEntryView(model: model.recovery, onUnlocked: model.unlocked, onBack: model.recoveryBack)
        case .noVault:
            SetupScaffold(
                "Aún no tienes una nube de Bento",
                message: "Esta cuenta de Telegram todavía no tiene una nube. Puedes crearla ahora desde este teléfono.",
                hero: .icon("exclamationmark.triangle", .warning),
                onBack: model.cancelPairing
            ) {
                EmptyView()
            } actions: {
                BentoButton("Crear mi nube", variant: .primary, size: .large, fullWidth: true,
                            action: model.createVault)
                BentoButton("Tengo un código de emparejamiento", variant: .ghost, fullWidth: true,
                            action: model.haveCode)
            }
        case .pairing:
            if let pairing = model.pairing {
                GuestPairingStep(model: model, pairing: pairing)
            } else {
                SetupScaffold("Conectando con tu otro dispositivo…", hero: .loader)
            }
        case .bootstrap:
            JoinBootstrapStep(progress: model.bootstrap, onContinue: model.bootstrapContinue)
        case .already:
            SetupScaffold(
                "Este teléfono ya está en tu nube",
                message: """
                Bento ya está conectado aquí. Para añadir otro dispositivo, abre Ajustes › Dispositivos en este \
                teléfono.
                """,
                hero: .icon("checkmark.circle", .success),
                onBack: model.exit
            ) {
                EmptyView()
            } actions: {
                BentoButton("Volver a Bento", variant: .primary, size: .large, fullWidth: true) {
                    model.onExit(.done)
                }
            }
        }
    }

    private var swipeBack: (() -> Void)? {
        switch model.step {
        case .entry, .already: model.exit
        case .choose, .noVault: model.cancelPairing
        case .recovery: model.recoveryBack
        default: nil
        }
    }
}

// MARK: - Entry

private struct JoinEntryStep: View {
    @Bindable var model: JoinModel

    private var fieldError: String? {
        switch model.joinProblem {
        case .wrongCode?, .notFound?: model.joinProblem?.spoken
        default: nil
        }
    }

    var body: some View {
        let scanning = model.entryMode == .scan
        SetupScaffold(
            "Une este teléfono a tu nube",
            message: scanning
                ? """
                En tu computador, abre Bento › Ajustes › Dispositivos › Añadir dispositivo y escanea el código QR \
                que aparece.
                """
                : "Escribe el código que muestra tu otro dispositivo en Ajustes › Dispositivos › Añadir dispositivo.",
            onBack: model.exit
        ) {
            Group {
                if scanning {
                    VStack(spacing: BentoSpacing.s3) {
                        QRScannerPanel(
                            hint: "Apunta al código QR de tu otro dispositivo.",
                            rejectedMessage: "Ese QR no es un código de Bento para añadir dispositivos.",
                            accept: { PairingCodes.fromScanOrPaste($0) != nil },
                            onCode: { payload in
                                if let code = PairingCodes.fromScanOrPaste(payload) { model.scanned(code) }
                            }
                        )
                        BentoButton("Escribir el código", icon: .edit, fullWidth: true) { model.setEntryMode(.type) }
                            .accessibilityIdentifier("join-type-code")
                    }
                    .transition(.opacity)
                } else {
                    VStack(alignment: .leading, spacing: BentoSpacing.s3) {
                        CrockfordCodeField(
                            label: "Código de emparejamiento",
                            code: $model.code,
                            length: PairingCodes.length,
                            hint: "12 caracteres. También puedes pegar el enlace que te muestra el otro dispositivo.",
                            error: fieldError,
                            autofocus: model.code.isEmpty,
                            onComplete: { _ in model.join() }
                        )
                        .bentoSensitive()
                        .disabled(model.joining)
                        .accessibilityIdentifier("join-code")
                        HStack(spacing: BentoSpacing.s2) {
                            if model.code.isEmpty {
                                CodePasteButton { text in
                                    if let code = PairingCodes.fromScanOrPaste(text) {
                                        model.code = code
                                    } else {
                                        model.code = CrockfordCode.fromInput(text, length: PairingCodes.length)
                                    }
                                }
                            }
                            if ScannerCameraAccess.current != .unavailable {
                                BentoButton("Escanear el código QR", icon: .scan, size: .small) {
                                    model.setEntryMode(.scan)
                                }
                            }
                        }
                    }
                    .transition(.opacity)
                }
            }
            .onChange(of: model.code) { _, _ in model.clearJoinProblem() }
            if let problem = model.joinProblem, fieldError == nil {
                BentoCallout(tone: problem == .relayUnavailable ? .warning : .danger, message: problem.text,
                             announce: problem.spoken) {
                    if problem == .relayUnavailable {
                        BentoButton("Iniciar sesión en Telegram", icon: .telegram, size: .small,
                                    action: model.noOtherDevice)
                    }
                }
                .padding(.top, BentoSpacing.s4)
            }
        } actions: {
            if !scanning {
                BentoButton("Unirme", variant: .primary, size: .large, fullWidth: true, isLoading: model.joining,
                            action: model.join)
                    .disabled(CrockfordCode.normalize(model.code).count != PairingCodes.length)
                    .accessibilityIdentifier("join-submit")
            }
            BentoButton("No tengo el otro dispositivo", variant: .ghost, fullWidth: true, action: model.noOtherDevice)
                .accessibilityIdentifier("join-no-device")
        }
        .bentoAnimation(.settle, value: scanning)
    }
}

// MARK: - Choose

private struct JoinChooseStep: View {
    @Bindable var model: JoinModel

    var body: some View {
        SetupScaffold(
            "Tu nube ya existe en esta cuenta",
            message: "Elige cómo dar acceso a este teléfono. Tus archivos siguen cifrados hasta que lo apruebes.",
            hero: .icon("checkmark.shield"),
            onBack: model.cancelPairing
        ) {
            VStack(alignment: .leading, spacing: BentoSpacing.s3) {
                JoinChoiceNote(symbol: "person.2", text: """
                Al pedir acceso verás los mismos emojis aquí y en tu otro dispositivo para aprobarlo.
                """)
                JoinChoiceNote(symbol: "lifepreserver",
                               text: "Con el kit escribes o escaneas el código de 36 caracteres.")
            }
            if let problem = model.requestProblem {
                BentoCallout(tone: .danger, message: problem.text, announce: problem.spoken)
                    .padding(.top, BentoSpacing.s4)
            }
        } actions: {
            BentoButton("Pedir acceso a mis otros dispositivos", icon: .people, variant: .primary, size: .large,
                        fullWidth: true, isLoading: model.requesting, action: model.requestAccess)
                .accessibilityIdentifier("join-request")
            BentoButton("Usar mi kit de recuperación", icon: .key, size: .large, fullWidth: true,
                        action: model.openRecovery)
                .accessibilityIdentifier("join-recovery")
            BentoButton("Tengo un código de emparejamiento", variant: .ghost, fullWidth: true, action: model.haveCode)
        }
        .bentoAnimation(.settle, value: model.requestProblem)
    }
}

private struct JoinChoiceNote: View {
    let symbol: String
    let text: LocalizedStringKey

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: BentoSpacing.s3) {
            Image(systemName: symbol)
                .foregroundStyle(BentoColor.accentInk)
                .accessibilityHidden(true)
            Text(text)
                .bentoFont(.body)
                .foregroundStyle(BentoColor.inkMuted)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}

// MARK: - Bootstrap

private struct JoinBootstrapStep: View {
    let progress: JoinBootstrapProgress
    let onContinue: () -> Void

    private var label: LocalizedStringKey {
        guard progress.total > 0 else { return "Preparando tu biblioteca…" }
        let done = progress.done.formatted()
        let total = progress.total.formatted()
        return "\(done) de \(total)"
    }

    var body: some View {
        SetupScaffold(
            progress.finished ? "Tu biblioteca está lista" : "Descargando tu biblioteca…",
            message: progress.finished
                ? "Este teléfono ya forma parte de tu nube."
                : "Tus fotos y archivos irán apareciendo poco a poco. Puedes empezar a usar Bento mientras tanto.",
            hero: progress.finished ? .icon("checkmark.circle", .success) : .loader
        ) {
            BentoProgressBar(progress: progress.finished ? 1 : progress.fraction, label: label)
            Text(label)
                .bentoFont(.metadata)
                .monospacedDigit()
                .foregroundStyle(BentoColor.inkMuted)
                .contentTransition(.numericText())
                .padding(.top, BentoSpacing.s2)
                .accessibilityHidden(true)
        } actions: {
            BentoButton(progress.finished ? "Ir a mis fotos" : "Seguir mientras se descarga", variant: .primary,
                        size: .large, fullWidth: true, action: onContinue)
        }
        .bentoAnimation(.settle, value: progress)
    }
}

// MARK: - Guest pairing

/// Every state of a pairing seen from this phone (Android `GuestPairingStep`).
struct GuestPairingStep: View {
    @Bindable var model: JoinModel
    let pairing: PairingResponse

    private var peerIsComputer: Bool { pairing.peer == nil || TrustDeviceLabels.isComputer(pairing.peer?.platform) }

    var body: some View {
        if model.mismatch {
            failure("No se añadió este teléfono",
                    "Como no lo confirmaste, este teléfono no aceptó ningún acceso. Vuelve a pedirlo o usa tu código de recuperación.",
                    hero: .icon("exclamationmark.shield", .warning))
        } else if let number = pairing.number, PairingSession.showsGuestNumber(pairing) {
            GuestNumberStep(model: model, pairing: pairing, number: number)
        } else if PairingSession.needsGuestConfirmation(pairing), let sas = pairing.sas {
            SetupScaffold(
                "¿Ves los mismos emojis en tu otro dispositivo?",
                message: """
                Compáralos con los que muestra tu otro dispositivo al pulsar «Revisar». Si alguno es distinto, otra \
                persona respondió a esta solicitud.
                """
            ) {
                SasEmojiRow(emojis: sas)
                VaultSummaryCard(vault: pairing.vault)
                    .padding(.top, BentoSpacing.s4)
                ConfirmFailedCallout(failed: model.confirmFailed)
            } actions: {
                matchButtons(yes: "Coinciden", no: "No coinciden")
            }
        } else {
            switch pairing.state {
            case "awaiting_approval", "approving":
                waiting
            case "needs_telegram_login":
                NeedsTelegramLoginStep(model: model, pairing: pairing)
            case "rejected":
                failure("La solicitud fue rechazada",
                        "Tu otro dispositivo eligió «No soy yo». Si fuiste tú, genera un código nuevo e inténtalo otra vez.",
                        hero: .icon("exclamationmark.triangle", .warning))
            case "expired":
                failure("El código caducó",
                        """
                        Los códigos duran unos minutos. Genera uno nuevo en tu otro dispositivo (Ajustes › \
                        Dispositivos › Añadir dispositivo).
                        """,
                        hero: .icon("timer", .warning))
            case "cancelled":
                failure("Se canceló el emparejamiento",
                        "El otro dispositivo cerró la ventana de emparejamiento. Puedes empezar otra vez cuando quieras.",
                        hero: .icon("exclamationmark.triangle", .warning))
            case "failed":
                failure("No se pudo conectar", PairingProblem(code: pairing.error?.code).text,
                        hero: .icon("exclamationmark.triangle", .danger))
            default:
                SetupScaffold(
                    pairing.transport == "telegram"
                        ? "Esperando a tus otros dispositivos" : "Conectando con tu otro dispositivo…",
                    message: pairing.transport == "telegram"
                        ? "Abre Bento en otro dispositivo: verás un aviso para revisar esta solicitud."
                        : "Mantén Bento abierto en los dos dispositivos.",
                    hero: .loader
                ) {
                    EmptyView()
                } actions: {
                    cancelButton
                }
            }
        }
    }

    private var waiting: some View {
        let confirmedFallback = pairing.transport == "telegram" && pairing.state == "approving"
        let title: LocalizedStringKey = peerIsComputer
            ? "Confirma en tu computador" : "Confirma en tu otro dispositivo"
        let message: LocalizedStringKey = if confirmedFallback {
            """
            Pulsa «Añadir» en tu otro dispositivo si aún no lo hiciste. Este teléfono solo aceptará el acceso de ese \
            dispositivo.
            """
        } else if peerIsComputer {
            "Comprueba que tu computador muestra estos mismos emojis y pulsa «Añadir» allí."
        } else {
            "Comprueba que tu otro dispositivo muestra estos mismos emojis y pulsa «Añadir» allí."
        }
        let status: LocalizedStringKey = if confirmedFallback {
            "Esperando el acceso…"
        } else if pairing.state == "approving" {
            "Recibiendo acceso a tu nube…"
        } else {
            "Esperando la confirmación…"
        }
        return SetupScaffold(title, message: message) {
            if let number = pairing.number {
                PairingNumberTile(number: number)
            } else if let sas = pairing.sas {
                SasEmojiRow(emojis: sas)
            }
            if confirmedFallback {
                VaultSummaryCard(vault: pairing.vault)
                    .padding(.top, BentoSpacing.s3)
            }
            SetupStatusLine(text: status)
                .padding(.top, BentoSpacing.s4)
                .id(pairing.state)
                .transition(.opacity)
        } actions: {
            cancelButton
        }
    }

    private var cancelButton: some View {
        BentoButton("Cancelar", variant: .ghost, fullWidth: true, action: model.cancelPairing)
            .accessibilityIdentifier("pairing-cancel")
    }

    @ViewBuilder private func matchButtons(yes: LocalizedStringKey, no: LocalizedStringKey) -> some View {
        BentoButton(yes, icon: .check, variant: .primary, size: .large, fullWidth: true,
                    isLoading: model.confirming, action: model.confirmMatch)
            .accessibilityIdentifier("pairing-match")
        BentoButton(no, size: .large, fullWidth: true, action: model.rejectMatch)
            .disabled(model.confirming)
            .accessibilityIdentifier("pairing-no-match")
    }

    private func failure(_ title: LocalizedStringKey, _ message: LocalizedStringKey, hero: SetupHero) -> some View {
        SetupScaffold(title, message: message, hero: hero) {
            EmptyView()
        } actions: {
            BentoButton("Probar otra vez", icon: .retry, variant: .primary, size: .large, fullWidth: true,
                        action: model.retry)
                .accessibilityIdentifier("pairing-retry")
            BentoButton("No tengo el otro dispositivo", variant: .ghost, fullWidth: true,
                        action: model.noOtherDevice)
        }
    }
}

private struct ConfirmFailedCallout: View {
    let failed: Bool

    var body: some View {
        if failed {
            BentoCallout(tone: .danger, message: "No se pudo confirmar. Inténtalo otra vez.",
                         announce: String(localized: "No se pudo confirmar. Inténtalo otra vez."))
                .padding(.top, BentoSpacing.s3)
        }
    }
}

/// Number confirmation: the number to type on the other device, then "¿Fuiste tú?" once that device approved.
/// Devices with an older Bento still review with emojis, so those stay one tap away.
private struct GuestNumberStep: View {
    @Bindable var model: JoinModel
    let pairing: PairingResponse
    let number: Int

    @State private var showEmojis = false

    var body: some View {
        if pairing.hostApproved {
            SetupScaffold(
                "¿Fuiste tú?",
                message: """
                Tu otro dispositivo aprobó la entrada. Confirma solo si acabas de escribir \(String(number)) allí; si \
                no, alguien más respondió.
                """
            ) {
                PairingNumberTile(number: number)
                VaultSummaryCard(vault: pairing.vault)
                    .padding(.top, BentoSpacing.s4)
                ConfirmFailedCallout(failed: model.confirmFailed)
            } actions: {
                BentoButton("Sí, fui yo", icon: .check, variant: .primary, size: .large, fullWidth: true,
                            isLoading: model.confirming, action: model.confirmMatch)
                BentoButton("No fui yo", size: .large, fullWidth: true, action: model.rejectMatch)
                    .disabled(model.confirming)
            }
        } else {
            SetupScaffold(
                "Escribe este número en tu otro dispositivo",
                message: """
                Abre Bento en tu computador o en otro dispositivo donde ya lo uses. Te preguntará si eres tú: escribe \
                el número que ves aquí.
                """
            ) {
                PairingNumberTile(number: number)
                SetupStatusLine(text: "Esperando a que lo confirmes…")
                    .padding(.top, BentoSpacing.s4)
                if let sas = pairing.sas {
                    if showEmojis {
                        VStack(alignment: .leading, spacing: BentoSpacing.s3) {
                            Text("""
                            Compáralos con los que muestra tu otro dispositivo al pulsar «Revisar». Si alguno es \
                            distinto, otra persona respondió a esta solicitud.
                            """)
                            .bentoFont(.body)
                            .foregroundStyle(BentoColor.inkMuted)
                            .fixedSize(horizontal: false, vertical: true)
                            SasEmojiRow(emojis: sas)
                            BentoButton("Coinciden", icon: .check, variant: .primary, fullWidth: true,
                                        isLoading: model.confirming, action: model.confirmMatch)
                            BentoButton("No coinciden", fullWidth: true, action: model.rejectMatch)
                                .disabled(model.confirming)
                        }
                        .padding(.top, BentoSpacing.s5)
                        .transition(.opacity.combined(with: .move(edge: .bottom)))
                    } else {
                        BentoButton("¿Tu otro dispositivo muestra emojis?", variant: .ghost, fullWidth: true) {
                            withBentoAnimation(.settle) { showEmojis = true }
                        }
                        .padding(.top, BentoSpacing.s4)
                    }
                }
                ConfirmFailedCallout(failed: model.confirmFailed)
            } actions: {
                BentoButton("Cancelar", variant: .ghost, fullWidth: true, action: model.cancelPairing)
            }
        }
    }
}

/// The host could not sign this phone in with the forwarded token: sign in with the phone number here, type the
/// two-step password, or scan the QR with Telegram on another phone.
private struct NeedsTelegramLoginStep: View {
    @Bindable var model: JoinModel
    let pairing: PairingResponse

    @State private var password = ""

    var body: some View {
        let login = model.guestLogin
        SetupScaffold(
            "Inicia sesión en Telegram",
            message: login.passwordRequired
                ? "Tu cuenta tiene verificación en dos pasos. Escribe la contraseña que creaste en Telegram para terminar."
                : """
                Tu otro dispositivo no pudo iniciar sesión por ti. Inicia sesión con tu número o escanea este código \
                con Telegram en otro teléfono.
                """,
            hero: .icon(login.passwordRequired ? "key.horizontal" : "paperplane")
        ) {
            if login.passwordRequired {
                if let hint = login.passwordHint?.trimmingCharacters(in: .whitespaces), !hint.isEmpty {
                    Text("Pista: \(hint)")
                        .bentoFont(.body)
                        .foregroundStyle(BentoColor.inkMuted)
                        .padding(.bottom, BentoSpacing.s3)
                }
                BentoTextField(
                    "Contraseña de Telegram",
                    text: $password,
                    error: login.passwordInvalid
                        ? String(localized: "La contraseña no es correcta. Inténtalo otra vez.") : nil,
                    icon: .lock,
                    isSecure: true,
                    contentType: .password,
                    submitLabel: .go,
                    autofocus: true,
                    onSubmit: { model.submitGuestPassword(password) }
                )
                .bentoSensitive()
            } else {
                VStack(spacing: BentoSpacing.s3) {
                    if let qr = pairing.telegramQr {
                        PairingQRCodeView(matrix: qr, label: "Código QR para vincular tu cuenta de Telegram")
                            .frame(maxWidth: 240)
                        Text("Telegram › Ajustes › Dispositivos › Vincular dispositivo")
                            .bentoFont(.metadata)
                            .foregroundStyle(BentoColor.inkMuted)
                            .multilineTextAlignment(.center)
                    }
                    SetupStatusLine(text: "Esperando a Telegram…")
                }
                .frame(maxWidth: .infinity)
            }
        } actions: {
            if login.passwordRequired {
                BentoButton("Iniciar sesión", variant: .primary, size: .large, fullWidth: true,
                            isLoading: login.busy) { model.submitGuestPassword(password) }
                    .disabled(password.isEmpty)
            } else {
                BentoButton("Usar mi número de teléfono", icon: .thisPhone, variant: .primary, size: .large,
                            fullWidth: true, action: model.usePhoneDuringPairing)
            }
            BentoButton("Cancelar", variant: .ghost, fullWidth: true, action: model.cancelPairing)
        }
    }
}

#Preview("Bootstrap") {
    JoinBootstrapStep(progress: JoinBootstrapProgress(done: 120, total: 480), onContinue: {})
}
