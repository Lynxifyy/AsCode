plugins {
    id("com.android.application")
}

android {
    namespace = "dev.ascode"
    compileSdk = 35

    defaultConfig {
        applicationId = "dev.ascode"
        minSdk = 26
        targetSdk = 35
        versionCode = 1
        versionName = "0.1.0"
        ndk {
            abiFilters += listOf("arm64-v8a", "x86_64")
        }
    }

    // The app has no Java/Kotlin sources: android.app.NativeActivity loads
    // libascode_android.so, which is the Rust workbench.
    sourceSets["main"].jniLibs.srcDirs("src/main/jniLibs")

    buildTypes {
        release {
            isMinifyEnabled = false
        }
    }

    packaging {
        jniLibs {
            useLegacyPackaging = true
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}
