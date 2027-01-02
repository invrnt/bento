import BentoAPI
import BentoDesign
import BentoEngine
import SwiftUI
import UserNotifications

/// The first-run flow as one screen (Android `OnboardingScreen`): welcome or reconnect, Telegram sign-in, creating
/// the cloud, notifications, the recovery kit and Listo. Leaves through `model.onExit`.
struct OnboardingFlow: View {
    @Bindable var model: OnboardingModel
    var services: TrustServices

    var body: some View {
        SetupStepHost(step: model.step, depth: \.depth, onBack: swipeBack) { step in
            switch step {
            case .welcome:
                WelcomeStep(onStart: model.start, onTry: model.confirmLocalMode, onJoin: model.join)
            case .reconnect:
                ReconnectStep(onReconnect: model.start, onLater: model.later)
            case .signIn:
                TelegramSignInView(model: model.signIn, onExit: model.backToStart, onAuthorized: model.authorized)
            case .checking:
                SetupScaffold("Comprobando tu nube…",
                              message: "Vemos qué cambió mientras este teléfono estaba desconectado.", hero: .loader)
            case .creating:
                CreatingStep(account: model.account, avatar: model.avatar, state: model.creating, onRetry: model.create)
            case .backupSetup:
                // The phone backup setup lives in Ajustes (settings area); until it is hooked in, skip it.
                Color.clear.onAppear(perform: model.backupSetupDone)
            case .notifications:
                NotificationsStep(onDone: model.notificationsDone)
            case .kit:
                if let kit = model.kit {
                    RecoveryKitView(
                        request: RecoveryKitRequest(
                            code: kit.code,
                            qr: kit.qr,
                            occasion: .firstRun,
                            accountName: model.account?.displayName,
                            vaultCreatedAt: kit.createdAt,
                            onConfirmed: model.kitDone,
                            onLater: model.kitDone
                        ),
                        services: services
                    )
                } else {
                    Color.clear.onAppear(perform: model.kitDone)
                }
            case .done:
                DoneStep(onFinish: model.finish)
            }
        }
        .background(BentoColor.surface.ignoresSafeArea())
    }

    /// The edge swipe only goes back where the back button would; the sign-in steps handle their own.
    private var swipeBack: (() -> Void)? {
        switch model.step {
        case .reconnect: model.later
        default: nil
        }
    }
}

// MARK: - Welcome

/// Bienvenida: the Telegram backup is the recommended way in; "Probar sin cuenta" opens the library right away.
struct WelcomeStep: View {
    let onStart: () -> Void
    let onTry: () -> Void
    let onJoin: () -> Void

    var body: some View {
        SetupScaffold(
            "Tus fotos y archivos, en orden y privados.",
            message: """
            Empieza ahora en este teléfono. Cuando quieras, respáldalo todo cifrado y sin límite de espacio en tu \
            Telegram.
            """,
            hero: .brand
        ) {
            VStack(alignment: .leading, spacing: BentoSpacing.s4) {
                SetupPoint(symbol: "photo.on.rectangle.angled", text: "Úsalo ya, sin cuenta")
                    .bentoAppear(order: 4)
                SetupPoint(symbol: "icloud.and.arrow.up", text: "Respaldo gratis y cifrado en tu Telegram")
                    .bentoAppear(order: 5)
                SetupPoint(symbol: "laptopcomputer.and.iphone",
                           text: "Con el respaldo activo, tus fotos y archivos en todos tus dispositivos")
                    .bentoAppear(order: 6)
            }
            TelegramAPINotice()
        } actions: {
            BentoBadge("Recomendado", tone: .shu)
                .frame(maxWidth: .infinity)
            BentoButton("Empezar con respaldo en Telegram", icon: .telegram, variant: .primary, size: .large,
                        fullWidth: true, action: onStart)
                .accessibilityIdentifier("welcome-start")
            BentoButton("Probar sin cuenta", size: .large, fullWidth: true, action: onTry)
                .accessibilityIdentifier("welcome-try")
            Text("Sin cuenta, tus fotos y archivos solo están en este teléfono hasta que actives el respaldo.")
                .bentoFont(.metadata)
                .foregroundStyle(BentoColor.inkMuted)
                .multilineTextAlignment(.center)
                .frame(maxWidth: .infinity)
                .fixedSize(horizontal: false, vertical: true)
            BentoButton("Ya uso Bento en otro dispositivo", icon: .devices, variant: .ghost, fullWidth: true,
                        action: onJoin)
                .accessibilityIdentifier("welcome-join")
        }
    }
}

