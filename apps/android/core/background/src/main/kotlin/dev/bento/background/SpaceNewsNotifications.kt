package dev.bento.background

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.Context
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import dev.bento.designsystem.R as DesignR
import dev.bento.designsystem.format.SpaceNewsText
import dev.bento.strings.R as StringsR

/** Tells the person what others added to their shared spaces; filled in by `core/data`, which knows the spaces. */
interface SpaceNewsCheck {
    /** False without shared spaces or without permission to post: the engine is not even started for it. */
    val wanted: Boolean

    suspend fun check()
}

/** What one person added to a space in a day. [key] is the same while it grows, so it replaces what was posted. */
data class SpaceNews(
    val spaceId: String,
    val space: String?,
    val key: String,
    val person: String?,
    val count: Int,
    val mediaCount: Int
)

interface SpaceNewsPoster {
    fun canPost(): Boolean

    fun post(news: SpaceNews)

    /** Takes away what was posted about any space that is not in [spaceIds]: it ended or was left. */
    fun keepOnly(spaceIds: Set<String>)
}

/** "Carlos añadió 24 fotos a Familia": opens Fotos of that space. */
class AndroidSpaceNewsPoster(private val context: Context) : SpaceNewsPoster {
    override fun canPost(): Boolean = BentoNotifications.canPost(context)

    @android.annotation.SuppressLint("MissingPermission")
    override fun post(news: SpaceNews) {
        if (!canPost()) return
        createChannel()
        NotificationManagerCompat.from(context).notify("${news.spaceId}:${news.key}", ID, build(news))
    }

    override fun keepOnly(spaceIds: Set<String>) {
        val manager = context.getSystemService(NotificationManager::class.java)
        manager.activeNotifications
            .filter { it.id == ID && it.tag?.substringBefore(':') !in spaceIds }
            .forEach { manager.cancel(it.tag, ID) }
    }

    fun build(news: SpaceNews): Notification {
        val text =
            SpaceNewsText.inSpace(context.resources, news.person, news.count, news.mediaCount, news.space)
        return NotificationCompat.Builder(context, CHANNEL)
            .setSmallIcon(DesignR.drawable.ic_stat_bento)
            .setContentTitle(text)
            .setCategory(NotificationCompat.CATEGORY_SOCIAL)
            .setAutoCancel(true)
            .setOnlyAlertOnce(true)
            .setContentIntent(BentoNotifications.openApp(context, OpenTarget.SpaceNews(news.spaceId)))
            // Names of people and spaces are not for a locked screen that hides private content.
            .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
            .setPublicVersion(publicVersion())
            .build()
    }

    private fun publicVersion(): Notification = NotificationCompat.Builder(context, CHANNEL)
        .setSmallIcon(DesignR.drawable.ic_stat_bento)
        .setContentTitle(context.getString(StringsR.string.spaces_news_public))
        .setCategory(NotificationCompat.CATEGORY_SOCIAL)
        .build()

    /** Made with the first one, so phones without shared spaces never see the channel. */
    private fun createChannel() {
        val channel = NotificationChannel(
            CHANNEL,
            context.getString(StringsR.string.spaces_news_channel),
            NotificationManager.IMPORTANCE_DEFAULT
        ).apply { description = context.getString(StringsR.string.spaces_news_channel_body) }
        context.getSystemService(NotificationManager::class.java).createNotificationChannel(channel)
    }

    companion object {
        const val CHANNEL = "space_news"
        private const val ID = 4000
    }
}
