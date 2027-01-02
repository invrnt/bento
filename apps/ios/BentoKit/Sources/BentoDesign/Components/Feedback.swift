import SwiftUI

/// Small status dot. Decorative: the text next to it carries the meaning (color is never the only signal). `pulse`
/// marks a live process and stays still with Reduce Motion.
public struct BentoStatusDot: View {
    let tone: BentoTone
    let pulse: Bool
    let size: CGFloat
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    public init(tone: BentoTone = .neutral, pulse: Bool = false, size: CGFloat = 8) {
        self.tone = tone
        self.pulse = pulse
        self.size = size
    }

    public var body: some View {
        TimelineView(.animation(paused: !pulse || reduceMotion)) { timeline in
            let phase = pulse && !reduceMotion
                ? timeline.date.timeIntervalSinceReferenceDate.truncatingRemainder(dividingBy: BentoDuration.bento)
                    / BentoDuration.bento
                : 0
            ZStack {
                if pulse && !reduceMotion {
                    Circle()
                        .fill(tone.solid.opacity(0.6 * (1 - phase)))
                        .frame(width: size * (1 + phase * 1.2), height: size * (1 + phase * 1.2))
                }
                Circle().fill(tone.solid).frame(width: size, height: size)
            }
            .frame(width: size * 2.2, height: size * 2.2)
        }
        .frame(width: size, height: size)
        .accessibilityHidden(true)
    }
}

/// Pill label with a tone; a `dot` (optionally pulsing) for live processes, or an icon.
public struct BentoBadge: View {
    let title: LocalizedStringKey
    let tone: BentoTone
    let icon: BentoIcon?
    let dot: Bool
    let pulse: Bool

    public init(_ title: LocalizedStringKey, tone: BentoTone = .neutral, icon: BentoIcon? = nil, dot: Bool = false,
                pulse: Bool = false) {
        self.title = title
        self.tone = tone
        self.icon = icon
        self.dot = dot
        self.pulse = pulse
    }

    public var body: some View {
        HStack(spacing: 6) {
            if dot {
                BentoStatusDot(tone: tone, pulse: pulse, size: 6)
            } else if let icon {
                BentoSymbol(icon, size: .custom(14))
            }
            Text(title).bentoFont(.badge).lineLimit(1)
        }
        .foregroundStyle(tone.ink)
        .padding(.horizontal, BentoSpacing.s2)
        .padding(.vertical, 3)
        .frame(minHeight: 24)
        .background(tone.soft, in: Capsule())
        .accessibilityElement(children: .combine)
    }
}

/// Linear progress. With a `label` it is an accessible progress bar ("Subiendo 3 archivos", 42 %); without it,
/// decorative. `progress == nil` is indeterminate: a sliding segment, a gentle breathing with Reduce Motion.
public struct BentoProgressBar: View {
    let progress: Double?
    let label: LocalizedStringKey?
    let tone: BentoTone
    let height: CGFloat
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    public init(progress: Double?, label: LocalizedStringKey? = nil, tone: BentoTone = .accent, height: CGFloat = 6) {
        self.progress = progress
        self.label = label
        self.tone = tone
        self.height = height
    }

