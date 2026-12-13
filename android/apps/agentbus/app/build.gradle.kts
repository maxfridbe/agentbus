plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

// Injected by build.sh; null only for builds outside the build system,
// which then fall back to the default debug signing.
val sharedKeystore = findProperty("appKeystoreFile") as String?

// The architectures build.sh built the panel's library for (its ABIS): one APK each
val abis = (findProperty("appAbis") as String?)?.split(" ")?.filter { it.isNotBlank() }
    ?: listOf("arm64-v8a", "armeabi-v7a", "x86_64")

android {
    namespace = "dev.agentbus.panel"
    compileSdk = 34

    defaultConfig {
        applicationId = "dev.agentbus.panel"
        minSdk = 26
        targetSdk = 34
        // Injected by build.sh from git (commit count / git describe);
        // the defaults only apply to builds outside the build system.
        versionCode = (findProperty("appVersionCode") as String?)?.toInt() ?: 1
        versionName = findProperty("appVersionName") as String? ?: "0.0.0-dev"
    }

    if (sharedKeystore != null) {
        signingConfigs.create("shared") {
            storeFile = file(sharedKeystore)
            storePassword = findProperty("appKeystorePassword") as String?
            keyAlias = findProperty("appKeyAlias") as String? ?: "androidbase"
            keyPassword = findProperty("appKeyPassword") as String?
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            if (sharedKeystore != null) {
                signingConfig = signingConfigs.getByName("shared")
            }
        }
        debug {
            // Same key for debug so signatures never change between machines
            // and `adb install -r` upgrades always work.
            if (sharedKeystore != null) {
                signingConfig = signingConfigs.getByName("shared")
            }
        }
    }

    // one APK per architecture (a phone downloads only its own library), not one carrying them all
    splits {
        abi {
            isEnable = true
            reset()
            include(*abis.toTypedArray())
            isUniversalApk = false
        }
    }

    // the library compressed in the APK: about half the download (Android unpacks it once, on install)
    packaging {
        jniLibs {
            useLegacyPackaging = true
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_1_8
        targetCompatibility = JavaVersion.VERSION_1_8
    }
    kotlinOptions {
        jvmTarget = "1.8"
    }
}
