import BentoAPI
import BentoEngine
import Foundation
import Observation

/// The pages of Ajustes (Android's `SettingsPageKey`); Dispositivos is its own screen.
enum SettingsPage: String, Hashable, CaseIterable, Sendable {
    case general, backup, storage, account, search, telegram, advanced, about, licenses
}

/// The engine settings this phone edits (`GET /api/settings/values`, Android's `PhoneSettings`), with what the
/// schema says about each (`GET /api/settings/schema`, computed for platform `ios`): locked by the phone's
/// configuration, or hidden on this platform. Backup keys apply live; `cache_max_gb`, `ocr_provider` and `relay_url`
/// take effect on the next engine start.
struct PhoneSettings: Equatable, Sendable {
    static let wifiOnlyKey = "backup_wifi_only"
    static let videosOnMeteredKey = "backup_videos_on_metered"
    static let onlyChargingKey = "backup_only_charging"
    static let ocrProviderKey = "ocr_provider"
    static let cacheMaxGbKey = "cache_max_gb"
    static let relayURLKey = "relay_url"
    static let storageBackendKey = "storage_backend"
    static let ocrOn = "mlkit"
    static let ocrOff = "disabled"
    static let defaultCacheGb = 2
    static let cacheChoicesGb = [1, 2, 5, 10]

    var revision = 0
    var wifiOnly = true
    var videosOnMetered = false
    var onlyCharging = false
    var ocrEnabled = true
    var cacheMaxGb = PhoneSettings.defaultCacheGb
    var relayURL = ""
    var storageBackend = "telegram"
    var locked: Set<String> = []
    var hidden: Set<String> = []
    /// The cache choices the schema offers, when it lists them.
    var cacheChoices: [Int] = PhoneSettings.cacheChoicesGb

    func isLocked(_ key: String) -> Bool { locked.contains(key) }
    func isHidden(_ key: String) -> Bool { hidden.contains(key) }

    static func parse(values root: JSONObject, schema: JSONObject?) -> PhoneSettings {
        var settings = PhoneSettings()
        settings.revision = root["revision"]?.intValue ?? 0
        let values = root["values"]?.objectValue ?? [:]
        func raw(_ key: String) -> JSONValue? { values[key]?.objectValue?["value"] }
        func bool(_ key: String, _ fallback: Bool) -> Bool { raw(key)?.boolValue ?? fallback }
        settings.wifiOnly = bool(wifiOnlyKey, true)
        settings.videosOnMetered = bool(videosOnMeteredKey, false)
        settings.onlyCharging = bool(onlyChargingKey, false)
        settings.ocrEnabled = raw(ocrProviderKey)?.stringValue.map { $0 != ocrOff } ?? true
        if case let .double(gb)? = raw(cacheMaxGbKey) {
            settings.cacheMaxGb = Int(gb)
        } else {
            settings.cacheMaxGb = raw(cacheMaxGbKey)?.intValue ?? defaultCacheGb
        }
        settings.relayURL = raw(relayURLKey)?.stringValue ?? ""
        settings.storageBackend = raw(storageBackendKey)?.stringValue ?? "telegram"
        for (key, entry) in values where entry.objectValue?["locked"]?.boolValue == true {
            settings.locked.insert(key)
        }
        for field in schema?["fields"]?.arrayValue ?? [] {
            guard let key = field["key"]?.stringValue else { continue }
            if field["locked"]?.boolValue == true || field["editable"]?.boolValue == false {
                settings.locked.insert(key)
            }
            if field["hidden"]?.boolValue == true { settings.hidden.insert(key) }
            if key == cacheMaxGbKey {
                let choices = (field["constraints"]?["choices"]?.arrayValue ?? [])
                    .compactMap { $0.stringValue.flatMap { Double($0) }.map { Int($0) } }
                if !choices.isEmpty { settings.cacheChoices = choices }
            }
        }
        return settings
    }
}

/// Relay URLs must be `wss://` (or `ws://` to this phone, in development): android-runtime.md §10.
enum RelayURLs {
    static func valid(_ text: String) -> Bool {
        guard let components = URLComponents(string: text), let host = components.host, !host.isEmpty else {
            return false
        }
        switch components.scheme {
        case "wss": return true
        case "ws": return host == "127.0.0.1" || host == "localhost"
        default: return false
        }
    }

