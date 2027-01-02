import BentoAPI
import BentoEngine
import Foundation
import UIKit
import UserNotifications

/// Ajustes › Avanzado › Exportar diagnóstico (Android's `Diagnostics`): a plain-text report with versions, states and
/// the engine's redacted log tail; never tokens, sessions, codes, keys, phone numbers or file names (secret settings
/// are skipped by key, and every line passes `scrub` as well).
enum Diagnostics {
    static let logLines = 400
    /// Paths and device names can identify a person; they are summarized, not copied.
    static let skipped: Set<String> = ["data_dir", "device_name", "fake_telegram_dir", "fake_telegram_url",
                                       "jina_model_path"]

    static func scrub(_ line: String) -> String {
        var text = line
        for pattern in [#"[A-Za-z0-9_\-+/=]{32,}"#, #"[\w.+-]+@[\w-]+\.[\w.]+"#, #"\+?\d[\d ()-]{7,}\d"#] {
            text = text.replacingOccurrences(of: pattern, with: "[redacted]", options: .regularExpression)
        }
        return text
    }

    /// Collects the facts from the engine and writes the report to a temporary file to share.
    @MainActor
    static func export(api: BentoEndpoints?, engine: BentoEngine?, storageBackend: String?) async -> URL? {
        async let syncValue = try? api?.syncStatus()
        async let backupValue = try? api?.backupStatus()
        async let activityValue = try? api?.getActivity()
        async let settingsValue = try? api?.settingsValues()
        let (sync, backup, activity, settings) = await (syncValue, backupValue, activityValue, settingsValue)
        let configuration = engine?.configuration
        let report = Report(
            appVersion: SettingsCopy.appVersion,
            device: deviceLine(),
            engine: engineLabel(engine?.state),
            storageBackend: storageBackend,
            sync: sync.map { "\($0.state) pending_ops=\($0.pendingOps) error=\($0.error?.code ?? "nil")" },
            backup: backup.map { "pending=\($0.pending) waiting=\($0.waiting)" },
            activity: activity.map(activityDigest),
            settings: settings
        )
        let directories = configuration.map { [$0.noBackupDirectory, $0.cacheDirectory] } ?? []
        let logs = configuration.map { logDirectory in
            logTail(logDirectory.noBackupDirectory.appendingPathComponent("logs", isDirectory: true))
        } ?? []
        let text = await Task.detached(priority: .userInitiated) {
            report.text(logs: logs, storage: directories.flatMap { usageLines($0) })
        }.value
        let file = FileManager.default.temporaryDirectory.appendingPathComponent("bento-diagnostic.txt")
        do {
            try text.write(to: file, atomically: true, encoding: .utf8)
            return file
        } catch {
            return nil
        }
    }

    struct Report: Sendable {
        let appVersion: String
        let device: String
        let engine: String
        let storageBackend: String?
        let sync: String?
        let backup: String?
        let activity: String?
        let settings: JSONObject?

        func text(logs: [String], storage: [String]) -> String {
            var lines = [
                "Bento diagnostic report",
                "app_version: \(appVersion)",
                "device: \(device)",
                "engine: \(engine)",
                "storage_backend: \(storageBackend ?? "unknown")",
                "sync: \(sync ?? "unavailable")",
                "backup: \(backup ?? "unavailable")",
                "activity: \(activity ?? "unavailable")",
                "",
                "[settings]",
            ]
            lines += settings.map(Diagnostics.settingsLines) ?? []
            lines.append("")
            if !storage.isEmpty {
                lines.append("[storage]")
                lines += storage
                lines.append("")
            }
            lines.append("[engine log, redacted, last \(logs.count) lines]")
            lines += logs.map(Diagnostics.scrub)
            return lines.map(Diagnostics.scrub).joined(separator: "\n") + "\n"
        }
    }

    /// Non-secret setting values only (secret entries carry `configured`, never a value).
    static func settingsLines(_ root: JSONObject) -> [String] {
        let values = root["values"]?.objectValue ?? [:]
        return values.keys.sorted().compactMap { key in
            guard let entry = values[key]?.objectValue else { return nil }
            if skipped.contains(key) || entry["configured"] != nil { return "\(key): (hidden)" }
            let value = entry["value"].map(describe) ?? "null"
            return "\(key): \(value) (\(entry["source"]?.stringValue ?? "nil"))"
        }
    }

    private static func describe(_ value: JSONValue) -> String {
        switch value {
        case .null: "null"
        case .array, .object: "(structured)"
        default: value.stringValue ?? "null"
        }
    }

    /// Engine state name only (never the endpoint: it carries the API token).
    @MainActor
    static func engineLabel(_ state: EngineState?) -> String {
        switch state {
        case .ready?: "ready"
        case .starting?: "starting"
        case let .degraded(reason)?:
            switch reason {
            case .keyLost: "degraded (key_lost)"
            case .failed: "degraded (failed)"
            }
        case .stopped?, nil: "stopped"
        }
    }

