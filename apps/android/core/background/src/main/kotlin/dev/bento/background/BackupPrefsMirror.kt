package dev.bento.background

import android.content.Context
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/**
 * Mirror of the backup policy readable without starting the engine (photo-backup-contract §4.2). Written by
 * feature/settings on every policy/source change; read by [BackupWorker] and [BootReceiver]. Also keeps whether a
 * user-initiated transfer (initial backup) is still unfinished, so a reboot can resume it.
 */
object BackupPrefsMirror {
    /** [known] is false until feature/settings first wrote the mirror. */
    data class Snapshot(val enabled: Boolean, val sourceCount: Int, val known: Boolean = true)

    private const val FILE = "bento_backup_mirror"
    private const val KEY_ENABLED = "enabled"
    private const val KEY_SOURCES = "source_count"
    private const val KEY_TRANSFER_PENDING = "transfer_pending"

    private fun prefs(context: Context) = context.applicationContext.getSharedPreferences(FILE, Context.MODE_PRIVATE)

    suspend fun write(context: Context, enabled: Boolean, sourceCount: Int) {
        withContext(Dispatchers.IO) {
            prefs(context).edit()
                .putBoolean(KEY_ENABLED, enabled)
                .putInt(KEY_SOURCES, sourceCount.coerceAtLeast(0))
                .commit()
        }
    }

    fun read(context: Context): Snapshot {
        val prefs = prefs(context)
        if (!prefs.contains(KEY_ENABLED)) return Snapshot(enabled = false, sourceCount = 0, known = false)
        return Snapshot(prefs.getBoolean(KEY_ENABLED, false), prefs.getInt(KEY_SOURCES, 0))
    }

    internal fun setTransferPending(context: Context, pending: Boolean) {
        prefs(context).edit().putBoolean(KEY_TRANSFER_PENDING, pending).apply()
    }

    internal fun isTransferPending(context: Context): Boolean = prefs(context).getBoolean(KEY_TRANSFER_PENDING, false)
}

/** Pure gates over a [BackupPrefsMirror.Snapshot] (JVM tested). */
object BackupGate {
    /**
     * The backup worker starts the engine only for an enabled backup with at least one source. An unknown mirror (never
     * written yet, e.g. right after an update or before Ajustes opened) never blocks: the engine decides.
     */
    fun shouldRun(snapshot: BackupPrefsMirror.Snapshot): Boolean =
        !snapshot.known || (snapshot.enabled && snapshot.sourceCount > 0)

    /** The media content trigger stays armed while the backup is enabled (a source may be added later) or unknown. */
    fun shouldRearm(snapshot: BackupPrefsMirror.Snapshot): Boolean = !snapshot.known || snapshot.enabled
}
