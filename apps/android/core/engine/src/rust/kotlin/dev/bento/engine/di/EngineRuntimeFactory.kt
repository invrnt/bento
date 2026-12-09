package dev.bento.engine.di

import android.content.Context
import dev.bento.engine.EngineRuntime
import dev.bento.engine.RustEngineRuntime
import dev.bento.engine.bridge.BridgeSet

/** `bentoEngine=rust`: the Rust engine through uniffi. Its twin in `src/python/kotlin` has the same name. */
internal object EngineRuntimeFactory {
    const val KIND = "rust"

    @Suppress("UNUSED_PARAMETER")
    fun create(context: Context, bridges: BridgeSet): EngineRuntime = RustEngineRuntime(bridges)
}
