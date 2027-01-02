import Observation
import SwiftUI
import UIKit

public enum BentoSnackbarTone: Sendable {
    case neutral, success, danger
}

/// Queue of snackbars, one at a time (product/android.md §1.5). Undo messages stay 6 s, others 4 s; both are
/// stretched while VoiceOver runs. Messages are already localized strings because VoiceOver announces them.
@MainActor
@Observable
public final class BentoSnackbarCenter {
    public struct Message: Identifiable, Equatable {
        public let id: UUID
        public let text: String
        public let actionTitle: String?
        public let tone: BentoSnackbarTone
        public let duration: Duration
    }

    public private(set) var current: Message?
    @ObservationIgnored private var queue: [Message] = []
    @ObservationIgnored private var actions: [UUID: @MainActor () -> Void] = [:]
    @ObservationIgnored private var timer: Task<Void, Never>?

    public static let undoDuration: Duration = .seconds(6)
    public static let defaultDuration: Duration = .seconds(4)

    public init() {}

    /// Shows `text` (after the current message, if any). `onAction` runs when the person taps `actionTitle`.
    public func show(
        _ text: String,
        actionTitle: String? = nil,
        tone: BentoSnackbarTone = .neutral,
        duration: Duration? = nil,
        onAction: (@MainActor () -> Void)? = nil
    ) {
        let message = Message(
            id: UUID(), text: text, actionTitle: actionTitle, tone: tone,
            duration: duration ?? (actionTitle == nil ? Self.defaultDuration : Self.undoDuration)
        )
        if let onAction { actions[message.id] = onAction }
        queue.append(message)
        if current == nil { advance() }
    }

    /// "Se movió a la Papelera · Deshacer".
    public func showUndo(_ text: String, undoTitle: String? = nil, onUndo: @escaping @MainActor () -> Void) {
        show(text, actionTitle: undoTitle ?? String(localized: "Deshacer", bundle: .module), onAction: onUndo)
    }

    public func dismiss() {
        guard let current else { return }
        actions[current.id] = nil
        finish()
    }

    func performAction() {
        guard let current else { return }
        let action = actions.removeValue(forKey: current.id)
        finish()
        action?()
    }

    private func finish() {
        timer?.cancel()
        timer = nil
        withBentoAnimation(.layer) { current = nil }
        // Let the outgoing message leave before the next one slides in.
        if !queue.isEmpty {
            timer = Task { [weak self] in
                try? await Task.sleep(for: .milliseconds(280))
                guard !Task.isCancelled else { return }
                self?.advance()
            }
        }
    }

    private func advance() {
        guard !queue.isEmpty else { return }
        let next = queue.removeFirst()
        withBentoAnimation(.settle) { current = next }
        AccessibilityNotification.Announcement(next.text).post()
        let duration = UIAccessibility.isVoiceOverRunning ? next.duration * 2.5 : next.duration
        let id = next.id
        timer = Task { [weak self] in
            try? await Task.sleep(for: duration)
            guard !Task.isCancelled, let self, self.current?.id == id else { return }
            self.dismiss()
        }
    }
}

/// One snackbar: message, optional accent action and a dismiss button; swipe down to dismiss.
struct BentoSnackbar: View {
    let message: BentoSnackbarCenter.Message
    let onAction: () -> Void
    let onDismiss: () -> Void
    @State private var drag: CGFloat = 0
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        HStack(spacing: BentoSpacing.s3) {
            if let icon {
                BentoSymbol(icon.0).foregroundStyle(icon.1)
            }
            Text(verbatim: message.text)
                .bentoFont(.body)
                .foregroundStyle(BentoColor.ink)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.vertical, 14)
            if let title = message.actionTitle {
                Button(action: onAction) {
                    Text(verbatim: title)
                        .bentoFont(.labelStrong)
                        .foregroundStyle(BentoColor.accentInk)
                        .padding(.horizontal, BentoSpacing.s3)
                        .frame(minHeight: BentoSize.touchTarget)
                        .contentShape(Rectangle())
                }
                .buttonStyle(BentoPressStyle())
            }
            BentoIconButton(.close, labelText: Text("Descartar", bundle: .module), dense: true, action: onDismiss)
        }
        .padding(.leading, BentoSpacing.s4)
        .padding(.trailing, BentoSpacing.s1)
        .frame(maxWidth: 560, minHeight: 56)
        .background(BentoColor.raised, in: BentoShape.card)
        .overlay { BentoShape.card.strokeBorder(BentoColor.line, lineWidth: 1) }
        .bentoShadow(.lg, in: BentoShape.card)
        .offset(y: max(0, drag))
        .gesture(
            DragGesture(minimumDistance: 8)
                .onChanged { value in drag = value.translation.height }
                .onEnded { value in
                    if value.translation.height > 40 || value.predictedEndTranslation.height > 120 {
                        onDismiss()
                    } else {
                        withAnimation(BentoMotion.follow.animation(reduceMotion: reduceMotion)) { drag = 0 }
                    }
                }
        )
        .accessibilityElement(children: .contain)
        .accessibilityAction(.escape, onDismiss)
    }

    private var icon: (BentoIcon, Color)? {
        switch message.tone {
        case .neutral: nil
        case .success: (.checkCircle, BentoColor.successInk)
        case .danger: (.error, BentoColor.dangerInk)
        }
    }
}

struct BentoSnackbarHostModifier: ViewModifier {
    let center: BentoSnackbarCenter
    let bottomPadding: CGFloat
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        content.overlay(alignment: .bottom) {
            ZStack {
                if let message = center.current {
                    BentoSnackbar(message: message, onAction: { center.performAction() },
                                  onDismiss: { center.dismiss() })
                        .id(message.id)
                        .transition(.bentoSlideUp(reduceMotion: reduceMotion))
                }
            }
            .padding(.horizontal, BentoSpacing.s4)
            .padding(.bottom, bottomPadding + BentoSpacing.s3)
        }
    }
}

public extension View {
    /// Shows `center`'s snackbars above the bottom edge (pass the tab bar's height as `bottomPadding`) and puts the
    /// center in the environment for `@Environment(BentoSnackbarCenter.self)`.
    func bentoSnackbarHost(_ center: BentoSnackbarCenter, bottomPadding: CGFloat = 0) -> some View {
        modifier(BentoSnackbarHostModifier(center: center, bottomPadding: bottomPadding))
            .environment(center)
    }
}

#Preview("Snackbar") {
    SnackbarPreview()
}

private struct SnackbarPreview: View {
    @State private var center = BentoSnackbarCenter()

    var body: some View {
        VStack(spacing: 12) {
            BentoButton("Mover a la Papelera", variant: .primary) {
                center.showUndo("Se movió a la Papelera") {}
            }
            BentoButton("Guardar") { center.show("Se guardó en el teléfono", tone: .success) }
            BentoButton("Fallar") { center.show("No se pudo subir el archivo", tone: .danger) }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(BentoColor.surface)
        .bentoSnackbarHost(center)
    }
}