    /// Invalid only once something is typed and it is not an allowed address.
    static func inputInvalid(_ text: String) -> Bool {
        !text.isEmpty && !valid(text)
    }
}

/// What Ajustes shows and changes through the engine (Android's `SettingsViewModel`): account, vault, the phone's
/// engine settings, usage statistics, public links, versions; sign out, reset and the diagnostic report.
@MainActor
@Observable
final class SettingsModel {
    private(set) var loaded = false
    private(set) var account: TelegramAccountResponse?
    private(set) var signedIn = false
    private(set) var vault: VaultStatusResponse?
    private(set) var phone: PhoneSettings?
    private(set) var telemetryOn: Bool?
    private(set) var telemetryLocked = false
    private(set) var storageBackend: String?
    private(set) var publicLinks: PublicLinksResponse?
    private(set) var engineVersion: String?
    /// The last change did not go through (shown under the page's groups).
    private(set) var failed = false
    private(set) var signingOut = false
    /// This phone was reset: the app shows its farewell screen until it closes.
    var resetDone = false

    @ObservationIgnored let api: BentoEndpoints?
    @ObservationIgnored private weak var engine: BentoEngine?
    /// Told when a phone setting changes (Wi-Fi, charging…), so the next backup window is asked for.
    @ObservationIgnored weak var background: BackgroundScheduler?

    init(api: BentoEndpoints?, engine: BentoEngine?) {
        self.api = api
        self.engine = engine
    }

    var siteURL: String? { engine?.configuration.siteURL }

    func load() async {
        guard let api else { return }
        async let accountValue = try? api.accountStatus()
        async let vaultValue = try? api.vaultStatus()
        async let valuesValue = try? api.settingsValues()
        async let schemaValue = try? api.settingsSchema()
        async let telemetryValue = try? api.getTelemetry()
        async let publicValue = try? api.publicSettings()
        async let linksValue = try? api.listPublicLinks()
        async let versionValue = try? api.version()
        let (account, vault, values, schema) = await (accountValue, vaultValue, valuesValue, schemaValue)
        let (telemetry, publicSettings, links, version) = await (telemetryValue, publicValue, linksValue, versionValue)

        if let account {
            self.account = account.account
            signedIn = account.step == "authorized" && account.account != nil
        }
        if let vault { self.vault = vault }
        if let values { phone = PhoneSettings.parse(values: values, schema: schema) }
        if let telemetry {
            telemetryOn = telemetry.level == "minimal"
            telemetryLocked = telemetry.locked
        }
        if let publicSettings { storageBackend = publicSettings.storageBackend }
        if let links { publicLinks = links }
        if let version { engineVersion = version.version }
        loaded = true
    }

    // MARK: Engine settings

    /// Patches one key, optimistic; a concurrent edit (409) is retried once on the fresh revision.
    func set(_ key: String, _ value: JSONValue, optimistic: (inout PhoneSettings) -> Void) async {
        guard let api, var current = phone else { return }
        let before = current
        optimistic(&current)
        phone = current
        failed = false
        do {
            var revision = before.revision
            for attempt in 0..<2 {
                do {
                    let patch = SettingsPatchRequest(revision: revision, values: [key: value])
                    _ = try await api.patchSettings(body: patch)
                    break
                } catch let error as APIError where error.problem?.kind == .conflict && attempt == 0 {
                    revision = try await api.settingsValues()["revision"]?.intValue ?? revision
                }
            }
            let values = try await api.settingsValues()
            phone = PhoneSettings.parse(values: values, schema: nil).keeping(before)
            background?.settingsChanged()
        } catch {
            phone = before
            failed = true
        }
    }

    func setWifiOnly(_ on: Bool) async {
        await set(PhoneSettings.wifiOnlyKey, .bool(on)) { $0.wifiOnly = on }
    }

    func setVideosOnMetered(_ on: Bool) async {
        await set(PhoneSettings.videosOnMeteredKey, .bool(on)) { $0.videosOnMetered = on }
    }

    func setOnlyCharging(_ on: Bool) async {
        await set(PhoneSettings.onlyChargingKey, .bool(on)) { $0.onlyCharging = on }
    }

