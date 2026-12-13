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
 * Runs scripts/build-android-engine.sh: `--jni-libs` builds libbento_ffi.so per ABI with cargo-ndk (release profile)
 * and `--bindings` generates the uniffi Kotlin bindings from the host debug library. Cargo does the incremental work;
 * the declared inputs let Gradle skip the call entirely when the engine sources did not change.
 */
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
    abstract val ndkVersion: Property<String>

    @get:Internal
    abstract val ndkDirectory: DirectoryProperty

    /** CARGO_BUILD_JOBS; does not change the output. */
    @get:Internal
    abstract val cargoJobs: Property<String>

    @get:OutputDirectory
    abstract val outputDir: DirectoryProperty

    @get:javax.inject.Inject
    abstract val execOps: ExecOperations

    @TaskAction
    fun build() {
        val args =
            mutableListOf(script.get().asFile.absolutePath, "--${mode.get()}", outputDir.get().asFile.absolutePath)
        if (mode.get() == "jni-libs") {
            args += listOf("--abis", abis.get().joinToString(","), "--ndk", ndkDirectory.get().asFile.absolutePath)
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
    }
val rustCargoJobs = providers.gradleProperty("bentoCargoJobs")
val buildScript = rootProject.layout.projectDirectory.file("../../scripts/build-android-engine.sh")

val buildRustEngineJniLibs = tasks.register<BuildRustEngine>("buildRustEngineJniLibs") {
    group = "build"
    description = "Builds libbento_ffi.so for -PbentoAbis with cargo-ndk (release profile)."
    mode.set("jni-libs")
    script.set(buildScript)
    engineSources.from(rustSources)
    abis.set(engineAbis)
    ndkVersion.set(libs.versions.ndk)
    ndkDirectory.set(androidComponents.sdkComponents.ndkDirectory)
    cargoJobs.set(rustCargoJobs)
    outputDir.set(layout.buildDirectory.dir("generated/rust-engine/jniLibs"))
}
val generateRustEngineBindings = tasks.register<BuildRustEngine>("generateRustEngineBindings") {
    group = "build"
    description = "Generates the uniffi Kotlin bindings of bento-ffi (package dev.bento.engine.ffi)."
    mode.set("bindings")
    script.set(buildScript)
    engineSources.from(rustSources)
    cargoJobs.set(rustCargoJobs)
    outputDir.set(layout.buildDirectory.dir("generated/rust-engine/kotlin"))
}
androidComponents {
    onVariants { variant ->
        variant.sources.jniLibs?.addGeneratedSourceDirectory(buildRustEngineJniLibs, BuildRustEngine::outputDir)
        variant.sources.kotlin?.addGeneratedSourceDirectory(generateRustEngineBindings, BuildRustEngine::outputDir)
    }
}
// JVM unit tests: the bindings load bento_ffi through JNA; the host debug library that generated them sits in
// <cargo target>/debug (built by generateRustEngineBindings).
val hostLibDir =
    System.getenv("CARGO_TARGET_DIR")?.let { File(it, "debug") } ?: engineRoot.dir("target/debug").asFile
tasks.withType<Test>().configureEach {
    dependsOn(generateRustEngineBindings)
    systemProperty("jna.library.path", hostLibDir.absolutePath)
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
