import SwiftUI
import UIKit

/// The only haptic moments in Bento (design-system/android.md §7). No haptics on scroll or routine taps. Both paths
/// below go through the system, which honors the person's System Haptics setting.
public enum BentoHaptic: Sendable, Equatable {
    /// Entering selection mode.
    case longPress
    /// Grid density steps, segmented control changes and fast-scroller year ticks.
    case segmentTick
    /// Successful pairing or QR detection.
    case confirm
    /// Invalid code.
    case reject

    /// The SwiftUI feedback for `.sensoryFeedback`.
    public var feedback: SensoryFeedback {
        switch self {
        case .longPress: .impact(weight: .medium)
        case .segmentTick: .selection
        case .confirm: .success
        case .reject: .error
        }
    }
}

/// Imperative haptics for code that is not driven by a state change (gesture callbacks, async results).
@MainActor
public enum BentoHaptics {
    public static func perform(_ haptic: BentoHaptic) {
        switch haptic {
        case .longPress: UIImpactFeedbackGenerator(style: .medium).impactOccurred()
        case .segmentTick: UISelectionFeedbackGenerator().selectionChanged()
        case .confirm: UINotificationFeedbackGenerator().notificationOccurred(.success)
        case .reject: UINotificationFeedbackGenerator().notificationOccurred(.error)
        }
    }
}

public extension View {
    /// Plays `haptic` whenever `trigger` changes.
    func bentoHaptic<Trigger: Equatable>(_ haptic: BentoHaptic, trigger: Trigger) -> some View {
        sensoryFeedback(haptic.feedback, trigger: trigger)
    }
}
