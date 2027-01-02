import SwiftUI

/// One `primary` per zone (ink, Laca brand.md §4.0). Destructive actions use `danger` and a sheet or dialog that states
/// the consequence.
public enum BentoButtonVariant: Sendable, CaseIterable {
    case primary, secondary, ghost, danger, dangerGhost
}

/// Visual heights 40 / 48 / 56 pt; every size keeps a 44 pt touch target.
public enum BentoButtonSize: Sendable, CaseIterable {
    case small, medium, large

    var height: CGFloat {
        switch self {
        case .small: 40
        case .medium: 48
        case .large: 56
        }
    }

    var padding: CGFloat {
        switch self {
        case .small: 14
        case .medium: 18
        case .large: 24
        }
    }

    var icon: BentoIconSize { self == .small ? .custom(18) : .standard }
}

/// Bento button. Labels are verbs ("Subir archivos"), never "OK". While `isLoading` it keeps its label, shows a ring
/// instead of the leading icon, ignores taps and tells VoiceOver it is busy.
public struct BentoButton: View {
    let title: LocalizedStringKey
    let icon: BentoIcon?
    let trailingIcon: BentoIcon?
    let variant: BentoButtonVariant
    let size: BentoButtonSize
    let fullWidth: Bool
    let isLoading: Bool
    let action: () -> Void

    public init(
        _ title: LocalizedStringKey,
        icon: BentoIcon? = nil,
        trailingIcon: BentoIcon? = nil,
        variant: BentoButtonVariant = .secondary,
        size: BentoButtonSize = .medium,
        fullWidth: Bool = false,
        isLoading: Bool = false,
        action: @escaping () -> Void
    ) {
        self.title = title
        self.icon = icon
        self.trailingIcon = trailingIcon
        self.variant = variant
        self.size = size
        self.fullWidth = fullWidth
        self.isLoading = isLoading
        self.action = action
    }

    public var body: some View {
        Button {
            if !isLoading { action() }
        } label: {
            HStack(spacing: BentoSpacing.s2) {
                if isLoading {
                    BentoProgressRing(progress: nil, size: size.icon.points, lineWidth: 2)
                        .transition(.opacity)
                } else if let icon {
                    BentoSymbol(icon, size: size.icon)
                }
                Text(title)
                    .bentoFont(size == .large ? .bodyStrong : .labelStrong)
                    .lineLimit(2)
                    .multilineTextAlignment(.center)
                if let trailingIcon { BentoSymbol(trailingIcon, size: size.icon) }
            }
        }
        .buttonStyle(BentoButtonStyle(variant: variant, size: size, fullWidth: fullWidth))
        .accessibilityValue(isLoading ? Text("Cargando…", bundle: .module) : Text(verbatim: ""))
        .bentoAnimation(.state, value: isLoading)
    }
}

/// The button look on its own, for `Button`, `ShareLink`, `PhotosPicker` and other system controls.
public struct BentoButtonStyle: ButtonStyle {
    let variant: BentoButtonVariant
    let size: BentoButtonSize
    let fullWidth: Bool

    public init(variant: BentoButtonVariant = .secondary, size: BentoButtonSize = .medium, fullWidth: Bool = false) {
        self.variant = variant
        self.size = size
        self.fullWidth = fullWidth
    }

    public func makeBody(configuration: Configuration) -> some View {
        StyledButton(configuration: configuration, variant: variant, size: size, fullWidth: fullWidth)
    }

    private struct StyledButton: View {
        let configuration: ButtonStyleConfiguration
        let variant: BentoButtonVariant
        let size: BentoButtonSize
        let fullWidth: Bool
        @Environment(\.isEnabled) private var isEnabled
        @Environment(\.colorScheme) private var colorScheme
        @Environment(\.accessibilityReduceMotion) private var reduceMotion

        var body: some View {
            let pressed = configuration.isPressed
            let shape = size == .small ? BentoShape.rounded(BentoRadius.md) : BentoShape.control
            configuration.label
                .foregroundStyle(content(pressed: pressed))
                .padding(.horizontal, size.padding)
                .frame(maxWidth: fullWidth ? .infinity : nil, minHeight: size.height)
                .frame(minWidth: size.height)
                .background(container(pressed: pressed), in: shape)
                .overlay { if let border = border(pressed: pressed) { shape.strokeBorder(border, lineWidth: 1) } }
                .modifier(ButtonDepth(variant: variant, shape: shape, fill: container(pressed: false),
                                      enabled: isEnabled))
                .contentShape(shape)
                .scaleEffect(pressed && !reduceMotion ? 0.97 : 1)
                .opacity(isEnabled ? 1 : 0.45)
                .padding(.vertical, size == .small ? 2 : 0)
                .animation(BentoMotion.press.animation(reduceMotion: reduceMotion), value: pressed)
        }

