plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "top.caiwenjun.ccllauncher"
    compileSdk = 35

    defaultConfig {
        applicationId = "top.caiwenjun.ccllauncher"
        minSdk = 26
        targetSdk = 35
        versionCode = 3
        versionName = "0.3.0"

        externalNativeBuild {
            cmake {
                // Pojav 的 libjvm.so 是 arm64；x86 模拟器跑不了游戏，只验证 UI。
                abiFilters += listOf("arm64-v8a")
            }
        }
        ndk {
            abiFilters += listOf("arm64-v8a")
        }
    }

    externalNativeBuild {
        cmake {
            path = file("src/main/cpp/CMakeLists.txt")
            version = "3.22.1"
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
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
    implementation("androidx.core:core-ktx:1.13.1")
    implementation("androidx.appcompat:appcompat:1.7.0")
}
