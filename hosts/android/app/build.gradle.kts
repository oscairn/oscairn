plugins {
    id("com.android.application")
}

android {
    namespace = "org.oscairn"
    compileSdk = 35

    defaultConfig {
        applicationId = "org.oscairn"
        minSdk = 29 // AAudio's low-latency path and AMidi
        targetSdk = 35
        versionCode = 1
        versionName = "0.1.0"
        ndk {
            abiFilters += "arm64-v8a"
        }
    }

    sourceSets["main"].jniLibs.srcDirs("src/main/jniLibs") // cargo ndk's output (docs/devices/android.md)

    packaging {
        // Unpacked on install, so the native-library folder holds real files the CLAP scan can list.
        jniLibs.useLegacyPackaging = true
    }
}
