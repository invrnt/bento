package dev.bento.data

import dev.bento.api.generated.BentoEndpoints
import dev.bento.api.generated.CreateAlbumLinkRequest
import dev.bento.api.generated.CreatePublicLinkRequest
import dev.bento.api.generated.PublicLinkResponse
import dev.bento.api.generated.PublicLinksResponse

/**
 * Enlaces públicos (`docs/api/public-links-contract.md`): the engine encrypts the photo, video or album, uploads only
 * the ciphertext and keeps the delete token; this phone lists its live links and can delete them early.
 */
class PublicLinksRepository(private val api: BentoEndpoints) {
    /**
     * `available` is false when this engine cannot make links; [assetId] narrows the list to one photo's or video's
     * own links, [albumId] to an album's.
     */
    suspend fun list(assetId: String? = null, albumId: String? = null): PublicLinksResponse =
        api.listPublicLinks(albumId = albumId, assetId = assetId)

    /** One link for an album: photos in standard size, videos in 720p, at most [MAX_ALBUM_ITEMS]. */
    suspend fun createAlbum(
        albumId: String,
        title: String,
        assetIds: List<String>,
        days: Int,
        english: Boolean
    ): PublicLinkResponse = api.createAlbumPublicLink(
        CreateAlbumLinkRequest(
            albumId = albumId,
            assetIds = assetIds,
            lang = if (english) "en" else "es",
            title = title,
            ttlDays = days.toLong()
        )
    )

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
        const val KIND_VIDEO = "video"
        const val KIND_ALBUM = "album"

        /** An album link holds at most this many photos and videos (the engine's `MAX_ALBUM_ITEMS`). */
        const val MAX_ALBUM_ITEMS = 50
        const val ORIGINAL = "original"

        /** Types a browser shows, so the original can go as is (the rest goes in standard size). */
        val SHOWABLE_TYPES = setOf("image/jpeg", "image/png", "image/webp", "image/gif", "image/avif")
    }
}
