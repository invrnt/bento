@preconcurrency import AVFoundation
import BentoDesign
import SwiftUI
import UIKit

/// Camera access for the in-app scanner (product/android.md §6): asked only when the scanner opens, with one sentence
/// of why; a denial leaves the code field below, with a way to the system settings. Needs `NSCameraUsageDescription`.
enum ScannerCameraAccess: Equatable {
    case unknown, granted, denied, unavailable

    static var current: ScannerCameraAccess {
        guard AVCaptureDevice.default(for: .video) != nil else { return .unavailable }
        switch AVCaptureDevice.authorizationStatus(for: .video) {
        case .authorized: return .granted
        case .notDetermined: return .unknown
        default: return .denied
        }
    }
}

/// The square scanner with Bento's compartment frame. Each new payload that `accept` takes plays the confirm haptic
/// once and reaches `onCode`; rejected ones play the reject haptic once each and show `rejectedMessage`.
struct QRScannerPanel: View {
    let hint: LocalizedStringKey
    var rejectedMessage: LocalizedStringKey?
    let accept: (String) -> Bool
    let onCode: (String) -> Void

    @State private var access = ScannerCameraAccess.current
    @State private var lastRejected: String?
    @State private var handled = false
    @Environment(\.scenePhase) private var scenePhase

    var body: some View {
        ZStack {
            switch access {
            case .granted:
                CameraPreview(isRunning: scenePhase == .active && !handled) { payload in found(payload) }
                ScannerFrame(success: handled)
                VStack {
                    Spacer()
                    Group {
                        if lastRejected != nil, let rejectedMessage { Text(rejectedMessage) } else { Text(hint) }
                    }
                    .bentoFont(.labelStrong)
                    .multilineTextAlignment(.center)
                    .foregroundStyle(.white)
                    .padding(.horizontal, 14)
                    .padding(.vertical, 8)
                    .background(.black.opacity(0.45), in: Capsule())
                    .padding(BentoSpacing.s4)
                    .accessibilityAddTraits(.updatesFrequently)
                    .id(lastRejected)
                    .transition(.opacity)
                }
            case .unknown:
                rationale(symbol: "qrcode.viewfinder",
                          text: "Bento usa la cámara solo para leer el código QR. No guarda imágenes.",
                          action: "Permitir cámara", primary: true) {
                    Task {
                        let granted = await AVCaptureDevice.requestAccess(for: .video)
                        withBentoAnimation(.layer) { access = granted ? .granted : .denied }
                    }
                }
            case .denied:
                rationale(symbol: "video.slash",
                          text: "Sin acceso a la cámara. Puedes escribir el código o permitir la cámara en Ajustes.",
                          action: "Abrir Ajustes", primary: false, perform: trustOpenAppSettings)
            case .unavailable:
                rationale(symbol: "video.slash", text: "Este dispositivo no tiene cámara. Escribe el código.",
                          action: nil, primary: false) {}
            }
        }
        .frame(maxWidth: 480)
        .aspectRatio(1, contentMode: .fit)
        .background(BentoColor.media)
        .clipShape(BentoShape.hero)
        .animation(BentoMotion.state.current, value: lastRejected)
        .onChange(of: scenePhase) { _, phase in
            // Back from Ajustes with the permission granted turns the camera on.
            if phase == .active { access = ScannerCameraAccess.current }
        }
    }

    private func found(_ payload: String) {
        guard !handled else { return }
        if accept(payload) {
            handled = true
            BentoHaptics.perform(.confirm)
            onCode(payload)
        } else if payload != lastRejected {
            lastRejected = payload
            BentoHaptics.perform(.reject)
        }
    }

    private func rationale(symbol: String, text: LocalizedStringKey, action: LocalizedStringKey?, primary: Bool,
                           perform: @escaping () -> Void) -> some View {
        VStack(spacing: BentoSpacing.s4) {
            Image(systemName: symbol)
                .font(.system(size: 28, weight: .medium))
                .foregroundStyle(BentoColor.inkMuted)
                .accessibilityHidden(true)
            Text(text)
                .bentoFont(.body)
                .multilineTextAlignment(.center)
                .foregroundStyle(BentoColor.ink)
            if let action {
                BentoButton(action, variant: primary ? .primary : .secondary, action: perform)
            }
        }
        .padding(BentoSpacing.s6)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(BentoColor.subtle)
    }
}

