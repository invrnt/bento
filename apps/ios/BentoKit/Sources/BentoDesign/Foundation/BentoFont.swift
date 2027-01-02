import CoreText
import SwiftUI
import UIKit

/// Bento text roles with the mobile step-up shared with Android (design-system/android.md §2): body 15/22, metadata
/// 13/18, labels 14/20, section titles 17/24, month headers 20/28, page titles 26/32, hero numbers 32/38. Nothing below
/// 12 pt. Every role scales with Dynamic Type relative to the UIKit text style it stands in for.
public enum BentoTextStyle: CaseIterable, Hashable, Sendable {
    case hero
    case pageTitle
    case monthHeader
    case sectionTitle
    case body
    case bodyStrong
    case label
    case labelStrong
    case metadata
    case caption
    case badge
    /// Codes, sizes and IDs: Geist Mono with tabular figures.
    case mono
    case monoLarge
    /// Tabular figures for counters, sizes and progress in Geist.
    case numeric

    /// Point size at the default content size (Large).
    public var size: CGFloat {
        switch self {
        case .hero: BentoTextScale.xl3.size
        case .pageTitle: BentoTextScale.xl2.size
        case .monthHeader: BentoTextScale.xl.size
        case .sectionTitle: BentoTextScale.lg.size
        case .body, .bodyStrong: BentoTextScale.md.size
        case .label, .labelStrong, .mono: 14
        case .metadata, .numeric: 13
        case .caption, .badge: 12
        case .monoLarge: 20
        }
    }

    /// Line height at the default content size.
    public var lineHeight: CGFloat {
        switch self {
        case .hero: BentoTextScale.xl3.lineHeight
        case .pageTitle: BentoTextScale.xl2.lineHeight
        case .monthHeader, .monoLarge: BentoTextScale.xl.lineHeight
        case .sectionTitle: BentoTextScale.lg.lineHeight
        case .body, .bodyStrong: 22
        case .label, .labelStrong, .mono: 20
        case .metadata, .numeric: 18
        case .caption, .badge: 16
        }
    }

    /// Weight axis value: 400 text, 500 controls and labels, 600 titles (brand.md §5).
    public var weight: CGFloat {
        switch self {
        case .hero, .pageTitle, .monthHeader, .sectionTitle, .bodyStrong, .labelStrong: 600
        case .label, .badge, .mono, .monoLarge, .numeric: 500
        case .body, .metadata, .caption: 400
        }
    }

    /// Letter spacing in em: `tighter` on page titles and hero numbers, `tight` on section and month titles.
    public var trackingEm: CGFloat {
        switch self {
        case .hero, .pageTitle: BentoTextScale.trackingTighter
        case .monthHeader, .sectionTitle: BentoTextScale.trackingTight
        case .monoLarge: 0.04
        default: 0
        }
    }

    public var isMonospaced: Bool { self == .mono || self == .monoLarge }
    public var usesTabularFigures: Bool { self == .hero || self == .mono || self == .monoLarge || self == .numeric }

    /// The text style whose Dynamic Type curve this role follows (`relativeTo`).
    public var relativeTo: Font.TextStyle {
        switch self {
        case .hero: .largeTitle
        case .pageTitle: .title
        case .monthHeader, .monoLarge: .title2
        case .sectionTitle: .headline
        case .body, .bodyStrong: .body
        case .label, .labelStrong, .mono: .callout
        case .metadata, .numeric: .footnote
        case .caption, .badge: .caption
        }
    }

    var uiTextStyle: UIFont.TextStyle {
        switch relativeTo {
        case .largeTitle: .largeTitle
        case .title: .title1
        case .title2: .title2
        case .title3: .title3
        case .headline: .headline
        case .subheadline: .subheadline
        case .callout: .callout
        case .footnote: .footnote
        case .caption: .caption1
        case .caption2: .caption2
        default: .body
        }
    }
}

/// Resolves Bento text roles to fonts: Geist Variable (bundled, OFL) instanced on its weight axis, scaled with Dynamic
/// Type, heavier with Bold Text. Falls back to the system font if the bundled faces cannot be registered.
@MainActor
public enum BentoFont {
    /// What a role resolves to at one content size: the font, its tracking in points and the extra line spacing that
    /// brings the font's natural line height to the role's line height.
    public struct Resolved: Sendable {
        public let font: Font
        public let tracking: CGFloat
        public let lineSpacing: CGFloat
        public let pointSize: CGFloat
    }

    static let sansName = "Geist-Regular"
    static let monoName = "GeistMono-Regular"

    /// Registers the bundled faces once per process; true when Geist is available afterwards.
    static let isGeistAvailable: Bool = {
        for name in ["Geist-Variable", "GeistMono-Variable"] {
            guard let url = Bundle.module.url(forResource: name, withExtension: "ttf") else { continue }
            CTFontManagerRegisterFontsForURL(url as CFURL, .process, nil)
        }
        return UIFont(name: "Geist-Regular", size: 12) != nil && UIFont(name: "GeistMono-Regular", size: 12) != nil
    }()

