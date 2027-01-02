import SwiftUI

/// Global status shown as the avatar ring (product/android.md §7).
public enum BentoAvatarStatus: Sendable, CaseIterable {
    /// Everything synced: no ring.
    case idle
    /// Syncing or uploading: an accent arc (determinate with `progress`).
    case syncing
    /// Something needs attention: a warning dot.
    case attention
    /// Offline: dimmed with a cloud-off badge.
    case offline
    /// Backup paused: a pause badge.
    case paused
}

/// Up to two initials from a display name ("Ana María" → "AM").
public func bentoInitials(_ name: String) -> String {
    let words = name.split(whereSeparator: { $0.isWhitespace || $0 == "-" || $0 == "_" })
    let letters = words.prefix(2).compactMap { $0.first.map { String($0) } }
    return letters.joined().uppercased()
}

/// Account avatar with the global status ring. With an `action` it is a button; VoiceOver reads the name and the
/// status ("Cuenta y actividad de Ana. Todo al día").
public struct BentoAvatar: View {
    let name: String
    let status: BentoAvatarStatus
    let progress: Double?
    let image: Image?
    let size: CGFloat
    let action: (() -> Void)?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    public init(name: String, status: BentoAvatarStatus = .idle, progress: Double? = nil, image: Image? = nil,
                size: CGFloat = 36, action: (() -> Void)? = nil) {
        self.name = name
        self.status = status
        self.progress = progress
        self.image = image
        self.size = size
        self.action = action
    }

    public var body: some View {
        if let action {
            Button(action: action) { avatar }
                .buttonStyle(BentoPressStyle(scale: 0.94))
                .accessibilityElement()
                .accessibilityLabel(accessibilityText)
                .accessibilityAddTraits(.isButton)
        } else {
            avatar
                .accessibilityElement()
                .accessibilityLabel(accessibilityText)
        }
    }

    private var avatar: some View {
        let ring = size + 10
        return ZStack {
            if status == .syncing {
                Circle().stroke(BentoColor.accentSoft, lineWidth: 2.5).frame(width: ring - 2.5, height: ring - 2.5)
                BentoProgressRing(progress: progress, size: ring, lineWidth: 2.5, tint: BentoColor.accent)
                    .transition(.opacity)
            }
            face
                .frame(width: size, height: size)
                .clipShape(Circle())
                .opacity(status == .offline ? 0.5 : 1)
            badge
                .offset(x: size * 0.36, y: size * 0.36)
        }
        .frame(width: max(BentoSize.touchTarget, ring), height: max(BentoSize.touchTarget, ring))
        .contentShape(Circle())
        .bentoAnimation(.state, value: status)
    }

    @ViewBuilder
    private var face: some View {
        if let image {
            image.resizable().scaledToFill()
        } else {
            // Initials are decorative (VoiceOver reads the name), so they scale with the circle, not the text size.
            Text(verbatim: bentoInitials(name))
                .font(BentoFont.fixed(.labelStrong, pointSize: size * 0.38))
                .minimumScaleFactor(0.5)
                .foregroundStyle(BentoColor.accentInk)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(BentoColor.accentSoft)
                .dynamicTypeSize(.large)
        }
    }

    @ViewBuilder
    private var badge: some View {
        switch status {
        case .attention:
            Circle().fill(BentoColor.warning).frame(width: 10, height: 10)
                .padding(2)
                .background(BentoColor.raised, in: Circle())
                .transition(.scale.combined(with: .opacity))
        case .offline, .paused:
            Image(bento: status == .offline ? .cloudOff : .pause)
                .font(.system(size: status == .offline ? 9 : 8, weight: .bold))
                .foregroundStyle(BentoColor.inkMuted)
                .frame(width: 18, height: 18)
                .background(BentoColor.raised, in: Circle())
                .overlay { Circle().strokeBorder(BentoColor.line, lineWidth: 1) }
                .transition(.scale.combined(with: .opacity))
        case .idle, .syncing:
            EmptyView()
        }
    }

    private var statusText: Text {
        switch status {
        case .idle: Text("Todo al día", bundle: .module)
        case .syncing:
            if let progress {
                Text("Sincronizando, \(progress.formatted(.percent.precision(.fractionLength(0))))", bundle: .module)
            } else {
                Text("Sincronizando", bundle: .module)
            }
        case .attention: Text("Algo necesita tu atención", bundle: .module)
        case .offline: Text("Sin conexión", bundle: .module)
        case .paused: Text("Respaldo en pausa", bundle: .module)
        }
    }

    private var accessibilityText: Text {
        Text("Cuenta y actividad de \(name). \(statusText)", bundle: .module)
    }
}

#Preview("Avatar") {
    HStack(spacing: 8) {
        ForEach(BentoAvatarStatus.allCases, id: \.self) { status in
            BentoAvatar(name: "Ana María", status: status, progress: status == .syncing ? 0.4 : nil) {}
        }
    }
    .padding()
    .background(BentoColor.tray)
}
