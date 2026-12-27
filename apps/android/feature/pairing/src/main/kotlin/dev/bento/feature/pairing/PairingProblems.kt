package dev.bento.feature.pairing

/** Backend/relay error codes grouped into what a person can act on (apps/web `pairingErrors.ts`). */
enum class PairingProblem {
    WrongCode,
    NotFound,
    RelayUnavailable,
    RateLimited,
    TelegramLogin,
    Network,
    RequestTaken,
    VaultAmbiguous,
    DeviceRemoved,
    NumberMismatch,
    Generic
}

@Suppress("CyclomaticComplexMethod")
fun pairingProblem(code: String?): PairingProblem {
    val value = code.orEmpty().lowercase()
    return when {
        value.isEmpty() -> PairingProblem.Generic

        value == "pairing_request_taken" -> PairingProblem.RequestTaken

        value == "pairing_vault_ambiguous" -> PairingProblem.VaultAmbiguous

        value == "pairing_device_removed" -> PairingProblem.DeviceRemoved

        value == "pairing_number_mismatch" -> PairingProblem.NumberMismatch

        "relay" in value || value == "pairing_unavailable" || value == "storage_unavailable" ->
            PairingProblem.RelayUnavailable

        "rate_limit" in value || "flood" in value -> PairingProblem.RateLimited

        "room_not_found" in value || "not_found" in value || "expired" in value -> PairingProblem.NotFound

        "telegram_login" in value || "login_failed" in value -> PairingProblem.TelegramLogin

        "network" in value || "timeout" in value || "offline" in value || value == "engine_unavailable" ->
            PairingProblem.Network

        listOf("code", "mismatch", "confirm", "spake", "protocol").any { it in value } -> PairingProblem.WrongCode

        else -> PairingProblem.Generic
    }
}

fun pairingProblemText(problem: PairingProblem): Int = when (problem) {
    PairingProblem.WrongCode -> dev.bento.strings.R.string.pairing_problem_wrong_code
    PairingProblem.NotFound -> dev.bento.strings.R.string.pairing_problem_not_found
    PairingProblem.RelayUnavailable -> dev.bento.strings.R.string.pairing_problem_relay
    PairingProblem.RateLimited -> dev.bento.strings.R.string.pairing_problem_rate_limited
    PairingProblem.TelegramLogin -> dev.bento.strings.R.string.pairing_problem_telegram_login
    PairingProblem.Network -> dev.bento.strings.R.string.pairing_problem_network
    PairingProblem.RequestTaken -> dev.bento.strings.R.string.pairing_problem_request_taken
    PairingProblem.VaultAmbiguous -> dev.bento.strings.R.string.pairing_problem_vault_ambiguous
    PairingProblem.DeviceRemoved -> dev.bento.strings.R.string.pairing_problem_device_removed
    PairingProblem.NumberMismatch -> dev.bento.strings.R.string.pairing_problem_number_mismatch
    PairingProblem.Generic -> dev.bento.strings.R.string.pairing_problem_generic
}
