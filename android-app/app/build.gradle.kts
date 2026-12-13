plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "org.miclink.app"
    compileSdk = 35
    val runnerNdk = providers.environmentVariable("ANDROID_NDK_HOME").orNull
    if (runnerNdk != null) {
        ndkPath = runnerNdk
    } else {
        ndkVersion = "28.2.13676358"
    }
    defaultConfig {
        applicationId = "org.miclink.app"
        minSdk = 27
        targetSdk = 35
        versionCode = 1
        versionName = "0.1"
        ndk { abiFilters += "arm64-v8a" }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
    }
}

dependencies {
    implementation("net.java.dev.jna:jna:5.18.1@aar")
}
