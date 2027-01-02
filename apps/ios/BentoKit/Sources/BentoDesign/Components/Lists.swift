import SwiftUI

/// A list row: optional leading view (kind icon, avatar, thumbnail), headline, supporting line, optional trailing view.
/// VoiceOver reads it as one element. Height ≥ 56 pt (72 with a supporting line). With an `action` it is a button
/// with a pressed highlight; `isSelected` tints it `accent-soft`. Pass dynamic text as `"\(name)"`. A single trailing
/// closure is the leading view; for a trailing view alone pass `leading: { EmptyView() }`.
public struct BentoListRow<Leading: View, Trailing: View>: View {
    let headline: LocalizedStringKey
    let supporting: LocalizedStringKey?
    let supportingLines: Int
    let isSelected: Bool
    let action: (() -> Void)?
    let leading: Leading
    let trailing: Trailing

    public init(
        _ headline: LocalizedStringKey,
        supporting: LocalizedStringKey? = nil,
        supportingLines: Int = 2,
        isSelected: Bool = false,
        action: (() -> Void)? = nil,
        @ViewBuilder leading: () -> Leading,
        @ViewBuilder trailing: () -> Trailing
    ) {
        self.headline = headline
        self.supporting = supporting
        self.supportingLines = supportingLines
        self.isSelected = isSelected
        self.action = action
        self.leading = leading()
        self.trailing = trailing()
    }

    public var body: some View {
        if let action {
            Button(action: action) { content }
                .buttonStyle(RowButtonStyle(isSelected: isSelected))
                .accessibilityAddTraits(isSelected ? .isSelected : [])
        } else {
            content
                .background(isSelected ? BentoColor.accentSoft : .clear)
                .accessibilityElement(children: .combine)
                .accessibilityAddTraits(isSelected ? .isSelected : [])
        }
    }

    private var content: some View {
        HStack(spacing: 14) {
            leading
            VStack(alignment: .leading, spacing: 2) {
                Text(headline)
                    .bentoFont(.body)
                    .foregroundStyle(BentoColor.ink)
                    .lineLimit(2)
                if let supporting {
                    Text(supporting)
                        .bentoFont(.metadata)
                        .foregroundStyle(BentoColor.inkMuted)
                        .lineLimit(supportingLines)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            trailing
        }
        .padding(.horizontal, BentoSpacing.s4)
        .padding(.vertical, BentoSpacing.s2)
        .frame(minHeight: supporting == nil ? 56 : 72)
        .contentShape(Rectangle())
    }
}

public extension BentoListRow where Leading == EmptyView, Trailing == EmptyView {
    init(_ headline: LocalizedStringKey, supporting: LocalizedStringKey? = nil, supportingLines: Int = 2,
         isSelected: Bool = false, action: (() -> Void)? = nil) {
        self.init(headline, supporting: supporting, supportingLines: supportingLines, isSelected: isSelected,
                  action: action, leading: { EmptyView() }, trailing: { EmptyView() })
    }
}

public extension BentoListRow where Trailing == EmptyView {
    init(_ headline: LocalizedStringKey, supporting: LocalizedStringKey? = nil, supportingLines: Int = 2,
         isSelected: Bool = false, action: (() -> Void)? = nil, @ViewBuilder leading: () -> Leading) {
        self.init(headline, supporting: supporting, supportingLines: supportingLines, isSelected: isSelected,
                  action: action, leading: leading, trailing: { EmptyView() })
    }
}

struct RowButtonStyle: ButtonStyle {
    let isSelected: Bool

    func makeBody(configuration: Configuration) -> some View {
        StyledBody(configuration: configuration, isSelected: isSelected)
    }

    struct StyledBody: View {
        let configuration: ButtonStyleConfiguration
        let isSelected: Bool
        @Environment(\.isEnabled) private var isEnabled
        @Environment(\.accessibilityReduceMotion) private var reduceMotion

        var body: some View {
            configuration.label
                .background {
                    Rectangle().fill(
                        isSelected ? BentoColor.accentSoft : configuration.isPressed ? BentoColor.pressed : .clear
                    )
                }
                .opacity(isEnabled ? 1 : 0.45)
                .animation(BentoMotion.color.animation(reduceMotion: reduceMotion), value: configuration.isPressed)
                .animation(BentoMotion.state.animation(reduceMotion: reduceMotion), value: isSelected)
        }
    }
}

/// A hairline between rows of a `BentoSection`, inset to line up with the text (`inset: 66` after a 36 pt icon).
public struct BentoRowDivider: View {
    let inset: CGFloat

    public init(inset: CGFloat = BentoSpacing.s4) {
        self.inset = inset
    }

    public var body: some View {
        Rectangle()
            .fill(BentoColor.line)
            .frame(height: 1 / 3)
            .frame(height: 1)
            .padding(.leading, inset)
            .accessibilityHidden(true)
    }
}

/// Section title marked as a heading, with an optional text action ("Ver todo").
public struct BentoSectionHeader: View {
    let title: LocalizedStringKey
    let actionTitle: LocalizedStringKey?
    let action: (() -> Void)?

    public init(_ title: LocalizedStringKey, actionTitle: LocalizedStringKey? = nil, action: (() -> Void)? = nil) {
        self.title = title
        self.actionTitle = actionTitle
        self.action = action
    }

    public var body: some View {
        HStack {
            Text(title)
                .bentoFont(.labelStrong)
                .foregroundStyle(BentoColor.inkMuted)
                .accessibilityAddTraits(.isHeader)
                .frame(maxWidth: .infinity, alignment: .leading)
            if let actionTitle, let action { BentoTextAction(actionTitle, action: action).padding(.trailing, -12) }
        }
        .padding(.horizontal, BentoSpacing.s4)
        .frame(minHeight: 44)
    }
}

/// A group of rows in one compartment (`raised`, 14 pt radius, fine border), with an optional header and footer.
/// Put `BentoRowDivider()` between rows.
public struct BentoSection<Content: View>: View {
    let title: LocalizedStringKey?
    let footer: LocalizedStringKey?
    let content: Content

    public init(_ title: LocalizedStringKey? = nil, footer: LocalizedStringKey? = nil,
                @ViewBuilder content: () -> Content) {
        self.title = title
        self.footer = footer
        self.content = content()
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: BentoSpacing.s1) {
            if let title { BentoSectionHeader(title).padding(.horizontal, -BentoSpacing.s4 + 4) }
            VStack(spacing: 0) { content }
                .background(BentoColor.raised)
                .clipShape(BentoShape.card)
                .overlay { BentoShape.card.strokeBorder(BentoColor.line, lineWidth: 1) }
            if let footer {
                Text(footer)
                    .bentoFont(.metadata)
                    .foregroundStyle(BentoColor.inkMuted)
                    .padding(.horizontal, 4)
                    .padding(.top, 4)
            }
        }
    }
}

/// The 36 pt icon tile that leads settings rows.
public struct BentoRowIcon: View {
    let icon: BentoIcon
    let tint: Color
    let background: Color

