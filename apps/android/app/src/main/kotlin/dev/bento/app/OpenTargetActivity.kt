package dev.bento.app

import android.app.Activity
import android.content.Intent
import android.os.Bundle
import dev.bento.background.OpenTargets

/**
 * Non-exported trampoline for Bento's own links into a screen: notification taps (their PendingIntents) and the
 * Añadir dispositivo launcher shortcut. Only Bento can start it, so it forwards the target to the exported
 * MainActivity with this process's token; MainActivity ignores those targets from any other app (SEC-03).
 * Invisible (Theme.NoDisplay) and finishes in onCreate.
 */
class OpenTargetActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        startActivity(forwardIntent(intent))
        finish()
    }

    private fun forwardIntent(incoming: Intent?): Intent {
        val main = Intent(this, MainActivity::class.java)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP)
        return OpenTargets.fromBento(incoming)?.let { OpenTargets.forward(main, it) } ?: main
    }
}