    public var body: some View {
        GeometryReader { proxy in
            let width = proxy.size.width
            ZStack(alignment: .leading) {
                Capsule().fill(BentoColor.sunken)
                if let progress {
                    Capsule()
                        .fill(tone.solid)
                        .frame(width: max(height, width * min(max(progress, 0), 1)))
                        .opacity(progress <= 0 ? 0 : 1)
                } else {
                    TimelineView(.animation) { timeline in
                        let phase = timeline.date.timeIntervalSinceReferenceDate
                            .truncatingRemainder(dividingBy: BentoDuration.bento) / BentoDuration.bento
                        if reduceMotion {
                            Capsule().fill(tone.solid).opacity(0.35 + 0.35 * sin(phase * .pi))
                        } else {
                            let segment = width * 0.32
                            Capsule()
                                .fill(tone.solid)
                                .frame(width: segment)
                                .offset(x: (width + segment) * phase - segment)
                                .frame(width: width, alignment: .leading)
                        }
                    }
                }
            }
            .clipShape(Capsule())
        }
        .frame(height: height)
        .bentoAnimation(.state, value: progress)
        .accessibilityElement()
        .accessibilityHidden(label == nil)
        .accessibilityLabel(label.map { Text($0) } ?? Text(verbatim: ""))
        .accessibilityValue(progress.map { Text($0.formatted(.percent.precision(.fractionLength(0)))) }
            ?? Text("En curso", bundle: .module))
        .accessibilityAddTraits(.updatesFrequently)
    }
}

/// Circular progress (avatar ring, upload card, button loading). Same accessibility rules as `BentoProgressBar`.
/// Without a `tint` it draws in the current foreground style.
public struct BentoProgressRing: View {
    let progress: Double?
    let size: CGFloat
    let lineWidth: CGFloat
    let tint: Color?
    let track: Color?
    let label: LocalizedStringKey?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    public init(progress: Double?, size: CGFloat = 24, lineWidth: CGFloat = 3, tint: Color? = nil,
                track: Color? = nil, label: LocalizedStringKey? = nil) {
        self.progress = progress
        self.size = size
        self.lineWidth = lineWidth
        self.tint = tint
        self.track = track
        self.label = label
    }

    public var body: some View {
        let style = StrokeStyle(lineWidth: lineWidth, lineCap: .round)
        ZStack {
            if let track { Circle().stroke(track, lineWidth: lineWidth) }
            if let progress {
                arc(Circle().trim(from: 0, to: min(max(progress, 0), 1)).stroke(style: style))
                    .rotationEffect(.degrees(-90))
            } else {
                TimelineView(.animation(paused: reduceMotion)) { timeline in
                    let turn = reduceMotion ? 0 : timeline.date.timeIntervalSinceReferenceDate
                        .truncatingRemainder(dividingBy: 1.1) / 1.1
                    arc(Circle().trim(from: 0, to: 0.25).stroke(style: style))
                        .rotationEffect(.degrees(turn * 360 - 90))
                }
            }
        }
        .padding(lineWidth / 2)
        .frame(width: size, height: size)
        .bentoAnimation(.state, value: progress)
        .accessibilityElement()
        .accessibilityHidden(label == nil)
        .accessibilityLabel(label.map { Text($0) } ?? Text(verbatim: ""))
        .accessibilityValue(progress.map { Text($0.formatted(.percent.precision(.fractionLength(0)))) }
            ?? Text("En curso", bundle: .module))
    }

    @ViewBuilder
    private func arc(_ shape: some View) -> some View {
        if let tint { shape.foregroundStyle(tint) } else { shape }
    }
}

/// Inline, non-blocking message (brand.md §11 `Callout`): banners for offline, paused backup, tips. VoiceOver reads it
/// as one element; pass `announce` when it must be spoken as soon as it appears.
public struct BentoCallout<Action: View>: View {
    let tone: BentoTone
    let title: LocalizedStringKey?
    let message: LocalizedStringKey?
    let icon: BentoIcon?
    let announce: String?
    let action: Action

    public init(
        tone: BentoTone = .neutral,
        title: LocalizedStringKey? = nil,
        message: LocalizedStringKey? = nil,
        icon: BentoIcon? = nil,
        announce: String? = nil,
        @ViewBuilder action: () -> Action
    ) {
        self.tone = tone
        self.title = title
        self.message = message
        self.icon = icon
        self.announce = announce
        self.action = action()
    }

