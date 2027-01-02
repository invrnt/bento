import BentoAPI
import BentoDesign
import Foundation
import Observation
import UIKit

enum OnboardingStep: Int, Hashable {
    case welcome, reconnect, signIn, checking, creating, backupSetup, notifications, kit, done

    /// Order for the direction of step transitions.
    var depth: Int { rawValue }
}

/// Where the onboarding starts (Android `OnboardingScreen` `reconnect` / `activateBackup`).
enum OnboardingMode: Hashable {
    /// Bienvenida.
    case firstRun
    /// "Bento se desconectó de Telegram": sign in again; the cloud decides what follows.
    case reconnect
    /// "Activar respaldo" from the library ("Probar sin cuenta"): sign in, create the cloud, back to Fotos.
    case activateBackup
    /// The account has no cloud yet (from the join flow): sign in if needed, then create it.
    case createVault
}

/// What the onboarding hands back to its host.
enum OnboardingExit: Equatable {
    /// The account already has a cloud: continue with the join choice (pair, ask, recovery code).
    case existingVault
    /// Setup is over (Listo, local mode, or a reconnect that found the cloud ready).
    case finished
    /// Signed in again only to learn another device removed this phone.
    case removedWhileAway
    /// Back out before signing in (activate backup, reconnect "Seguir viendo mi biblioteca").
    case cancelled
    /// "Ya uso Bento en otro dispositivo".
    case join
}

enum VaultCreationRow: CaseIterable {
    case channels, keys, device

    var steps: [String] {
        switch self {
        case .channels: ["files", "sync", "inbox"]
        case .keys: ["header"]
        case .device: ["device"]
        }
    }
}

enum VaultCreationRowState: Equatable {
    case pending, running, done, failed
}

/// Progress of `POST /vault` from `GET /vault` `creation.steps` (Android `VaultCreatingState`).
struct VaultCreatingState: Equatable {
    var failed = false
    var slow = false
    var done = false
    var steps: [String: String] = [:]

    func row(_ row: VaultCreationRow) -> VaultCreationRowState {
        if done { return .done }
        if steps.isEmpty { return failed ? .failed : .running }
        let states = row.steps.map { steps[$0] ?? "pending" }
        if states.contains("failed") { return .failed }
        if states.allSatisfy({ $0 == "done" }) { return .done }
        if states.contains(where: { $0 == "running" || $0 == "done" }) { return .running }
        return failed ? .failed : .pending
    }

    /// Channels created so far, of three.
    var channelsDone: Int { VaultCreationRow.channels.steps.filter { steps[$0] == "done" }.count }
}

/// The fresh recovery code, in memory only, until the kit step is done. Never logged or persisted.
struct PendingRecoveryKit: Equatable {
    let code: String
    let qr: QrMatrix?
    let createdAt: String?
}

/// First-run flow state machine (Android `OnboardingViewModel`, product/android.md §4.1).
@MainActor
@Observable
final class OnboardingModel {
    static let slowAfterMilliseconds = 10_000
    static let progressPollMilliseconds = 400
    static let settlePollMilliseconds = 1_000
    static let settleMilliseconds = 30_000
    static let donePauseMilliseconds = 600

    private(set) var step: OnboardingStep
    private(set) var account: TelegramAccountResponse?
    private(set) var avatar: UIImage?
    private(set) var creating = VaultCreatingState()
    private(set) var kit: PendingRecoveryKit?
    let mode: OnboardingMode
    let signIn: TelegramSignInModel

    @ObservationIgnored private let services: TrustServices
    @ObservationIgnored private let gate: AppGate
    @ObservationIgnored var onExit: (OnboardingExit) -> Void = { _ in }
    @ObservationIgnored private var creatingTask: Task<Void, Never>?
    /// Whether the person may skip the phone backup setup; a host without it leaves this `false`.
    @ObservationIgnored let offersBackupSetup: Bool

    init(services: TrustServices, gate: AppGate, mode: OnboardingMode, offersBackupSetup: Bool = false) {
        self.services = services
        self.gate = gate
        self.mode = mode
        self.offersBackupSetup = offersBackupSetup
        signIn = TelegramSignInModel(api: services.api)
        switch mode {
        case .firstRun: step = .welcome
        case .reconnect: step = .reconnect
        case .activateBackup, .createVault: step = .signIn
        }
        if mode == .activateBackup || mode == .createVault { skipSignInIfAuthorized() }
    }

    var isReconnect: Bool { mode == .reconnect }

    // MARK: - Welcome

    func start() { go(.signIn) }

    func confirmLocalMode() {
        gate.chooseLocalMode()
        onExit(.finished)
    }

    func join() { onExit(.join) }

    /// Back from sign-in returns to the welcome (or reconnect) screen.
    func backToStart() {
        switch mode {
        case .activateBackup, .createVault: onExit(.cancelled)
        case .reconnect: go(.reconnect)
        case .firstRun: go(.welcome)
        }
    }

    func later() { onExit(.cancelled) }

