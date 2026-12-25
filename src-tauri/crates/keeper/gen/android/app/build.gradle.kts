import groovy.json.JsonSlurper
import java.util.Properties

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
    compileSdk = 36
    namespace = "dev.tgorka.keeper"
    defaultConfig {
        manifestPlaceholders["usesCleartextTraffic"] = "false"
        applicationId = "dev.tgorka.keeper"
        minSdk = 24
        targetSdk = 36
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
        versionCode = tauriProperties.getProperty("tauri.android.versionCode", "1").toInt()
        versionName = tauriProperties.getProperty("tauri.android.versionName", "1.0")
    }
    buildTypes {
        getByName("debug") {
            manifestPlaceholders["usesCleartextTraffic"] = "true"
            isDebuggable = true
            isJniDebuggable = true
            isMinifyEnabled = false
            packaging {                jniLibs.keepDebugSymbols.add("*/arm64-v8a/*.so")
                jniLibs.keepDebugSymbols.add("*/armeabi-v7a/*.so")
                jniLibs.keepDebugSymbols.add("*/x86/*.so")
                jniLibs.keepDebugSymbols.add("*/x86_64/*.so")
            }
        }
        getByName("release") {
            isMinifyEnabled = true
            proguardFiles(
                *fileTree(".") { include("**/*.pro") }
                    .plus(getDefaultProguardFile("proguard-android-optimize.txt"))
                    .toList().toTypedArray()
            )
        }
    }
    kotlinOptions {
        jvmTarget = "1.8"
    }
    buildFeatures {
        buildConfig = true
    }
}

rust {
    rootDirRel = "../../../"
}

// The Kotlin half of `reqwest`'s certificate verifier (`Tls.kt`) is on no public
// repository: it comes inside the crate Cargo fetched, so the two halves are
// always of one release.
val verifierRepository: Provider<File> =
    providers.exec {
        commandLine(
            "cargo", "metadata", "--format-version", "1", "--locked",
            "--filter-platform", "aarch64-linux-android",
            "--manifest-path", file("../../../../../Cargo.toml").canonicalPath,
        )
    }.standardOutput.asText.map { text ->
        @Suppress("UNCHECKED_CAST")
        val packages = (JsonSlurper().parseText(text) as Map<String, Any>)["packages"] as List<Map<String, Any>>
        val android = packages.single { it["name"] == "rustls-platform-verifier-android" }
        File(android["manifest_path"] as String).resolveSibling("maven")
    }

repositories {
    maven {
        url = uri(verifierRepository.get())
        content { includeGroup("rustls") }
    }
}

dependencies {
    implementation("androidx.webkit:webkit:1.14.0")
    implementation("androidx.appcompat:appcompat:1.7.1")
    implementation("androidx.activity:activity-ktx:1.10.1")
    // Auth Tab (`AuthTabPlugin.kt`): `AuthTabIntent` and its public result contract.
    implementation("androidx.browser:browser:1.10.0")
    // Push through the person's UnifiedPush distributor (`PushReceiver.kt`,
    // story 98.4). 2.5.0, the last line before the connector's web-push
    // encryption: it pulls in nothing but the Kotlin standard library, which
    // the build already resolves at a newer version.
    implementation("org.unifiedpush.android:connector:2.5.0")
    // The wet stroke in front of the page (`WetInkLayer.kt`, Keeperbook 4.2): the
    // front-buffer renderer (its classes need Android 10) and the guess of where
    // the pen will be when the frame shows.
    implementation("androidx.graphics:graphics-core:1.0.4")
    implementation("androidx.input:input-motionprediction:1.0.1")
    implementation("com.google.android.material:material:1.12.0")
    implementation("androidx.lifecycle:lifecycle-process:2.10.0")
    // Every HTTPS call of keeper's Rust half asks Android through this (`Tls.kt`).
    implementation("rustls:rustls-platform-verifier:0.1.1")
    // The device tests (`src/androidTest`, scripts/test-android.sh): in an APK of
    // their own, never in keeper's.
    androidTestImplementation("androidx.test:runner:1.7.0")
    androidTestImplementation("androidx.test.ext:junit:1.3.0")
}

apply(from = "tauri.build.gradle.kts")