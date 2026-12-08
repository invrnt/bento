package dev.bento.data

import android.content.Context
import androidx.datastore.preferences.core.booleanPreferencesKey
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.stringPreferencesKey
import androidx.datastore.preferences.preferencesDataStore
import dagger.hilt.android.qualifiers.ApplicationContext
import java.time.LocalDate
import javax.inject.Inject
import javax.inject.Singleton
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.map

private val Context.memoriesPrefs by preferencesDataStore(name = "bento_memories")

/**
 * Recuerdos settings (D6), local to this phone: the off switch (Ajustes › Fotos wires [setEnabled]) and the day the
 * card was last dismissed (it comes back the next day with that day's memory).
 */
@Singleton
class MemoriesPreferences @Inject constructor(@ApplicationContext private val context: Context) {
    val enabled: Flow<Boolean> = context.memoriesPrefs.data.map { it[ENABLED] ?: true }

    /** Local date (`YYYY-MM-DD`) of the last dismiss, or null. */
    val dismissedDay: Flow<String?> = context.memoriesPrefs.data.map { it[DISMISSED_DAY] }

    suspend fun setEnabled(enabled: Boolean) {
        context.memoriesPrefs.edit { it[ENABLED] = enabled }
    }

    suspend fun dismiss(today: LocalDate) {
        context.memoriesPrefs.edit { it[DISMISSED_DAY] = today.toString() }
    }

    companion object {
        /** Preference keys (stable: the Ajustes switch and backups of DataStore read the same names). */
        val ENABLED = booleanPreferencesKey("memories_enabled")
        val DISMISSED_DAY = stringPreferencesKey("memories_dismissed_day")
    }
}
