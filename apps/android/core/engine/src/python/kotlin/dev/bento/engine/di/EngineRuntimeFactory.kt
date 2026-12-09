package dev.bento.engine.di

import android.content.Context
import dev.bento.engine.ChaquopyEngineRuntime
import dev.bento.engine.EngineRuntime
import dev.bento.engine.bridge.BridgeSet

/** `bentoEngine=python`: the backend embedded through Chaquopy. Its twin in `src/rust/kotlin` has the same name. */
internal object EngineRuntimeFactory {
    const val KIND = "python"

    fun create(context: Context, bridges: BridgeSet): EngineRuntime = ChaquopyEngineRuntime(context, bridges)
}
