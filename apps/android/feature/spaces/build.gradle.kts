plugins {
    alias(libs.plugins.bento.android.library)
    alias(libs.plugins.bento.android.compose)
    alias(libs.plugins.bento.hilt)
    alias(libs.plugins.roborazzi)
}

android {
    namespace = "dev.bento.feature.spaces"

    testOptions {
        unitTests.all {
            it.maxHeapSize = "1536m"
            it.systemProperty("robolectric.graphicsMode", "NATIVE")
            it.systemProperty("robolectric.pixelCopyRenderMode", "hardware")
            // SpacePeopleUiTest checks that every safety emoji of the engine has a name.
            it.inputs.file(rootProject.file("../engine/crates/bento-adapters/src/security/pairing_crypto.rs"))
                .withPathSensitivity(PathSensitivity.RELATIVE)
        }
    }
}

roborazzi {
    // Golden screenshots of every screen state, reviewed with the change that alters them.
    outputDir.set(layout.projectDirectory.dir("screenshots"))
}

dependencies {
    api(project(":core:designsystem"))
    api(project(":core:data"))
    api(project(":core:trust"))
    // Folder picker, kind of a file and the thumbnail loader.
    implementation(project(":feature:files"))
    implementation(libs.androidx.core.ktx)
    implementation(libs.androidx.activity.compose)
    implementation(libs.androidx.lifecycle.runtime.compose)
    implementation(libs.androidx.lifecycle.viewmodel.compose)
    implementation(libs.androidx.hilt.lifecycle.viewmodel.compose)
    implementation(libs.kotlinx.coroutines.android)

    testImplementation(project(":core:testing"))
    testImplementation(libs.androidx.test.ext.junit)
    debugImplementation(libs.compose.ui.test.manifest)
}
