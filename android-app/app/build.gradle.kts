plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

val miclinkKeystorePath = providers.environmentVariable("MICLINK_KEYSTORE_PATH").orNull
val miclinkKeystorePassword = providers.environmentVariable("MICLINK_KEYSTORE_PASSWORD").orNull
val miclinkKeyAlias = providers.environmentVariable("MICLINK_KEY_ALIAS").orNull
val miclinkKeyPassword = providers.environmentVariable("MICLINK_KEY_PASSWORD").orNull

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
        versionCode = providers.gradleProperty("miclinkVersionCode").map { it.toInt() }.getOrElse(2001)
        versionName = providers.gradleProperty("miclinkVersionName").getOrElse("0.2.0")
        ndk { abiFilters += "arm64-v8a" }
    }

    val releaseSigning = signingConfigs.create("release") {
        storeFile = miclinkKeystorePath?.takeIf { it.isNotBlank() }?.let { file(it) }
        storePassword = miclinkKeystorePassword
        keyAlias = miclinkKeyAlias
        keyPassword = miclinkKeyPassword
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            isShrinkResources = false
            if (listOf(miclinkKeystorePath, miclinkKeystorePassword, miclinkKeyAlias, miclinkKeyPassword)
                    .all { !it.isNullOrBlank() }
            ) {
                signingConfig = releaseSigning
            }
        }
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
