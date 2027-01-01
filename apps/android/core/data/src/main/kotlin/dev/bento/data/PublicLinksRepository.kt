package dev.bento.data

import dev.bento.api.generated.BentoEndpoints
import dev.bento.api.generated.CreatePublicLinkRequest
import dev.bento.api.generated.PublicLinkResponse
import dev.bento.api.generated.PublicLinksResponse

/**
 * Enlaces públicos (`docs/api/public-links-contract.md`): the engine encrypts the photo, uploads only the ciphertext
 * and keeps the delete token; this phone lists its live links and can delete them early.
 */
class PublicLinksRepository(private val api: BentoEndpoints) {
    /** `available` is false when this engine cannot make links; [assetId] narrows the list to one photo. */
    suspend fun list(assetId: String? = null): PublicLinksResponse = api.listPublicLinks(assetId = assetId)

    suspend fun create(assetId: String, original: Boolean, days: Int, english: Boolean): PublicLinkResponse =
        api.createPublicLink(
            assetId,
            CreatePublicLinkRequest(
                lang = if (english) "en" else "es",
                quality = if (original) ORIGINAL else STANDARD,
                ttlDays = days.toLong()
            )
        )

    suspend fun delete(linkId: String) {
        api.deletePublicLink(linkId)
    }

    companion object {
        const val STANDARD = "standard"
        const val ORIGINAL = "original"

        /** Types a browser shows, so the original can go as is (the rest goes in standard size). */
        val SHOWABLE_TYPES = setOf("image/jpeg", "image/png", "image/webp", "image/gif", "image/avif")
    }
}
