plugins {
    alias(libs.plugins.bento.android.library)
    alias(libs.plugins.bento.hilt)
    alias(libs.plugins.kotlin.serialization)
}

// The embedded backend (architecture/android-runtime.md §1, §11): apps/engine/crates/bento-ffi, loaded through the
// uniffi Kotlin bindings and JNA. libbento_ffi.so is built for -PbentoAbis (CI and releases pass arm64-v8a,x86_64).
val engineRoot = rootProject.layout.projectDirectory.dir("../engine")
val engineAbis = providers.gradleProperty("bentoAbis").get().split(",").map { it.trim() }.filter { it.isNotEmpty() }

android {
    namespace = "dev.bento.engine"
    defaultConfig {
        ndk { abiFilters += engineAbis }
    }
    ndkVersion = libs.versions.ndk.get()
    // `fake` storage, debug options and the dev endpoint file exist only in debug builds.
    buildFeatures.buildConfig = true
    buildTypes {
        getByName("debug") { buildConfigField("boolean", "ENGINE_DEBUG_TOOLS", "true") }
        getByName("release") { buildConfigField("boolean", "ENGINE_DEBUG_TOOLS", "false") }
        // The Baseline Profile plugin's variants of the app (never shipped): non-debuggable release code with the
        // fake cloud, so :baselineprofile and :benchmark can sign in and seed a library
        // (docs/dev/android-performance.md).
        listOf("nonMinifiedRelease", "benchmarkRelease").forEach { name ->
            create(name) {
                initWith(getByName("release"))
                matchingFallbacks += "release"
                buildConfigField("boolean", "ENGINE_DEBUG_TOOLS", "false")
                buildConfigField("boolean", "ENGINE_BENCHMARK_TOOLS", "true")
            }
        }
        getByName("debug") { buildConfigField("boolean", "ENGINE_BENCHMARK_TOOLS", "false") }
        getByName("release") { buildConfigField("boolean", "ENGINE_BENCHMARK_TOOLS", "false") }
    }
}

/**
 * Runs scripts/build-android-engine.sh: `--jni-libs` builds libbento_ffi.so per ABI with cargo-ndk and `--bindings`
 * generates the uniffi Kotlin bindings (plus a copy of the host debug library for JVM unit tests). Annotated
 * `@CacheableTask` so Gradle's build cache skips Cargo entirely when `apps/engine` did not change.
 */
@CacheableTask
abstract class BuildRustEngine : DefaultTask() {
    @get:Input
    abstract val mode: Property<String>

    @get:InputFile
    @get:PathSensitive(PathSensitivity.NONE)
    abstract val script: RegularFileProperty

    @get:InputFiles
    @get:PathSensitive(PathSensitivity.RELATIVE)
    abstract val engineSources: ConfigurableFileCollection

    @get:Input
    @get:Optional
    abstract val abis: ListProperty<String>

    @get:Input
    @get:Optional
    abstract val profile: Property<String>

    @get:Input
    @get:Optional
    abstract val ndkVersion: Property<String>

    @get:Input
    @get:Optional
    abstract val hostOsArch: Property<String>

    @get:Internal
    abstract val ndkDirectory: DirectoryProperty

    /** CARGO_BUILD_JOBS; does not change the output. */
    @get:Internal
    abstract val cargoJobs: Property<String>

    @get:OutputDirectory
    abstract val outputDir: DirectoryProperty

    @get:Optional
    @get:OutputDirectory
    abstract val hostLibOutputDir: DirectoryProperty

    @get:javax.inject.Inject
    abstract val execOps: ExecOperations

    @TaskAction
    fun build() {
        val args =
            mutableListOf(script.get().asFile.absolutePath, "--${mode.get()}", outputDir.get().asFile.absolutePath)
        if (mode.get() == "jni-libs") {
            args += listOf("--abis", abis.get().joinToString(","), "--ndk", ndkDirectory.get().asFile.absolutePath)
            if (profile.isPresent) args += listOf("--profile", profile.get())
        }
        if (hostLibOutputDir.isPresent) {
            args += listOf("--host-lib-dir", hostLibOutputDir.get().asFile.absolutePath)
        }
        if (cargoJobs.isPresent) args += listOf("--jobs", cargoJobs.get())
        // IDE-launched daemons often lack ~/.cargo/bin on PATH; cargo and cargo-ndk live there with rustup.
        val cargoBin = File(System.getenv("CARGO_HOME") ?: "${System.getProperty("user.home")}/.cargo", "bin")
        val path = listOfNotNull(cargoBin.takeIf { it.isDirectory }?.absolutePath, System.getenv("PATH"))
        execOps.exec {
            commandLine(listOf("bash") + args)
            environment("PATH", path.joinToString(File.pathSeparator))
        }
    }
}

val rustSources =
    fileTree(engineRoot) {
        include("Cargo.toml", "Cargo.lock", ".cargo/**", "contracts/**")
        include("crates/*/Cargo.toml", "crates/*/build.rs", "crates/*/uniffi.toml", "crates/*/src/**")
        include("crates/*/shim/**")
    }
