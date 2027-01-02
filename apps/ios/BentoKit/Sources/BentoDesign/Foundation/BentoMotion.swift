import SwiftUI
import UIKit

/// Motion from brand.md §9 and design-system/android.md §6: short, precise, things "settle" into their compartment.
/// Every case collapses to a 120 ms fade when Reduce Motion is on; transitions drop their transforms too.
public enum BentoMotion: Sendable {
    /// 120 ms: color and highlight changes.
    case color
    /// 180 ms: state changes (selected, expanded, checked).
    case state
    /// 260 ms: layer entrances.
    case layer
    /// Finger-following surfaces (sheets, viewer dismiss): Android's spring (damping ratio 0.9, stiffness 600).
    case follow
    /// Selection indicators and compartments settling into place: a soft, barely bouncing spring.
    case settle
    /// Press feedback on buttons and tiles: quick and springy.
    case press
    /// Menus and dialogs (`animate-pop-in`).
    case pop

    public func animation(reduceMotion: Bool) -> Animation {
        if reduceMotion { return .easeOut(duration: BentoDuration.fast) }
        switch self {
        case .color: return BentoEasing.easeOut(duration: BentoDuration.fast)
        case .state: return BentoEasing.easeOut(duration: BentoDuration.base)
        case .layer: return BentoEasing.easeOut(duration: BentoDuration.slow)
        case .follow: return .spring(response: 0.26, dampingFraction: 0.9)
        case .settle: return .spring(response: 0.42, dampingFraction: 0.82)
        case .press: return .spring(response: 0.22, dampingFraction: 0.72)
        case .pop: return BentoEasing.easeOut(duration: BentoDuration.popIn)
        }
    }

    /// The animation for the current system setting, for code outside a view body.
    @MainActor public var current: Animation { animation(reduceMotion: UIAccessibility.isReduceMotionEnabled) }
}

/// `withAnimation` with a Bento motion that honors Reduce Motion.
@MainActor
@discardableResult
public func withBentoAnimation<Result>(_ motion: BentoMotion = .state, _ body: () throws -> Result) rethrows -> Result {
    try withAnimation(motion.current, body)
}

struct BentoAnimationModifier<Value: Equatable>: ViewModifier {
    let motion: BentoMotion
    let value: Value
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        content.animation(motion.animation(reduceMotion: reduceMotion), value: value)
    }
}

public extension View {
    /// `.animation(_:value:)` with a Bento motion that honors Reduce Motion.
    func bentoAnimation<Value: Equatable>(_ motion: BentoMotion, value: Value) -> some View {
        modifier(BentoAnimationModifier(motion: motion, value: value))
    }
}

public extension AnyTransition {
    /// `animate-slide-up`: floating bars, snackbars, upload cards. A fade with Reduce Motion.
    static func bentoSlideUp(reduceMotion: Bool) -> AnyTransition {
        if reduceMotion { return .opacity }
        return .asymmetric(
            insertion: .move(edge: .bottom).combined(with: .opacity),
            removal: .offset(y: 24).combined(with: .opacity)
        )
    }

    /// `animate-pop-in`: opacity plus 3 % scale. A fade with Reduce Motion.
    static func bentoPop(reduceMotion: Bool) -> AnyTransition {
        if reduceMotion { return .opacity }
        return .scale(scale: 0.97).combined(with: .opacity)
    }

    /// Content settling into its compartment: rises 8 pt while it fades in. A fade with Reduce Motion.
    static func bentoSettle(reduceMotion: Bool) -> AnyTransition {
        if reduceMotion { return .opacity }
        return .offset(y: 8).combined(with: .opacity)
    }
}

/// Fades and lifts content in once, when it first appears; staggered by `order` (40 ms each). Still with Reduce Motion.
struct BentoAppearModifier: ViewModifier {
    let order: Int
    @State private var shown = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        content
            .opacity(shown ? 1 : 0)
            .offset(y: shown || reduceMotion ? 0 : 10)
            .onAppear {
                guard !shown else { return }
                let delay = reduceMotion ? 0 : Double(min(order, 8)) * 0.04
                withAnimation(BentoMotion.settle.animation(reduceMotion: reduceMotion).delay(delay)) { shown = true }
            }
    }
}

public extension View {
    /// Settles the view in when it first appears (staggered by `order`). Use on a screen's first few blocks only.
    func bentoAppear(order: Int = 0) -> some View {
        modifier(BentoAppearModifier(order: order))
    }
}

/// Press feedback for custom buttons: a slight scale on press (none with Reduce Motion) plus a pressed overlay color.
public struct BentoPressStyle: ButtonStyle {
    let scale: CGFloat

    public init(scale: CGFloat = 0.97) {
        self.scale = scale
    }

    public func makeBody(configuration: Configuration) -> some View {
        PressBody(configuration: configuration, scale: scale)
    }

    private struct PressBody: View {
        let configuration: ButtonStyleConfiguration
        let scale: CGFloat
        @Environment(\.accessibilityReduceMotion) private var reduceMotion

        var body: some View {
            configuration.label
                .scaleEffect(configuration.isPressed && !reduceMotion ? scale : 1)
                .opacity(configuration.isPressed ? 0.86 : 1)
                .animation(BentoMotion.press.animation(reduceMotion: reduceMotion), value: configuration.isPressed)
        }
    }
}
