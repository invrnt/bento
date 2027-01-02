import BentoDesign
import SwiftUI

/// What sits above a setup screen's title: an icon tile in a tone, the loader, or the brand mark.
enum SetupHero {
    case icon(String, BentoTone = .accent)
    case loader
    case brand
}

/// Frame for every onboarding, pairing, recovery and device step (Android `SetupScaffold`): optional back button,
/// hero, title (a heading), body, scrolling content and the actions pinned in the thumb zone. Content is at most
/// 560 pt wide and reflows at the largest text sizes; in a compact height (a phone on its side) or at accessibility
/// sizes the actions scroll after the content so they never cover it. Blocks settle in one after another.
struct SetupScaffold<Content: View, Actions: View>: View {
    let title: LocalizedStringKey
    var message: LocalizedStringKey?
    var hero: SetupHero?
    var onBack: (() -> Void)?
    var backIcon: BentoIcon = .back
    @ViewBuilder var content: () -> Content
    @ViewBuilder var actions: () -> Actions

    @Environment(\.verticalSizeClass) private var verticalSizeClass
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    init(
        _ title: LocalizedStringKey,
        message: LocalizedStringKey? = nil,
        hero: SetupHero? = nil,
        onBack: (() -> Void)? = nil,
        backIcon: BentoIcon = .back,
        @ViewBuilder content: @escaping () -> Content,
        @ViewBuilder actions: @escaping () -> Actions
    ) {
        self.title = title
        self.message = message
        self.hero = hero
        self.onBack = onBack
        self.backIcon = backIcon
        self.content = content
        self.actions = actions
    }

    private var pinsActions: Bool { verticalSizeClass != .compact && !dynamicTypeSize.isAccessibilitySize }

    var body: some View {
        VStack(spacing: 0) {
            topBar
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    if let hero {
                        SetupHeroView(hero: hero)
                            .padding(.bottom, BentoSpacing.s5)
                            .bentoAppear(order: 0)
                    }
                    Text(title)
                        .bentoFont(.pageTitle)
                        .foregroundStyle(BentoColor.ink)
                        .fixedSize(horizontal: false, vertical: true)
                        .accessibilityAddTraits(.isHeader)
                        .bentoAppear(order: 1)
                    if let message {
                        Text(message)
                            .bentoFont(.body)
                            .foregroundStyle(BentoColor.inkMuted)
                            .fixedSize(horizontal: false, vertical: true)
                            .padding(.top, BentoSpacing.s2)
                            .bentoAppear(order: 2)
                    }
                    VStack(alignment: .leading, spacing: 0) { content() }
                        .padding(.top, BentoSpacing.s6)
                        .bentoAppear(order: 3)
                    if !pinsActions {
                        actionStack.padding(.top, BentoSpacing.s6)
                    }
                }
                .frame(maxWidth: 560, alignment: .leading)
                .padding(.horizontal, BentoSpacing.s6)
                .padding(.bottom, BentoSpacing.s6)
                .frame(maxWidth: .infinity)
            }
            .scrollDismissesKeyboard(.interactively)
            .scrollBounceBehavior(.basedOnSize)
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            if pinsActions {
                actionStack
                    .frame(maxWidth: 560)
                    .padding(.horizontal, BentoSpacing.s6)
                    .padding(.top, BentoSpacing.s3)
                    .padding(.bottom, BentoSpacing.s4)
                    .frame(maxWidth: .infinity)
                    .background {
                        LinearGradient(colors: [BentoColor.surface.opacity(0), BentoColor.surface],
                                       startPoint: .top, endPoint: .init(x: 0.5, y: 0.25))
                            .ignoresSafeArea()
                    }
                    .bentoAppear(order: 4)
            }
        }
        .background(BentoColor.surface.ignoresSafeArea())
        .toolbar(.hidden, for: .navigationBar)
    }

    private var topBar: some View {
        HStack {
            if let onBack {
                BentoIconButton(backIcon, label: backIcon == .close ? "Cerrar" : "Atrás", action: onBack)
                    .accessibilityIdentifier("setup-back")
            }
            Spacer()
        }
        .frame(height: 52)
        .padding(.horizontal, BentoSpacing.s1)
    }

    private var actionStack: some View {
        VStack(spacing: BentoSpacing.s2) { actions() }
            .frame(maxWidth: .infinity)
    }
}

extension SetupScaffold where Actions == EmptyView {
    init(
        _ title: LocalizedStringKey,
        message: LocalizedStringKey? = nil,
        hero: SetupHero? = nil,
        onBack: (() -> Void)? = nil,
        backIcon: BentoIcon = .back,
        @ViewBuilder content: @escaping () -> Content
    ) {
        self.init(title, message: message, hero: hero, onBack: onBack, backIcon: backIcon, content: content,
                  actions: { EmptyView() })
    }
}

extension SetupScaffold where Content == EmptyView, Actions == EmptyView {
    init(_ title: LocalizedStringKey, message: LocalizedStringKey? = nil, hero: SetupHero? = nil,
         onBack: (() -> Void)? = nil, backIcon: BentoIcon = .back) {
        self.init(title, message: message, hero: hero, onBack: onBack, backIcon: backIcon, content: { EmptyView() },
                  actions: { EmptyView() })
    }
}

