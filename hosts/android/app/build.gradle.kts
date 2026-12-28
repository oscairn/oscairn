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

    sourceSets["main"].jniLibs.srcDirs("src/main/jniLibs") // build-android.sh's output, and any lib<name>.clap.so beside it

    packaging {
        // Unpacked on install, so the native-library folder holds real files the CLAP scan can list.
        jniLibs.useLegacyPackaging = true
    }
}

// liboscairn_android.so, built before every APK (build-android.sh; release Rust for debug APKs too: audio needs it).
val buildRust by tasks.registering(Exec::class) {
    workingDir = rootProject.projectDir
    environment("ANDROID_HOME", android.sdkDirectory.path) // local.properties' sdk.dir as well
    commandLine("sh", "build-android.sh")
}
tasks.named("preBuild") { dependsOn(buildRust) }
