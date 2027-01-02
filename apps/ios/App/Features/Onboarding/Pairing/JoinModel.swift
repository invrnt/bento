import BentoAPI
import BentoDesign
import Foundation
import Observation

/// Steps of joining an existing cloud (product/android.md §4.2; Android `JoinViewModel`, web `JoinScreen`).
enum JoinStep: Int, Hashable {
    case checking, entry, choose, signIn, recovery, noVault, pairing, bootstrap, already

    var depth: Int {
        switch self {
        case .checking, .entry, .already: 0
        case .signIn: 1
        case .choose, .noVault: 2
        case .recovery, .pairing: 3
        case .bootstrap: 4
        }
    }
}

/// In-app scanner first; typing is one tap away (and the only way without a camera).
enum JoinEntryMode: Hashable {
    case scan, type
}

struct JoinBootstrapProgress: Equatable {
    var done = 0
    var total = 0
    var finished = false

    var fraction: Double? { total > 0 ? min(max(Double(done) / Double(total), 0), 1) : nil }
}

/// While the host could not sign this phone in (`needs_telegram_login`): what this phone can still do.
struct PairingGuestLogin: Equatable {
    var passwordRequired = false
    var passwordHint: String?
    var busy = false
    var passwordInvalid = false
    /// Signing in with the phone number inside the pairing: the session stays open and continues by itself once
    /// `/account` is authorized.
    var phone = false
}

enum JoinExit: Equatable {
    /// Joined (or already a member): land in Fotos while the library fills.
    case done
    /// Signed in, but the account has no cloud yet: create it (onboarding).
    case createVault
    /// Back out of the join flow.
    case cancelled
}

@MainActor
@Observable
final class JoinModel {
    static let bootstrapPollMilliseconds = 500
    static let bootstrapHoldMilliseconds = 2_000

    private(set) var step: JoinStep = .checking
    var entryMode: JoinEntryMode = .scan
    /// The code field; prefilled from a `bento://join` link, never auto-joined.
    var code = ""
    private(set) var joining = false
    private(set) var joinProblem: PairingProblem?
    private(set) var requesting = false
    private(set) var requestProblem: PairingProblem?
    private(set) var pairing: PairingResponse?
    private(set) var confirming = false
    private(set) var confirmFailed = false
    private(set) var mismatch = false
    private(set) var guestLogin = PairingGuestLogin()
    private(set) var bootstrap = JoinBootstrapProgress()
    private(set) var checkingVault = false
    private(set) var recoveryReturn: JoinStep = .choose

    let signIn: TelegramSignInModel
    /// The sign-in shown inside a pairing that waits for Telegram (separate from the `.signIn` step's).
    private(set) var pairingSignIn: TelegramSignInModel?
    let recovery: RecoveryEntryModel

    @ObservationIgnored private let services: TrustServices
    @ObservationIgnored private let gate: AppGate
    @ObservationIgnored var onExit: (JoinExit) -> Void = { _ in }
    @ObservationIgnored private var polling: Task<Void, Never>?
    @ObservationIgnored private var bootstrapTask: Task<Void, Never>?
    @ObservationIgnored private var started = false

    init(services: TrustServices, gate: AppGate) {
        self.services = services
        self.gate = gate
        signIn = TelegramSignInModel(api: services.api)
        recovery = RecoveryEntryModel(api: services.api)
    }

    /// `link` comes from `bento://join` / universal links (prefilled); `choose` starts at the join choice;
    /// `recovery` at the recovery code (back goes to the choice).
    func start(link: String?, choose: Bool, recovery: Bool = false) {
        guard !started else { return }
        started = true
        if let link {
            code = PairingCodes.fromScanOrPaste(link)
                ?? String(CrockfordCode.normalize(link).prefix(PairingCodes.length))
            entryMode = .type
        } else if ScannerCameraAccess.current == .unavailable {
            entryMode = .type
        }
        Task {
            let status = await trustCall { try await self.services.api.vaultStatus() }.value
            if recovery {
                recoveryReturn = .choose
                go(.recovery)
            } else if choose {
                go(.choose)
            } else if status?.state == "ready" || status?.state == "bootstrapping" {
                go(.already)
            } else {
                go(.entry)
            }
        }
    }

