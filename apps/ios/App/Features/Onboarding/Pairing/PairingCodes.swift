import BentoAPI
import Foundation
import SwiftUI

/// Pairing codes `NNNN-SSSS-SSSS` and their links (architecture/telegram-first.md § Code format; Android
/// `PairingCodes`).
enum PairingCodes {
    static let length = CrockfordCode.pairingLength

    /// Where a code came from. Join links are shown by a host and opened by a new device; add links
    /// (`bento://add?…`) are shown by a new device and only scanned by a host inside Ajustes › Dispositivos. Bare is
    /// a typed `XXXX-XXXX-XXXX`.
    enum Kind: Equatable {
        case join, add, bare
    }

    struct Scanned: Equatable {
        let code: String
        let kind: Kind
    }

    static func parse(_ raw: String) -> Scanned? {
        let value = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        let kind: Kind
        if isJoinPrefix(value) {
            kind = .join
        } else if isAddPrefix(value) {
            kind = .add
        } else if isBare(value) {
            kind = .bare
        } else {
            return nil
        }
        let code = CrockfordCode.normalize(CrockfordCode.extract(value))
        return code.count == length ? Scanned(code: code, kind: kind) : nil
    }

    /// Guest side (join screen): a join link or a bare code. A `bento://add` link is not a join code.
    static func fromScanOrPaste(_ raw: String) -> String? {
        guard let scanned = parse(raw), scanned.kind != .add else { return nil }
        return scanned.code
    }

    /// Host side ("Escanear código del otro equipo"): an add link or a bare code. A join link is another host's code.
    static func forAddDevice(_ raw: String) -> String? {
        guard let scanned = parse(raw), scanned.kind != .join else { return nil }
        return scanned.code
    }

    static func isJoinLink(_ raw: String) -> Bool { parse(raw)?.kind == .join }

    static func format(_ code: String) -> String { CrockfordCode.format(CrockfordCode.normalize(code)) }

    private static func isJoinPrefix(_ value: String) -> Bool {
        let lower = value.lowercased()
        if lower.hasPrefix("bento://join") { return true }
        guard lower.hasPrefix("https://") else { return false }
        let rest = lower.dropFirst("https://".count)
        guard let slash = rest.firstIndex(of: "/"), slash != rest.startIndex else { return false }
        return rest[slash...].hasPrefix("/join")
    }

    private static func isAddPrefix(_ value: String) -> Bool {
        let lower = value.lowercased()
        guard lower.hasPrefix("bento://add") else { return false }
        let next = lower.dropFirst("bento://add".count).first
        return next == nil || "/?#".contains(next!)
    }

    private static func isBare(_ value: String) -> Bool {
        let parts = value.split(separator: "-", omittingEmptySubsequences: false)
        return parts.count == 3 && parts.allSatisfy { part in
            part.count == 4 && part.allSatisfy { $0.isASCII && ($0.isLetter || $0.isNumber) }
        }
    }
}

/// Backend and relay error codes grouped into what a person can act on (Android `pairingProblem`, web
/// `pairingErrors.ts`).
enum PairingProblem: Hashable {
    case wrongCode, notFound, relayUnavailable, rateLimited, telegramLogin, network, requestTaken, vaultAmbiguous
    case deviceRemoved, numberMismatch, generic

    init(code: String?) {
        let value = (code ?? "").lowercased()
        func has(_ part: String) -> Bool { value.contains(part) }
        if value.isEmpty {
            self = .generic
        } else if value == "pairing_request_taken" {
            self = .requestTaken
        } else if value == "pairing_vault_ambiguous" {
            self = .vaultAmbiguous
        } else if value == "pairing_device_removed" {
            self = .deviceRemoved
        } else if value == "pairing_number_mismatch" {
            self = .numberMismatch
        } else if has("relay") || value == "pairing_unavailable" || value == "storage_unavailable" {
            self = .relayUnavailable
        } else if has("rate_limit") || has("flood") {
            self = .rateLimited
        } else if has("room_not_found") || has("not_found") || has("expired") {
            self = .notFound
        } else if has("telegram_login") || has("login_failed") {
            self = .telegramLogin
        } else if has("network") || has("timeout") || has("offline") || value == APIProblem.engine {
            self = .network
        } else if ["code", "mismatch", "confirm", "spake", "protocol"].contains(where: has) {
            self = .wrongCode
        } else {
            self = .generic
        }
    }

