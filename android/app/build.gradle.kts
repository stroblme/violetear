plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.compose.compiler)
}

// The repository root, the Rust workspace this app is a front end for.
val repo: File = rootProject.projectDir.parentFile
val abis = listOf("arm64-v8a", "x86_64")
// A plain path, since AGP 9's source-set API takes no provider.
val bindings = "build/generated/uniffi"
val licences = "build/generated/licences"

android {
    namespace = "io.github.stroblme.violetear"
    // compose-foundation 1.13 asks for at least 37.1. What the app may call and where it installs
    // is decided by the two numbers below, so this one only has to be new enough for it.
    compileSdk = 37
    compileSdkMinor = 2

    defaultConfig {
        applicationId = "io.github.stroblme.violetear"
        // Where Material You reads the system colours, which the app takes its accent from, as
        // the desktop takes GNOME's.
        minSdk = 31
        targetSdk = 36
        // The Makefile hands both over from Cargo.toml, so only a build from an IDE goes without.
        versionCode = (findProperty("versionCode") as String?)?.toInt() ?: 1
        versionName = findProperty("versionName") as String? ?: "dev"
    }

    buildFeatures { compose = true }

    // One APK per ABI, so no phone downloads the library twice, and no universal one, since
    // arm64-v8a is every phone and x86_64 the emulator. AGP refuses `ndk.abiFilters` beside a
    // split, and without the split JNA's four ABIs would each get an APK.
    splits {
        abi {
            isEnable = true
            reset()
            include(*abis.toTypedArray())
        }
    }

    buildTypes {
        release {
            // R8, with what uniffi and JNA reach by name kept whole (`proguard-rules.pro`), since
            // a rename there breaks the core as its class initialises and not at build time.
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
        }
    }

    packaging {
        // Uncompressed and page-aligned in the APK, which a 16 KB device needs to map the library
        // at all. `.cargo/config.toml` holds the other half.
        jniLibs { useLegacyPackaging = false }
    }

    sourceSets["main"].kotlin.directories.add(bindings)
    sourceSets["main"].assets.directories.add(licences)
}

// The Rust core, cross-compiled into `src/main/jniLibs/<abi>/` by the `make` target a developer
// runs, since Gradle does not build Rust.
val cargoNdk = tasks.register<Exec>("cargoNdk") {
    workingDir = repo
    commandLine("make", "android")
    inputs.dir(repo.resolve("crates"))
    inputs.dir(repo.resolve("android/ffi"))
    // The workspace's dependencies, profiles and linker flags, and the rule itself, any of which
    // changes the library without touching a crate.
    inputs.files(
        repo.resolve("Cargo.toml"),
        repo.resolve("Cargo.lock"),
        repo.resolve(".cargo/config.toml"),
        repo.resolve("Makefile"),
    )
    // The Cargo profile `make apk-release` names, so a release build never takes a debug one's.
    inputs.property("profile", providers.environmentVariable("ANDROID_PROFILE").orElse("android"))
    outputs.dir(repo.resolve("android/app/src/main/jniLibs"))
}

// The Kotlin the app calls the core through, read out of a host build of the same crate.
val uniffiBindgen = tasks.register<Exec>("uniffiBindgen") {
    dependsOn(cargoNdk)
    workingDir = repo
    commandLine("make", "bindings")
    // Not what it reads, which is a host build since the shipped library is stripped of the
    // symbols uniffi keeps its metadata in, but it moves whenever the bindings can have moved.
    // Without it Gradle calls the task up to date whenever the output directory exists.
    inputs.file(repo.resolve("android/app/src/main/jniLibs/arm64-v8a/libvioletear_android.so"))
    outputs.dir(layout.projectDirectory.dir(bindings))
}

// What the Licences page lists, written anew whenever a dependency or a shared credit changes.
val licenceList = tasks.register<Exec>("licenceList") {
    // The crates it reads are downloaded by then.
    dependsOn(cargoNdk)
    workingDir = repo
    commandLine("python3", "build-aux/licences.py", layout.projectDirectory.dir(licences).asFile.path)
    inputs.files(
        repo.resolve("build-aux/licences.py"),
        repo.resolve("Cargo.toml"),
        repo.resolve("Cargo.lock"),
        repo.resolve("LICENSE"),
        repo.resolve("apps/gtk/src/actions.rs"),
        repo.resolve("crates/core/fonts/LICENSE"),
    )
    // Which features of the crates are on.
    inputs.files(fileTree(repo.resolve("crates")) { include("*/Cargo.toml") }, repo.resolve("android/ffi/Cargo.toml"))
    inputs.dir(repo.resolve("android/licences"))
    outputs.dir(layout.projectDirectory.dir(licences))
}

// A debug build lists what the release one carries, too.
androidComponents.onVariants(androidComponents.selector().withBuildType("release")) { variant ->
    val libraries = variant.runtimeConfiguration.incoming.artifacts.resolvedArtifacts.map { all ->
        all.map { "${it.id.componentIdentifier}|${it.file}" }.sorted()
    }
    licenceList.configure {
        inputs.files(variant.runtimeConfiguration)
        argumentProviders.add(CommandLineArgumentProvider { libraries.get() })
    }
}

tasks.named("preBuild") { dependsOn(uniffiBindgen, licenceList) }

dependencies {
    implementation(libs.compose.foundation)
    implementation(libs.compose.ui)
    implementation(libs.compose.material3)
    implementation(libs.activity.compose)
    implementation(libs.lifecycle.runtime.compose)
    // uniffi's generated bindings call the library through JNA's direct mapping.
    implementation(variantOf(libs.jna) { artifactType("aar") })
    testImplementation(libs.junit)
}
