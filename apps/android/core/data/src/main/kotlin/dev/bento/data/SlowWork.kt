package dev.bento.data

import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** How long work may take before the person is told it is still going. */
const val SLOW_NOTICE_MS: Long = 1_500

/**
 * Runs [block]; when it is still running after [afterMs], calls [notice] once (a "still sending" message). Quick work,
 * such as a send Telegram answers from its own copy, finishes without the notice flashing by.
 */
suspend fun <T> whileSlow(notice: () -> Unit, afterMs: Long = SLOW_NOTICE_MS, block: suspend () -> T): T =
    coroutineScope {
        val pending = launch {
            delay(afterMs)
            notice()
        }
        try {
            block()
        } finally {
            pending.cancel()
        }
    }
