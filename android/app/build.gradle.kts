import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

// One version for both apps: read from the Windows app's Cargo.toml.
val shorui: String = rootDir.resolve("../Cargo.toml").readLines()
    .first { it.startsWith("version") }.substringAfter('"').substringBefore('"')
val (major, minor, patch) = shorui.split('.').map { it.toInt() }

// The release key lives outside the repo (never commit it): %USERPROFILE%\.shorui-release\
// android-release.jks, its password in android-release.pass beside it. SHORUI_ANDROID_KEYSTORE
// points elsewhere. Without it a release build comes out unsigned rather than debug-signed.
val releaseKey = File(System.getenv("SHORUI_ANDROID_KEYSTORE")
    ?: "${System.getProperty("user.home")}/.shorui-release/android-release.jks")
val releasePass = File(releaseKey.path.removeSuffix(".jks") + ".pass")

android {
    compileSdk = 37
    namespace = "io.github.invictus1.shorui"
    defaultConfig {
        applicationId = "io.github.invictus1.shorui"
        minSdk = 21
        targetSdk = 37
        versionCode = major * 10000 + minor * 100 + patch
        versionName = shorui
        ndk { abiFilters += listOf("arm64-v8a", "armeabi-v7a", "x86_64", "x86") }
    }
    if (releaseKey.isFile && releasePass.isFile) {
        signingConfigs.create("release") {
            storeFile = releaseKey
            storeType = "PKCS12"
            storePassword = releasePass.readText().trim()
            keyAlias = "shorui"
            keyPassword = storePassword
        }
    }
    buildTypes {
        getByName("debug") {
            // SHORUI_TEST_COPY=1: a test copy (io.github.invictus1.shorui.test) beside the real Shorui, with its own books.
            if (System.getenv("SHORUI_TEST_COPY") != null) applicationIdSuffix = ".test"
        }
        getByName("release") {
            isMinifyEnabled = false
            signingConfig = signingConfigs.findByName("release")
        }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    packaging {
        // Android 5 can't load libraries straight from the APK, and packed they are half the size
        jniLibs.useLegacyPackaging = true
    }
}

kotlin {
    compilerOptions { jvmTarget.set(JvmTarget.JVM_17) }
}
