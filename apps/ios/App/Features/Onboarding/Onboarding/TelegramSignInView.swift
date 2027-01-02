import BentoAPI
import BentoDesign
import SwiftUI

/// Signing in to Telegram (Android `TelegramSignIn`): phone number → code → two-step password, or a QR scanned with
/// Telegram on another phone. Steps slide like the rest of setup; the code and password are hidden while the screen
/// is recorded or mirrored.
struct TelegramSignInView: View {
    @Bindable var model: TelegramSignInModel
    /// Leaves sign-in from its first step.
    let onExit: () -> Void
    let onAuthorized: (TelegramAccountResponse) -> Void

    @Environment(\.scenePhase) private var scenePhase

    var body: some View {
        Group {
            if model.loading {
                SetupScaffold("Conecta tu Telegram", hero: .loader, onBack: onExit)
            } else {
                SetupStepHost(step: model.step, depth: { $0 == .phone ? 0 : 1 }, onBack: back) { step in
                    switch step {
                    case .phone: PhoneStep(model: model, onBack: back)
                    case .code: CodeStep(model: model, onBack: back)
                    case .password: PasswordStep(model: model, onBack: back)
                    case .qr: QRLoginStep(model: model, onBack: back)
                    }
                }
            }
        }
        .onAppear { model.start() }
        .onDisappear { model.stop() }
        .onChange(of: scenePhase) { _, phase in
            if phase == .active { model.refreshIfWaiting() }
        }
        .onChange(of: model.authorized) { _, account in
            if let account {
                BentoHaptics.perform(.confirm)
                onAuthorized(account)
            }
        }
    }

    private func back() {
        if !model.back() { onExit() }
    }
}

// MARK: - Phone

private struct PhoneStep: View {
    @Bindable var model: TelegramSignInModel
    let onBack: () -> Void

    @State private var number = ""
    @State private var picking = false

    var body: some View {
        SetupScaffold(
            "Tu número de Telegram",
            message: "Usa el número con el que entras a Telegram. Te enviaremos un código a tu app de Telegram.",
            hero: .icon("iphone"),
            onBack: onBack
        ) {
            CountryRow(country: model.country) { picking = true }
            BentoTextField(
                "Número de teléfono",
                text: $number,
                prompt: "300 123 4567",
                hint: "Sin el +\(model.country.dialCode); ya lo añadimos.",
                error: model.problem == .phoneInvalid
                    ? String(localized: "Ese número no parece válido. Revisa el país y el número.") : nil,
                contentType: .telephoneNumber,
                keyboard: .phonePad,
                submitLabel: .send,
                autofocus: true,
                onSubmit: model.submitPhone
            )
            .padding(.top, BentoSpacing.s3)
            .accessibilityIdentifier("signin-phone")
            SignInProblemCallout(model: model, except: [.phoneInvalid])
            TelegramAPINotice()
        } actions: {
            BentoButton("Enviar código", variant: .primary, size: .large, fullWidth: true, isLoading: model.busy,
                        action: model.submitPhone)
                .disabled(!model.canSubmitPhone)
                .accessibilityIdentifier("signin-send-code")
            BentoButton("Usar código QR en otro dispositivo", icon: .qrCode, variant: .ghost, fullWidth: true,
                        action: model.showQR)
        }
        .onAppear { number = PhoneNumbers.formatNational(model.national) }
        .onChange(of: number) { _, value in
            model.editNational(value)
            let formatted = PhoneNumbers.formatNational(model.national)
            if formatted != number { number = formatted }
        }
        .sheet(isPresented: $picking) {
            CountryPickerSheet(selected: model.country) { country in
                model.select(country)
                number = PhoneNumbers.formatNational(model.national)
                picking = false
            }
        }
    }
}

private struct CountryRow: View {
    let country: Country
    let action: () -> Void
    @Environment(\.locale) private var locale

    var body: some View {
        Button(action: action) {
            HStack(spacing: BentoSpacing.s3) {
                Text(country.flag)
                    .font(.title2)
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 2) {
                    Text(country.name(locale: locale))
                        .bentoFont(.bodyStrong)
                        .foregroundStyle(BentoColor.ink)
                    Text("Código +\(country.dialCode)")
                        .bentoFont(.metadata)
                        .foregroundStyle(BentoColor.inkMuted)
                }
                Spacer(minLength: BentoSpacing.s2)
                BentoSymbol(.chevronDown)
                    .foregroundStyle(BentoColor.inkMuted)
                    .accessibilityHidden(true)
            }
            .padding(.horizontal, BentoSpacing.s4)
            .padding(.vertical, BentoSpacing.s3)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(BentoColor.raised, in: BentoShape.control)
            .overlay { BentoShape.control.strokeBorder(BentoColor.line, lineWidth: 1) }
            .contentShape(BentoShape.control)
        }
        .buttonStyle(BentoPressStyle())
        .accessibilityHint(Text("Cambiar país"))
        .accessibilityIdentifier("signin-country")
    }
}

