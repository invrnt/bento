package dev.bento.app

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.view.WindowManager
import androidx.annotation.StringRes
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.ComposeTimeoutException
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isEnabled
import androidx.compose.ui.test.junit4.ComposeTestRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.printToLog
import androidx.lifecycle.Lifecycle
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.platform.app.InstrumentationRegistry
import dev.bento.api.BentoHttp
import dev.bento.api.EngineEndpointProvider
import dev.bento.api.generated.BentoEndpoints
import dev.bento.api.loopbackOkHttp
import dev.bento.app.navigation.Navigator
import dev.bento.app.navigation.Route
import dev.bento.engine.di.PlatformEntryPoint
import java.io.DataOutputStream
import java.net.HttpURLConnection
import java.net.URL
import org.json.JSONObject

/** Shared steps of the trust journeys (testing/android-journeys.md 1-4, 13-15). */
internal class Journey(val compose: ComposeTestRule) {
    val context: Context = ApplicationProvider.getApplicationContext()
    private val engine = PlatformEntryPoint.get(context).engine()
    val phone = BentoEndpoints(BentoHttp(loopbackOkHttp(engine), EngineEndpointProvider(engine, timeoutMs = 180_000)))
    var scenario: ActivityScenario<MainActivity>? = null
    private var opened: Intent? = null

    /** What the app says there, in its language. */
    fun string(@StringRes id: Int, vararg args: Any): String = context.getString(id, *args)

    fun launch(intent: Intent? = null) {
        opened = intent
        scenario =
            if (intent == null) ActivityScenario.launch(MainActivity::class.java) else ActivityScenario.launch(intent)
    }

    /**
     * Closes the app. The scenario knows its activity by the intent that opened it, and Bento lets go of an invitation
     * link once it is answered: the activity gets it back so that the scenario sees it end.
     */
    fun close() {
        val open = scenario ?: return
        val intent = opened
        if (intent != null && open.state != Lifecycle.State.DESTROYED) open.onActivity { it.intent = intent }
        open.close()
    }

    fun relaunch() {
        close()
        launch()
    }

    fun appLink(link: String): Intent = Intent(
        Intent.ACTION_VIEW,
        Uri.parse(link)
    ).setClass(context, MainActivity::class.java)

    fun waitText(text: String, timeoutMs: Long = 60_000, substring: Boolean = false) = waitFor(
        hasText(text, substring = substring),
        timeoutMs
    )

    /** [merged]: match merged nodes (a button's text and its click action live on one node only after merging). */
    fun waitFor(matcher: SemanticsMatcher, timeoutMs: Long = 60_000, merged: Boolean = false) {
        try {
            compose.waitUntil(timeoutMs) {
                compose.onAllNodes(matcher, useUnmergedTree = !merged).fetchSemanticsNodes().isNotEmpty()
            }
        } catch (timeout: ComposeTimeoutException) {
            dumpScreen("timeout")
            throw AssertionError("Timed out waiting for ${matcher.description}", timeout)
        }
    }

    /** What was on screen when a step failed: the semantics tree in logcat (BentoJourney) and a screenshot. */
    private fun dumpScreen(what: String) {
        runCatching { compose.onRoot(useUnmergedTree = true).printToLog("BentoJourney", maxDepth = 64) }
        runCatching { capture("$what-${System.currentTimeMillis()}") }
    }

    fun tap(text: String, timeoutMs: Long = 60_000) {
        waitText(text, timeoutMs)
        compose.onNodeWithText(text).performClick()
    }

    fun type(fieldDescription: String, value: String) {
        waitFor(hasContentDescription(fieldDescription, substring = true))
        try {
            compose.onNode(hasContentDescription(fieldDescription, substring = true)).performTextInput(value)
        } catch (failure: AssertionError) {
            dumpScreen("type")
            throw failure
        }
    }

    fun description(prefix: String): String {
        waitFor(hasContentDescription(prefix, substring = true))
        return compose.onNode(hasContentDescription(prefix, substring = true), useUnmergedTree = true)
            .fetchSemanticsNode().config.getOrNull(SemanticsProperties.ContentDescription)!!.joinToString(" ")
    }

    fun secure(): Boolean {
        var flags = 0
        scenario!!.onActivity { flags = it.window.attributes.flags }
        return flags and WindowManager.LayoutParams.FLAG_SECURE != 0
    }

