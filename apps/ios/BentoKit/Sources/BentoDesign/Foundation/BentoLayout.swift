import SwiftUI

/// Tones shared by badges, status dots, progress and callouts (brand.md §4.4, §11). `shu` is reserved for the brand
/// moments (one per screen).
public enum BentoTone: Sendable, Hashable, CaseIterable {
    case neutral, accent, success, warning, danger, shu

    /// Full color: dots, icons, bars.
    public var solid: Color {
        switch self {
        case .neutral: BentoColor.inkSubtle
        case .accent: BentoColor.accent
        case .success: BentoColor.success
        case .warning: BentoColor.warning
        case .danger: BentoColor.danger
        case .shu: BentoColor.shu
        }
    }

    /// Soft fill behind badges and notices.
    public var soft: Color {
        switch self {
        case .neutral: BentoColor.sunken
        case .accent: BentoColor.accentSoft
        case .success: BentoColor.successSoft
        case .warning: BentoColor.warningSoft
        case .danger: BentoColor.dangerSoft
        case .shu: BentoColor.shuSoft
        }
    }

    /// Text and icons on `soft` (≥ 5.5:1).
    public var ink: Color {
        switch self {
        case .neutral: BentoColor.inkMuted
        case .accent: BentoColor.accentInk
        case .success: BentoColor.successInk
        case .warning: BentoColor.warningInk
        case .danger: BentoColor.dangerInk
        case .shu: BentoColor.shuInk
        }
    }

    /// The default icon when a message of this tone has none of its own.
    public var icon: BentoIcon {
        switch self {
        case .neutral, .accent: .info
        case .success: .checkCircle
        case .warning: .warning
        case .danger, .shu: .error
        }
    }
}

/// Shapes with the nested-radius rule (outer = inner + gap), continuous corners like the lacquer box.
public enum BentoShape {
    public static func rounded(_ radius: CGFloat) -> RoundedRectangle {
        RoundedRectangle(cornerRadius: radius, style: .continuous)
    }

    /// 48 pt fields and buttons (12 pt, the mobile exception).
    public static var control: RoundedRectangle { rounded(BentoRadius.controlMobile) }
    /// Cards, menus, notices.
    public static var card: RoundedRectangle { rounded(BentoRadius.lg) }
    /// Sheets, dialogs, the content compartment.
    public static var sheet: RoundedRectangle { rounded(BentoRadius.xl) }
    /// Hero surfaces (first run).
    public static var hero: RoundedRectangle { rounded(BentoRadius.hero) }
}

public extension View {
    /// Screen gutters: 16 pt on compact widths, 24 pt on regular ones.
    func bentoGutters(_ edges: Edge.Set = .horizontal) -> some View {
        modifier(GutterModifier(edges: edges))
    }

    /// Keeps a 44 × 44 pt touch target around a smaller visual.
    func bentoTouchTarget() -> some View {
        frame(minWidth: BentoSize.touchTarget, minHeight: BentoSize.touchTarget).contentShape(Rectangle())
    }

    /// Dims a disabled control the same way everywhere (45 %).
    func bentoDisabled(_ disabled: Bool) -> some View {
        opacity(disabled ? 0.45 : 1).disabled(disabled)
    }
}

struct GutterModifier: ViewModifier {
    let edges: Edge.Set
    @Environment(\.horizontalSizeClass) private var sizeClass

    func body(content: Content) -> some View {
        content.padding(edges, sizeClass == .regular ? BentoSpacing.gutterMedium : BentoSpacing.gutterCompact)
    }
}
