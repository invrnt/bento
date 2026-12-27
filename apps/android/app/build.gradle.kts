plugins {
    alias(libs.plugins.bento.android.application)
    alias(libs.plugins.bento.android.compose)
    alias(libs.plugins.bento.hilt)
    alias(libs.plugins.kotlin.serialization)
    alias(libs.plugins.roborazzi)
    alias(libs.plugins.androidx.baselineprofile)
}

val abis = providers.gradleProperty("bentoAbis").get().split(",").map { it.trim() }.filter { it.isNotEmpty() }

// Release identity (docs/dev/android-release.md): `-PbentoVersion=X.Y.Z`, else the exact `android-vX.Y.Z` tag at
// HEAD, else the repository's VERSION file (the product version, docs/dev/releasing.md).
// versionCode = X·10⁶ + Y·10³ + Z (same formula as core/update ManifestParser.versionCode); both APKs share it.
val bentoVersion: String = providers.gradleProperty("bentoVersion").orNull?.trim()?.takeIf { it.isNotEmpty() }
    ?: providers.exec {
        commandLine("git", "describe", "--tags", "--exact-match", "--match", "android-v*", "HEAD")
        isIgnoreExitValue = true
    }.standardOutput.asText.get().trim().removePrefix("android-v").takeIf { it.isNotEmpty() }
    ?: providers.fileContents(layout.projectDirectory.file(rootProject.file("../../VERSION").path))
        .asText.get().trim()
val bentoVersionCode: Int = run {
    val match = Regex("^(0|[1-9]\\d{0,2})\\.(0|[1-9]\\d{0,2})\\.(0|[1-9]\\d{0,2})$").matchEntire(bentoVersion)
        ?: error("bentoVersion must be X.Y.Z with each part below 1000, got '$bentoVersion'")
    val (major, minor, patch) = match.destructured.toList().map { it.toInt() }
    major * 1_000_000 + minor * 1_000 + patch
}

// Release signing from a local keystore; nothing is committed. Gradle properties (~/.gradle/gradle.properties)
// or environment variables. Without them `assembleRelease` produces an unsigned APK (scripts/release.sh refuses it).
fun releaseSetting(property: String, env: String): String? =
    providers.gradleProperty(property).orElse(providers.environmentVariable(env)).orNull?.takeIf { it.isNotBlank() }

/**
 * FIREBASE_* fields from `bentoFirebase*` Gradle properties, else from `google-services.json` next to this file
 * (its first Android client for dev.bento.app). The Google Services plugin is not used: the app starts Firebase
 * itself, only for messaging (PhonePush).
 */
fun firebaseSettings(): Map<String, String> {
    val json = file("google-services.json").takeIf {
        it.isFile
    }?.let { groovy.json.JsonSlurper().parse(it) as Map<*, *> }
    val project = json?.get("project_info") as? Map<*, *>
    val client = (json?.get("client") as? List<*>)?.map { it as Map<*, *> }?.firstOrNull { client ->
        ((client["client_info"] as? Map<*, *>)?.get("android_client_info") as? Map<*, *>)?.get("package_name") ==
            "dev.bento.app"
    }
    val fromJson = mapOf(
        "FIREBASE_PROJECT_ID" to project?.get("project_id"),
        "FIREBASE_SENDER_ID" to project?.get("project_number"),
        "FIREBASE_APP_ID" to (client?.get("client_info") as? Map<*, *>)?.get("mobilesdk_app_id"),
        "FIREBASE_API_KEY" to ((client?.get("api_key") as? List<*>)?.firstOrNull() as? Map<*, *>)?.get("current_key")
    )
    val properties = mapOf(
        "FIREBASE_PROJECT_ID" to "bentoFirebaseProjectId",
        "FIREBASE_SENDER_ID" to "bentoFirebaseSenderId",
        "FIREBASE_APP_ID" to "bentoFirebaseAppId",
        "FIREBASE_API_KEY" to "bentoFirebaseApiKey"
    )
    return properties.mapValues { (field, property) ->
        providers.gradleProperty(property).orNull ?: fromJson[field]?.toString().orEmpty()
    }
}
val releaseStoreFile = releaseSetting("bentoReleaseStoreFile", "BENTO_ANDROID_KEYSTORE")