    /// Summary of `/api/activity`: summary and attention kinds, no parameters (names, ids).
    static func activityDigest(_ activity: JSONValue) -> String {
        let summary = activity["summary"]?.stringValue ?? "nil"
        let kinds = (activity["attention"]?.arrayValue ?? []).compactMap { $0["kind"]?.stringValue }
        return "summary=\(summary) attention=\(kinds.joined(separator: ","))"
    }

    @MainActor
    static func deviceLine() -> String {
        var info = utsname()
        uname(&info)
        let model = withUnsafeBytes(of: &info.machine) { buffer in
            String(decoding: buffer.prefix(while: { $0 != 0 }), as: UTF8.self)
        }
        let device = UIDevice.current
        return "\(model), \(device.systemName) \(device.systemVersion)"
    }

    /// The tail of the engine's redacted rotating log.
    static func logTail(_ directory: URL) -> [String] {
        let manager = FileManager.default
        let listed = try? manager.contentsOfDirectory(at: directory,
                                                     includingPropertiesForKeys: [.contentModificationDateKey])
        let files = (listed
            ?? []).sorted { modified($0) < modified($1) }
        var lines: [String] = []
        for file in files {
            guard let text = try? String(contentsOf: file, encoding: .utf8) else { continue }
            lines += text.split(separator: "\n", omittingEmptySubsequences: true).map(String.init)
            if lines.count > logLines { lines.removeFirst(lines.count - logLines) }
        }
        return lines
    }

    private static func modified(_ url: URL) -> Date {
        (try? url.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate) ?? .distantPast
    }

    /// Space used by the app's folders, one level down (names are Bento's own, never the person's files).
    static func usageLines(_ directory: URL) -> [String] {
        let manager = FileManager.default
        let children = ((try? manager.contentsOfDirectory(at: directory, includingPropertiesForKeys: nil)) ?? [])
            .sorted { $0.lastPathComponent < $1.lastPathComponent }
        return children.map { child in
            let (bytes, files) = size(of: child)
            return "\(directory.lastPathComponent)/\(child.lastPathComponent): \(bytes / 1_000_000) MB, \(files) files"
        }
    }

    private static func size(of url: URL) -> (Int, Int) {
        let manager = FileManager.default
        var isDirectory: ObjCBool = false
        guard manager.fileExists(atPath: url.path, isDirectory: &isDirectory) else { return (0, 0) }
        if !isDirectory.boolValue {
            return ((try? url.resourceValues(forKeys: [.fileSizeKey]).fileSize) ?? 0, 1)
        }
        var bytes = 0
        var files = 0
        let enumerator = manager.enumerator(at: url, includingPropertiesForKeys: [.fileSizeKey, .isRegularFileKey])
        while let item = enumerator?.nextObject() as? URL {
            let values = try? item.resourceValues(forKeys: [.fileSizeKey, .isRegularFileKey])
            if values?.isRegularFile == true {
                bytes += values?.fileSize ?? 0
                files += 1
            }
        }
        return (bytes, files)
    }
}

/// `Restablecer Bento en este teléfono` (Android's `PhoneReset`): erases this phone's engine data, host state,
/// caches, Keychain key and preferences; the cloud and the other devices are untouched. iOS cannot clear an app's
/// data from inside like Android's `clearApplicationUserData`, so the engine stops first, the files go, and the app
/// ends when it leaves the screen (the next launch is a first run).
enum PhoneReset {
    /// Typed confirmation: the localized word, case-insensitive, surrounding spaces ignored.
    static func confirmed(_ typed: String, expected: String) -> Bool {
        typed.trimmingCharacters(in: .whitespacesAndNewlines).caseInsensitiveCompare(expected) == .orderedSame
    }

    /// This phone's preferences outside the standard domain (Archivos, Buscar, the current space).
    static let defaultsSuites = ["dev.bento.files", "dev.bento.search", "dev.bento.spaces"]

    /// Stops the engine (API and worker), then deletes everything of this phone's Bento: Application Support/Bento
    /// (the engine data, logs and the host state), the caches, the share inbox, the Keychain key, the preferences and
    /// the notifications. The cloud on Telegram is not touched.
    @MainActor
    static func wipe(engine: BentoEngine?) async {
        await engine?.stop()
        (engine?.bridges.contentImports as? IOSContentImports)?.clear()
        ShareInbox.removeAll()
        for suite in defaultsSuites {
            UserDefaults(suiteName: suite)?.removePersistentDomain(forName: suite)
        }
        let manager = FileManager.default
        if let configuration = engine?.configuration ?? (try? EngineConfiguration.app()) {
            let directories = [configuration.noBackupDirectory, configuration.dataDirectory, configuration.cacheDirectory]
            for directory in directories {
                try? manager.removeItem(at: directory)
            }
        }
        try? KeychainWrappingKeyStore().delete()
        if let domain = Bundle.main.bundleIdentifier { UserDefaults.standard.removePersistentDomain(forName: domain) }
        let center = UNUserNotificationCenter.current()
        center.removeAllDeliveredNotifications()
        center.removeAllPendingNotificationRequests()
    }
}
