import BentoDesign
import BentoEngine
import SwiftUI
import UserNotifications

/// "Restablecer este teléfono" after the device key is lost (SEC-11, `EngineDegradedReason.keyLost`; Android
/// `DeviceReset`). Everything local was protected by the lost key, so it is unreadable: the Keychain entry, the engine
/// data, the host state and the caches go, and so do Bento's notifications. The cloud on Telegram is not touched; the
/// person links this phone again or uses the recovery kit. Runs while the engine is degraded, so nothing has these
/// files open.
enum DeviceReset {
    static func wipe(_ configuration: EngineConfiguration) throws {
        try KeychainWrappingKeyStore().delete()
        let files = FileManager.default
        for directory in [configuration.dataDirectory,
                          configuration.noBackupDirectory.appendingPathComponent("host", isDirectory: true)]
            where files.fileExists(atPath: directory.path) {
            try files.removeItem(at: directory)
        }
        if let cached = try? files.contentsOfDirectory(at: configuration.cacheDirectory, includingPropertiesForKeys: nil) {
            for item in cached { try? files.removeItem(at: item) }
        }
        let center = UNUserNotificationCenter.current()
        center.removeAllDeliveredNotifications()
        center.removeAllPendingNotificationRequests()
        GateStore().reset()
    }
}

/// The device key is gone: instead of a start loop, explain it and offer "Restablecer este teléfono" behind a
/// destructive confirmation; the engine starts fresh afterwards and the welcome follows.
struct KeyLostView: View {
    let engine: BentoEngine
    @State private var confirming = false
    @State private var resetting = false
    @State private var failed = false

    var body: some View {
        SetupScaffold(
            "Este teléfono perdió su llave",
            message: failed
                ? "No se pudo restablecer este teléfono. Inténtalo de nuevo."
                : """
                iOS ya no tiene la llave que protegía los datos de Bento en este teléfono y ya no se pueden leer. Tus \
                archivos siguen en tu Telegram. Restablece este teléfono y vuelve a vincularlo, o usa tu kit de \
                recuperación.
                """,
            hero: .icon("key.slash", failed ? .danger : .warning)
        ) {
            EmptyView()
        } actions: {
            BentoButton("Restablecer este teléfono", icon: .retry, variant: .danger, size: .large, fullWidth: true,
                        isLoading: resetting) { confirming = true }
                .accessibilityIdentifier("key-lost-reset")
        }
        .background(BentoColor.surface.ignoresSafeArea())
        .confirmationDialog("¿Restablecer este teléfono?", isPresented: $confirming, titleVisibility: .visible) {
            Button("Restablecer", role: .destructive, action: reset)
            Button("Cancelar", role: .cancel) {}
        } message: {
            Text("Se borran los datos locales de Bento en este teléfono; lo que está en tu Telegram no se toca.")
        }
    }

    private func reset() {
        resetting = true
        let configuration = engine.configuration
        Task {
            let wiped = await Task.detached { (try? DeviceReset.wipe(configuration)) != nil }.value
            resetting = false
            if wiped {
                BentoHaptics.perform(.confirm)
                engine.start()
            } else {
                withBentoAnimation(.settle) { failed = true }
                BentoHaptics.perform(.reject)
            }
        }
    }
}