/// Country search (name in the person's language, or the dial code).
struct CountryPickerSheet: View {
    let selected: Country
    let onPick: (Country) -> Void

    @State private var query = ""
    @Environment(\.locale) private var locale
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        let countries = PhoneNumbers.search(query, locale: locale)
        VStack(spacing: 0) {
            BentoSheetHeader("País", onClose: { dismiss() })
            BentoTextField("Buscar país o código", text: $query, prompt: "Buscar país o código", icon: .search,
                           hideLabel: true, submitLabel: .search)
                .padding(.horizontal, BentoSpacing.s4)
                .padding(.bottom, BentoSpacing.s2)
            ScrollViewReader { proxy in
                List(countries) { country in
                    Button {
                        BentoHaptics.perform(.segmentTick)
                        onPick(country)
                    } label: {
                        HStack(spacing: BentoSpacing.s3) {
                            Text(country.flag).font(.title3).accessibilityHidden(true)
                            Text(country.name(locale: locale))
                                .bentoFont(.body)
                                .foregroundStyle(BentoColor.ink)
                            Spacer()
                            Text("+\(country.dialCode)")
                                .bentoFont(.label)
                                .monospacedDigit()
                                .foregroundStyle(BentoColor.inkMuted)
                            if country == selected {
                                BentoSymbol(.check).foregroundStyle(BentoColor.accent)
                            }
                        }
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .listRowBackground(BentoColor.surface)
                    .accessibilityAddTraits(country == selected ? .isSelected : [])
                    .id(country.iso)
                }
                .listStyle(.plain)
                .scrollContentBackground(.hidden)
                .scrollDismissesKeyboard(.immediately)
                .onAppear { if query.isEmpty { proxy.scrollTo(selected.iso, anchor: .center) } }
            }
            .overlay {
                if countries.isEmpty {
                    Text("Sin resultados")
                        .bentoFont(.body)
                        .foregroundStyle(BentoColor.inkMuted)
                }
            }
        }
        .background(BentoColor.surface)
        .bentoSheetStyle(detents: [.large])
    }
}

// MARK: - Code

private struct CodeStep: View {
    @Bindable var model: TelegramSignInModel
    let onBack: () -> Void

    @State private var code = ""
    @State private var checks = 0

    private var message: LocalizedStringKey {
        switch model.status?.codeDelivery {
        case "sms", "fragment_sms", "firebase_sms": "Te enviamos un código por SMS al \(model.formattedPhone)."
        case "call", "flash_call", "missed_call": "Telegram te llamará al \(model.formattedPhone) para darte el código."
        case "email": "Te enviamos un código al correo de tu cuenta de Telegram (\(model.formattedPhone))."
        default: "Te enviamos un código a tu app de Telegram (\(model.formattedPhone))."
        }
    }

    var body: some View {
        SetupScaffold("Escribe el código", message: message, hero: .icon("paperplane"), onBack: onBack) {
            BentoTextField(
                "Código de Telegram",
                text: $code,
                hint: "Llega a Telegram, en tus otros dispositivos, o por SMS. Seguimos en cuanto escribas el último número.",
                error: model.problem == .codeInvalid
                    ? String(localized: "El código no es correcto. Revísalo e inténtalo otra vez.") : nil,
                icon: .key,
                contentType: .oneTimeCode,
                keyboard: .numberPad,
                autofocus: true,
                onSubmit: { model.submitCode(code) }
            )
            .monospacedDigit()
            .disabled(model.busy)
            .bentoSensitive()
            .accessibilityIdentifier("signin-code")
            if code.isEmpty {
                CodePasteButton { text in
                    if let found = telegramCode(in: text, length: model.codeLength) { code = found }
                }
                .padding(.top, BentoSpacing.s3)
                .transition(.opacity)
            }
            if model.busy {
                SetupStatusLine(text: "Comprobando el código…")
                    .padding(.top, BentoSpacing.s4)
                    .transition(.opacity)
            }
            SignInProblemCallout(model: model, except: [.codeInvalid])
        } actions: {
            BentoButton("Abrir Telegram", icon: .openExternal, variant: .secondary, size: .large, fullWidth: true) {
                Task { await TelegramAppLink.open() }
            }
            ViewThatFits(in: .horizontal) {
                HStack { secondaryActions }
                VStack(spacing: BentoSpacing.s2) { secondaryActions }
            }
        }
        .bentoAnimation(.state, value: model.busy)
        .bentoAnimation(.state, value: code.isEmpty)
        .bentoHaptic(.reject, trigger: checks)
        .onChange(of: code) { _, value in
            let digits = String(value.filter { $0.isASCII && $0.isNumber }.prefix(model.codeLength ?? 12))
            if digits != value {
                code = digits
                return
            }
            model.clearProblem()
            if digits.count == model.expectedCodeLength { model.submitCode(digits) }
        }
        .onChange(of: model.problem) { _, problem in
            if problem == .codeInvalid {
                code = ""
                checks += 1
            }
        }
    }