    public var body: some View {
        let shape = BentoShape.card
        VStack(alignment: .leading, spacing: BentoSpacing.s3) {
            HStack(alignment: .top, spacing: BentoSpacing.s3) {
                BentoSymbol(icon ?? tone.icon)
                    .foregroundStyle(tone == .neutral ? BentoColor.inkMuted : tone.ink)
                    .padding(.top, 1)
                VStack(alignment: .leading, spacing: 2) {
                    if let title { Text(title).bentoFont(.bodyStrong).foregroundStyle(BentoColor.ink) }
                    if let message { Text(message).bentoFont(.body).foregroundStyle(BentoColor.inkMuted) }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .accessibilityElement(children: .combine)
            }
            action.padding(.leading, 32)
        }
        .padding(14)
        .background(tone == .neutral ? BentoColor.subtle : tone.soft, in: shape)
        .overlay { shape.strokeBorder(borderColor, lineWidth: 1) }
        .accessibilityElement(children: .contain)
        .onAppear {
            if let announce { AccessibilityNotification.Announcement(announce).post() }
        }
    }

    private var borderColor: Color {
        switch tone {
        case .neutral: BentoColor.line
        case .accent: BentoColor.accent.opacity(0.2)
        case .warning: BentoColor.warning.opacity(0.35)
        default: tone.solid.opacity(0.25)
        }
    }
}

public extension BentoCallout where Action == EmptyView {
    init(tone: BentoTone = .neutral, title: LocalizedStringKey? = nil, message: LocalizedStringKey? = nil,
         icon: BentoIcon? = nil, announce: String? = nil) {
        self.init(tone: tone, title: title, message: message, icon: icon, announce: announce) { EmptyView() }
    }
}

/// A calm card for one item that needs attention ("Hay una versión nueva"): tone tile, title, one sentence, exactly
/// one action and an optional dismiss.
public struct BentoAttentionCard: View {
    let title: LocalizedStringKey
    let message: LocalizedStringKey
    let actionTitle: LocalizedStringKey
    let tone: BentoTone
    let icon: BentoIcon?
    let onAction: () -> Void
    let onDismiss: (() -> Void)?

    public init(
        _ title: LocalizedStringKey,
        message: LocalizedStringKey,
        actionTitle: LocalizedStringKey,
        tone: BentoTone = .accent,
        icon: BentoIcon? = nil,
        onAction: @escaping () -> Void,
        onDismiss: (() -> Void)? = nil
    ) {
        self.title = title
        self.message = message
        self.actionTitle = actionTitle
        self.tone = tone
        self.icon = icon
        self.onAction = onAction
        self.onDismiss = onDismiss
    }

    public var body: some View {
        HStack(alignment: .top, spacing: 14) {
            BentoSymbol(icon ?? tone.icon)
                .foregroundStyle(tone.ink)
                .frame(width: 40, height: 40)
                .background(tone.soft, in: BentoShape.rounded(BentoRadius.md))
            VStack(alignment: .leading, spacing: BentoSpacing.s1) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(title).bentoFont(.bodyStrong).foregroundStyle(BentoColor.ink)
                    Text(message).bentoFont(.body).foregroundStyle(BentoColor.inkMuted)
                }
                .accessibilityElement(children: .combine)
                BentoButton(actionTitle, size: .small, action: onAction).padding(.top, BentoSpacing.s2)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if let onDismiss {
                BentoIconButton(.close, labelText: Text("Descartar", bundle: .module), dense: true, action: onDismiss)
                    .padding(.top, -6)
                    .padding(.trailing, -10)
            }
        }
        .padding(BentoSpacing.s4)
        .background(BentoColor.raised, in: BentoShape.card)
        .overlay { BentoShape.card.strokeBorder(BentoColor.line, lineWidth: 1) }
        .bentoShadow(.xs, in: BentoShape.card)
        .accessibilityElement(children: .contain)
    }
}