    var phoneLoginInPairing: Bool {
        step == .pairing && pairing?.state == "needs_telegram_login" && guestLogin.phone
    }

    func setEntryMode(_ mode: JoinEntryMode) {
        withBentoAnimation(.settle) {
            entryMode = mode
            joinProblem = nil
        }
    }

    func clearJoinProblem() {
        if joinProblem != nil { withBentoAnimation(.color) { joinProblem = nil } }
    }

    func scanned(_ value: String) {
        code = value
        setEntryMode(.type)
        join()
    }

    func join() {
        let normalized = CrockfordCode.normalize(code)
        guard normalized.count == PairingCodes.length, !joining else { return }
        joining = true
        joinProblem = nil
        Task {
            switch await trustCall({ try await self.services.api.joinPairing(
                body: PairingJoinRequest(code: PairingCodes.format(normalized))) }) {
            case let .ok(value): follow(value)
            case let .failed(problem):
                joining = false
                withBentoAnimation(.settle) { joinProblem = PairingProblem(code: problem.code) }
                BentoHaptics.perform(.reject)
            case .cancelled: joining = false
            }
        }
    }

    func noOtherDevice() { leavePairing(to: .signIn) }

    /// After Telegram sign-in: the account's cloud decides the next step.
    func signedIn() {
        checkingVault = true
        Task {
            let status = await trustCall { try await self.services.api.vaultStatus() }.value
            checkingVault = false
            switch status?.state {
            case "no_vault": go(.noVault)
            case "ready": finish()
            case "bootstrapping": toBootstrap()
            default: go(.choose)
            }
        }
    }

    func requestAccess() {
        guard !requesting else { return }
        requesting = true
        requestProblem = nil
        Task {
            switch await trustCall({ try await self.services.api.requestPairing() }) {
            case let .ok(value): follow(value)
            case let .failed(problem):
                requesting = false
                withBentoAnimation(.settle) { requestProblem = PairingProblem(code: problem.code) }
            case .cancelled: requesting = false
            }
        }
    }

    func openRecovery() {
        recoveryReturn = step
        go(.recovery)
    }

    func recoveryBack() { go(recoveryReturn) }

    func unlocked() { toBootstrap() }

    func haveCode() { go(.entry) }

    func createVault() { onExit(.createVault) }

    func exit() {
        leavePairing(to: step)
        onExit(.cancelled)
    }

    /// `Coinciden` / `Sí, fui yo`: only now does this phone accept the access of the device behind these emojis.
    func confirmMatch() {
        guard let current = pairing, !confirming else { return }
        confirming = true
        confirmFailed = false
        Task {
            switch await trustCall({ try await self.services.api.confirmPairing(pairingId: current.id) }) {
            case let .ok(value):
                confirming = false
                update(value)
            case .failed:
                confirming = false
                confirmFailed = true
                BentoHaptics.perform(.reject)
            case .cancelled:
                confirming = false
            }
        }
    }

    /// `No coinciden`: stop; without a confirmation the engine never installs a grant, even if this call fails.
    func rejectMatch() {
        guard let current = pairing else { return }
        stopPolling()
        withBentoAnimation(.settle) { mismatch = true }
        Task {
            if let value = await trustCall({ try await self.services.api.cancelPairing(pairingId: current.id) }).value {
                pairing = value
            }
        }
    }

    /// Leaves the pairing (cancelling it if still running) for `next`.
    func leavePairing(to next: JoinStep) {
        let current = pairing
        stopPolling()
        if let current, !PairingSession.isTerminal(current) {
            let api = services.api
            Task { _ = await trustCall { try await api.cancelPairing(pairingId: current.id) } }
        }
        pairing = nil
        mismatch = false
        confirmFailed = false
        joining = false
        requesting = false
        pairingSignIn = nil
        go(next)
    }

    func cancelPairing() { leavePairing(to: .entry) }

    func retry() { leavePairing(to: pairing?.transport == "telegram" ? .choose : .entry) }

    // MARK: - needs_telegram_login

