import BentoFFI
import Foundation

/// What the app hands the engine's `configure` (`architecture/ios-runtime.md` §3): storage layout, build values and
/// debug options. Secrets (the wrapping key, API credentials) travel separately.
public struct EngineConfiguration: Sendable, Equatable {
    public var dataDirectory: URL
    public var noBackupDirectory: URL
    public var cacheDirectory: URL
    public var environment: String
    public var storageBackend: String
    public var telegramApiId: String?
    public var telegramApiHash: String?
    public var relayURL: String?
    public var siteURL: String?
    public var appVersion: String
    public var deviceName: String
    /// Folder of the fake Telegram backend (debug builds and tests).
    public var fakeTelegramDirectory: URL?
    /// Debug-only overrides (`ALLOWED_OVERRIDES` in `bento-ffi`).
    public var settings: [String: String]

    public init(
        dataDirectory: URL,
        noBackupDirectory: URL,
        cacheDirectory: URL,
        environment: String,
        storageBackend: String,
        telegramApiId: String? = nil,
        telegramApiHash: String? = nil,
        relayURL: String? = nil,
        siteURL: String? = nil,
        appVersion: String,
        deviceName: String = "iPhone",
        fakeTelegramDirectory: URL? = nil,
        settings: [String: String] = [:]
    ) {
        self.dataDirectory = dataDirectory
        self.noBackupDirectory = noBackupDirectory
        self.cacheDirectory = cacheDirectory
        self.environment = environment
        self.storageBackend = storageBackend
        self.telegramApiId = telegramApiId
        self.telegramApiHash = telegramApiHash
        self.relayURL = relayURL
        self.siteURL = siteURL
        self.appVersion = appVersion
        self.deviceName = deviceName
        self.fakeTelegramDirectory = fakeTelegramDirectory
        self.settings = settings
    }

    /// The app's layout: the catalog and logs under Application Support (excluded from iCloud backup, since the
    /// Keychain key they need never leaves this phone), temporary files under Caches.
    public static func app(bundle: Bundle = .main, fileManager: FileManager = .default) throws -> EngineConfiguration {
        let support = try fileManager.url(for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil,
                                          create: true)
        let caches = try fileManager.url(for: .cachesDirectory, in: .userDomainMask, appropriateFor: nil, create: true)
        var root = support.appendingPathComponent("Bento", isDirectory: true)
        try fileManager.createDirectory(at: root, withIntermediateDirectories: true)
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try? root.setResourceValues(values)
        let info = BuildInfo(bundle: bundle)
        let debug = info.environment != "production"
        return EngineConfiguration(
            dataDirectory: root.appendingPathComponent("bento", isDirectory: true),
            noBackupDirectory: root,
            cacheDirectory: caches.appendingPathComponent("Bento", isDirectory: true),
            environment: info.environment,
            storageBackend: info.storageBackend ?? (debug ? "fake" : "telegram"),
            telegramApiId: info.telegramApiId,
            telegramApiHash: info.telegramApiHash,
            relayURL: info.relayURL,
            siteURL: info.siteURL,
            appVersion: info.appVersion,
            fakeTelegramDirectory: debug ? root.appendingPathComponent("fake-cloud", isDirectory: true) : nil
        )
    }

    /// The uniffi record `configure` takes.
    var ffi: BentoFFI.EngineConfig {
        BentoFFI.EngineConfig(
            dataDir: dataDirectory.path,
            platform: "ios",
            noBackupDir: noBackupDirectory.path,
            cacheDir: cacheDirectory.path,
            environment: environment,
            storageBackend: storageBackend,
            telegramApiId: telegramApiId.nonEmpty,
            telegramApiHash: telegramApiHash.nonEmpty,
            relayUrl: relayURL.nonEmpty,
            siteUrl: siteURL.nonEmpty,
            appVersion: appVersion,
            deviceNameDefault: deviceName,
            fakeTelegramDir: fakeTelegramDirectory?.path,
            fakeTelegramUrl: nil,
            settings: settings,
            openapi: nil
        )
    }
}

/// Values the build writes into Info.plist from `Config/*.xcconfig` (`apps/ios/README.md`).
public struct BuildInfo: Sendable {
    public let appVersion: String
    public let environment: String
    public let storageBackend: String?
    public let telegramApiId: String?
    public let telegramApiHash: String?
    public let relayURL: String?
    public let siteURL: String?

    public init(bundle: Bundle) {
        func value(_ key: String) -> String? {
            (bundle.object(forInfoDictionaryKey: key) as? String)?.trimmingCharacters(in: .whitespaces).nonEmpty
        }
        appVersion = value("CFBundleShortVersionString") ?? "0.0.0"
        environment = value("BentoEnvironment") ?? "production"
        storageBackend = value("BentoStorageBackend")
        telegramApiId = value("BentoTelegramApiId")
        telegramApiHash = value("BentoTelegramApiHash")
        relayURL = value("BentoRelayURL")
        siteURL = value("BentoSiteURL")
    }
}

extension Optional where Wrapped == String {
    var nonEmpty: String? { self.flatMap { $0.isEmpty ? nil : $0 } }
}

extension String {
    var nonEmpty: String? { isEmpty ? nil : self }
}