/// Empty compartment: dashed border, icon tile, title, one sentence and optional actions (brand.md §11). The tile
/// settles in when it first appears.
public struct BentoEmptyState<Actions: View>: View {
    let title: LocalizedStringKey
    let message: LocalizedStringKey
    let icon: BentoIcon?
    let compact: Bool
    let actions: Actions
    @State private var settled = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    public init(_ title: LocalizedStringKey, message: LocalizedStringKey, icon: BentoIcon? = nil,
                compact: Bool = false, @ViewBuilder actions: () -> Actions) {
        self.title = title
        self.message = message
        self.icon = icon
        self.compact = compact
        self.actions = actions()
    }

    public var body: some View {
        VStack(spacing: 0) {
            Group {
                if let icon {
                    BentoSymbol(icon).foregroundStyle(BentoColor.inkMuted)
                } else {
                    EmptyCompartments().stroke(BentoColor.inkMuted,
                                               style: StrokeStyle(lineWidth: 1.5, dash: [2.5, 2.5]))
                        .frame(width: 20, height: 20)
                }
            }
            .frame(width: 48, height: 48)
            .background(BentoColor.raised, in: BentoShape.card)
            .overlay { BentoShape.card.strokeBorder(BentoColor.line, lineWidth: 1) }
            .bentoShadow(.sm, in: BentoShape.card)
            .scaleEffect(settled || reduceMotion ? 1 : 0.82)
            .rotationEffect(.degrees(settled || reduceMotion ? 0 : -6))
            .accessibilityHidden(true)
            Text(title)
                .bentoFont(.sectionTitle)
                .foregroundStyle(BentoColor.ink)
                .multilineTextAlignment(.center)
                .padding(.top, BentoSpacing.s4)
                .accessibilityAddTraits(.isHeader)
            Text(message)
                .bentoFont(.body)
                .foregroundStyle(BentoColor.inkMuted)
                .multilineTextAlignment(.center)
                .padding(.top, 6)
            VStack(spacing: BentoSpacing.s2) { actions }
                .padding(.top, BentoSpacing.s5)
        }
        .frame(maxWidth: 384)
        .padding(.horizontal, BentoSpacing.s6)
        .padding(.vertical, compact ? BentoSpacing.s8 : BentoSpacing.s12)
        .frame(maxWidth: .infinity, minHeight: compact ? 176 : 288)
        .overlay {
            BentoShape.sheet.strokeBorder(BentoColor.lineStrong.opacity(0.8),
                                          style: StrokeStyle(lineWidth: 1, dash: [6, 4]))
        }
        .onAppear {
            withAnimation(BentoMotion.settle.animation(reduceMotion: reduceMotion).delay(0.05)) { settled = true }
        }
    }
}

public extension BentoEmptyState where Actions == EmptyView {
    init(_ title: LocalizedStringKey, message: LocalizedStringKey, icon: BentoIcon? = nil, compact: Bool = false) {
        self.init(title, message: message, icon: icon, compact: compact) { EmptyView() }
    }
}

/// The three dashed compartments of an empty box, on a 24 pt grid.
struct EmptyCompartments: Shape {
    func path(in rect: CGRect) -> Path {
        let unit = rect.width / 24
        var path = Path()
        for cell in [CGRect(x: 3, y: 4, width: 7, height: 16), CGRect(x: 12, y: 4, width: 9, height: 7),
                     CGRect(x: 12, y: 13, width: 9, height: 7)] {
            let scaled = CGRect(x: cell.minX * unit, y: cell.minY * unit, width: cell.width * unit,
                                height: cell.height * unit)
            path.addRoundedRect(in: scaled, cornerSize: CGSize(width: 2.5 * unit, height: 2.5 * unit))
        }
        return path
    }
}

/// Loading a screen with nothing cached: `BentoLoader` and a label.
public struct BentoLoadingState: View {
    let label: LocalizedStringKey?

    public init(_ label: LocalizedStringKey? = nil) {
        self.label = label
    }

