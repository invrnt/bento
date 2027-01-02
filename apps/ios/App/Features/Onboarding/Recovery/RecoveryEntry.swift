import BentoAPI
import BentoDesign
import Observation
import SwiftUI

/// Recovery codes: 36 Crockford Base32 characters shown as 9 groups of 4 (architecture/telegram-first.md; Android
/// `RecoveryCodes`). The code lives in memory only: never logged, never persisted.
enum RecoveryCodes {
    static let length = CrockfordCode.recoveryLength
    static let group = CrockfordCode.groupSize
    static let scheme = "bento-recovery:"

    static func groups(_ code: String) -> [String] { CrockfordCode.groups(CrockfordCode.normalize(code), size: group) }

    static func format(_ code: String) -> String { groups(code).joined(separator: "-") }

    /// Whether `typed` is the whole of `code`, ignoring case, separators and the I/L/O aliases.
    static func matches(_ code: String, typed: String) -> Bool {
        let expected = CrockfordCode.normalize(code)
        return !expected.isEmpty && CrockfordCode.normalize(typed) == expected
    }

    /// 1-based number of the first group of `typed` that differs from `code`, or `nil` when every group matches.
    static func firstMismatchedGroup(_ code: String, typed: String) -> Int? {
        let expected = groups(code)
        let actual = groups(typed)
        guard let index = expected.indices.first(where: { $0 >= actual.count || actual[$0] != expected[$0] }) else {
            return nil
        }
        return index + 1
    }

    /// The kit's QR payload `bento-recovery:<code>`; anything else (a pairing link, a URL) is not a recovery code.
    static func fromScan(_ raw: String) -> String? {
        let value = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard value.lowercased().hasPrefix(scheme) else { return nil }
        let code = CrockfordCode.normalize(String(value.dropFirst(scheme.count)))
        return code.count == length ? code : nil
    }

    /// Typos caught by the checksum vs. a valid code of another vault (web `recoveryErrorKey`).
    static func isChecksumProblem(_ code: String) -> Bool {
        ["checksum", "format", "malformed", "validation_failed"].contains { code.contains($0) }
    }

    /// VoiceOver reads the characters spaced so they are spelled out, one group at a time.
    static func spoken(_ code: String) -> String {
        groups(code).map { $0.map(String.init).joined(separator: " ") }.joined(separator: ", ")
    }
}

enum RecoveryUnlockError: Equatable {
    case checksum, invalid, failed

    init(_ problem: APIProblem) {
        if RecoveryCodes.isChecksumProblem(problem.code) {
            self = .checksum
        } else if problem.code == "recovery_code_invalid" {
            self = .invalid
        } else {
            self = .failed
        }
    }
}

/// `POST /vault/unlock` with the kit's code (Android `RecoveryEntryViewModel`).
@MainActor
@Observable
final class RecoveryEntryModel {
    var code = ""
    var scanning = false
    private(set) var unlocking = false
    private(set) var error: RecoveryUnlockError?
    private(set) var unlocked = false

    @ObservationIgnored private let api: BentoEndpoints

    init(api: BentoEndpoints) {
        self.api = api
    }

    func clearError() {
        if error != nil { withBentoAnimation(.color) { error = nil } }
    }

    func unlock() {
        let normalized = CrockfordCode.normalize(code)
        guard normalized.count == RecoveryCodes.length, !unlocking else { return }
        unlocking = true
        error = nil
        Task {
            let body = RecoveryCodeRequest(recoveryCode: RecoveryCodes.format(normalized))
            switch await trustCall({ try await self.api.unlockVault(body: body) }) {
            case .ok:
                unlocking = false
                code = ""
                BentoHaptics.perform(.confirm)
                unlocked = true
            case let .failed(problem):
                unlocking = false
                withBentoAnimation(.settle) { error = RecoveryUnlockError(problem) }
            case .cancelled:
                unlocking = false
            }
        }
    }

    func scanned(_ value: String) {
        code = value
        withBentoAnimation(.settle) { scanning = false }
        unlock()
    }
}

/// Recovery code entry (product/android.md §4.2 "Without the other device"): 9 groups, paste, or scan the kit's
/// `bento-recovery:` QR. Hidden while the screen is recorded or mirrored.
struct RecoveryEntryView: View {
    @Bindable var model: RecoveryEntryModel
    let onUnlocked: () -> Void
    var onBack: (() -> Void)?

    private var fieldError: String? {
        switch model.error {
        case .checksum?: String(localized: "Revisa el código: algún carácter no es correcto.")
        case .invalid?: String(localized: "Ese código no abre esta nube. Revísalo e inténtalo otra vez.")
        default: nil
        }
    }

