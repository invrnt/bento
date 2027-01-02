import SwiftUI

private struct ChipFrame: View {
    let title: LocalizedStringKey
    let isSelected: Bool
    let icon: BentoIcon?
    let trailingIcon: BentoIcon?
    let pressed: Bool
    @Environment(\.isEnabled) private var isEnabled
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        HStack(spacing: 6) {
            if isSelected {
                BentoSymbol(.check, size: .dense, weight: .semibold)
                    .transition(reduceMotion ? .opacity : .scale(scale: 0.5).combined(with: .opacity))
            } else if let icon {
                BentoSymbol(icon, size: .dense)
            }
            Text(title).bentoFont(.label).lineLimit(1)
            if let trailingIcon { BentoSymbol(trailingIcon, size: .dense) }
        }
        .foregroundStyle(isSelected ? BentoColor.accentInk : BentoColor.ink)
        .padding(.horizontal, 14)
        .frame(minHeight: 36)
        .background(isSelected ? BentoColor.accentSoft : pressed ? BentoColor.subtle : BentoColor.raised, in: Capsule())
        .overlay {
            Capsule().strokeBorder(isSelected ? BentoColor.accent.opacity(0.35) : BentoColor.line, lineWidth: 1)
        }
        .scaleEffect(pressed && !reduceMotion ? 0.96 : 1)
        .opacity(isEnabled ? 1 : 0.45)
        .padding(.vertical, 4)
        .contentShape(Capsule())
        .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: isSelected)
        .animation(BentoMotion.press.animation(reduceMotion: reduceMotion), value: pressed)
    }
}

private struct ChipButtonStyle: ButtonStyle {
    let title: LocalizedStringKey
    let isSelected: Bool
    let icon: BentoIcon?
    let trailingIcon: BentoIcon?

    func makeBody(configuration: Configuration) -> some View {
        ChipFrame(title: title, isSelected: isSelected, icon: icon, trailingIcon: trailingIcon,
                  pressed: configuration.isPressed)
    }
}

/// Action chip (a suggestion, or the trigger of a filter menu). `isSelected` shows that its filter is active.
public struct BentoChip: View {
    let title: LocalizedStringKey
    let icon: BentoIcon?
    let trailingIcon: BentoIcon?
    let isSelected: Bool
    let action: () -> Void

    public init(_ title: LocalizedStringKey, icon: BentoIcon? = nil, trailingIcon: BentoIcon? = nil,
                isSelected: Bool = false, action: @escaping () -> Void) {
        self.title = title
        self.icon = icon
        self.trailingIcon = trailingIcon
        self.isSelected = isSelected
        self.action = action
    }

    public var body: some View {
        Button(action: action) { Text(title) }
            .buttonStyle(ChipButtonStyle(title: title, isSelected: isSelected, icon: icon, trailingIcon: trailingIcon))
            .accessibilityAddTraits(isSelected ? .isSelected : [])
    }
}

/// Filter chip: a checkbox in chip form; on shows a check, `accent-soft` and `accent-ink`.
public struct BentoFilterChip: View {
    let title: LocalizedStringKey
    let icon: BentoIcon?
    @Binding var isOn: Bool

    public init(_ title: LocalizedStringKey, icon: BentoIcon? = nil, isOn: Binding<Bool>) {
        self.title = title
        self.icon = icon
        _isOn = isOn
    }

    public var body: some View {
        Button { isOn.toggle() } label: { Text(title) }
            .buttonStyle(ChipButtonStyle(title: title, isSelected: isOn, icon: icon, trailingIcon: nil))
            .accessibilityAddTraits(isOn ? [.isToggle, .isSelected] : .isToggle)
    }
}

/// One option of `BentoSegmentedControl`. With `iconOnly` the title becomes the VoiceOver label and tooltip.
public struct BentoSegment<Value: Hashable> {
    public let value: Value
    public let title: LocalizedStringKey
    public let icon: BentoIcon?

    public init(_ value: Value, title: LocalizedStringKey, icon: BentoIcon? = nil) {
        self.value = value
        self.title = title
        self.icon = icon
    }
}

/// Radio group of 2–5 options on a sunken track. The selected segment is `raised` with `shadow-sm` and slides on a
/// spring (a fade with Reduce Motion). `tickHaptic` plays a selection tick on change (grid density steps).
public struct BentoSegmentedControl<Value: Hashable>: View {
    let segments: [BentoSegment<Value>]
    @Binding var selection: Value
    let iconOnly: Bool
    let tickHaptic: Bool
    @Namespace private var indicator
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    public init(_ segments: [BentoSegment<Value>], selection: Binding<Value>, iconOnly: Bool = false,
                tickHaptic: Bool = false) {
        self.segments = segments
        _selection = selection
        self.iconOnly = iconOnly
        self.tickHaptic = tickHaptic
    }