    public var body: some View {
        VStack(spacing: BentoSpacing.s3) {
            BentoLoader(size: 32)
            Group {
                if let label { Text(label) } else { Text("Cargando…", bundle: .module) }
            }
            .bentoFont(.label)
            .foregroundStyle(BentoColor.inkMuted)
        }
        .frame(maxWidth: .infinity, minHeight: 160)
        .padding(.vertical, BentoSpacing.s8)
        .accessibilityElement(children: .combine)
    }
}

/// An error as a `danger` message with an explicit retry. Announced when it appears.
public struct BentoErrorState: View {
    let message: LocalizedStringKey
    let title: LocalizedStringKey?
    let announcement: String?
    let onRetry: (() -> Void)?

    /// `announcement` is the already localized text VoiceOver speaks when the error appears.
    public init(_ message: LocalizedStringKey, title: LocalizedStringKey? = nil, announcement: String? = nil,
                onRetry: (() -> Void)? = nil) {
        self.message = message
        self.title = title
        self.announcement = announcement
        self.onRetry = onRetry
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(alignment: .top, spacing: BentoSpacing.s3) {
                BentoSymbol(.warning).foregroundStyle(BentoColor.dangerInk)
                VStack(alignment: .leading, spacing: 2) {
                    Group {
                        if let title { Text(title) } else { Text("No se pudo completar la acción", bundle: .module) }
                    }
                    .bentoFont(.bodyStrong)
                    .foregroundStyle(BentoColor.ink)
                    .accessibilityAddTraits(.isHeader)
                    Text(message).bentoFont(.body).foregroundStyle(BentoColor.inkMuted)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            if let onRetry {
                Button(action: onRetry) {
                    HStack(spacing: BentoSpacing.s2) {
                        BentoSymbol(.retry, size: .custom(18))
                        Text("Reintentar", bundle: .module).bentoFont(.labelStrong)
                    }
                }
                .buttonStyle(BentoButtonStyle(size: .small))
                .padding(.leading, 32)
            }
        }
        .padding(BentoSpacing.s4)
        .background(BentoColor.dangerSoft, in: BentoShape.card)
        .overlay { BentoShape.card.strokeBorder(BentoColor.danger.opacity(0.25), lineWidth: 1) }
        .onAppear {
            if let announcement { AccessibilityNotification.Announcement(announcement).post() }
        }
    }
}

#Preview("Feedback") {
    ScrollView {
        VStack(alignment: .leading, spacing: 16) {
            HStack {
                BentoBadge("Subiendo", tone: .accent, dot: true, pulse: true)
                BentoBadge("Guardado", tone: .success, icon: .check)
                BentoBadge("Pendiente", tone: .warning)
                BentoBadge("Falló", tone: .danger)
            }
            BentoProgressBar(progress: 0.42, label: "Subiendo 3 archivos")
            BentoProgressBar(progress: nil)
            HStack(spacing: 16) {
                BentoProgressRing(progress: 0.66, tint: BentoColor.accent, track: BentoColor.accentSoft)
                BentoProgressRing(progress: nil, tint: BentoColor.accent)
                BentoStatusDot(tone: .success, pulse: true)
            }
            BentoCallout(tone: .warning, title: "Sin conexión", message: "Se reanudará solo.")
            BentoCallout(tone: .accent, title: "Respalda este teléfono", message: "Tus fotos viajan cifradas.") {
                BentoTextAction("Empezar") {}
            }
            BentoAttentionCard("Hay una versión nueva", message: "Instálala cuando quieras.",
                               actionTitle: "Actualizar", icon: .download, onAction: {}, onDismiss: {})
            BentoEmptyState("Esta carpeta está vacía", message: "Sube archivos o crea una carpeta con «Nuevo».") {
                BentoButton("Subir archivos", icon: .upload, variant: .primary) {}
            }
            BentoLoadingState()
            BentoErrorState("No pudimos abrir este álbum.", onRetry: {})
        }
        .padding(BentoSpacing.s4)
    }
    .background(BentoColor.surface)
}
