package dev.bento.buildlogic

import com.android.build.api.variant.LibraryAndroidComponentsExtension
import groovy.json.JsonSlurper
import org.gradle.api.DefaultTask
import org.gradle.api.GradleException
import org.gradle.api.Plugin
import org.gradle.api.Project
import org.gradle.api.file.DirectoryProperty
import org.gradle.api.file.RegularFileProperty
import org.gradle.api.provider.Property
import org.gradle.api.provider.SetProperty
import org.gradle.api.tasks.CacheableTask
import org.gradle.api.tasks.Input
import org.gradle.api.tasks.InputFile
import org.gradle.api.tasks.OutputDirectory
import org.gradle.api.tasks.PathSensitive
import org.gradle.api.tasks.PathSensitivity
import org.gradle.api.tasks.TaskAction
import org.gradle.kotlin.dsl.create
import org.gradle.kotlin.dsl.getByType
import org.gradle.kotlin.dsl.register

interface BentoOpenApiExtension {
    /** Checked-in snapshot (`core/api/openapi.json`). */
    val snapshot: RegularFileProperty

    /** The engine's HTTP contract (`apps/engine/contracts/openapi.json`, sorted keys, served by `bento-http`). */
    val contract: RegularFileProperty
    val packageName: Property<String>
    val excludedOperations: SetProperty<String>
}

@CacheableTask
abstract class GenerateOpenApiKotlinTask : DefaultTask() {
    @get:InputFile
    @get:PathSensitive(PathSensitivity.NONE)
    abstract val snapshot: RegularFileProperty

    @get:Input
    abstract val packageName: Property<String>

    @get:Input
    abstract val excludedOperations: SetProperty<String>

    @get:OutputDirectory
    abstract val outputDir: DirectoryProperty

    @TaskAction
    fun generate() {
        @Suppress("UNCHECKED_CAST")
        val spec = JsonSlurper().parse(snapshot.get().asFile) as Map<String, Any?>
        val files = OpenApiKotlinGenerator(spec, packageName.get(), excludedOperations.get()).generate()
        val root = outputDir.get().asFile
        root.deleteRecursively()
        val packageDir = root.resolve(packageName.get().replace('.', '/'))
        packageDir.mkdirs()
        files.forEach { (name, content) -> packageDir.resolve(name).writeText(content) }
    }
}

/**
 * `generateOpenApiKotlin` (part of every build), `checkOpenApiDrift` (fails when the snapshot differs from the
 * engine contract), and `updateOpenApiSnapshot`.
 */
class OpenApiConventionPlugin : Plugin<Project> {
    override fun apply(target: Project): Unit = with(target) {
        val extension = extensions.create<BentoOpenApiExtension>("bentoOpenApi")
        extension.snapshot.convention(layout.projectDirectory.file("openapi.json"))
        extension.excludedOperations.convention(emptySet())

        val generate = tasks.register<GenerateOpenApiKotlinTask>("generateOpenApiKotlin") {
            group = "bento"
            description = "Generates DTOs and endpoints from the OpenAPI snapshot."
            snapshot.set(extension.snapshot)
            packageName.set(extension.packageName)
            excludedOperations.set(extension.excludedOperations)
            outputDir.set(layout.buildDirectory.dir("generated/openapi/kotlin"))
        }
        extensions.getByType<LibraryAndroidComponentsExtension>().onVariants { variant ->
            variant.sources.kotlin?.addGeneratedSourceDirectory(generate, GenerateOpenApiKotlinTask::outputDir)
        }

        val driftMarker = layout.buildDirectory.file("openapi/drift-checked.ok")
        val drift = tasks.register("checkOpenApiDrift") {
            group = "verification"
            description = "Fails when core/api/openapi.json is stale versus the engine contract."
            val snapshotFile = extension.snapshot
            val contractFile = extension.contract
            inputs.file(contractFile).withPathSensitivity(PathSensitivity.NONE)
            inputs.file(snapshotFile).withPathSensitivity(PathSensitivity.NONE)
            outputs.file(driftMarker)
            doLast {
                if (contractFile.get().asFile.readText() != snapshotFile.get().asFile.readText()) {
                    throw GradleException(
                        "core/api/openapi.json is stale versus apps/engine/contracts/openapi.json. " +
                            "Run ./gradlew :core:api:updateOpenApiSnapshot and commit the result."
                    )
                }
                driftMarker.get().asFile.apply {
                    parentFile.mkdirs()
                    writeText("ok\n")
                }
            }
        }
        tasks.named("check") { dependsOn(drift) }
        tasks.register("updateOpenApiSnapshot") {
            group = "bento"
            description = "Rewrites core/api/openapi.json from the engine contract."
            val snapshotFile = extension.snapshot
            val contractFile = extension.contract
            doLast { contractFile.get().asFile.copyTo(snapshotFile.get().asFile, overwrite = true) }
        }
        Unit
    }
}
