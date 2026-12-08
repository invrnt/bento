package dev.bento.feature.recovery

import android.app.Activity
import android.content.Context
import dev.bento.trust.findActivity as trustFindActivity

/**
 * Forwards to `dev.bento.trust.findActivity` for feature:settings `SettingsScreen.kt`, the last file that imports it
 * from here. Delete this file (and settings' dependency on feature:recovery) once that import points at core:trust.
 */
fun Context.findActivity(): Activity? = trustFindActivity()
