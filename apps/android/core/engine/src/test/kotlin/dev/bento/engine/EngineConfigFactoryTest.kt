package dev.bento.engine

import android.content.Context
import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment

/** `dev-options.json` is private to the app, and only a debug build reads it. */
@RunWith(RobolectricTestRunner::class)
class EngineConfigFactoryTest {
    private val context: Context = RuntimeEnvironment.getApplication()

    private fun config(debugTools: Boolean) =
        EngineConfigFactory(context, EngineBuildInfo("0.1.0", debugTools, null, null, null, null)).create()

    @Before
    fun writeOptions() {
        File(context.filesDir, "dev-options.json").writeText("""{"spaces":"false","storage_backend":"fake"}""")
    }

    @Test
    fun `a debug build can turn shared spaces off`() {
        assertEquals(mapOf("BENTO_SPACES_ENABLED" to "false"), EngineConfigWire.settings(config(debugTools = true)))
    }

    @Test
    fun `a release build ignores the options`() {
        val release = config(debugTools = false)
        assertEquals("production", release.environment)
        assertEquals("telegram", release.storageBackend)
        assertEquals(emptyMap<String, String>(), EngineConfigWire.settings(release))
    }
}
