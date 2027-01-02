import BentoDesign
import SwiftUI
import UIKit
import UniformTypeIdentifiers

/// iOS has no `FLAG_SECURE`: codes, the recovery kit and the 2FA password are covered instead whenever the app is not
/// active (so the app switcher snapshot shows the mark, not the code) and while the screen is recorded or mirrored
/// (product/android.md §10, SEC-08).
private struct SensitiveModifier: ViewModifier {
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.isSceneCaptured) private var isCaptured

    func body(content: Content) -> some View {
        content.overlay {
            if scenePhase != .active || isCaptured {
                ZStack {
                    BentoColor.lacquer.ignoresSafeArea()
                    VStack(spacing: BentoSpacing.s4) {
                        BrandMark(size: 56).onLacquer()
                        if isCaptured {
                            Text("Bento oculta este código mientras se graba o se comparte la pantalla.")
                                .bentoFont(.body)
                                .multilineTextAlignment(.center)
                                .foregroundStyle(BentoColor.onLacquerMuted)
                                .padding(.horizontal, BentoSpacing.s8)
                        }
                    }
                }
                .transition(.opacity)
            }
        }
        .animation(.easeOut(duration: BentoDuration.fast), value: scenePhase != .active || isCaptured)
    }
}

extension View {
    /// Hides this screen from app switcher snapshots and screen recordings.
    func bentoSensitive(_ enabled: Bool = true) -> some View {
        Group {
            if enabled { modifier(SensitiveModifier()) } else { self }
        }
    }
}

/// Clipboard writes of codes (product/android.md §10): this device only (no Universal Clipboard) and gone after
/// 60 seconds.
@MainActor
enum TrustClipboard {
    static let clearAfter: TimeInterval = 60

    static func copy(_ text: String) -> Bool {
        UIPasteboard.general.setItems(
            [[UTType.utf8PlainText.identifier: text]],
            options: [.localOnly: true, .expirationDate: Date().addingTimeInterval(clearAfter)]
        )
        return UIPasteboard.general.hasStrings
    }

    /// Whether there is text to paste, without reading it (reading would show the system paste prompt).
    static var hasText: Bool { UIPasteboard.general.hasStrings }
}

/// The system Paste button (no permission prompt) shown as a Bento chip. `onPaste` gets the first pasted string.
struct CodePasteButton: View {
    let onPaste: (String) -> Void

    var body: some View {
        PasteButton(payloadType: String.self) { strings in
            if let first = strings.first { onPaste(first) }
        }
        .buttonBorderShape(.capsule)
        .labelStyle(.titleAndIcon)
        .tint(BentoColor.accentSoft)
        .foregroundStyle(BentoColor.accentInk)
        .controlSize(.regular)
        .accessibilityIdentifier("code-paste")
    }
}
