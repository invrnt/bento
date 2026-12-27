package dev.bento.data

import dev.bento.api.generated.BentoEndpoints
import dev.bento.api.generated.PhoneRegistrationRequest
import dev.bento.api.generated.PushTarget
import dev.bento.background.PhoneMailbox
import dev.bento.background.PushAddress

/** `/api/pairing/phone/...` for the push wake-ups (api/telegram-first-endpoints.md § Phone sign-in). */
class PhoneMailboxApi(private val api: BentoEndpoints) : PhoneMailbox {
    override suspend fun register(address: PushAddress) {
        api.registerPhone(PhoneRegistrationRequest(push = address.toTarget()))
    }

    override suspend fun wake() {
        api.wakeForPhoneRequests()
    }

    companion object {
        fun PushAddress.toTarget(): PushTarget = when (this) {
            is PushAddress.Fcm -> PushTarget(type = "fcm", token = token)
            is PushAddress.WebPush -> PushTarget(type = "webpush", endpoint = endpoint, p256dh = p256dh, auth = auth)
        }
    }
}