/// Four rounded corner marks of the compartment the code should sit in, with a slow scan line while it looks and a
/// settle to the success color once a code is read.
private struct ScannerFrame: View {
    let success: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        GeometryReader { proxy in
            let side = min(proxy.size.width, proxy.size.height) - 96
            ZStack {
                Corners()
                    .stroke(success ? BentoColor.success : .white.opacity(0.92),
                            style: StrokeStyle(lineWidth: 4, lineCap: .round, lineJoin: .round))
                    .frame(width: side, height: side)
                    .scaleEffect(success && !reduceMotion ? 0.94 : 1)
                if !success && !reduceMotion {
                    TimelineView(.animation) { timeline in
                        let phase = timeline.date.timeIntervalSinceReferenceDate.truncatingRemainder(dividingBy: 2.4)
                            / 2.4
                        let y = (sin(phase * 2 * .pi) * 0.5) * (side - 24)
                        LinearGradient(colors: [.clear, .white.opacity(0.55), .clear], startPoint: .leading,
                                       endPoint: .trailing)
                            .frame(width: side - 24, height: 2)
                            .offset(y: y)
                    }
                }
                if success {
                    Image(systemName: "checkmark.circle.fill")
                        .font(.system(size: 44, weight: .semibold))
                        .foregroundStyle(.white, BentoColor.success)
                        .transition(.scale(scale: 0.5).combined(with: .opacity))
                }
            }
            .frame(width: proxy.size.width, height: proxy.size.height)
            .animation(BentoMotion.settle.animation(reduceMotion: reduceMotion), value: success)
        }
        .accessibilityElement()
        .accessibilityLabel(Text("Visor de la cámara"))
        .accessibilityAddTraits(.isImage)
    }

    private struct Corners: Shape {
        func path(in rect: CGRect) -> Path {
            let arm = rect.width * 0.22
            let radius: CGFloat = 18
            var path = Path()
            let corners: [(CGPoint, CGFloat, CGFloat)] = [
                (CGPoint(x: rect.minX, y: rect.minY), 1, 1), (CGPoint(x: rect.maxX, y: rect.minY), -1, 1),
                (CGPoint(x: rect.minX, y: rect.maxY), 1, -1), (CGPoint(x: rect.maxX, y: rect.maxY), -1, -1),
            ]
            for (origin, dx, dy) in corners {
                path.move(to: CGPoint(x: origin.x, y: origin.y + dy * arm))
                path.addLine(to: CGPoint(x: origin.x, y: origin.y + dy * radius))
                path.addQuadCurve(to: CGPoint(x: origin.x + dx * radius, y: origin.y), control: origin)
                path.addLine(to: CGPoint(x: origin.x + dx * arm, y: origin.y))
            }
            return path
        }
    }
}

/// The back camera with a QR metadata output (AVFoundation, on-device). Payloads arrive on the main actor.
private struct CameraPreview: UIViewRepresentable {
    let isRunning: Bool
    let onPayload: @MainActor (String) -> Void

    func makeCoordinator() -> QRCameraController { QRCameraController() }

    func makeUIView(context: Context) -> PreviewView {
        let view = PreviewView()
        view.previewLayer.session = context.coordinator.session
        view.previewLayer.videoGravity = .resizeAspectFill
        context.coordinator.onPayload = onPayload
        context.coordinator.configure()
        return view
    }

    func updateUIView(_ view: PreviewView, context: Context) {
        context.coordinator.onPayload = onPayload
        context.coordinator.setRunning(isRunning)
    }

    static func dismantleUIView(_ view: PreviewView, coordinator: QRCameraController) {
        coordinator.setRunning(false)
    }

    final class PreviewView: UIView {
        override class var layerClass: AnyClass { AVCaptureVideoPreviewLayer.self }
        var previewLayer: AVCaptureVideoPreviewLayer {
            // The layer class above makes this cast always succeed.
            layer as! AVCaptureVideoPreviewLayer // swiftlint:disable:this force_cast
        }
    }
}

/// Owns the capture session; it is configured, started and stopped on its own serial queue (never the main thread).
final class QRCameraController: NSObject, AVCaptureMetadataOutputObjectsDelegate, @unchecked Sendable {
    let session = AVCaptureSession()
    private let queue = DispatchQueue(label: "dev.bento.qr-scanner")
    private var configured = false
    private var wantsRunning = false
    @MainActor var onPayload: (@MainActor (String) -> Void)?

    @MainActor
    func configure() {
        queue.async { [self] in
            guard !configured else { return }
            configured = true
            session.beginConfiguration()
            session.sessionPreset = .hd1280x720
            if let device = AVCaptureDevice.default(.builtInWideAngleCamera, for: .video, position: .back)
                ?? AVCaptureDevice.default(for: .video),
               let input = try? AVCaptureDeviceInput(device: device), session.canAddInput(input) {
                session.addInput(input)
                let output = AVCaptureMetadataOutput()
                if session.canAddOutput(output) {
                    session.addOutput(output)
                    output.setMetadataObjectsDelegate(self, queue: .main)
                    if output.availableMetadataObjectTypes.contains(.qr) { output.metadataObjectTypes = [.qr] }
                }
            }
            session.commitConfiguration()
            if wantsRunning, !session.isRunning { session.startRunning() }
        }
    }

    @MainActor
    func setRunning(_ running: Bool) {
        queue.async { [self] in
            wantsRunning = running
            guard configured else { return }
            if running, !session.isRunning {
                session.startRunning()
            } else if !running, session.isRunning {
                session.stopRunning()
            }
        }
    }

    nonisolated func metadataOutput(_ output: AVCaptureMetadataOutput, didOutput metadataObjects: [AVMetadataObject],
                                    from connection: AVCaptureConnection) {
        let payloads = metadataObjects.compactMap { ($0 as? AVMetadataMachineReadableCodeObject)?.stringValue }
        guard let payload = payloads.first else { return }
        // The delegate queue is the main queue.
        MainActor.assumeIsolated { onPayload?(payload) }
    }
}