android {
    namespace = "dev.bento.app"

    defaultConfig {
        applicationId = "dev.bento.app"
        versionCode = bentoVersionCode
        versionName = bentoVersion
        ndk { abiFilters += abis }
        // App Links host for https://<site>/join (owner action: production site_url domain).
        val siteHost = providers.gradleProperty("bentoSiteHost").getOrElse("bento.example")
        manifestPlaceholders["bentoSiteHost"] = siteHost
        // DeepLinks accepts https links for the host the App Link filter above routes to the app.
        buildConfigField("String", "SITE_HOST", "\"$siteHost\"")
        buildConfigField(
            "String",
            "TELEGRAM_API_ID",
            "\"${providers.gradleProperty("bentoTelegramApiId").getOrElse("")}\""
        )
        buildConfigField(
            "String",
            "TELEGRAM_API_HASH",
            "\"${providers.gradleProperty("bentoTelegramApiHash").getOrElse("")}\""
        )
        buildConfigField("String", "RELAY_URL", "\"${providers.gradleProperty("bentoRelayUrl").getOrElse("")}\"")
        buildConfigField("String", "SITE_URL", "\"${providers.gradleProperty("bentoSiteUrl").getOrElse("")}\"")
        // Firebase Cloud Messaging for "sign in with my phone" wake-ups; empty values leave FCM off.
        for ((field, value) in firebaseSettings()) buildConfigField("String", field, "\"$value\"")
    }

    signingConfigs {
        if (releaseStoreFile != null) {
            create("release") {
                storeFile = file(releaseStoreFile)
                storePassword = releaseSetting("bentoReleaseStorePassword", "BENTO_ANDROID_KEYSTORE_PASSWORD")
                keyAlias = releaseSetting("bentoReleaseKeyAlias", "BENTO_ANDROID_KEY_ALIAS")
                keyPassword = releaseSetting("bentoReleaseKeyPassword", "BENTO_ANDROID_KEY_PASSWORD")
                // minSdk 29: v2 + v3 (v3 carries the rotation lineage if the key is ever rotated); no JAR signing.
                enableV1Signing = false
                enableV2Signing = true
                enableV3Signing = true
            }
        }
    }

    buildTypes {
        getByName("debug") {
            // The `fake` storage backend and dev endpoint file exist only in debug (core/engine BuildConfig).
            isDebuggable = true
        }
        getByName("release") {
            // R8 full mode (AGP default; never disabled in gradle.properties) with app/proguard-rules.pro.
            isMinifyEnabled = true
            isShrinkResources = true
            isDebuggable = false
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
            signingConfig = signingConfigs.findByName("release")
            // Reproducible-ish artifacts: no build-time VCS info or dependency metadata blob in the APK.
            vcsInfo.include = false
        }
    }

    dependenciesInfo {
        // The signed dependency-metadata block is only readable by Google Play; sideloaded APKs do not need it.
        includeInApk = false
        includeInBundle = true
    }

    androidResources {
        // Bento ships Spanish and English only; drop third-party translations from resources.arsc.
        localeFilters += listOf("es", "en")
    }

    packaging {
        // Direct APK distribution (not Play AAB): compress native libs and dex inside the APK
        // (~40-50% smaller download).
        jniLibs.useLegacyPackaging = true
        dex.useLegacyPackaging = true
        resources.excludes += setOf("/META-INF/{AL2.0,LGPL2.1}", "/META-INF/LICENSE*", "/META-INF/*.kotlin_module")
    }

    testOptions {
        unitTests.isIncludeAndroidResources = true
    }
}

// Baseline + startup profiles from :baselineprofile (docs/dev/android-performance.md); regenerate on demand only.
baselineProfile {
    mergeIntoMain = true
    saveInSrc = true
    automaticGenerationDuringBuild = false
    dexLayoutOptimization = true
}

roborazzi {
    outputDir.set(layout.projectDirectory.dir("src/test/screenshots"))
}

