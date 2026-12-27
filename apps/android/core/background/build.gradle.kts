plugins {
    alias(libs.plugins.bento.android.library)
    alias(libs.plugins.bento.hilt)
}

android {
    namespace = "dev.bento.background"
}

dependencies {
    api(project(":core:engine"))
    // Notification icon (ic_stat_bento) and the notification strings (core/strings).
    implementation(project(":core:designsystem"))
    api(libs.androidx.work.runtime)
    implementation(libs.androidx.core.ktx)
    // Launcher shortcuts (product/android.md §7): photo picker and on-device document scanner trampolines.
    implementation(libs.androidx.activity.compose)
    implementation(libs.mlkit.document.scanner)
    // Wake-ups for "sign in with my phone" (architecture/telegram-first.md § Phone sign-in): a UnifiedPush
    // distributor when the person has one, else Firebase Cloud Messaging when the build carries its settings.
    implementation(libs.unifiedpush.connector)
    implementation(libs.firebase.messaging)
    implementation(libs.androidx.hilt.work)
    ksp(libs.androidx.hilt.compiler)
    implementation(libs.kotlinx.coroutines.android)

    testImplementation(project(":core:testing"))
    testImplementation(libs.androidx.work.testing)
    testImplementation(libs.androidx.test.core)
}
