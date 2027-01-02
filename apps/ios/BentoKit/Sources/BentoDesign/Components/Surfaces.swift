import SwiftUI

public enum BentoCardStyle: Sendable {
    /// `raised`, fine border and `shadow-xs`: a compartment inside a page.
    case raised
    /// `subtle`, no shadow: a quieter compartment.
    case muted
    /// `accent-soft` with an `accent` border: a selectable option that is on.
    case selected
}

/// A compartment inside a page (brand.md §11 `Card`). Never nest cards.
public struct BentoCard<Content: View>: View {
    let style: BentoCardStyle
    let padding: CGFloat
    let content: Content

    public init(_ style: BentoCardStyle = .raised, padding: CGFloat = BentoSpacing.s4,
                @ViewBuilder content: () -> Content) {
        self.style = style
        self.padding = padding
        self.content = content()
    }

    public var body: some View {
        let shape = BentoShape.card
        content
            .padding(padding)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(fill, in: shape)
            .overlay { shape.strokeBorder(border, lineWidth: style == .selected ? 1.5 : 1) }
            .bentoShadow(style == .raised ? .xs : .none, in: shape, fill: fill)
    }

    private var fill: Color {
        switch style {
        case .raised: BentoColor.raised
        case .muted: BentoColor.subtle
        case .selected: BentoColor.accentSoft
        }
    }

    private var border: Color {
        switch style {
        case .raised: BentoColor.line
        case .muted: .clear
        case .selected: BentoColor.accent
        }
    }
}

/// The lacquer frame (Laca, brand.md §4.0): `lacquer` with the top-edge sheen and a fine lacquer line. Content on it
/// uses `on-lacquer` colors; the foreground defaults to `on-lacquer`.
public struct BentoLacquerSurface<Content: View>: View {
    let cornerRadius: CGFloat
    let padding: CGFloat
    let content: Content

    public init(cornerRadius: CGFloat = BentoRadius.hero, padding: CGFloat = BentoSpacing.s5,
                @ViewBuilder content: () -> Content) {
        self.cornerRadius = cornerRadius
        self.padding = padding
        self.content = content()
    }

    public var body: some View {
        let shape = BentoShape.rounded(cornerRadius)
        content
            .foregroundStyle(BentoColor.onLacquer)
            .padding(padding)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(BentoColor.lacquer, in: shape)
            .overlay { shape.strokeBorder(BentoColor.lacquerLine, lineWidth: 1) }
            .bentoSheen(in: shape)
            .bentoShadow(.md, in: shape, fill: BentoColor.lacquer)
    }
}

/// Page title block (brand.md §11 `PageHeader`): one heading per page, an optional description and trailing actions.
public struct BentoPageHeader<Actions: View>: View {
    let title: LocalizedStringKey
    let subtitle: LocalizedStringKey?
    let actions: Actions

    public init(_ title: LocalizedStringKey, subtitle: LocalizedStringKey? = nil,
                @ViewBuilder actions: () -> Actions) {
        self.title = title
        self.subtitle = subtitle
        self.actions = actions()
    }

    public var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: BentoSpacing.s3) {
            VStack(alignment: .leading, spacing: BentoSpacing.s1) {
                Text(title)
                    .bentoFont(.pageTitle)
                    .foregroundStyle(BentoColor.ink)
                    .accessibilityAddTraits(.isHeader)
                if let subtitle {
                    Text(subtitle).bentoFont(.body).foregroundStyle(BentoColor.inkMuted)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            HStack(spacing: BentoSpacing.s1) { actions }
        }
        .padding(.top, BentoSpacing.s2)
        .padding(.bottom, BentoSpacing.s3)
    }
}

public extension BentoPageHeader where Actions == EmptyView {
    init(_ title: LocalizedStringKey, subtitle: LocalizedStringKey? = nil) {
        self.init(title, subtitle: subtitle) { EmptyView() }
    }
}

#Preview("Surfaces") {
    ScrollView {
        VStack(spacing: 16) {
            BentoPageHeader("Colecciones", subtitle: "Álbumes, favoritos y más") {
                BentoIconButton(.add, label: "Nuevo álbum") {}
            }
            BentoCard {
                Text(verbatim: "Compartimento").bentoFont(.bodyStrong).foregroundStyle(BentoColor.ink)
            }
            BentoCard(.muted) {
                Text(verbatim: "Silencioso").bentoFont(.body).foregroundStyle(BentoColor.inkMuted)
            }
            BentoCard(.selected) {
                Text(verbatim: "Recomendado").bentoFont(.bodyStrong).foregroundStyle(BentoColor.accentInk)
            }
            BentoLacquerSurface {
                VStack(alignment: .leading, spacing: 8) {
                    BrandMark(size: 40).onLacquer()
                    Text(verbatim: "Todo en su lugar.").bentoFont(.sectionTitle)
                    Text(verbatim: "Tu nube privada, en orden.").bentoFont(.body)
                        .foregroundStyle(BentoColor.onLacquerMuted)
                }
            }
        }
        .padding(BentoSpacing.s4)
    }
    .background(BentoColor.tray)
}
