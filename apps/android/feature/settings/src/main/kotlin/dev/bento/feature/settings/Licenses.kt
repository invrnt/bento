package dev.bento.feature.settings

import androidx.compose.runtime.Composable
import androidx.compose.ui.res.stringResource
import dev.bento.designsystem.component.ListRow
import dev.bento.designsystem.component.SettingsGroup
import dev.bento.designsystem.component.SettingsPage
import dev.bento.strings.R as StringsR

/** An open-source component shipped in the APK and its license (names are proper nouns, not translated). */
data class OssComponent(val name: String, val license: String)

/**
 * Ajustes › Acerca de › Licencias de código abierto. Hand-kept list of what the APK ships (Kotlin/Android side and the
 * embedded Rust engine, `bento-ffi`); no Play-services license plugin (product/android.md §1.7).
 */
object OssLicenses {
    val components: List<OssComponent> = listOf(
        OssComponent("AndroidX, Jetpack Compose, Material 3", "Apache License 2.0"),
        OssComponent("Kotlin, kotlinx.coroutines, kotlinx.serialization", "Apache License 2.0"),
        OssComponent("Dagger / Hilt", "Apache License 2.0"),
        OssComponent("OkHttp", "Apache License 2.0"),
        OssComponent("Coil", "Apache License 2.0"),
        OssComponent("AndroidX Media3", "Apache License 2.0"),
        OssComponent("ML Kit (text recognition, document scanner)", "ML Kit Terms of Service"),
        OssComponent("ZXing", "Apache License 2.0"),
        OssComponent("JNA", "Apache License 2.0 / LGPL 2.1"),
        OssComponent("UniFFI", "MPL 2.0"),
        OssComponent("Tokio, Axum, Tower, Hyper", "MIT License"),
        OssComponent("grammers", "MIT License / Apache License 2.0"),
        OssComponent("llama.cpp, ggml", "MIT License"),
        OssComponent("SQLite, rusqlite, sqlite-vec", "Public domain / MIT License / Apache License 2.0"),
        OssComponent("RustCrypto, x25519-dalek, spake2", "MIT License / Apache License 2.0"),
        OssComponent("rustls, reqwest, tokio-tungstenite", "MIT License / Apache License 2.0 / ISC"),
        OssComponent("serde, image, qrcode", "MIT License / Apache License 2.0"),
        OssComponent("Geist, Geist Mono", "SIL Open Font License 1.1"),
        OssComponent("Lucide icons", "ISC License")
    )
}

@Composable
fun LicensesPage(onBack: (() -> Unit)?) {
    SettingsPage(stringResource(StringsR.string.settings_licenses), onBack) {
        SettingsGroup {
            OssLicenses.components.forEach { ListRow(headline = it.name, supporting = it.license) }
        }
    }
}