    var body: some View {
        SetupScaffold(
            "Escribe tu código de recuperación",
            message: "Está en tu kit de recuperación de Bento: 9 grupos de 4 caracteres.",
            hero: .icon("lifepreserver"),
            onBack: onBack
        ) {
            if model.scanning {
                VStack(spacing: BentoSpacing.s3) {
                    QRScannerPanel(
                        hint: "Apunta al código QR de tu kit de recuperación.",
                        rejectedMessage: "Ese QR no es un kit de recuperación de Bento.",
                        accept: { RecoveryCodes.fromScan($0) != nil },
                        onCode: { payload in
                            if let code = RecoveryCodes.fromScan(payload) { model.scanned(code) }
                        }
                    )
                    BentoButton("Escribir el código", icon: .edit, variant: .ghost) {
                        withBentoAnimation(.settle) { model.scanning = false }
                    }
                }
                .transition(.opacity)
            } else {
                VStack(alignment: .leading, spacing: BentoSpacing.s3) {
                    CrockfordCodeField(
                        label: "Código de recuperación",
                        code: $model.code,
                        length: RecoveryCodes.length,
                        hint: "Puedes escribirlo con o sin guiones, pegarlo o escanear el QR del kit.",
                        error: fieldError,
                        autofocus: false,
                        onComplete: { _ in model.unlock() }
                    )
                    .disabled(model.unlocking)
                    .accessibilityIdentifier("recovery-code")
                    HStack(spacing: BentoSpacing.s2) {
                        if model.code.isEmpty {
                            CodePasteButton { text in
                                model.code = RecoveryCodes.fromScan(text)
                                    ?? CrockfordCode.fromInput(text, length: RecoveryCodes.length)
                            }
                        }
                        if ScannerCameraAccess.current != .unavailable {
                            BentoButton("Escanear el QR del kit", icon: .scan, size: .small) {
                                withBentoAnimation(.settle) { model.scanning = true }
                            }
                        }
                    }
                    if model.error == .failed {
                        BentoCallout(
                            tone: .danger,
                            message: "No se pudo desbloquear tu nube. Comprueba tu conexión e inténtalo otra vez.",
                            announce: String(localized: """
                            No se pudo desbloquear tu nube. Comprueba tu conexión e inténtalo otra vez.
                            """)
                        )
                    }
                }
                .transition(.opacity)
            }
        } actions: {
            BentoButton("Desbloquear", icon: .unlock, variant: .primary, size: .large, fullWidth: true,
                        isLoading: model.unlocking, action: model.unlock)
                .disabled(CrockfordCode.normalize(model.code).count != RecoveryCodes.length)
                .accessibilityIdentifier("recovery-unlock")
        }
        .bentoSensitive()
        .bentoAnimation(.settle, value: model.scanning)
        .onChange(of: model.code) { _, _ in model.clearError() }
        .onChange(of: model.unlocked) { _, unlocked in
            if unlocked { onUnlocked() }
        }
    }
}

/// The 9 groups, 3 per row, on a sunken tray; VoiceOver reads one sentence with the characters spelled out.
struct RecoveryCodeGroups: View {
    let code: String
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var shown = false

    var body: some View {
        let groups = RecoveryCodes.groups(code)
        let rows = stride(from: 0, to: groups.count, by: 3).map { Array(groups[$0..<min($0 + 3, groups.count)]) }
        VStack(spacing: BentoSpacing.s2) {
            ForEach(Array(rows.enumerated()), id: \.offset) { rowIndex, row in
                HStack(spacing: BentoSpacing.s2) {
                    ForEach(Array(row.enumerated()), id: \.offset) { column, group in
                        let index = rowIndex * 3 + column
                        Text(verbatim: group)
                            .bentoFont(.monoLarge)
                            .foregroundStyle(BentoColor.ink)
                            .lineLimit(1)
                            .minimumScaleFactor(0.6)
                            .frame(maxWidth: .infinity)
                            .padding(.vertical, 10)
                            .background(BentoColor.raised, in: BentoShape.rounded(BentoRadius.md))
                            .overlay { BentoShape.rounded(BentoRadius.md).strokeBorder(BentoColor.line, lineWidth: 1) }
                            .opacity(shown ? 1 : 0)
                            .offset(y: shown || reduceMotion ? 0 : 6)
                            .animation(reduceMotion ? .easeOut(duration: 0.12)
                                : .spring(response: 0.42, dampingFraction: 0.82).delay(Double(index) * 0.035),
                                value: shown)
                    }
                }
            }
        }
        .padding(10)
        .background(BentoColor.sunken, in: BentoShape.card)
        .overlay { BentoShape.card.strokeBorder(BentoColor.line, lineWidth: 1) }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text("Código de recuperación: \(RecoveryCodes.spoken(code))"))
        .onAppear { shown = true }
    }
}

#Preview("Entry") {
    RecoveryEntryView(model: RecoveryEntryModel(api: BentoEndpoints(transport: OnboardingPreviewTransport())), onUnlocked: {})
}

#Preview("Groups") {
    RecoveryCodeGroups(code: "ABCD1234EFGH5678JKMN9012PQRS3456TVWX")
        .padding()
}