// MARK: - Reconnect

/// "Bento se desconectó de Telegram": the library stays; reconnect or keep browsing.
struct ReconnectStep: View {
    let onReconnect: () -> Void
    let onLater: () -> Void

    var body: some View {
        SetupScaffold(
            "Bento se desconectó de Telegram",
            message: "La sesión de Bento en tu Telegram se cerró. Tu biblioteca sigue en este teléfono.",
            hero: .icon("bolt.horizontal.circle", .warning),
            onBack: onLater,
            backIcon: .close
        ) {
            Text("""
            Vuelve a conectar tu Telegram para seguir sincronizando y respaldando. Mientras tanto puedes ver todo lo \
            que ya está aquí.
            """)
            .bentoFont(.body)
            .foregroundStyle(BentoColor.inkMuted)
            .fixedSize(horizontal: false, vertical: true)
        } actions: {
            BentoButton("Volver a conectar", icon: .telegram, variant: .primary, size: .large, fullWidth: true,
                        action: onReconnect)
                .accessibilityIdentifier("reconnect-start")
            BentoButton("Seguir viendo mi biblioteca", variant: .ghost, fullWidth: true, action: onLater)
        }
    }
}

// MARK: - Creating

/// Creando tu nube: who is connected, the three compartments being prepared, slow and failed states.
struct CreatingStep: View {
    let account: TelegramAccountResponse?
    let avatar: UIImage?
    let state: VaultCreatingState
    let onRetry: () -> Void

    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var hero: SetupHero {
        if state.failed { return .icon("exclamationmark.triangle", .danger) }
        return state.done ? .icon("checkmark.circle", .success) : .loader
    }

    var body: some View {
        SetupScaffold(
            "Creando tu nube",
            message: state.failed ? "No se pudo crear tu nube. Tu cuenta sigue intacta." : "Esto tarda unos segundos.",
            hero: hero
        ) {
            if let account {
                TelegramAccountRow(account: account, avatar: avatar)
                    .padding(.bottom, BentoSpacing.s5)
            }
            if state.failed {
                BentoCallout(tone: .danger, message: "Comprueba tu conexión a internet e inténtalo otra vez.",
                             announce: String(localized: "No se pudo crear tu nube. Tu cuenta sigue intacta."))
                    .transition(.bentoSettle(reduceMotion: reduceMotion))
            } else {
                VStack(alignment: .leading, spacing: 14) {
                    VaultCompartmentRow(label: "Canales privados en tu Telegram", state: state.row(.channels),
                                   channelsDone: state.channelsDone)
                    VaultCompartmentRow(label: "Claves de cifrado en este teléfono", state: state.row(.keys))
                    VaultCompartmentRow(label: "Este teléfono en tu nube", state: state.row(.device))
                }
                if state.slow && !state.done {
                    BentoCallout(message: "Telegram va lento, sigue en marcha…",
                                 announce: String(localized: "Telegram va lento, sigue en marcha…"))
                        .padding(.top, BentoSpacing.s4)
                        .transition(.bentoSettle(reduceMotion: reduceMotion))
                }
            }
        } actions: {
            if state.failed {
                BentoButton("Reintentar", icon: .retry, variant: .primary, size: .large, fullWidth: true,
                            action: onRetry)
            }
        }
        .bentoAnimation(.settle, value: state)
        // Leaving would not stop the creation: no way back here.
        .interactiveDismissDisabled()
    }
}

private struct VaultCompartmentRow: View {
    let label: LocalizedStringKey
    let state: VaultCreationRowState
    var channelsDone: Int?

    private var counted: Bool { state == .running && (channelsDone ?? 0) > 0 }

