package dev.bento.buildlogic

import org.gradle.api.Plugin
import org.gradle.api.Project

class HiltConventionPlugin : Plugin<Project> {
    override fun apply(target: Project): Unit = with(target) {
        pluginManager.apply("com.google.devtools.ksp")
        pluginManager.apply("com.google.dagger.hilt.android")
        dependencies.add("implementation", libs.lib("hilt-android"))
        dependencies.add("ksp", libs.lib("hilt-compiler"))
        // Dagger reads Kotlin metadata with the kotlin-metadata-jvm it was built against, which can lag the Kotlin
        // compiler ("Provided Metadata instance has version 2.5.0, while maximum supported version is 2.4.0").
        // Its processors (KSP and the Hilt aggregating javac task) read our classes with the compiler's version.
        val kotlin = libs.version("kotlin")
        configurations.configureEach {
            resolutionStrategy.eachDependency {
                if (requested.group == "org.jetbrains.kotlin" && requested.name == "kotlin-metadata-jvm") {
                    useVersion(kotlin)
                    because("kotlin-metadata-jvm must read the metadata of the Kotlin compiler in use")
                }
            }
        }
    }
}
