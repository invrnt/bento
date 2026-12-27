package dev.bento.trust

import dev.bento.api.generated.BentoEndpoints
import dev.bento.api.generated.PairingApproveRequest
import dev.bento.api.generated.PairingJoinRequest
import dev.bento.api.generated.PairingRequestItem
import dev.bento.api.generated.PairingResponse
import dev.bento.api.generated.SyncStatusResponse
import javax.inject.Inject
import javax.inject.Singleton

/**
 * `/api/pairing*` (api/telegram-first-endpoints.md § Pairing). Sessions live in the engine's memory; a restarted
 * engine forgets them (`GET` answers 404, shown as "Este código ya no es válido").
 */
@Singleton
class PairingRepository @Inject constructor(private val api: BentoEndpoints) {
    // Host (this phone shows the code).
    suspend fun host(): PairingResponse = api.hostPairing()

    suspend fun approve(id: String): PairingResponse = api.approvePairing(id, PairingApproveRequest())

    suspend fun reject(id: String): PairingResponse = api.rejectPairing(id)

    /**
     * Reverse flow: join the room a new device opened by showing its code (`bento://add…`). Only called from the
     * in-app scanner/code field, never from a deep link (telegram-first.md § Reverse relay flow).
     */
    suspend fun addDevice(codeOrLink: String): PairingResponse = api.addDeviceByCode(PairingJoinRequest(codeOrLink))

    // Guest (this phone joins).
    suspend fun join(codeOrLink: String): PairingResponse = api.joinPairing(PairingJoinRequest(codeOrLink))

    /** Sync-channel fallback ("Pedir acceso a mis otros dispositivos"); needs Telegram sign-in. */
    suspend fun request(): PairingResponse = api.requestPairing()

    /** Fallback guest pressed `Coinciden`. */
    suspend fun confirm(id: String): PairingResponse = api.confirmPairing(id)

    suspend fun get(id: String): PairingResponse = api.getPairing(id)

    /** Cancel ("No coinciden", leaving the screen). */
    suspend fun cancel(id: String): PairingResponse = api.cancelPairing(id)

    // Fallback requests seen by this phone as host.
    suspend fun requests(): List<PairingRequestItem> = api.listPairingRequests().items

    suspend fun review(requestId: String): PairingResponse = api.reviewPairingRequest(requestId)

    /** [number]: the one the person tapped when the review shows `numberChoices` (a wrong one refuses it). */
    suspend fun approveRequest(requestId: String, number: Long? = null): PairingResponse =
        api.approvePairingRequest(requestId, PairingApproveRequest(number = number))

    suspend fun rejectRequest(requestId: String): PairingResponse = api.rejectPairingRequest(requestId)

    suspend fun syncStatus(): SyncStatusResponse = api.syncStatus()

    /**
     * Follows `GET /pairing/{id}` every [intervalMs] until the session ends. [current] is the screen's latest copy:
     * a late poll never undoes a local decision that already ended it. A 404 (engine restarted) ends it as
     * `failed` / `pairing_not_found`; other errors are retried on the next tick.
     */
    suspend fun follow(
        id: String,
        current: () -> PairingResponse?,
        onUpdate: (PairingResponse) -> Unit,
        intervalMs: Long = POLL_MS
    ) {
        while (true) {
            kotlinx.coroutines.delay(intervalMs)
            val local = current() ?: return
            if (isTerminal(local)) return
            val next = fetch(id, local)
            if (next != null) {
                onUpdate(next)
                if (isTerminal(next)) return
            }
        }
    }

    private suspend fun fetch(id: String, local: PairingResponse): PairingResponse? = try {
        get(id)
    } catch (cancel: kotlinx.coroutines.CancellationException) {
        throw cancel
    } catch (error: dev.bento.api.ApiException) {
        if (error is dev.bento.api.ApiException.Http && error.status == HTTP_NOT_FOUND) {
            local.copy(state = "failed", error = dev.bento.api.generated.PairingErrorResponse("pairing_not_found", ""))
        } else {
            null
        }
    }

    companion object {
        const val POLL_MS = 1_000L
        private const val HTTP_NOT_FOUND = 404
        val TERMINAL = setOf("completed", "rejected", "failed", "expired", "cancelled")

        fun isTerminal(pairing: PairingResponse): Boolean = pairing.state in TERMINAL

        /**
         * A Sync-channel guest must confirm itself before any access is accepted: with emojis once they are shown,
         * with a number once the other device approved ("¿Fuiste tú?").
         */
        fun needsGuestConfirmation(p: PairingResponse): Boolean =
            p.role == "guest" && p.transport == "telegram" && p.state == "awaiting_approval" && p.sas != null &&
                (p.number == null || p.hostApproved)

        /** A Sync-channel guest that shows a number for the person to tap on the other device. */
        fun showsGuestNumber(p: PairingResponse): Boolean =
            p.role == "guest" && p.transport == "telegram" && p.state == "awaiting_approval" && p.number != null
    }
}