    private var status: LocalizedStringKey {
        switch state {
        case .pending: "pendiente"
        case .running: counted ? "\(channelsDone ?? 0) de 3" : "en marcha"
        case .done: "listo"
        case .failed: "no se pudo"
        }
    }

    var body: some View {
        HStack(spacing: BentoSpacing.s3) {
            ZStack {
                switch state {
                case .done:
                    Image(systemName: "checkmark.circle.fill")
                        .font(.system(size: 20, weight: .semibold))
                        .foregroundStyle(BentoColor.successInk)
                        .transition(.scale(scale: 0.4).combined(with: .opacity))
                case .failed:
                    Image(systemName: "exclamationmark.circle.fill")
                        .font(.system(size: 20, weight: .semibold))
                        .foregroundStyle(BentoColor.dangerInk)
                        .transition(.opacity)
                case .running:
                    BentoProgressRing(progress: nil, size: 20)
                        .transition(.opacity)
                case .pending:
                    Circle().fill(BentoColor.subtle).frame(width: 12, height: 12)
                }
            }
            .frame(width: 24, height: 24)
            .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(label)
                    .bentoFont(.body)
                    .foregroundStyle(state == .pending ? BentoColor.inkMuted : BentoColor.ink)
                if counted {
                    Text(status)
                        .bentoFont(.metadata)
                        .monospacedDigit()
                        .foregroundStyle(BentoColor.inkMuted)
                        .contentTransition(.numericText())
                }
            }
            Spacer(minLength: 0)
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text(label))
        .accessibilityValue(Text(status))
    }
}

/// "Conectado como …" with the Telegram photo (or an initial) and a check.
struct TelegramAccountRow: View {
    let account: TelegramAccountResponse
    let avatar: UIImage?

    var body: some View {
        HStack(spacing: BentoSpacing.s3) {
            BentoAvatar(name: account.displayName, image: avatar.map { Image(uiImage: $0) }, size: 44)
            VStack(alignment: .leading, spacing: 2) {
                Text("Conectado como \(account.displayName)")
                    .bentoFont(.bodyStrong)
                    .foregroundStyle(BentoColor.ink)
                    .lineLimit(2)
                if let username = account.username, !username.isEmpty {
                    Text(verbatim: "@\(username)")
                        .bentoFont(.metadata)
                        .foregroundStyle(BentoColor.inkMuted)
                }
            }
            Spacer(minLength: 0)
            BentoSymbol(.checkCircle)
                .foregroundStyle(BentoColor.successInk)
                .accessibilityHidden(true)
        }
        .padding(BentoSpacing.s3)
        .background(BentoColor.subtle, in: BentoShape.card)
        .overlay { BentoShape.card.strokeBorder(BentoColor.line, lineWidth: 1) }
        .accessibilityElement(children: .combine)
    }
}

// MARK: - Notifications

/// Notification permission after the backup choice: one sentence of why, the system prompt once; skips itself when
/// the person already answered (granted or denied).
struct NotificationsStep: View {
    let onDone: () -> Void
    @State private var needed: Bool?
    @State private var asking = false

    private nonisolated static func authorizationStatus() async -> UNAuthorizationStatus {
        await UNUserNotificationCenter.current().notificationSettings().authorizationStatus
    }

    var body: some View {
        Group {
            if needed == true {
                SetupScaffold(
                    "¿Te avisamos del respaldo?",
                    message: "Solo te avisaremos del progreso del respaldo y si algo necesita tu atención.",
                    hero: .icon("bell.badge")
                ) {
                    Text("Si prefieres no recibirlos, el progreso seguirá visible dentro de Bento.")
                        .bentoFont(.metadata)
                        .foregroundStyle(BentoColor.inkMuted)
                        .fixedSize(horizontal: false, vertical: true)
                } actions: {
                    BentoButton("Permitir avisos", icon: .bell, variant: .primary, size: .large, fullWidth: true,
                                isLoading: asking) {
                        asking = true
                        Task {
                            _ = await BentoNotifications.requestAuthorization()
                            onDone()
                        }
                    }
                    .accessibilityIdentifier("notifications-allow")
                    BentoButton("Ahora no", variant: .ghost, fullWidth: true, action: onDone)
                }
            } else {
                SetupScaffold("¿Te avisamos del respaldo?", hero: .loader)
                    .opacity(0)
            }
        }
        .task {
            if await Self.authorizationStatus() == .notDetermined {
                needed = true
            } else {
                onDone()
            }
        }
    }
}

