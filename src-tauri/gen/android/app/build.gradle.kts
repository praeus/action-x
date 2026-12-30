import java.util.Properties
import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("rust")
}

val tauriProperties = Properties().apply {
    val propFile = file("tauri.properties")
    if (propFile.exists()) {
        propFile.inputStream().use { load(it) }
    }
}

android {
    compileSdk = 37
    namespace = "org.praeus.actionx"
    defaultConfig {
        manifestPlaceholders["usesCleartextTraffic"] = "false"
        applicationId = "org.praeus.actionx"
        minSdk = 24
        targetSdk = 37
        versionCode = tauriProperties.getProperty("tauri.android.versionCode", "1").toInt()
        versionName = tauriProperties.getProperty("tauri.android.versionName", "1.0")
    }
    buildTypes {
        getByName("debug") {
            manifestPlaceholders["usesCleartextTraffic"] = "true"
            isDebuggable = true
            isJniDebuggable = true
            isMinifyEnabled = false
            packaging {
                jniLibs.keepDebugSymbols.add("*/arm64-v8a/*.so")
                jniLibs.keepDebugSymbols.add("*/armeabi-v7a/*.so")
                jniLibs.keepDebugSymbols.add("*/x86/*.so")
                jniLibs.keepDebugSymbols.add("*/x86_64/*.so")
            }
        }
        getByName("release") {
            optimization {
               enable = true
            }
            proguardFiles(
                *fileTree(".") {
                  include("**/*.pro")
                  exclude("build/**")
                }.files.toTypedArray()
            )
        }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_1_8
        targetCompatibility = JavaVersion.VERSION_1_8
    }
    buildFeatures {
        buildConfig = true
    }
}

kotlin {
    compilerOptions {
        jvmTarget = JvmTarget.JVM_1_8
    }
}

rust {
    rootDirRel = "../../../"
}

dependencies {
    implementation("androidx.webkit:webkit:1.14.0")
    implementation("androidx.appcompat:appcompat:1.7.1")
    implementation("androidx.activity:activity-ktx:1.10.1")
    implementation("com.google.android.material:material:1.12.0")
    implementation("androidx.lifecycle:lifecycle-process:2.10.0")
    testImplementation("junit:junit:4.13.2")
    androidTestImplementation("androidx.test.ext:junit:1.1.4")
    androidTestImplementation("androidx.test.espresso:espresso-core:3.5.0")
}

apply(from = file("tauri.build.gradle.kts"))

// sherpa-onnx's build script downloads its prebuilt Android libraries
// (libsherpa-onnx-c-api.so, libonnxruntime.so) into the Cargo target
// directory, but only copies them into jniLibs when the target directory sits
// inside src-tauri. This workspace keeps target/ at the repository root, unless
// CARGO_TARGET_DIR says otherwise, so copy them after each Rust build. Without
// them the app crashes when it starts. (libc++_shared.so is copied by
// src-tauri/build.rs.)
val cargoTargetDir = file("../../..").resolve(
    providers.environmentVariable("CARGO_TARGET_DIR").getOrElse("../target")
)
val jniLibsDir = file("src/main/jniLibs")
val androidAbiTriples = mapOf(
    "arm64-v8a" to "aarch64-linux-android",
    "armeabi-v7a" to "armv7-linux-androideabi",
    "x86" to "i686-linux-android",
    "x86_64" to "x86_64-linux-android",
)
tasks.matching { it.name.startsWith("rustBuild") }.configureEach {
    // Copy into locals: the configuration cache cannot serialize references
    // to the build script itself.
    val profile = if (name.endsWith("Release")) "release" else "debug"
    val targetDir = cargoTargetDir
    val jniLibs = jniLibsDir
    val abiTriples = androidAbiTriples.toMap()
    doLast {
        var copied = 0
        for ((abi, triple) in abiTriples) {
            val libs = targetDir.resolve("$triple/$profile").listFiles { f ->
                f.name == "libsherpa-onnx-c-api.so" || f.name == "libonnxruntime.so"
            } ?: continue
            for (lib in libs) {
                lib.copyTo(jniLibs.resolve("$abi/${lib.name}"), overwrite = true)
                copied++
            }
        }
        if (copied == 0) {
            throw GradleException("no sherpa-onnx libraries for Android in $targetDir")
        }
    }
}
