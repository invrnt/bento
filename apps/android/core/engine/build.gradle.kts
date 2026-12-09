plugins {
    alias(libs.plugins.bento.android.library)
    alias(libs.plugins.bento.hilt)
    alias(libs.plugins.kotlin.serialization)
}

// The embedded backend (architecture/android-runtime.md §1, §11): `python` = apps/api through Chaquopy, `rust` =
// apps/engine/crates/bento-ffi through uniffi + JNA. Only the selected runtime's toolchain, sources and assets are
// configured; Kotlin code specific to each lives in src/<engine>/kotlin.
val engineKind = providers.gradleProperty("bentoEngine").getOrElse("python").trim()
require(engineKind == "python" || engineKind == "rust") { "-PbentoEngine must be python or rust, got '$engineKind'" }
val rustEngine = engineKind == "rust"

// The plugins block cannot be conditional: the root build puts Chaquopy on the classpath (`apply false`) and it is
// applied here, after the Android plugin, only for the Python runtime.
if (!rustEngine) apply(plugin = "com.chaquo.python")

val backendRoot = rootProject.layout.projectDirectory.dir("../api")
val engineRoot = rootProject.layout.projectDirectory.dir("../engine")
val wheelsDir = rootProject.layout.projectDirectory.dir("python-wheels")
// Chaquopy needs ndk.abiFilters (it refuses AGP ABI splits): CI passes -PbentoAbis=arm64-v8a,x86_64. The Rust
// runtime builds libbento_ffi.so for the same ABIs.
val engineAbis = providers.gradleProperty("bentoAbis").get().split(",").map { it.trim() }.filter { it.isNotEmpty() }

android {
    namespace = "dev.bento.engine"
    defaultConfig {
        ndk { abiFilters += engineAbis }
        buildConfigField("String", "ENGINE_KIND", "\"$engineKind\"")
    }
    if (rustEngine) ndkVersion = libs.versions.ndkEngine.get()
    // main = src/main/kotlin + src/<engine>/kotlin (each holds a dev.bento.engine.di.EngineRuntimeFactory with
    // KIND == ENGINE_KIND); JVM tests of the Rust runtime live in src/testRust/kotlin.
    sourceSets.getByName("main") {
        kotlin.directories.add(file("src/$engineKind/kotlin").path)
    }
    if (rustEngine) {
        sourceSets.getByName("test") {
            kotlin.directories.add(file("src/testRust/kotlin").path)
        }
    }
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

// ------------------------------------------------------------------------------------------- Python runtime

// Alembic needs migrations/ on the filesystem: they ship as assets (`bento-migrations/`), MigrationAssets copies
// them to noBackupFilesDir once per install and `configure` passes that directory as `migrations_dir`.
abstract class SyncMigrationAssets : DefaultTask() {
    @get:InputDirectory
    @get:PathSensitive(PathSensitivity.RELATIVE)
    abstract val migrations: DirectoryProperty

    @get:OutputDirectory
    abstract val output: DirectoryProperty

    @get:javax.inject.Inject
    abstract val fs: FileSystemOperations

    @TaskAction
    fun sync() {
        fs.sync {
            from(migrations) {
                exclude("**/__pycache__/**")
                into("bento-migrations")
            }
            into(output)
        }
    }
}

if (!rustEngine) {
    // The backend source set is apps/api/src itself, filtered by python-include.txt (no checked-in copy).
    val pythonInclude = layout.projectDirectory.file("python-include.txt")
    val syncBackendPython = tasks.register<Sync>("syncBackendPython") {
        val patterns =
            pythonInclude.asFile.readLines().map { it.trim() }.filter { it.isNotEmpty() && !it.startsWith("#") }
        inputs.file(pythonInclude)
        from(backendRoot.dir("src")) {
            include(patterns.filterNot { it.startsWith("!") })
            exclude(patterns.filter { it.startsWith("!") }.map { it.removePrefix("!") })
        }
        into(layout.buildDirectory.dir("generated/bento-backend-python"))
    }

    val syncMigrationAssets = tasks.register<SyncMigrationAssets>("syncMigrationAssets") {
        migrations.set(backendRoot.dir("migrations"))
        output.set(layout.buildDirectory.dir("generated/bento-migrations-assets"))
    }
    androidComponents {
        onVariants { variant ->
            variant.sources.assets?.addGeneratedSourceDirectory(syncMigrationAssets, SyncMigrationAssets::output)
        }
    }

    extensions.configure<com.chaquo.python.ChaquopyExtension> {
        defaultConfig {
            version = libs.versions.python.get()
            buildPython(providers.gradleProperty("bentoBuildPython").getOrElse("python3.13"))
            pip {
                options("--find-links", wheelsDir.dir("dist").asFile.absolutePath)
                install("-r", wheelsDir.file("requirements-android.txt").asFile.absolutePath)
            }
        }
        sourceSets {
            getByName("main") {
                // The backend package itself, unchanged (architecture/android-runtime.md §4).
                srcDir(layout.buildDirectory.dir("generated/bento-backend-python").get().asFile)
            }
        }
    }

    tasks.configureEach {
        if (name.startsWith("merge") && name.contains("Python")) dependsOn(syncBackendPython)
    }
}

// requirements-android.txt must match `uv export --extra android` of apps/api (python-wheels/README.md).
val checkPythonRequirements = tasks.register<Exec>("checkPythonRequirements") {
    group = "verification"
    description = "Fails when python-wheels/requirements-android.txt is stale versus apps/api/uv.lock."
    val marker = layout.buildDirectory.file("python-requirements-checked.ok")
    inputs.files(
        backendRoot.file("uv.lock"),
        backendRoot.file("pyproject.toml"),
        wheelsDir.file("requirements-android.txt"),
        wheelsDir.file("generate_requirements.py")
    ).withPathSensitivity(PathSensitivity.NONE)
    outputs.file(marker)
    workingDir = rootProject.layout.projectDirectory.asFile
    commandLine(
        "uv", "run", "--quiet", "--project", backendRoot.asFile.absolutePath, "--extra", "dev",
        "python", "python-wheels/generate_requirements.py", "--check"
    )
    doLast {
        marker.get().asFile.apply {
            parentFile.mkdirs()
            writeText("ok\n")
        }
    }
}
tasks.named("check") { dependsOn(checkPythonRequirements) }

// --------------------------------------------------------------------------------------------- Rust runtime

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

if (rustEngine) {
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
        ndkVersion.set(libs.versions.ndkEngine)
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
    if (rustEngine) {
        // The AAR carries libjnidispatch.so for every Android ABI; the plain jar has only desktop natives.
        implementation("net.java.dev.jna:jna:${libs.versions.jna.get()}@aar")
        // JVM unit tests need the jar: it carries the desktop libjnidispatch the AAR lacks.
        testImplementation(libs.jna)
    }

    testImplementation(project(":core:testing"))
    androidTestImplementation(libs.androidx.test.runner)
    androidTestImplementation(libs.androidx.test.ext.junit)
    androidTestImplementation(libs.kotlinx.coroutines.test)
}