    public init(_ icon: BentoIcon, tint: Color = BentoColor.inkMuted, background: Color = BentoColor.subtle) {
        self.icon = icon
        self.tint = tint
        self.background = background
    }

    public var body: some View {
        BentoSymbol(icon)
            .foregroundStyle(tint)
            .frame(width: 36, height: 36)
            .background(background, in: BentoShape.rounded(BentoRadius.md))
    }
}

/// Settings entry: icon, title, summary, current value and a chevron when it navigates.
public struct BentoSettingsRow: View {
    let title: LocalizedStringKey
    let summary: LocalizedStringKey?
    let icon: BentoIcon?
    let value: LocalizedStringKey?
    let showsChevron: Bool
    let action: () -> Void

    public init(_ title: LocalizedStringKey, summary: LocalizedStringKey? = nil, icon: BentoIcon? = nil,
                value: LocalizedStringKey? = nil, showsChevron: Bool = true, action: @escaping () -> Void) {
        self.title = title
        self.summary = summary
        self.icon = icon
        self.value = value
        self.showsChevron = showsChevron
        self.action = action
    }

    public var body: some View {
        BentoListRow(title, supporting: summary, action: action) {
            if let icon { BentoRowIcon(icon) }
        } trailing: {
            HStack(spacing: BentoSpacing.s1) {
                if let value {
                    Text(value).bentoFont(.label).foregroundStyle(BentoColor.inkMuted).lineLimit(1)
                }
                if showsChevron {
                    BentoSymbol(.chevronRight, size: .dense, weight: .semibold).foregroundStyle(BentoColor.inkSubtle)
                }
            }
        }
    }
}

/// A row that is one switch: the whole row toggles, so the target is the full row height.
public struct BentoSwitchRow: View {
    let title: LocalizedStringKey
    let summary: LocalizedStringKey?
    let icon: BentoIcon?
    @Binding var isOn: Bool

    public init(_ title: LocalizedStringKey, summary: LocalizedStringKey? = nil, icon: BentoIcon? = nil,
                isOn: Binding<Bool>) {
        self.title = title
        self.summary = summary
        self.icon = icon
        _isOn = isOn
    }

    public var body: some View {
        Toggle(isOn: $isOn) {
            HStack(spacing: 14) {
                if let icon { BentoRowIcon(icon) }
                VStack(alignment: .leading, spacing: 2) {
                    Text(title).bentoFont(.body).foregroundStyle(BentoColor.ink)
                    if let summary { Text(summary).bentoFont(.metadata).foregroundStyle(BentoColor.inkMuted) }
                }
            }
        }
        .tint(BentoColor.accent)
        .padding(.horizontal, BentoSpacing.s4)
        .padding(.vertical, BentoSpacing.s2)
        .frame(minHeight: summary == nil ? 56 : 72)
        .contentShape(Rectangle())
    }
}

#Preview("Lists") {
    ListsPreview()
}

private struct ListsPreview: View {
    @State private var wifiOnly = true

    var body: some View {
        ScrollView {
            VStack(spacing: 24) {
                BentoSection("Respaldo", footer: "Las fotos se suben cifradas a tu Telegram.") {
                    BentoSwitchRow("Solo con Wi-Fi", summary: "No usa datos móviles", icon: .wifi, isOn: $wifiOnly)
                    BentoRowDivider(inset: 66)
                    BentoSettingsRow("Calidad", icon: .image, value: "Original") {}
                    BentoRowDivider(inset: 66)
                    BentoSettingsRow("Dispositivos", summary: "3 vinculados", icon: .devices) {}
                }
                BentoSection("Archivos") {
                    BentoListRow("Informe anual.pdf", supporting: "1,2 MB · 3 ene", action: {}) {
                        BentoKindIcon(.pdf)
                    }
                    BentoRowDivider(inset: 66)
                    BentoListRow("Viajes", supporting: "24 elementos", isSelected: true, action: {}) {
                        BentoKindIcon(.folder)
                    } trailing: {
                        BentoSelectionCheck(isSelected: true)
                    }
                }
            }
            .padding(BentoSpacing.s4)
        }
        .background(BentoColor.tray)
    }
}