    /** Opens Dispositivos the way the Ajustes row does. */
    fun navigate(route: Route) {
        scenario!!.onActivity { activity ->
            val field = MainActivity::class.java.getDeclaredField("navigator").apply { isAccessible = true }
            (field.get(activity) as Navigator).navigate(route)
        }
    }

    /** Real device screenshot (FLAG_SECURE screens come out black, which is the point) for the visual record. */
    fun capture(name: String) {
        compose.waitForIdle()
        Thread.sleep(400)
        val bitmap = InstrumentationRegistry.getInstrumentation().uiAutomation.takeScreenshot() ?: return
        val dir = java.io.File(context.getExternalFilesDir(null), "journeys").apply { mkdirs() }
        java.io.File(dir, "$name.png").outputStream().use {
            bitmap.compress(android.graphics.Bitmap.CompressFormat.PNG, 100, it)
        }
    }

    fun clipboard(text: String) = InstrumentationRegistry.getInstrumentation().runOnMainSync {
        context.getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("test", text))
    }

    /** Sign-in opens on the phone step; screens that offer other ways in (pairing fallback) still have the button. */
    fun phoneStep(useLabel: String, fieldLabel: String) {
        val field = hasContentDescription(fieldLabel, substring = true)
        waitFor(field or hasText(useLabel))
        if (compose.onAllNodes(field, useUnmergedTree = true).fetchSemanticsNodes().isEmpty()) tap(useLabel)
    }

    /**
     * First-run sign-in on this phone with the fake cloud's code. A number nobody has is Ana; the [seeded] number of
     * someone else needs its country, whatever the emulator's SIM says.
     */
    fun signInWithPhone(seeded: String? = null) {
        phoneStep("Usar mi número de teléfono", "Número de teléfono")
        if (seeded != null) pickColombia()
        type("Número de teléfono", seeded ?: "3001234567")
        sendPhoneCode()
        // An account that is still (or again) authorized skips the code: the flow simply moves on.
        val codeShown = runCatching { waitText("Escribe el código", 20_000) }.isSuccess
        if (codeShown) type("Código de Telegram", FAKE_CODE)
    }

    /**
     * Taps "Enviar código" until the phone step is left. On a freshly booted CI emulator the first tap sometimes
     * lands while the keyboard is still opening and the button is relaid out, and nothing happens: the journey then
     * waited minutes for a screen that never came (j12 on 1 Jan 2027).
     */
    private fun sendPhoneCode() {
        val send = hasText("Enviar código") and hasClickAction() and isEnabled()
        val field = hasContentDescription("Número de teléfono", substring = true)
        fun left() = compose.onAllNodes(field, useUnmergedTree = true).fetchSemanticsNodes().isEmpty()
        repeat(SEND_CODE_ATTEMPTS) { attempt ->
            // While a request is in flight the button is disabled; the step may also be left meanwhile.
            compose.waitUntil(60_000) { left() || compose.onAllNodes(send).fetchSemanticsNodes().isNotEmpty() }
            if (left()) return
            compose.waitForIdle()
            compose.onNode(send).performClick()
            if (runCatching { compose.waitUntil(SEND_CODE_WAIT_MS) { left() } }.isSuccess) return
            android.util.Log.w("BentoJourney", "still on the phone step after tap ${attempt + 1}; tapping again")
        }
        dumpScreen("send-code")
        throw AssertionError("still on the phone step after $SEND_CODE_ATTEMPTS taps on Enviar código")
    }

    private fun pickColombia() {
        val chosen = hasText("Código 57")
        if (compose.onAllNodes(chosen).fetchSemanticsNodes().isNotEmpty()) return
        val country = hasText("Código ", substring = true) and hasClickAction()
        waitFor(country, merged = true)
        compose.onNode(country).performClick()
        type("Buscar país o código", "57")
        val colombia = hasText("Colombia") and hasClickAction()
        waitFor(colombia, merged = true)
        compose.onNode(colombia).performClick()
        waitFor(chosen)
    }

    /**
     * This phone joins the cloud of [host] with the code it shows and its approval, up to the library. [compare] gets
     * the pairing as the host sees it while both screens show their emojis.
     */
    fun joinByCode(host: HostDevice, compare: (JSONObject) -> Unit = {}) {
        val pairing = host.call("POST", "/pairing/host")
        launch()
        tap("Ya uso Bento en otro dispositivo", 90_000)
        tap("Escribir el código")
        type("Código de emparejamiento", pairing.getString("code"))
        tap("Unirme")
        waitText("Confirma en tu computador", 60_000)
        val id = pairing.getString("id")
        compare(host.waitPairing(id, "awaiting_approval"))
        host.call("POST", "/pairing/$id/approve")
        inLibrary(120_000)
    }

    fun inLibrary(timeoutMs: Long = 60_000) = waitText("Archivos", timeoutMs)

    companion object {
        const val FAKE_CODE = "12345"
        private const val SEND_CODE_ATTEMPTS = 3
        private const val SEND_CODE_WAIT_MS = 15_000L
    }
}

