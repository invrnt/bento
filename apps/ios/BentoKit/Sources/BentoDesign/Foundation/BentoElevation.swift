import SwiftUI

/// Ink-tinted shadow levels (brand.md §7). Tonal surfaces come first; shadows only for floating layers.
public enum BentoElevation: Sendable, CaseIterable {
    case none, xs, sm, md, lg, xl

    public var layers: [BentoShadowLayer] {
        switch self {
        case .none: []
        case .xs: BentoShadow.xs
        case .sm: BentoShadow.sm
        case .md: BentoShadow.md
        case .lg: BentoShadow.lg
        case .xl: BentoShadow.xl
        }
    }
}

/// SwiftUI has no spread: a negative spread (the token shadows that hug their layer) shrinks the blur instead, and
/// CSS blur is twice SwiftUI's radius.
extension BentoShadowLayer {
    var swiftUIRadius: CGFloat { max(0, (blur + min(spread, 0)) / 2) }
}

struct BentoShapeShadowModifier<S: Shape>: ViewModifier {
    let layers: [BentoShadowLayer]
    let shape: S
    let fill: Color

    func body(content: Content) -> some View {
        content.background {
            ZStack {
                ForEach(Array(layers.filter { !$0.inset }.enumerated()), id: \.offset) { _, layer in
                    shape.fill(fill).shadow(color: layer.color, radius: layer.swiftUIRadius, x: layer.x, y: layer.y)
                }
            }
        }
    }
}

struct BentoSheenModifier<S: InsettableShape>: ViewModifier {
    let layers: [BentoShadowLayer]
    let shape: S

    func body(content: Content) -> some View {
        content.overlay {
            ForEach(Array(layers.filter(\.inset).enumerated()), id: \.offset) { _, layer in
                shape.inset(by: 0.5)
                    .stroke(
                        LinearGradient(colors: [layer.color, .clear], startPoint: .top, endPoint: .center),
                        lineWidth: 1
                    )
                    .allowsHitTesting(false)
            }
        }
    }
}

public extension View {
    /// Draws the token shadow layers behind `shape`, filled with `fill` (the layer's own background color).
    func bentoShadow<S: Shape>(_ level: BentoElevation, in shape: S, fill: Color = BentoColor.raised) -> some View {
        modifier(BentoShapeShadowModifier(layers: level.layers, shape: shape, fill: fill))
    }

    /// Draws arbitrary token shadow layers behind `shape`.
    func bentoShadow<S: Shape>(layers: [BentoShadowLayer], in shape: S, fill: Color = BentoColor.raised) -> some View {
        modifier(BentoShapeShadowModifier(layers: layers, shape: shape, fill: fill))
    }

    /// Lacquer sheen: 1 pt of light along the top edge (`shadow-sheen`, or `shadow-sheen-accent` with `accent`).
    func bentoSheen<S: InsettableShape>(in shape: S, accent: Bool = false) -> some View {
        modifier(BentoSheenModifier(layers: accent ? BentoShadow.sheenAccent : BentoShadow.sheen, shape: shape))
    }
}

#Preview("Elevation") {
    VStack(spacing: 24) {
        ForEach(BentoElevation.allCases, id: \.self) { level in
            RoundedRectangle(cornerRadius: BentoRadius.lg, style: .continuous)
                .fill(BentoColor.raised)
                .frame(height: 56)
                .bentoShadow(level, in: RoundedRectangle(cornerRadius: BentoRadius.lg, style: .continuous))
                .overlay { Text(verbatim: "\(level)").bentoFont(.label).foregroundStyle(BentoColor.inkMuted) }
        }
    }
    .padding(32)
    .background(BentoColor.tray)
}
