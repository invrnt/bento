package dev.bento.app

import android.content.Context
import androidx.lifecycle.DefaultLifecycleObserver
import androidx.lifecycle.LifecycleOwner
import dev.bento.background.TransferScheduler
import dev.bento.engine.BentoEngine
import dev.bento.engine.EngineHolder
import dev.bento.engine.EngineLease

/** Holds the `ui` engine holder while an activity is started (architecture/android-runtime.md §3). */
class EngineUiHolder(private val engine: BentoEngine) : DefaultLifecycleObserver {
    private var lease: EngineLease? = null

    override fun onStart(owner: LifecycleOwner) {
        if (lease == null) lease = engine.acquire(EngineHolder.Ui)
        // Visible now, so a user-initiated transfer may start: pick up an unfinished one.
        (owner as? Context)?.let { runCatching { TransferScheduler.resumeIfPending(it) } }
    }

    override fun onStop(owner: LifecycleOwner) {
        lease?.close()
        lease = null
    }
}
