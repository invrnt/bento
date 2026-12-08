plugins {
    alias(libs.plugins.bento.android.library)
    alias(libs.plugins.bento.hilt)
    alias(libs.plugins.kotlin.serialization)
}

android {
    namespace = "dev.bento.data"
}

dependencies {
    api(project(":core:api"))
    // UploadCoordinator's transfer job (TransferScheduler); core:background does not depend on core:data.
    implementation(project(":core:background"))
    api(libs.androidx.paging.runtime)
    implementation(libs.androidx.datastore.preferences)
    implementation(libs.kotlinx.coroutines.android)

    testImplementation(project(":core:testing"))
    testImplementation(libs.androidx.paging.testing)
}