// MARK: - Done

private struct Tip: Identifiable {
    let id: Int
    let symbol: String
    let title: LocalizedStringKey
    let body: LocalizedStringKey
}

private var doneTips: [Tip] { [
    Tip(id: 0, symbol: "square.and.arrow.up", title: "Comparte a Bento desde cualquier app",
        body: "Elige Bento en el menú Compartir para guardar fotos, PDF o cualquier archivo."),
    Tip(id: 1, symbol: "tray.and.arrow.down", title: "Reenvía cosas a «Bento · Bandeja» en Telegram",
        body: "Lo que reenvíes a ese chat aparecerá en Bento, cifrado."),
    Tip(id: 2, symbol: "text.viewfinder", title: "Busca por texto dentro de tus fotos",
        body: "Bento lee el texto de tus fotos y documentos en el teléfono para que lo encuentres al buscar."),
] }

/// Listo: three swipeable tips and `Ir a mis fotos`.
struct DoneStep: View {
    let onFinish: () -> Void
    @State private var page = 0
    @ScaledMetric(relativeTo: .body) private var cardHeight: CGFloat = 188

    var body: some View {
        SetupScaffold(
            "Listo",
            message: "Todo lo que guardes aquí estará también en tu Telegram, cifrado.",
            hero: .icon("checkmark.circle", .success)
        ) {
            TabView(selection: $page) {
                ForEach(doneTips) { tip in
                    TipCard(tip: tip, position: tip.id + 1, total: doneTips.count)
                        .padding(.horizontal, 2)
                        .tag(tip.id)
                }
            }
            .tabViewStyle(.page(indexDisplayMode: .never))
            .frame(height: cardHeight)
            HStack(spacing: 6) {
                ForEach(doneTips) { tip in
                    Capsule()
                        .fill(tip.id == page ? BentoColor.accent : BentoColor.lineStrong)
                        .frame(width: tip.id == page ? 18 : 6, height: 6)
                }
            }
            .frame(maxWidth: .infinity)
            .padding(.top, BentoSpacing.s3)
            .bentoAnimation(.settle, value: page)
            .accessibilityHidden(true)
        } actions: {
            BentoButton("Ir a mis fotos", variant: .primary, size: .large, fullWidth: true, action: onFinish)
                .accessibilityIdentifier("done-open")
        }
        .bentoHaptic(.segmentTick, trigger: page)
    }
}

private struct TipCard: View {
    let tip: Tip
    let position: Int
    let total: Int

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Image(systemName: tip.symbol)
                .font(.system(size: 18, weight: .medium))
                .foregroundStyle(BentoColor.accentInk)
                .frame(width: 40, height: 40)
                .background(BentoColor.raised, in: BentoShape.rounded(BentoRadius.md))
                .accessibilityHidden(true)
            Text(tip.title)
                .bentoFont(.sectionTitle)
                .foregroundStyle(BentoColor.ink)
                .fixedSize(horizontal: false, vertical: true)
            Text(tip.body)
                .bentoFont(.body)
                .foregroundStyle(BentoColor.inkMuted)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 0)
        }
        .padding(20)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(BentoColor.subtle, in: BentoShape.card)
        .overlay { BentoShape.card.strokeBorder(BentoColor.line, lineWidth: 1) }
        .accessibilityElement(children: .combine)
        .accessibilityHint(Text("Consejo \(position) de \(total)"))
    }
}

#Preview("Welcome") {
    WelcomeStep(onStart: {}, onTry: {}, onJoin: {})
}

#Preview("Creating") {
    CreatingStep(
        account: TelegramAccountResponse(displayName: "Ana Gómez", premium: false, userId: 1, username: "ana"),
        avatar: nil,
        state: VaultCreatingState(steps: ["files": "done", "sync": "running"]),
        onRetry: {}
    )
}

#Preview("Done") {
    DoneStep(onFinish: {})
}