    var text: LocalizedStringKey {
        switch self {
        case .wrongCode:
            "El código no coincide. Revisa que lo escribiste bien o genera uno nuevo en tu otro dispositivo."
        case .notFound: "Este código ya no es válido. Genera uno nuevo en tu otro dispositivo."
        case .relayUnavailable:
            """
            No pudimos usar el servicio de emparejamiento. Inicia sesión en Telegram en este teléfono y pide acceso a \
            tus otros dispositivos.
            """
        case .rateLimited: "Hubo demasiados intentos. Espera un momento e inténtalo otra vez."
        case .telegramLogin:
            "No se pudo iniciar sesión en Telegram desde el otro dispositivo. Inténtalo otra vez."
        case .network: "No hay conexión. Comprueba internet en los dos dispositivos e inténtalo otra vez."
        case .requestTaken:
            "Otro dispositivo respondió a esta solicitud. Si no fuiste tú, cancela en el dispositivo nuevo."
        case .vaultAmbiguous:
            """
            Tu cuenta de Telegram tiene varias nubes de Bento y no sabemos a cuál unirte. Usa un código de \
            emparejamiento o tu código de recuperación.
            """
        case .deviceRemoved:
            """
            Ese dispositivo se quitó de tu nube, así que no puede volver con la misma identidad. Inténtalo otra vez \
            desde el dispositivo nuevo para que se una como uno nuevo.
            """
        case .numberMismatch:
            """
            Ese no era el número, así que no se compartió nada. Si fuiste tú, vuelve a intentarlo desde el \
            dispositivo nuevo. Para entrar otra vez con tu teléfono, espera 15 minutos o usa el código QR.
            """
        case .generic: "Algo falló durante el emparejamiento. Inténtalo otra vez."
        }
    }

    /// The same text for VoiceOver announcements.
    var spoken: String {
        switch self {
        case .wrongCode:
            String(localized: "El código no coincide. Revisa que lo escribiste bien o genera uno nuevo en tu otro dispositivo.")
        case .notFound: String(localized: "Este código ya no es válido. Genera uno nuevo en tu otro dispositivo.")
        case .relayUnavailable:
            String(localized: """
            No pudimos usar el servicio de emparejamiento. Inicia sesión en Telegram en este teléfono y pide acceso a \
            tus otros dispositivos.
            """)
        case .rateLimited: String(localized: "Hubo demasiados intentos. Espera un momento e inténtalo otra vez.")
        case .telegramLogin:
            String(localized: "No se pudo iniciar sesión en Telegram desde el otro dispositivo. Inténtalo otra vez.")
        case .network:
            String(localized: "No hay conexión. Comprueba internet en los dos dispositivos e inténtalo otra vez.")
        case .requestTaken:
            String(localized: "Otro dispositivo respondió a esta solicitud. Si no fuiste tú, cancela en el dispositivo nuevo.")
        case .vaultAmbiguous:
            String(localized: """
            Tu cuenta de Telegram tiene varias nubes de Bento y no sabemos a cuál unirte. Usa un código de \
            emparejamiento o tu código de recuperación.
            """)
        case .deviceRemoved:
            String(localized: """
            Ese dispositivo se quitó de tu nube, así que no puede volver con la misma identidad. Inténtalo otra vez \
            desde el dispositivo nuevo para que se una como uno nuevo.
            """)
        case .numberMismatch:
            String(localized: """
            Ese no era el número, así que no se compartió nada. Si fuiste tú, vuelve a intentarlo desde el \
            dispositivo nuevo. Para entrar otra vez con tu teléfono, espera 15 minutos o usa el código QR.
            """)
        case .generic: String(localized: "Algo falló durante el emparejamiento. Inténtalo otra vez.")
        }
    }
}

/// Pairing session rules shared by the guest and host screens (Android `PairingRepository`).
enum PairingSession {
    static let pollMilliseconds = 1_000
    static let terminal: Set<String> = ["completed", "rejected", "failed", "expired", "cancelled"]

    static func isTerminal(_ pairing: PairingResponse) -> Bool { terminal.contains(pairing.state) }

    /// A Sync-channel guest must confirm itself before any access is accepted: with emojis once they are shown,
    /// with a number once the other device approved ("¿Fuiste tú?").
    static func needsGuestConfirmation(_ pairing: PairingResponse) -> Bool {
        pairing.role == "guest" && pairing.transport == "telegram" && pairing.state == "awaiting_approval"
            && pairing.sas != nil && (pairing.number == nil || pairing.hostApproved)
    }

    /// A Sync-channel guest that shows a number for the person to type on the other device.
    static func showsGuestNumber(_ pairing: PairingResponse) -> Bool {
        pairing.role == "guest" && pairing.transport == "telegram" && pairing.state == "awaiting_approval"
            && pairing.number != nil
    }

    /// Follows `GET /pairing/{id}` every second until the session ends. `current` is the screen's latest copy: a
    /// late poll never undoes a local decision that already ended it. A 404 (engine restarted) ends it as
    /// `failed` / `pairing_not_found`; other errors are retried on the next tick.
    @MainActor
    static func follow(
        _ api: BentoEndpoints,
        id: String,
        current: @MainActor () -> PairingResponse?,
        onUpdate: @MainActor (PairingResponse) -> Void
    ) async {
        while !Task.isCancelled {
            await trustPause(milliseconds: pollMilliseconds)
            guard !Task.isCancelled, let local = current(), !isTerminal(local) else { return }
            switch await trustCall({ try await api.getPairing(pairingId: id) }) {
            case let .ok(next):
                guard !Task.isCancelled else { return }
                onUpdate(next)
                if isTerminal(next) { return }
            case let .failed(problem) where problem.status == 404:
                var ended = local
                ended.state = "failed"
                ended.error = PairingErrorResponse(code: "pairing_not_found", message: "")
                onUpdate(ended)
                return
            case .failed:
                continue
            case .cancelled:
                return
            }
        }
    }
}