    /// The resolved role for a Dynamic Type size and legibility weight (Bold Text).
    public static func resolve(
        _ style: BentoTextStyle,
        dynamicTypeSize: DynamicTypeSize = .large,
        legibilityWeight: LegibilityWeight? = nil
    ) -> Resolved {
        let bold = legibilityWeight == .bold
        let key = FontCache.Key(style: style, size: dynamicTypeSize, bold: bold)
        if let cached = FontCache.shared.value(for: key) { return cached }
        let category = UIContentSizeCategory(bentoDynamicTypeSize: dynamicTypeSize)
        let traits = UITraitCollection(preferredContentSizeCategory: category)
        let metrics = UIFontMetrics(forTextStyle: style.uiTextStyle)
        let pointSize = metrics.scaledValue(for: style.size, compatibleWith: traits)
        let lineHeight = metrics.scaledValue(for: style.lineHeight, compatibleWith: traits)
        let weight = bold ? min(style.weight + 150, 800) : style.weight
        let uiFont = makeUIFont(style, pointSize: pointSize, weight: weight)
        let resolved = Resolved(
            font: Font(uiFont as CTFont),
            tracking: style.trackingEm * pointSize,
            lineSpacing: max(0, lineHeight - uiFont.lineHeight),
            pointSize: pointSize
        )
        FontCache.shared.store(resolved, for: key)
        return resolved
    }

    /// A role at a fixed point size that does not follow Dynamic Type (initials inside an avatar, glyphs in a tile).
    public static func fixed(_ style: BentoTextStyle, pointSize: CGFloat) -> Font {
        Font(makeUIFont(style, pointSize: pointSize, weight: style.weight) as CTFont)
    }

    /// A `UIFont` for UIKit interop (attributed strings, measurements) at the default content size.
    public static func uiFont(_ style: BentoTextStyle, pointSize: CGFloat? = nil) -> UIFont {
        makeUIFont(style, pointSize: pointSize ?? style.size, weight: style.weight)
    }

    static func makeUIFont(_ style: BentoTextStyle, pointSize: CGFloat, weight: CGFloat) -> UIFont {
        guard isGeistAvailable else { return systemFont(style, pointSize: pointSize, weight: weight) }
        var attributes: [UIFontDescriptor.AttributeName: Any] = [
            .name: style.isMonospaced ? monoName : sansName,
            UIFontDescriptor.AttributeName(rawValue: kCTFontVariationAttribute as String): [
                NSNumber(value: wghtAxis): NSNumber(value: Double(weight)),
            ],
        ]
        if style.usesTabularFigures {
            attributes[.featureSettings] = [[
                UIFontDescriptor.FeatureKey.type: kNumberSpacingType,
                UIFontDescriptor.FeatureKey.selector: kMonospacedNumbersSelector,
            ]]
        }
        return UIFont(descriptor: UIFontDescriptor(fontAttributes: attributes), size: pointSize)
    }

    static func systemFont(_ style: BentoTextStyle, pointSize: CGFloat, weight: CGFloat) -> UIFont {
        let uiWeight: UIFont.Weight = switch weight {
        case ..<450: .regular
        case ..<550: .medium
        case ..<650: .semibold
        default: .bold
        }
        if style.isMonospaced { return .monospacedSystemFont(ofSize: pointSize, weight: uiWeight) }
        if style.usesTabularFigures { return .monospacedDigitSystemFont(ofSize: pointSize, weight: uiWeight) }
        return .systemFont(ofSize: pointSize, weight: uiWeight)
    }

    /// OpenType tag `wght`.
    static let wghtAxis: UInt32 = 0x7767_6874
}

/// Thread-safe cache of resolved roles (fonts are built once per role, content size and Bold Text setting).
final class FontCache: @unchecked Sendable {
    struct Key: Hashable {
        let style: BentoTextStyle
        let size: DynamicTypeSize
        let bold: Bool
    }

    static let shared = FontCache()
    private let lock = NSLock()
    private var storage: [Key: BentoFont.Resolved] = [:]

    func value(for key: Key) -> BentoFont.Resolved? {
        lock.lock()
        defer { lock.unlock() }
        return storage[key]
    }

    func store(_ value: BentoFont.Resolved, for key: Key) {
        lock.lock()
        defer { lock.unlock() }
        storage[key] = value
    }
}

extension UIContentSizeCategory {
    init(bentoDynamicTypeSize size: DynamicTypeSize) {
        switch size {
        case .xSmall: self = .extraSmall
        case .small: self = .small
        case .medium: self = .medium
        case .large: self = .large
        case .xLarge: self = .extraLarge
        case .xxLarge: self = .extraExtraLarge
        case .xxxLarge: self = .extraExtraExtraLarge
        case .accessibility1: self = .accessibilityMedium
        case .accessibility2: self = .accessibilityLarge
        case .accessibility3: self = .accessibilityExtraLarge
        case .accessibility4: self = .accessibilityExtraExtraLarge
        case .accessibility5: self = .accessibilityExtraExtraExtraLarge
        @unknown default: self = .large
        }
    }
}

struct BentoFontModifier: ViewModifier {
    let style: BentoTextStyle
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(\.legibilityWeight) private var legibilityWeight

    func body(content: Content) -> some View {
        let resolved = BentoFont.resolve(style, dynamicTypeSize: dynamicTypeSize, legibilityWeight: legibilityWeight)
        content
            .font(resolved.font)
            .tracking(resolved.tracking)
            .lineSpacing(resolved.lineSpacing)
    }
}

public extension View {
    /// Sets a Bento text role (font, tracking, line height) for this view and the text inside it.
    func bentoFont(_ style: BentoTextStyle) -> some View {
        modifier(BentoFontModifier(style: style))
    }
}

#Preview("Type scale") {
    ScrollView {
        VStack(alignment: .leading, spacing: 12) {
            ForEach(BentoTextStyle.allCases, id: \.self) { style in
                Text(verbatim: "\(style) · 1.234,5 KB · Tu nube privada")
                    .bentoFont(style)
                    .foregroundStyle(BentoColor.ink)
            }
        }
        .padding(BentoSpacing.s4)
    }
    .background(BentoColor.surface)
}
