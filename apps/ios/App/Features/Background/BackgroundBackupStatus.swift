import BentoAPI
import BentoEngine
import Foundation

/// What the system progress UI of a continued backup says (iOS 26 `BGContinuedProcessingTask`), from the same HTTP
/// status the Fotos banner polls (`BackupLiveProgress`) and in Android's transfer notification copy
/// (`NotificationContent.transfer`).
@MainActor
final class BackgroundBackupStatus {
    private let api: BentoEndpoints
    private var eta = BackgroundEtaEstimator()

    init(api: BentoEndpoints) {
        self.api = api
    }

    /// Nil while the engine does not answer (the system UI keeps what it showed).
    func status() async -> BackgroundTransferStatus? {
        guard let sources = try? await api.listBackupSources().items else { return nil }
        async let status: BackupStatusResponse? = try? await api.backupStatus()
        async let policy: BackupPolicyResponse? = try? await api.getBackupPolicy()
        async let activity: JSONValue? = try? await api.getActivity(space: nil)
        let progress = BackupLiveProgress.from(sources: sources, status: await status, policy: await policy,
                                               activity: await activity)
        let now = Date()
        if progress.bytesTotal > 0 { eta.record(now, bytesDone: progress.bytesDone) } else { eta.reset() }
        let remainingBytes = max(0, progress.bytesTotal - progress.bytesDone)
        let seconds = progress.bytesTotal > 0 ? eta.seconds(remainingBytes: remainingBytes, now: now) : nil
        return BackgroundBackupText.status(progress, etaSeconds: seconds)
    }
}

/// The strings and the "work left" of a continued backup (pure; Android's `NotificationContent.transfer`).
enum BackgroundBackupText {
    static var title: String { String(localized: "Respaldando fotos") }
    static var preparing: String { String(localized: "Preparando…") }

    static func status(_ progress: BackupLiveProgress, etaSeconds: TimeInterval?) -> BackgroundTransferStatus {
        let finished = !progress.active
        let bytes = progress.bytesTotal > 0
        return BackgroundTransferStatus(
            title: title,
            subtitle: subtitle(progress, etaSeconds: etaSeconds),
            remaining: bytes ? Double(max(0, progress.bytesTotal - progress.bytesDone))
                : Double(progress.totalPending),
            unit: bytes ? .bytes : .files,
            finished: finished
        )
    }

    static func subtitle(_ progress: BackupLiveProgress, etaSeconds: TimeInterval?) -> String {
        if progress.paused || progress.effectivePaused { return String(localized: "En pausa") }
        if let reason = progress.waitReason { return waiting(reason) }
        guard progress.filesTotal > 0 else { return preparing }
        let done = progress.filesDone.formatted()
        let total = progress.filesTotal.formatted()
        if let etaSeconds {
            let left = BackgroundEtaEstimator.format(etaSeconds)
            return String(localized: "Respaldando \(done) de \(total) · faltan unos \(left)")
        }
        return String(localized: "\(done) de \(total)")
    }

    /// The engine's `WaitReason` values; one this build does not know reads as a plain pause (as on Android).
    static func waiting(_ reason: String) -> String {
        switch reason {
        case "battery": String(localized: "Respaldo en pausa por batería")
        case "thermal": String(localized: "Respaldo en pausa para evitar calor")
        case "charging": String(localized: "Esperando cargador para respaldar")
        case "wifi": String(localized: "Esperando Wi-Fi para respaldar")
        case "offline": String(localized: "Sin conexión para respaldar")
        default: String(localized: "En pausa")
        }
    }
}

extension BackgroundScheduler {
    /// A backup the person started ("Respaldar ahora", turning it on, "Reanudar"): on iOS 26 it carries on with the
    /// system progress UI when they leave Bento.
    func startBackupTransfer() {
        startTransfer(title: BackgroundBackupText.title, subtitle: BackgroundBackupText.preparing)
    }
}
