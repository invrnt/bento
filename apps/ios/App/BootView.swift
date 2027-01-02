import BentoDesign
import BentoEngine
import SwiftUI

/// First screen while the engine starts: the mark on lacquer, then the engine's state. `RootView` swaps it for the
/// app shell once the engine is ready; it stays when the engine cannot start.
struct BootView: View {
    let model: AppModel
    @State private var appeared = false

    var body: some View {
        ZStack {
            BentoColor.lacquer.ignoresSafeArea()
            VStack(spacing: 28) {
                Spacer()
                BrandMark(size: 88, label: "Bento")
                    .onLacquer()
                    .scaleEffect(appeared ? 1 : 0.86)
                    .opacity(appeared ? 1 : 0)
                VStack(spacing: 8) {
                    Text("Bento")
                        .font(BentoFont.fixed(.pageTitle, pointSize: 34))
                        .tracking(-1)
                        .foregroundStyle(BentoColor.onLacquer)
                    Text("Tus fotos y archivos, cifrados en tu Telegram.")
                        .bentoFont(.body)
                        .multilineTextAlignment(.center)
                        .foregroundStyle(BentoColor.onLacquerMuted)
                }
                .opacity(appeared ? 1 : 0)
                .offset(y: appeared ? 0 : 8)
                Spacer()
                status
                    .frame(minHeight: 64)
                    .padding(.bottom, 32)
                    .animation(.smooth(duration: 0.35), value: stateKey)
            }
            .padding(.horizontal, 32)
        }
        .onAppear {
            withAnimation(.spring(response: 0.6, dampingFraction: 0.82)) { appeared = true }
        }
    }

    private var stateKey: String {
        switch model.engine?.state {
        case .ready: "ready"
        case .degraded: "degraded"
        case .starting: "starting"
        default: "stopped"
        }
    }

    @ViewBuilder
    private var status: some View {
        switch model.engine?.state {
        case .ready(let endpoint):
            VStack(spacing: 6) {
                Label("Motor listo", systemImage: "checkmark.circle.fill")
                    .bentoFont(.bodyStrong)
                    .foregroundStyle(BentoColor.onLacquer)
                if let milliseconds = model.engine?.lastStartMilliseconds {
                    Text("Arrancó en \(Int(milliseconds)) ms · puerto \(endpoint.port)")
                        .bentoFont(.numeric)
                        .foregroundStyle(BentoColor.onLacquerMuted)
                }
                if let health = model.health {
                    Text("Almacenamiento: \(health.storageBackend)")
                        .bentoFont(.metadata)
                        .foregroundStyle(BentoColor.onLacquerMuted)
                }
            }
            .transition(.opacity.combined(with: .scale(scale: 0.96)))
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("engine-ready")
        case .degraded(let reason):
            VStack(spacing: 6) {
                Label("El motor no pudo arrancar", systemImage: "exclamationmark.triangle.fill")
                    .bentoFont(.bodyStrong)
                    .foregroundStyle(BentoColor.shu)
                Text(verbatim: describe(reason))
                    .bentoFont(.mono)
                    .foregroundStyle(BentoColor.onLacquerMuted)
                    .multilineTextAlignment(.center)
            }
            .transition(.opacity)
            .accessibilityIdentifier("engine-degraded")
        default:
            VStack(spacing: 10) {
                BentoLoader(size: 28, tint: BentoColor.onLacquerMuted)
                Text("Preparando el motor…")
                    .bentoFont(.metadata)
                    .foregroundStyle(BentoColor.onLacquerMuted)
            }
            .transition(.opacity)
        }
    }

    private func describe(_ reason: EngineDegradedReason) -> String {
        switch reason {
        case .keyLost: "key_lost"
        case .failed(let text): text
        }
    }
}