    @ViewBuilder private var secondaryActions: some View {
        BentoButton("Cambiar número", variant: .ghost, action: model.changeNumber)
        Spacer(minLength: 0)
        BentoButton(
            model.resendSeconds > 0 ? "Reenviar en \(trustClock(model.resendSeconds))" : "Reenviar código",
            variant: .ghost,
            action: model.resendCode
        )
        .disabled(model.resendSeconds > 0 || model.busy)
        .monospacedDigit()
        .accessibilityIdentifier("signin-resend")
    }
}

// MARK: - Password

private struct PasswordStep: View {
    @Bindable var model: TelegramSignInModel
    let onBack: () -> Void

    @State private var password = ""
    @State private var rejected = 0

    var body: some View {
        SetupScaffold(
            "Verificación en dos pasos",
            message: "Tu cuenta tiene verificación en dos pasos. Escribe la contraseña que creaste en Telegram.",
            hero: .icon("key.horizontal"),
            onBack: onBack
        ) {
            if let hint = model.status?.passwordHint?.trimmingCharacters(in: .whitespaces), !hint.isEmpty {
                Text("Pista: \(hint)")
                    .bentoFont(.body)
                    .foregroundStyle(BentoColor.inkMuted)
                    .padding(.bottom, BentoSpacing.s3)
            }
            BentoTextField(
                "Contraseña de Telegram",
                text: $password,
                error: model.problem == .passwordInvalid
                    ? String(localized: "La contraseña no es correcta. Inténtalo otra vez.") : nil,
                icon: .lock,
                isSecure: true,
                contentType: .password,
                submitLabel: .go,
                autofocus: true,
                onSubmit: { model.submitPassword(password) }
            )
            .bentoSensitive()
            .accessibilityIdentifier("signin-password")
            SignInProblemCallout(model: model, except: [.passwordInvalid])
        } actions: {
            BentoButton("Iniciar sesión", variant: .primary, size: .large, fullWidth: true, isLoading: model.busy) {
                model.submitPassword(password)
            }
            .disabled(password.isEmpty || model.floodWaitSeconds != nil)
            BentoButton("Olvidé mi contraseña", trailingIcon: .openExternal, variant: .ghost, fullWidth: true) {
                TelegramAppLink.openPasswordHelp()
            }
        }
        .bentoHaptic(.reject, trigger: rejected)
        .onChange(of: password) { _, _ in model.clearProblem() }
        .onChange(of: model.problem) { _, problem in
            if problem == .passwordInvalid { rejected += 1 }
        }
    }
}

// MARK: - QR

private struct QRLoginStep: View {
    @Bindable var model: TelegramSignInModel
    let onBack: () -> Void

    var body: some View {
        SetupScaffold(
            "Inicia sesión desde otro teléfono",
            message: "Escanea este código con Telegram en el teléfono donde ya tienes tu cuenta.",
            onBack: onBack
        ) {
            ZStack {
                if let qr = model.status?.qr {
                    PairingQRCodeView(matrix: qr, label: "Código QR para vincular tu cuenta de Telegram")
                        .frame(maxWidth: 280)
                        .id(qr.rows.joined())
                        .transition(.opacity.combined(with: .scale(scale: 0.96)))
                } else {
                    BentoLoader(size: 48)
                        .frame(width: 240, height: 240)
                        .accessibilityLabel(Text("Preparando el código QR…"))
                }
            }
            .frame(maxWidth: .infinity)
            .bentoAnimation(.layer, value: model.status?.qr)
            VStack(alignment: .leading, spacing: BentoSpacing.s3) {
                QRInstruction(number: 1, text: "Abre Telegram en el otro teléfono.")
                QRInstruction(number: 2, text: "Ve a Ajustes › Dispositivos › Vincular dispositivo.")
                QRInstruction(number: 3, text: "Escanea este código. Se renueva solo.")
            }
            .padding(.top, BentoSpacing.s5)
            SetupStatusLine(text: "Esperando a que escanees el código…")
                .padding(.top, BentoSpacing.s4)
            SignInProblemCallout(model: model)
        } actions: {
            BentoButton("Usar mi número de teléfono", icon: .thisPhone, variant: .secondary, fullWidth: true,
                        action: model.usePhone)
        }
    }
}

