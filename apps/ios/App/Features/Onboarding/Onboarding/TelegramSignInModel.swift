import BentoAPI
import BentoDesign
import Foundation
import Observation

enum SignInStep: Int, Hashable {
    case phone, code, password, qr
}

/// Login failures in the few situations a person can act on (web `loginErrors.ts` plus flood wait).
enum SignInProblem: Equatable {
    case codeInvalid, expired, passwordInvalid, phoneInvalid, network, notAvailable, floodWait, generic

    static func from(code: String) -> SignInProblem {
        switch code {
        case "telegram_code_invalid": .codeInvalid
        case "telegram_login_expired": .expired
        case "telegram_password_invalid": .passwordInvalid
        case "telegram_phone_invalid": .phoneInvalid
        case "telegram_flood_wait": .floodWait
        case "telegram_not_available": .notAvailable
        case "telegram_network", APIProblem.network, APIProblem.engine: .network
        default: .generic
        }
    }
}

/// Telegram sign-in state machine (Android `TelegramSignInViewModel`, web `useTelegramLogin`): phone → code → 2FA,
/// or a QR for another phone. Polls `/account` while the QR is shown, refreshes the login token before it expires,
/// turns errors into `SignInProblem`s and retries a flood-waited step by itself.
@MainActor
@Observable
final class TelegramSignInModel {
    static let codeLength = 5
    static let codeLengthRange = 3...12
    static let resendSeconds = 60

    private(set) var step: SignInStep = .phone
    private(set) var loading = true
    private(set) var busy = false
    private(set) var status: AccountStatusResponse?
    private(set) var problem: SignInProblem?
    /// Seconds left of a Telegram flood wait; the last action is retried by itself when it reaches 0.
    private(set) var floodWaitSeconds: Int?
    private(set) var country = PhoneNumbers.preselect()
    private(set) var national = ""
    /// Seconds until `Reenviar código` is enabled again.
    private(set) var resendSeconds = 0
    private(set) var authorized: TelegramAccountResponse?

    @ObservationIgnored private let api: BentoEndpoints
    @ObservationIgnored private var polling: Task<Void, Never>?
    @ObservationIgnored private var floodTask: Task<Void, Never>?
    @ObservationIgnored private var resendTask: Task<Void, Never>?
    @ObservationIgnored private var lastAction: (step: SignInStep, run: @MainActor () async throws -> Void)?
    @ObservationIgnored private var started = false

    init(api: BentoEndpoints) {
        self.api = api
    }

    /// Digits of the code Telegram sent, when it said; codes are 5 digits otherwise.
    var codeLength: Int? { status?.codeLength.flatMap { Self.codeLengthRange.contains($0) ? $0 : nil } }
    var expectedCodeLength: Int { codeLength ?? Self.codeLength }
    var formattedPhone: String { "+\(country.dialCode) \(PhoneNumbers.formatNational(national))" }
    var canSubmitPhone: Bool { national.count >= PhoneNumbers.minNational && floodWaitSeconds == nil }

    /// Reads the current login once: an interrupted code or 2FA step resumes there.
    func start() {
        guard !started else { return }
        started = true
        Task {
            let result = await trustCall { try await self.api.accountStatus() }
            // The engine can take a while on a cold start: once the person sent something, this read is stale.
            if let value = result.value, lastAction == nil, step == .phone {
                apply(value, initial: true)
            } else {
                loading = false
            }
        }
    }

    func showQR() {
        set(step: .qr)
        problem = nil
        run(.qr) { [weak self] in
            guard let self else { return }
            apply(try await api.startQrLogin())
            poll()
        }
    }

    func usePhone() {
        stopPolling()
        set(step: .phone)
        problem = nil
    }

    func select(_ country: Country) {
        self.country = country
        national = PhoneNumbers.nationalDigits(national, country: country)
        problem = nil
    }

    func editNational(_ value: String) {
        let digits = PhoneNumbers.nationalDigits(value, country: country)
        guard digits != national else { return }
        national = digits
        if problem != .floodWait { problem = nil }
    }

    func submitPhone() {
        guard PhoneNumbers.isPlausible(country, national: national) else {
            problem = .phoneInvalid
            return
        }
        let phone = PhoneNumbers.e164(country, national: national)
        run(.phone) { [weak self] in
            guard let self else { return }
            let status = try await api.startPhoneLogin(body: PhoneRequest(phone: phone))
            apply(status)
            if status.step == "code_required", status.error == nil { startResendCountdown() }
        }
    }

    func resendCode() {
        guard resendSeconds == 0 else { return }
        submitPhone()
    }

    func changeNumber() {
        set(step: .phone)
        problem = nil
    }

    func submitCode(_ code: String) {
        let digits = code.filter(\.isNumber)
        guard digits.count >= (codeLength ?? Self.codeLength), !busy else { return }
        run(.code) { [weak self] in
            guard let self else { return }
            apply(try await api.submitCode(body: CodeRequest(code: digits)))
        }
    }

    func submitPassword(_ password: String) {
        guard !password.isEmpty, !busy else { return }
        run(.password) { [weak self] in
            guard let self else { return }
            apply(try await api.submitPassword(body: PasswordRequest(password: password)))
        }
    }