/** A headless desktop device run by a harness (`feature/pairing/e2e/trust_host.ts` and alike), over `adb reverse`. */
internal class HostDevice(port: Int) {
    private val base = "http://127.0.0.1:$port/api"

    fun reachable(): Boolean = runCatching { call("GET", "/health") }.isSuccess

    fun call(method: String, path: String, body: String? = null): JSONObject {
        val connection = open(method, path)
        if (body != null) {
            connection.doOutput = true
            connection.setRequestProperty("Content-Type", "application/json")
            connection.outputStream.use { it.write(body.toByteArray()) }
        }
        return answer(connection, "$method $path")
    }

    /** `POST /api/assets/upload` (multipart), as this desktop's own UI would; [fields] go with the file. */
    fun upload(name: String, bytes: ByteArray, mime: String, fields: Map<String, String> = emptyMap()): JSONObject {
        val boundary = "bento${System.nanoTime()}"
        val connection = open("POST", "/assets/upload")
        connection.doOutput = true
        connection.setRequestProperty("Content-Type", "multipart/form-data; boundary=$boundary")
        DataOutputStream(connection.outputStream).use { out ->
            fields.forEach { (field, value) ->
                out.writeBytes(
                    "--$boundary\r\nContent-Disposition: form-data; name=\"$field\"\r\n\r\n$value\r\n"
                )
            }
            out.writeBytes(
                "--$boundary\r\nContent-Disposition: form-data; name=\"file\"; filename=\"$name\"\r\n" +
                    "Content-Type: $mime\r\n\r\n"
            )
            out.write(bytes)
            out.writeBytes("\r\n--$boundary--\r\n")
        }
        return answer(connection, "upload of $name")
    }

    private fun open(method: String, path: String): HttpURLConnection {
        val connection = URL(base + path).openConnection() as HttpURLConnection
        connection.requestMethod = method
        connection.connectTimeout = 3_000
        connection.readTimeout = 60_000
        connection.setRequestProperty("X-Bento-Client", "web")
        return connection
    }

    private fun answer(connection: HttpURLConnection, what: String): JSONObject {
        val code = connection.responseCode
        val text = (
            if (code <
                400
            ) {
                connection.inputStream
            } else {
                connection.errorStream
            }
            )?.bufferedReader()?.readText().orEmpty()
        check(code < 400) { "$what → $code $text" }
        return if (text.isBlank()) JSONObject() else JSONObject(text)
    }

    /**
     * Signs this desktop in (fake cloud code) and makes sure the account has a cloud; returns its recovery code if
     * created. A [phone] nobody has is Ana's.
     */
    fun ensureVault(phone: String = "+573001234567"): String? {
        if (call("GET", "/account").getString("step") != "authorized") {
            call("POST", "/account/login/phone", """{"phone":"$phone"}""")
            check(
                call("POST", "/account/login/code", """{"code":"${Journey.FAKE_CODE}"}""").getString("step") ==
                    "authorized"
            )
        }
        return when (call("GET", "/vault").getString("state")) {
            "no_vault" -> call("POST", "/vault").getString("recovery_code")
            else -> null
        }
    }

    fun waitPairing(id: String, state: String, timeoutMs: Long = 60_000): JSONObject {
        val deadline = System.currentTimeMillis() + timeoutMs
        while (System.currentTimeMillis() < deadline) {
            val pairing = call("GET", "/pairing/$id")
            if (pairing.getString("state") == state) return pairing
            check(pairing.getString("state") !in setOf("failed", "expired", "cancelled", "rejected")) {
                "pairing ended: $pairing"
            }
            Thread.sleep(250)
        }
        error("pairing $id never reached $state")
    }

    companion object {
        val desktop = HostDevice(8791)
        val desktop2 = HostDevice(8792)
    }
}