// SEC-10: a release must ship a real, verifiable App Links host (debug keeps the `bento.example` default). Packaging
// a release fails unless `bentoSiteHost` names the production site and `bentoSiteUrl` is `https://<that host>`.
val verifyReleaseSiteHost = tasks.register("verifyReleaseSiteHost") {
    val host = providers.gradleProperty("bentoSiteHost").orElse("")
    val url = providers.gradleProperty("bentoSiteUrl").orElse("")
    doLast {
        val siteHost = host.get().trim().lowercase()
        val placeholder = siteHost.isEmpty() || siteHost == "bento.example" || siteHost.endsWith(".example") ||
            siteHost == "localhost" || !Regex("^[a-z0-9.-]+\\.[a-z]{2,}$").matches(siteHost)
        if (placeholder) {
            throw GradleException(
                "Release builds need -PbentoSiteHost=<production site host> (got '$siteHost'), SEC-10"
            )
        }
        if (url.get().trim().removeSuffix("/").lowercase() != "https://$siteHost") {
            throw GradleException("Release builds need -PbentoSiteUrl=https://$siteHost (SEC-10)")
        }
    }
}
tasks.matching {
    it.name == "packageRelease" || it.name == "bundleRelease"
}.configureEach { dependsOn(verifyReleaseSiteHost) }

dependencies {
    implementation(project(":core:engine"))
    implementation(project(":core:api"))
    implementation(project(":core:data"))
    implementation(project(":core:background"))
    implementation(project(":core:update"))
    implementation(project(":core:designsystem"))
    implementation(project(":core:trust"))
    implementation(project(":feature:recovery"))
    implementation(project(":feature:onboarding"))
    implementation(project(":feature:pairing"))
    implementation(project(":feature:devices"))
    implementation(project(":feature:spaces"))
    implementation(project(":feature:files"))
    implementation(project(":feature:search"))
    implementation(project(":feature:share"))
    implementation(project(":feature:photos"))
    implementation(project(":feature:viewer"))
    implementation(project(":feature:collections"))
    implementation(project(":feature:settings"))
    implementation(project(":feature:activity"))

    implementation(libs.androidx.core.ktx)
    implementation(libs.androidx.activity.compose)
    implementation(libs.androidx.core.splashscreen)
    implementation(libs.androidx.lifecycle.runtime.compose)
    implementation(libs.androidx.lifecycle.viewmodel.compose)
    implementation(libs.androidx.lifecycle.viewmodel.navigation3)
    implementation(libs.androidx.lifecycle.process)
    implementation(libs.androidx.navigation3.runtime)
    implementation(libs.androidx.navigation3.ui)
    implementation(libs.androidx.hilt.work)
    implementation(libs.androidx.hilt.lifecycle.viewmodel.compose)
    implementation(libs.androidx.profileinstaller)
    baselineProfile(project(":baselineprofile"))
    implementation(libs.androidx.tracing)
    implementation(libs.androidx.datastore.preferences)
    implementation(libs.compose.foundation)
    implementation(libs.compose.material3)
    implementation(libs.kotlinx.serialization.json)
    ksp(libs.androidx.hilt.compiler)

    testImplementation(project(":core:testing"))
    testImplementation(libs.junit4)
    testImplementation(libs.robolectric)
    testImplementation(libs.androidx.test.core)
    testImplementation(libs.compose.ui.test.junit4)
    testImplementation(libs.roborazzi)
    testImplementation(libs.roborazzi.compose)
    testImplementation(libs.roborazzi.junit.rule)
    debugImplementation(libs.compose.ui.test.manifest)

    androidTestImplementation(libs.androidx.test.runner)
    androidTestImplementation(libs.androidx.test.rules)
    androidTestImplementation(libs.androidx.test.ext.junit)
    androidTestImplementation(libs.androidx.test.uiautomator)
    androidTestImplementation(libs.kotlinx.coroutines.test)
    // Trust journeys (docs/testing/android-journeys.md): Compose UI driven end to end against the real embedded engine.
    androidTestImplementation(platform(libs.compose.bom))
    androidTestImplementation(libs.compose.ui.test.junit4)
}