    // MARK: - Signed in

    func authorized(_ account: TelegramAccountResponse) {
        if mode == .reconnect {
            reconnected()
            return
        }
        self.account = account
        go(.creating)
        loadAvatar()
        create()
    }

    /// Creating a cloud is not idempotent: one attempt at a time, retried only by the person.
    func create() {
        guard creatingTask == nil else { return }
        creating = VaultCreatingState()
        creatingTask = Task { [weak self] in
            await self?.runCreate()
            self?.creatingTask = nil
        }
    }

    private func runCreate() async {
        let slow = Task { [weak self] in
            await trustPause(milliseconds: Self.slowAfterMilliseconds)
            if !Task.isCancelled { self?.creating.slow = true }
        }
        defer { slow.cancel() }
        let current = await settledStatus()
        if current?.reason == "device_removed" {
            onExit(.removedWhileAway)
            return
        }
        switch current?.state {
        case "locked":
            onExit(.existingVault)
            return
        case "ready", "bootstrapping":
            withBentoAnimation(.settle) { creating = VaultCreatingState(done: true) }
            await afterCreated()
            return
        default:
            break
        }
        // `POST /vault` blocks until it is over; `GET /vault` reports its steps meanwhile.
        let progress = Task { [weak self] in
            while !Task.isCancelled {
                await trustPause(milliseconds: Self.progressPollMilliseconds)
                guard let self, !Task.isCancelled else { return }
                if let steps = await trustCall({ try await self.services.api.vaultStatus() }).value?.creation?.steps {
                    let map = Dictionary(steps.map { ($0.step, $0.state) }, uniquingKeysWith: { _, last in last })
                    if map != creating.steps { withBentoAnimation(.settle) { creating.steps = map } }
                }
            }
        }
        let created = await trustCall { try await self.services.api.createVault() }
        progress.cancel()
        switch created {
        case let .ok(value):
            withBentoAnimation(.settle) {
                creating.done = true
                creating.slow = false
            }
            kit = PendingRecoveryKit(code: value.recoveryCode, qr: value.recoveryQr, createdAt: value.vault.createdAt)
            BentoHaptics.perform(.confirm)
            await trustPause(milliseconds: Self.donePauseMilliseconds)
            await afterCreated()
        case let .failed(problem):
            if problem.code == "vault_already_exists" {
                onExit(.existingVault)
            } else {
                withBentoAnimation(.settle) {
                    creating.failed = true
                    creating.slow = false
                }
                BentoHaptics.perform(.reject)
            }
        case .cancelled:
            break
        }
    }

    /// The backup is on. From the library the kit and backup setup are not asked here: Fotos keeps asking for the kit.
    private func afterCreated() async {
        if mode == .activateBackup {
            kit = nil
            finish()
            return
        }
        go(offersBackupSetup ? .backupSetup : .notifications)
    }

    func backupSetupDone() { go(.notifications) }

    /// After the notification step (granted, denied or skipped).
    func notificationsDone() { go(kit != nil ? .kit : .done) }

    /// Kit confirmed or `Más tarde`: forget the code.
    func kitDone() {
        kit = nil
        go(.done)
    }

    func finish() {
        gate.finishedSetup()
        onExit(.finished)
    }

    /// Signed in again: the cloud decides. After a lost session `/vault` says `bootstrapping` until one sync pull
    /// ran, so a removal posted meanwhile is found before the library opens.
    private func reconnected() {
        go(.checking)
        Task {
            let status = await settledStatus()
            if status?.reason == "device_removed" {
                onExit(.removedWhileAway)
            } else if status?.state == "locked" {
                onExit(.existingVault)
            } else if status?.state == "no_vault" {
                go(.creating)
                create()
            } else {
                finish()
            }
        }
    }

    // MARK: - Internals

    private func skipSignInIfAuthorized() {
        Task {
            guard let status = await trustCall({ try await self.services.api.accountStatus() }).value,
                  status.step == "authorized", let account = status.account, step == .signIn else { return }
            authorized(account)
        }
    }

    private func loadAvatar() {
        guard let binary = services.binary else { return }
        Task {
            if let data = await trustCall({ try await binary.accountAvatar() }).value ?? nil,
               let image = UIImage(data: data) {
                withBentoAnimation(.color) { avatar = image }
            }
        }
    }

    private func go(_ step: OnboardingStep) {
        guard step != self.step else { return }
        withBentoStepAnimation { self.step = step }
    }

    /// `/vault`, waiting (up to 30 s) while it is `bootstrapping`; `nil` when it cannot be read.
    private func settledStatus() async -> VaultStatusResponse? {
        var waited = 0
        while true {
            guard let status = await trustCall({ try await self.services.api.vaultStatus() }).value else { return nil }
            if status.state != "bootstrapping" || waited >= Self.settleMilliseconds { return status }
            await trustPause(milliseconds: Self.settlePollMilliseconds)
            waited += Self.settlePollMilliseconds
        }
    }
}