    public var body: some View {
        HStack(spacing: 0) {
            ForEach(segments.indices, id: \.self) { index in
                segment(segments[index])
            }
        }
        .padding(4)
        .background(BentoColor.sunken, in: BentoShape.control)
        .sensoryFeedback(.selection, trigger: selection) { _, _ in tickHaptic }
    }

    private func segment(_ segment: BentoSegment<Value>) -> some View {
        let isSelected = segment.value == selection
        return Button {
            guard !isSelected else { return }
            withAnimation(BentoMotion.settle.animation(reduceMotion: reduceMotion)) { selection = segment.value }
        } label: {
            HStack(spacing: 6) {
                if let icon = segment.icon {
                    BentoSymbol(icon).foregroundStyle(isSelected ? BentoColor.accentInk : BentoColor.inkMuted)
                }
                if !iconOnly {
                    Text(segment.title)
                        .bentoFont(.label)
                        .lineLimit(1)
                        .minimumScaleFactor(0.8)
                        .foregroundStyle(isSelected ? BentoColor.ink : BentoColor.inkMuted)
                }
            }
            .padding(.horizontal, BentoSpacing.s2)
            .frame(maxWidth: .infinity, minHeight: 40)
            .background {
                if isSelected {
                    BentoShape.rounded(BentoRadius.md)
                        .fill(BentoColor.raised)
                        .bentoShadow(.sm, in: BentoShape.rounded(BentoRadius.md))
                        .matchedGeometryEffect(id: "indicator", in: indicator)
                }
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(BentoPressStyle(scale: 0.98))
        .accessibilityLabel(Text(segment.title))
        .accessibilityAddTraits(isSelected ? .isSelected : [])
        .help(Text(segment.title))
    }
}

/// Round selection mark for tiles and rows: filled `accent` with a check when selected, a light ring on a 40 % veil
/// otherwise (readable over light photos too). The check pops in on a spring.
public struct BentoSelectionCheck: View {
    let isSelected: Bool
    let size: CGFloat
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    public init(isSelected: Bool, size: CGFloat = 22) {
        self.isSelected = isSelected
        self.size = size
    }

    public var body: some View {
        ZStack {
            Circle().fill(isSelected ? BentoColor.accent : BentoColor.black.opacity(0.4))
            Circle().strokeBorder(isSelected ? BentoColor.raised : BentoColor.white.opacity(0.9), lineWidth: 1.5)
            if isSelected {
                Image(bento: .check)
                    .font(.system(size: size * 0.55, weight: .bold))
                    .foregroundStyle(BentoColor.onAccent)
                    .transition(reduceMotion ? .opacity : .scale(scale: 0.3).combined(with: .opacity))
            }
        }
        .frame(width: size, height: size)
        .scaleEffect(isSelected && !reduceMotion ? 1.0 : 0.94)
        .animation(BentoMotion.press.animation(reduceMotion: reduceMotion), value: isSelected)
        .accessibilityHidden(true)
    }
}

#Preview("Selection") {
    SelectionPreview()
}

private struct SelectionPreview: View {
    @State private var density = 1
    @State private var view = "list"
    @State private var videos = true

    var body: some View {
        VStack(alignment: .leading, spacing: 20) {
            BentoSegmentedControl([
                BentoSegment(0, title: "Año"), BentoSegment(1, title: "Mes"), BentoSegment(2, title: "Día"),
            ], selection: $density, tickHaptic: true)
            BentoSegmentedControl([
                BentoSegment("list", title: "Lista", icon: .list),
                BentoSegment("grid", title: "Cuadrícula", icon: .grid),
            ], selection: $view, iconOnly: true)
            .frame(width: 120)
            HStack {
                BentoFilterChip("Videos", icon: .video, isOn: $videos)
                BentoChip("Ordenar", icon: .sort, trailingIcon: .chevronDown) {}
            }
            HStack {
                BentoSelectionCheck(isSelected: true)
                BentoSelectionCheck(isSelected: false)
            }
            .padding()
            .background(BentoColor.kindImage)
        }
        .padding(BentoSpacing.s4)
        .background(BentoColor.surface)
    }
}