    func setOcr(_ on: Bool) async {
        await set(PhoneSettings.ocrProviderKey, .string(on ? PhoneSettings.ocrOn : PhoneSettings.ocrOff)) {
            $0.ocrEnabled = on
        }
    }

    func setCacheLimit(_ gb: Int) async {
        await set(PhoneSettings.cacheMaxGbKey, .int(gb)) { $0.cacheMaxGb = gb }
    }

    /// Empty restores the default relay.
    func setRelayURL(_ url: String) async {
        let trimmed = url.trimmingCharacters(in: .whitespacesAndNewlines)
        await set(PhoneSettings.relayURLKey, .string(trimmed)) { $0.relayURL = trimmed }
    }

    // MARK: Usage statistics

    func setTelemetry(_ on: Bool) async {
        guard let api else { return }
        let before = telemetryOn
        telemetryOn = on
        failed = false
        do {
            let result = try await api.setTelemetry(body: TelemetryLevelRequest(level: on ? "minimal" : "off"))
            telemetryOn = result.level == "minimal"
            telemetryLocked = result.locked
        } catch {
            telemetryOn = before
            failed = true
        }
    }

    // MARK: Public links

    func deletePublicLink(_ id: String) async -> Bool {
        guard let api else { return false }
        do {
            try await api.deletePublicLink(linkId: id)
            if var links = publicLinks {
                links.items.removeAll { $0.id == id }
                publicLinks = links
            }
            return true
        } catch {
            return false
        }
    }

    // MARK: Account

    func signOut() async -> Bool {
        guard let api else { return false }
        signingOut = true
        defer { signingOut = false }
        do {
            _ = try await api.logOut()
            await load()
            return true
        } catch {
            failed = true
            return false
        }
    }

    func clearFailure() {
        failed = false
    }
}

private extension PhoneSettings {
    /// A re-read without the schema keeps what the schema said (locks, hidden keys, choices).
    func keeping(_ previous: PhoneSettings) -> PhoneSettings {
        var next = self
        next.locked.formUnion(previous.locked)
        next.hidden = previous.hidden
        next.cacheChoices = previous.cacheChoices
        return next
    }
}

/// "Se elige en los ajustes del teléfono": the recovery kit summary, the account's supporting line, the storage mode.
enum SettingsCopy {
    /// "@usuario · +57 •••• 4567", or nil when Telegram gave neither.
    static func accountSupporting(_ account: TelegramAccountResponse?) -> String? {
        let parts = [account?.username.map { "@\($0)" }, account?.phoneMasked].compactMap { $0 }.filter { !$0.isEmpty }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    static func recoverySummary(_ vault: VaultStatusResponse?) -> String? {
        guard let vault, !["local_only", "signed_out", "no_vault"].contains(vault.state) else { return nil }
        if vault.recoveryKitStale { return String(localized: "Genera uno nuevo: el guardado ya no sirve") }
        return vault.recoveryKitSaved ? String(localized: "Guardado") : String(localized: "Aún no lo guardaste")
    }

    static func storageMode(_ backend: String?) -> String {
        switch backend {
        case "local": String(localized: "Solo en este teléfono")
        case "fake": String(localized: "Nube de prueba (desarrollo)")
        case nil: String(localized: "Cargando…")
        default: String(localized: "Tu Telegram, cifrado")
        }
    }

    static func termsURL(_ site: String?) -> URL? {
        guard let site = site?.trimmingCharacters(in: .whitespaces), !site.isEmpty else { return nil }
        var base = site
        while base.hasSuffix("/") { base.removeLast() }
        return URL(string: base + "/terms")
    }

    /// The page that explains each field (Spanish unless the phone is in English, like the rest of the app).
    static var telemetryDetailsURL: URL {
        let english = Locale.current.language.languageCode?.identifier == "en"
        return URL(string: english
            ? "https://github.com/invrnt/bento/blob/main/docs/user/en/telemetry.md"
            : "https://github.com/invrnt/bento/blob/main/docs/user/es/telemetria.md")!
    }

    static var appVersion: String {
        let info = Bundle.main.infoDictionary
        let version = info?["CFBundleShortVersionString"] as? String ?? "—"
        let build = info?["CFBundleVersion"] as? String ?? "—"
        return "\(version) (\(build))"
    }
}