        /// Pressed fills darken only in light mode: in dark mode the `-hover` tokens lighten and the label would drop
        /// below 4.5:1, so the scale alone marks the press (same rule as Android).
        private func container(pressed: Bool) -> Color {
            let dark = colorScheme == .dark
            switch variant {
            case .primary: return pressed && !dark ? BentoColor.primaryHover : BentoColor.primary
            case .secondary: return pressed ? BentoColor.subtle : BentoColor.raised
            case .ghost: return pressed ? BentoColor.pressed : .clear
            case .danger: return pressed && !dark ? BentoColor.dangerHover : BentoColor.danger
            case .dangerGhost: return pressed ? BentoColor.dangerSoft : .clear
            }
        }

        private func content(pressed: Bool) -> Color {
            switch variant {
            case .primary: BentoColor.onPrimary
            case .secondary: BentoColor.ink
            case .ghost: pressed ? BentoColor.ink : BentoColor.inkMuted
            case .danger: BentoColor.onDanger
            case .dangerGhost: BentoColor.dangerInk
            }
        }

        private func border(pressed: Bool) -> Color? {
            variant == .secondary ? (pressed ? BentoColor.lineStrong : BentoColor.line) : nil
        }
    }
}

private struct ButtonDepth: ViewModifier {
    let variant: BentoButtonVariant
    let shape: RoundedRectangle
    let fill: Color
    let enabled: Bool

    func body(content: Content) -> some View {
        switch variant {
        case .primary, .danger:
            content
                .bentoSheen(in: shape)
                .bentoShadow(enabled ? .sm : .none, in: shape, fill: fill)
        case .secondary:
            content.bentoShadow(enabled ? .xs : .none, in: shape, fill: fill)
        case .ghost, .dangerGhost:
            content
        }
    }
}

public enum BentoIconButtonVariant: Sendable, CaseIterable {
    /// Transparent; `accent-soft` when selected.
    case ghost
    /// Raised with a fine border.
    case secondary
    /// `accent-soft` with `accent-ink`.
    case accent
    /// White on a dark veil, over photos and video.
    case overlay
    /// On the lacquer frame.
    case lacquer
}

/// Icon-only control: always has a VoiceOver label, which is also its pointer tooltip. `dense` draws a 36 pt visual
/// inside the 44 pt touch target.
public struct BentoIconButton: View {
    let icon: BentoIcon
    let label: Text
    let variant: BentoIconButtonVariant
    let dense: Bool
    let isSelected: Bool
    let tint: Color?
    let action: () -> Void

    public init(
        _ icon: BentoIcon,
        label: LocalizedStringKey,
        variant: BentoIconButtonVariant = .ghost,
        dense: Bool = false,
        isSelected: Bool = false,
        tint: Color? = nil,
        action: @escaping () -> Void
    ) {
        self.init(icon, labelText: Text(label), variant: variant, dense: dense, isSelected: isSelected, tint: tint,
                  action: action)
    }

    /// For labels that come from this package's string catalog.
    init(
        _ icon: BentoIcon,
        labelText label: Text,
        variant: BentoIconButtonVariant = .ghost,
        dense: Bool = false,
        isSelected: Bool = false,
        tint: Color? = nil,
        action: @escaping () -> Void
    ) {
        self.icon = icon
        self.label = label
        self.variant = variant
        self.dense = dense
        self.isSelected = isSelected
        self.tint = tint
        self.action = action
    }

    public var body: some View {
        Button(action: action) {
            BentoSymbol(icon, size: dense ? .standard : .large)
        }
        .buttonStyle(IconButtonStyle(variant: variant, dense: dense, isSelected: isSelected, tint: tint))
        .accessibilityLabel(label)
        .accessibilityAddTraits(isSelected ? .isSelected : [])
        .help(label)
    }
}

private struct IconButtonStyle: ButtonStyle {
    let variant: BentoIconButtonVariant
    let dense: Bool
    let isSelected: Bool
    let tint: Color?

    func makeBody(configuration: Configuration) -> some View {
        StyledBody(configuration: configuration, style: self)
    }

    struct StyledBody: View {
        let configuration: ButtonStyleConfiguration
        let style: IconButtonStyle
        @Environment(\.isEnabled) private var isEnabled
        @Environment(\.accessibilityReduceMotion) private var reduceMotion