struct SetupHeroView: View {
    let hero: SetupHero
    @State private var landed = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Group {
            switch hero {
            case let .icon(symbol, tone):
                Image(systemName: symbol)
                    .font(.system(size: 24, weight: .medium))
                    .symbolRenderingMode(.hierarchical)
                    .foregroundStyle(tone.ink)
                    .frame(width: 56, height: 56)
                    .background(tone.soft, in: BentoShape.rounded(BentoRadius.lg))
                    .scaleEffect(landed || reduceMotion ? 1 : 0.7)
                    .rotationEffect(.degrees(landed || reduceMotion ? 0 : -8))
                    .modifier(SymbolBounce(trigger: landed))
            case .loader:
                BentoLoader(size: 56)
            case .brand:
                BrandMark(size: 64, label: "Bento")
                    .scaleEffect(landed || reduceMotion ? 1 : 0.8)
            }
        }
        .accessibilityHidden(true)
        .onAppear { withBentoAnimation(.settle) { landed = true } }
    }
}

/// A single bounce of the hero symbol once it lands (iOS 17 symbol effects; still with Reduce Motion).
private struct SymbolBounce: ViewModifier {
    let trigger: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        if reduceMotion {
            content
        } else {
            content.symbolEffect(.bounce, value: trigger)
        }
    }
}

/// Bullet row of the welcome screen: an accent tile and one strong line.
struct SetupPoint: View {
    let symbol: String
    let text: LocalizedStringKey

    var body: some View {
        HStack(spacing: 14) {
            Image(systemName: symbol)
                .font(.system(size: 18, weight: .medium))
                .foregroundStyle(BentoColor.accentInk)
                .frame(width: 40, height: 40)
                .background(BentoColor.accentSoft, in: BentoShape.rounded(BentoRadius.md))
                .accessibilityHidden(true)
            Text(text)
                .bentoFont(.bodyStrong)
                .foregroundStyle(BentoColor.ink)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .accessibilityElement(children: .combine)
    }
}

// MARK: - Step transitions

/// Hosts the current step of a setup flow. Moving to a deeper step slides the new one in from the trailing edge and
/// the old one out toward the leading edge (the reverse going back), on Bento's settle spring; with Reduce Motion the
/// steps cross-fade. A swipe from the leading edge goes back when `onBack` is set, following the finger.
struct SetupStepHost<Step: Hashable, Content: View>: View {
    let step: Step
    let depth: (Step) -> Int
    var onBack: (() -> Void)?
    @ViewBuilder let content: (Step) -> Content

    @State private var shown: Step?
    @State private var forward = true
    @State private var drag: CGFloat = 0
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.layoutDirection) private var layoutDirection

    var body: some View {
        let current = shown ?? step
        ZStack {
            content(current)
                .id(current)
                .transition(transition)
                .offset(x: drag)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .clipped()
        .simultaneousGesture(edgeSwipe)
        .onChange(of: step) { old, new in
            let goesForward = depth(new) >= depth(shown ?? old)
            forward = goesForward
            // Next run loop: the outgoing step first renders with the transition of this direction.
            Task { @MainActor in
                withAnimation(reduceMotion ? .easeOut(duration: BentoDuration.fast)
                    : .spring(response: 0.46, dampingFraction: 0.88)) {
                    shown = new
                    drag = 0
                }
            }
        }
    }

    private var transition: AnyTransition {
        if reduceMotion { return .opacity }
        let distance: CGFloat = 64
        let sign: CGFloat = layoutDirection == .rightToLeft ? -1 : 1
        return .asymmetric(
            insertion: .offset(x: (forward ? distance : -distance) * sign).combined(with: .opacity),
            removal: .offset(x: (forward ? -distance : distance) * sign).combined(with: .opacity)
        )
    }

    private var edgeSwipe: some Gesture {
        DragGesture(minimumDistance: 12, coordinateSpace: .global)
            .onChanged { value in
                guard onBack != nil, value.startLocation.x < 28, value.translation.width > 0 else { return }
                drag = reduceMotion ? 0 : min(value.translation.width * 0.45, 120)
            }
            .onEnded { value in
                guard let onBack, value.startLocation.x < 28 else { return }
                if value.translation.width > 90 || value.predictedEndTranslation.width > 180 {
                    onBack()
                }
                withBentoAnimation(.follow) { drag = 0 }
            }
    }
}

#Preview("Setup scaffold") {
    SetupScaffold("Conecta tu Telegram",
                  message: "Bento guardará tu nube cifrada en tu propia cuenta. Tus mensajes no se tocan.",
                  hero: .icon("paperplane"), onBack: {}) {
        SetupPoint(symbol: "photo.on.rectangle", text: "Úsalo ya, sin cuenta")
    } actions: {
        BentoButton("Enviar código", variant: .primary, size: .large, fullWidth: true) {}
        BentoButton("Usar código QR en otro dispositivo", variant: .ghost, fullWidth: true) {}
    }
}