private struct QRInstruction: View {
    let number: Int
    let text: LocalizedStringKey

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: BentoSpacing.s3) {
            Text(verbatim: "\(number).")
                .bentoFont(.labelStrong)
                .foregroundStyle(BentoColor.accentInk)
                .accessibilityHidden(true)
            Text(text)
                .bentoFont(.body)
                .foregroundStyle(BentoColor.ink)
                .fixedSize(horizontal: false, vertical: true)
        }
        .accessibilityElement(children: .combine)
    }
}

// MARK: - Problems

/// The one problem line under a step; field problems are shown on their field instead.
struct SignInProblemCallout: View {
    let model: TelegramSignInModel
    var except: Set<SignInProblem> = []
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Group {
            if let problem = model.problem, !except.contains(problem) {
                Group {
                    if problem == .floodWait {
                        if let wait = model.floodWaitSeconds {
                            BentoCallout(tone: .warning, title: "Telegram pidió esperar",
                                         message: "Telegram pidió esperar \(trustClock(wait)). Lo intentaremos solo.",
                                         icon: .clock,
                                         announce: String(localized: "Telegram pidió esperar"))
                        } else {
                            BentoCallout(tone: .warning, title: "Telegram pidió esperar",
                                         message: "Lo estamos intentando otra vez…", icon: .clock)
                        }
                    } else {
                        BentoCallout(tone: .danger, message: SignInProblemText.key(problem),
                                     announce: SignInProblemText.spoken(problem))
                    }
                }
                .monospacedDigit()
                .padding(.top, BentoSpacing.s4)
                .transition(.bentoSettle(reduceMotion: reduceMotion))
            }
        }
        .bentoAnimation(.settle, value: model.problem)
    }
}

enum SignInProblemText {
    static func key(_ problem: SignInProblem) -> LocalizedStringKey {
        switch problem {
        case .codeInvalid: "El código no es correcto. Revísalo e inténtalo otra vez."
        case .expired: "El inicio de sesión caducó. Empieza otra vez."
        case .passwordInvalid: "La contraseña no es correcta. Inténtalo otra vez."
        case .phoneInvalid: "Ese número no parece válido. Revisa el país y el número."
        case .network: "No hay conexión con Telegram. Comprueba tu internet e inténtalo otra vez."
        case .notAvailable:
            "Esta versión de Bento no puede conectarse a Telegram. Puedes usar Bento solo en este teléfono."
        case .floodWait: "Telegram pidió esperar"
        case .generic: "No se pudo iniciar sesión en Telegram. Inténtalo otra vez."
        }
    }

    static func spoken(_ problem: SignInProblem) -> String {
        switch problem {
        case .codeInvalid: String(localized: "El código no es correcto. Revísalo e inténtalo otra vez.")
        case .expired: String(localized: "El inicio de sesión caducó. Empieza otra vez.")
        case .passwordInvalid: String(localized: "La contraseña no es correcta. Inténtalo otra vez.")
        case .phoneInvalid: String(localized: "Ese número no parece válido. Revisa el país y el número.")
        case .network: String(localized: "No hay conexión con Telegram. Comprueba tu internet e inténtalo otra vez.")
        case .notAvailable:
            String(localized: "Esta versión de Bento no puede conectarse a Telegram. Puedes usar Bento solo en este teléfono.")
        case .floodWait: String(localized: "Telegram pidió esperar")
        case .generic: String(localized: "No se pudo iniciar sesión en Telegram. Inténtalo otra vez.")
        }
    }
}

/// "Bento usa la API de Telegram y no está afiliado a Telegram." under every screen that connects Telegram.
struct TelegramAPINotice: View {
    var body: some View {
        Text("Bento usa la API de Telegram y no está afiliado a Telegram.")
            .bentoFont(.metadata)
            .foregroundStyle(BentoColor.inkSubtle)
            .fixedSize(horizontal: false, vertical: true)
            .padding(.top, BentoSpacing.s5)
    }
}

#Preview("Country picker") {
    Color.clear.sheet(isPresented: .constant(true)) {
        CountryPickerSheet(selected: PhoneNumbers.preselect()) { _ in }
    }
}
