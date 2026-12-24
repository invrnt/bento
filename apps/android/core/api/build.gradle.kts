plugins {
    alias(libs.plugins.bento.android.library)
    alias(libs.plugins.bento.hilt)
    alias(libs.plugins.bento.openapi)
    alias(libs.plugins.kotlin.serialization)
}

android {
    namespace = "dev.bento.api"
}

bentoOpenApi {
    contract.set(rootProject.layout.projectDirectory.file("../engine/contracts/openapi.json"))
    packageName.set("dev.bento.api.generated")
    // Binary, multipart or streaming operations: hand-written in BinaryEndpoints / Coil / Media3 / EventsClient.
    excludedOperations.set(
        setOf(
            "uploadAsset",
            "assetThumbnail",
            "assetPreview",
            "assetContent",
            "assetPlayback",
            "downloadAsset",
            "avatar",
            "spaceMemberAvatar",
            "libraryEvents"
        )
    )
}

dependencies {
    api(project(":core:engine"))
    api(libs.okhttp)
    api(libs.kotlinx.serialization.json)
    api(libs.coil.compose)
    implementation(libs.coil.network.okhttp)
    api(libs.media3.datasource.okhttp)
    implementation(libs.kotlinx.coroutines.android)

    testImplementation(project(":core:testing"))
    testImplementation(libs.okhttp.mockwebserver)
}
