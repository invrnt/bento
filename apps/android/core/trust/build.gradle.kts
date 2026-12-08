plugins {
    alias(libs.plugins.bento.android.library)
    alias(libs.plugins.bento.android.compose)
    alias(libs.plugins.bento.hilt)
}

android {
    namespace = "dev.bento.trust"
}

// Pieces shared by the trust features (onboarding, pairing, recovery, devices): vault, pairing and login repositories,
// the start gate, the setup scaffold, secure-window and tapjacking guards, the QR scanner and the screen slots the app
// fills (docs/architecture/android-runtime.md §11).
dependencies {
    api(project(":core:designsystem"))
    api(project(":core:data"))
    implementation(libs.camerax.camera2)
    implementation(libs.camerax.lifecycle)
    implementation(libs.camerax.compose)
    implementation(libs.mlkit.barcode.scanning)
    implementation(libs.androidx.core.ktx)
    implementation(libs.androidx.activity.compose)
    implementation(libs.androidx.lifecycle.runtime.compose)
    implementation(libs.kotlinx.coroutines.android)
}