        var body: some View {
            let pressed = configuration.isPressed
            let palette = colors(pressed: pressed)
            let visual: CGFloat = style.dense ? 36 : BentoSize.touchTarget
            configuration.label
                .foregroundStyle(style.tint ?? palette.1)
                .frame(width: visual, height: visual)
                .background(palette.0, in: Circle())
                .overlay {
                    if style.variant == .secondary { Circle().strokeBorder(BentoColor.line, lineWidth: 1) }
                }
                .scaleEffect(pressed && !reduceMotion ? 0.92 : 1)
                .opacity(isEnabled ? 1 : 0.45)
                .bentoTouchTarget()
                .animation(BentoMotion.press.animation(reduceMotion: reduceMotion), value: pressed)
                .animation(BentoMotion.color.animation(reduceMotion: reduceMotion), value: style.isSelected)
        }

        private func colors(pressed: Bool) -> (Color, Color) {
            switch style.variant {
            case .ghost:
                if style.isSelected { return (BentoColor.accentSoft, BentoColor.accentInk) }
                return (pressed ? BentoColor.pressed : .clear, pressed ? BentoColor.ink : BentoColor.inkMuted)
            case .secondary:
                return (pressed ? BentoColor.subtle : BentoColor.raised, BentoColor.ink)
            case .accent:
                return (pressed ? BentoColor.accentSoftHover : BentoColor.accentSoft, BentoColor.accentInk)
            case .overlay:
                return (BentoColor.black.opacity(pressed ? 0.55 : 0.4), BentoColor.white)
            case .lacquer:
                return (pressed || style.isSelected ? BentoColor.lacquerRaised : .clear,
                        style.isSelected ? BentoColor.onLacquer : BentoColor.onLacquerMuted)
            }
        }
    }
}

/// The extended floating action button (`+ Nuevo` in Archivos). Collapses to its icon when `expanded` is false and
/// keeps the title as its VoiceOver label.
public struct BentoFab: View {
    let title: LocalizedStringKey
    let icon: BentoIcon
    let expanded: Bool
    let action: () -> Void
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    public init(_ title: LocalizedStringKey, icon: BentoIcon = .add, expanded: Bool = true,
                action: @escaping () -> Void) {
        self.title = title
        self.icon = icon
        self.expanded = expanded
        self.action = action
    }

    public var body: some View {
        Button(action: action) {
            HStack(spacing: 10) {
                BentoSymbol(icon, size: .large, weight: .semibold)
                if expanded {
                    Text(title)
                        .bentoFont(.bodyStrong)
                        .lineLimit(1)
                        .transition(.opacity.combined(with: .scale(scale: 0.9, anchor: .leading)))
                }
            }
            .foregroundStyle(BentoColor.onPrimary)
            .padding(.horizontal, expanded ? 20 : 16)
            .frame(minWidth: 56, minHeight: 56)
            .background(BentoColor.primary, in: BentoShape.card)
            .bentoSheen(in: BentoShape.card)
            .bentoShadow(.lg, in: BentoShape.card, fill: BentoColor.primary)
        }
        .buttonStyle(BentoPressStyle(scale: 0.95))
        .accessibilityLabel(Text(title))
        .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: expanded)
    }
}

/// Accent text action used in snackbars, section headers and callouts.
public struct BentoTextAction: View {
    let title: LocalizedStringKey
    let action: () -> Void

    public init(_ title: LocalizedStringKey, action: @escaping () -> Void) {
        self.title = title
        self.action = action
    }

    public var body: some View {
        Button(action: action) {
            Text(title)
                .bentoFont(.labelStrong)
                .foregroundStyle(BentoColor.accentInk)
                .padding(.horizontal, BentoSpacing.s3)
                .frame(minHeight: BentoSize.touchTarget)
                .contentShape(Rectangle())
        }
        .buttonStyle(BentoPressStyle())
    }
}

#Preview("Buttons") {
    ScrollView {
        VStack(alignment: .leading, spacing: 16) {
            BentoButton("Subir archivos", icon: .upload, variant: .primary) {}
            BentoButton("Crear carpeta", icon: .newFolder) {}
            BentoButton("Ver todo", variant: .ghost) {}
            BentoButton("Eliminar para siempre", icon: .delete, variant: .danger) {}
            BentoButton("Quitar", variant: .dangerGhost, size: .small) {}
            BentoButton("Guardando…", variant: .primary, size: .large, fullWidth: true, isLoading: true) {}
            BentoButton("Continuar", variant: .primary, size: .large, fullWidth: true) {}.disabled(true)
            HStack {
                BentoIconButton(.more, label: "Más opciones") {}
                BentoIconButton(.grid, label: "Cuadrícula", isSelected: true) {}
                BentoIconButton(.share, label: "Compartir", variant: .secondary) {}
                BentoIconButton(.heart, label: "Favorito", variant: .accent, dense: true) {}
            }
            HStack {
                BentoFab("Nuevo") {}
                BentoFab("Nuevo", expanded: false) {}
                BentoTextAction("Deshacer") {}
            }
        }
        .padding(BentoSpacing.s4)
    }
    .background(BentoColor.surface)
}