    func submitGuestPassword(_ password: String) {
        guard !password.isEmpty, !guestLogin.busy else { return }
        guestLogin.busy = true
        guestLogin.passwordInvalid = false
        Task {
            let result = await trustCall {
                try await self.services.api.submitPassword(body: PasswordRequest(password: password))
            }
            guestLogin.busy = false
            let invalid: Bool
            switch result {
            case let .ok(status): invalid = status.error?.code == "telegram_password_invalid"
            case .failed: invalid = true
            case .cancelled: invalid = false
            }
            guestLogin.passwordInvalid = invalid
            if invalid { BentoHaptics.perform(.reject) }
        }
    }

    /// `Usar mi número de teléfono` while the pairing waits for a Telegram login: keep the pairing, sign in here.
    func usePhoneDuringPairing() {
        pairingSignIn = TelegramSignInModel(api: services.api)
        withBentoStepAnimation { guestLogin.phone = true }
    }

    /// Back from the phone sign-in (the pairing still waits), or it finished: the pairing screen takes over again.
    func phoneLoginClosed() {
        withBentoStepAnimation { guestLogin.phone = false }
        pairingSignIn?.stop()
        pairingSignIn = nil
    }

    func bootstrapContinue() { finish() }

    // MARK: - Internals

    private func follow(_ initial: PairingResponse) {
        joining = false
        requesting = false
        mismatch = false
        pairing = initial
        go(.pairing)
        onPairing(initial)
        stopPolling()
        let api = services.api
        polling = Task { [weak self] in
            await PairingSession.follow(api, id: initial.id, current: { self?.pairing }) { next in
                self?.update(next)
            }
        }
    }

    private func update(_ next: PairingResponse) {
        let previous = pairing
        withBentoAnimation(.settle) { pairing = next }
        if previous?.state != next.state { onPairing(next) }
    }

    private func onPairing(_ value: PairingResponse) {
        switch value.state {
        case "bootstrapping", "completed":
            if value.role == "guest" { toBootstrap() }
        case "needs_telegram_login":
            refreshGuestLogin()
        case "rejected", "failed", "expired", "cancelled":
            BentoHaptics.perform(.reject)
        default:
            break
        }
    }

    private func refreshGuestLogin() {
        Task {
            guard let status = await trustCall({ try await self.services.api.accountStatus() }).value else { return }
            guestLogin.passwordRequired = status.step == "password_required"
            guestLogin.passwordHint = status.passwordHint
            // A phone login already in flight resumes at its code.
            if status.step == "code_required", !guestLogin.phone { usePhoneDuringPairing() }
        }
    }

    private func toBootstrap() {
        guard bootstrapTask == nil, step != .bootstrap else { return }
        stopPolling()
        BentoHaptics.perform(.confirm)
        go(.bootstrap)
        let api = services.api
        bootstrapTask = Task { [weak self] in
            var elapsed = 0
            while !Task.isCancelled {
                let status = await trustCall { try await api.syncStatus() }.value
                let done = status?.bootstrap?.done ?? 0
                let total = status?.bootstrap?.total ?? 0
                let running = status?.state == "bootstrapping" || (total > 0 && done < total)
                let progress = JoinBootstrapProgress(done: done, total: total, finished: status != nil && !running)
                withBentoAnimation(.settle) { self?.bootstrap = progress }
                // "Descargando tu biblioteca…" for at most 2 s, then Fotos fills progressively (§4.2).
                if progress.finished || elapsed >= Self.bootstrapHoldMilliseconds { break }
                await trustPause(milliseconds: Self.bootstrapPollMilliseconds)
                elapsed += Self.bootstrapPollMilliseconds
            }
            // Let "Tu biblioteca está lista" land before Fotos opens.
            if self?.bootstrap.finished == true { await trustPause(milliseconds: 700) }
            if !Task.isCancelled { self?.finish() }
        }
    }

    private func finish() {
        gate.finishedSetup()
        onExit(.done)
    }

    private func go(_ next: JoinStep) {
        guard next != step else { return }
        withBentoStepAnimation { step = next }
    }

    private func stopPolling() {
        polling?.cancel()
        polling = nil
    }
}