// The static llama.cpp the jni-libs build links (pinned in build-llama-server.sh, built by build-llama-embed.sh).
val llamaScripts = rootProject.layout.projectDirectory.files(
    "../../scripts/build-llama-embed.sh",
    "../../scripts/build-llama-server.sh"
)
val rustCargoJobs = providers.gradleProperty("bentoCargoJobs")
val rustProfileOverride = providers.gradleProperty("bentoRustProfile")
val buildScript = rootProject.layout.projectDirectory.file("../../scripts/build-android-engine.sh")

// One cacheable task per (profile, ABI) so a single-ABI debug build (CI PRs, journeys) hits the cache entries
// populated by a multi-ABI build on main, and release builds keep full LTO while debug builds use `android-dev`.
val jniTasks = mutableMapOf<Pair<String, String>, TaskProvider<BuildRustEngine>>()

fun jniTaskFor(rustProfile: String, abi: String): TaskProvider<BuildRustEngine> =
    jniTasks.getOrPut(rustProfile to abi) {
        val profileToken =
            rustProfile.split("-", "_").joinToString("") { part -> part.replaceFirstChar { it.uppercaseChar() } }
        val abiToken = abi.split("-", "_").joinToString("") { part -> part.replaceFirstChar { it.uppercaseChar() } }
        tasks.register<BuildRustEngine>("buildRustEngineJniLibs$profileToken$abiToken") {
            group = "build"
            description = "Builds libbento_ffi.so for $abi with cargo-ndk ($rustProfile profile)."
            mode.set("jni-libs")
            script.set(buildScript)
            engineSources.from(rustSources, llamaScripts)
            abis.set(listOf(abi))
            profile.set(rustProfile)
            ndkVersion.set(libs.versions.ndk)
            ndkDirectory.set(androidComponents.sdkComponents.ndkDirectory)
            cargoJobs.set(rustCargoJobs)
            outputDir.set(layout.buildDirectory.dir("generated/rust-engine/jniLibs/$rustProfile/$abi"))
        }
    }

val hostLibDir = layout.buildDirectory.dir("generated/rust-engine/hostLib")
val generateRustEngineBindings = tasks.register<BuildRustEngine>("generateRustEngineBindings") {
    group = "build"
    description = "Generates the uniffi Kotlin bindings of bento-ffi (package dev.bento.engine.ffi)."
    mode.set("bindings")
    script.set(buildScript)
    engineSources.from(rustSources)
    hostOsArch.set("${System.getProperty("os.name")}-${System.getProperty("os.arch")}")
    cargoJobs.set(rustCargoJobs)
    outputDir.set(layout.buildDirectory.dir("generated/rust-engine/kotlin"))
    hostLibOutputDir.set(hostLibDir)
}
androidComponents {
    onVariants { variant ->
        val variantProfile =
            rustProfileOverride.orNull ?: if (variant.buildType == "debug") "android-dev" else "release"
        engineAbis.forEach { abi ->
            variant.sources.jniLibs?.addGeneratedSourceDirectory(
                jniTaskFor(variantProfile, abi),
                BuildRustEngine::outputDir
            )
        }
        variant.sources.kotlin?.addGeneratedSourceDirectory(generateRustEngineBindings, BuildRustEngine::outputDir)
    }
}
// JVM unit tests: the bindings load bento_ffi through JNA; generateRustEngineBindings copies the host debug library
// into hostLibDir so it is restored alongside the bindings when Gradle serves the task from its build cache.
tasks.withType<Test>().configureEach {
    dependsOn(generateRustEngineBindings)
    systemProperty("jna.library.path", hostLibDir.get().asFile.absolutePath)
}

dependencies {
    implementation(libs.androidx.core.ktx)
    implementation(libs.androidx.lifecycle.service)
    implementation(libs.androidx.exifinterface)
    implementation(libs.androidx.tracing)
    implementation(libs.kotlinx.coroutines.android)
    api(libs.kotlinx.coroutines.core)
    implementation(libs.kotlinx.serialization.json)
    implementation(libs.mlkit.text.recognition)
    // Video playback copies (architecture/video-playback-copies.md): Media3 Transformer with the hardware encoder.
    implementation(libs.media3.transformer)
    implementation(libs.media3.effect)
    implementation(libs.media3.muxer)
    // The AAR carries libjnidispatch.so for every Android ABI; the plain jar has only desktop natives.
    implementation("net.java.dev.jna:jna:${libs.versions.jna.get()}@aar")
    // JVM unit tests need the jar: it carries the desktop libjnidispatch the AAR lacks.
    testImplementation(libs.jna)

    testImplementation(project(":core:testing"))
    androidTestImplementation(libs.androidx.test.runner)
    androidTestImplementation(libs.androidx.test.ext.junit)
    androidTestImplementation(libs.kotlinx.coroutines.test)
}