    func clearProblem() {
        if problem != .floodWait { problem = nil }
    }

    /// Back inside the sign-in steps; `false` when the caller should leave the screen.
    func back() -> Bool {
        stopPolling()
        problem = nil
        guard step != .phone else { return false }
        set(step: .phone)
        return true
    }

    /// Back to Bento (from Telegram, or another app): check the QR login right away instead of at the next poll.
    func refreshIfWaiting() {
        guard step == .qr else { return }
        Task { if let value = await trustCall({ try await self.api.accountStatus() }).value { apply(value) } }
    }

    func stop() {
        stopPolling()
        floodTask?.cancel()
        resendTask?.cancel()
    }

    // MARK: - Internals

    private func set(step: SignInStep) {
        withBentoStepAnimation { self.step = step }
    }

    private func run(_ step: SignInStep, _ action: @escaping @MainActor () async throws -> Void) {
        lastAction = (step, action)
        floodTask?.cancel()
        busy = true
        problem = nil
        floodWaitSeconds = nil
        Task {
            let result = await trustCall(action)
            busy = false
            if case let .failed(problem) = result { fail(problem) }
        }
    }

    private func apply(_ status: AccountStatusResponse, initial: Bool = false) {
        if status.step == "authorized", let account = status.account {
            stopPolling()
            loading = false
            self.status = status
            authorized = account
            return
        }
        var merged = status
        // A poll between two tokens answers without a QR: keep the one on screen.
        if status.step == "qr_pending", status.qr == nil, let current = self.status?.qr {
            merged.qr = current
            merged.qrExpiresAt = self.status?.qrExpiresAt
        }
        loading = false
        self.status = merged
        switch status.step {
        case "code_required": set(step: .code)
        case "password_required": set(step: .password)
        default: if initial { set(step: .phone) }
        }
        if let error = status.error {
            fail(APIProblem(code: error.code, retryAfterSeconds: error.details?["retry_after_seconds"]?.intValue))
        }
    }

    private func fail(_ apiProblem: APIProblem) {
        let mapped = SignInProblem.from(code: apiProblem.code)
        problem = mapped
        busy = false
        if mapped == .floodWait { startFloodWait(apiProblem.retryAfterSeconds ?? 60) }
    }

    private func startFloodWait(_ seconds: Int) {
        floodTask?.cancel()
        let waitingStep = step
        floodTask = Task { [weak self] in
            var left = seconds
            while left > 0, !Task.isCancelled {
                self?.floodWaitSeconds = left
                await trustPause(milliseconds: 1_000)
                left -= 1
            }
            guard let self, !Task.isCancelled else { return }
            floodWaitSeconds = nil
            problem = nil
            // "Lo intentaremos solo": repeat the step that Telegram slowed down.
            if let action = lastAction, action.step == waitingStep, step == waitingStep { run(action.step, action.run) }
        }
    }

    private func startResendCountdown() {
        resendTask?.cancel()
        resendTask = Task { [weak self] in
            var left = Self.resendSeconds
            while left > 0, !Task.isCancelled {
                self?.resendSeconds = left
                await trustPause(milliseconds: 1_000)
                left -= 1
            }
            if !Task.isCancelled { self?.resendSeconds = 0 }
        }
    }

    private func poll() {
        guard polling == nil else { return }
        polling = Task { [weak self] in
            while !Task.isCancelled {
                await trustPause(milliseconds: 1_500)
                guard let self, !Task.isCancelled, await pollOnce() else { break }
            }
            self?.polling = nil
        }
    }

    /// One check of a pending QR login; `false` once it is over (authorized, password needed, or abandoned).
    private func pollOnce() async -> Bool {
        guard step == .qr else { return false }
        guard let status = await trustCall({ try await self.api.accountStatus() }).value else { return true }
        if status.step == "authorized" || status.step == "password_required" {
            apply(status)
            return false
        }
        // Login tokens last about 30 s: refresh shortly before expiry, or when Telegram reports it expired.
        let expiresSoon = TrustDates.parse(status.qrExpiresAt).map { $0.timeIntervalSinceNow < 3 } ?? false
        if status.step != "qr_pending" || expiresSoon {
            if let fresh = await trustCall({ try await self.api.startQrLogin() }).value { apply(fresh) }
        } else {
            apply(status)
        }
        return true
    }

    private func stopPolling() {
        polling?.cancel()
        polling = nil
    }
}

/// The spring every setup flow moves its steps with (a fade with Reduce Motion).
@MainActor
func withBentoStepAnimation(_ body: () -> Void) {
    withBentoAnimation(.settle, body)
}

/// A 5-6 digit Telegram code in pasted text ("Código de inicio de sesión: 12345"), or `nil`.
func telegramCode(in text: String, length: Int? = nil) -> String? {
    var runs: [String] = []
    var current = ""
    for character in text + " " {
        if character.isASCII, character.isNumber {
            current.append(character)
        } else {
            if !current.isEmpty { runs.append(current) }
            current = ""
        }
    }
    let matches = runs.filter { run in
        if let length { return run.count == length }
        return (5...6).contains(run.count)
    }
    return matches.count == 1 ? matches[0] : nil
}
