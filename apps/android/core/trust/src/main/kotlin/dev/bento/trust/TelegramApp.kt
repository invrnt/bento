package dev.bento.trust

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.net.Uri

/** The Telegram app on this phone: login-token links, opening it to read the code, password help. */
object TelegramApp {
    private const val PROBE = "tg://login?token=probe"
    private const val PASSWORD_HELP = "https://telegram.org/faq#q-i-forgot-my-password"

    fun canOpenLogin(context: Context): Boolean =
        runCatching {
            context.packageManager.queryIntentActivities(Intent(Intent.ACTION_VIEW, Uri.parse(PROBE)), 0).isNotEmpty()
        }.getOrDefault(false)

    fun openLogin(context: Context, url: String): Boolean = try {
        context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        true
    } catch (_: ActivityNotFoundException) {
        false
    }

    /** Opens Telegram directly on its official service-code chat (uid 777000), falling back to the app home. */
    fun open(context: Context): Boolean {
        for (uri in listOf("tg://openmessage?user_id=777000", "tg://user?id=777000")) {
            val intent = Intent(Intent.ACTION_VIEW, Uri.parse(uri)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            if (runCatching { context.startActivity(intent) }.isSuccess) return true
        }
        val pm = context.packageManager
        val target =
            runCatching { pm.queryIntentActivities(Intent(Intent.ACTION_VIEW, Uri.parse(PROBE)), 0) }.getOrNull()
                ?.firstOrNull()?.activityInfo?.packageName ?: return false
        val launch = pm.getLaunchIntentForPackage(target) ?: return false
        return runCatching { context.startActivity(launch.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) }.isSuccess
    }

    fun openPasswordHelp(context: Context) {
        runCatching {
            context.startActivity(
                Intent(Intent.ACTION_VIEW, Uri.parse(PASSWORD_HELP)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            )
        }
    }
}
