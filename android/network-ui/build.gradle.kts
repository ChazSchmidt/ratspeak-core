// Ratspeak Core's window: the generated Tauri Kotlin, NetworkActivity and
// its JavaScript bridge. Needs Tauri's Android library (`:tauri-android`).
plugins {
    id("com.android.library")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "org.ratspeak.core"
    compileSdk = 36
    defaultConfig {
        minSdk = 28
        // Wry's generated rules for this package, and this window's own.
        consumerProguardFiles(
            "src/main/java/org/ratspeak/core/generated/proguard-wry.pro",
            "consumer-rules.pro",
        )
    }
    // libratspeak_core_lib.so per ABI, built from src-tauri by build-android-libs.sh.
    sourceSets["main"].jniLibs.srcDirs("build/jniLibs")
    buildFeatures {
        buildConfig = true
    }
    kotlinOptions {
        jvmTarget = "1.8"
    }
    lint {
        abortOnError = true
        warningsAsErrors = true
        disable += setOf("AndroidGradlePluginVersion", "GradleDependency", "ObsoleteSdkInt", "IconDuplicates")
    }
}

dependencies {
    implementation(project(":network-client"))
    implementation(project(":network-host"))
    implementation(project(":tauri-android"))
    implementation("androidx.webkit:webkit:1.14.0")
    implementation("androidx.appcompat:appcompat:1.7.1")
    implementation("androidx.activity:activity-ktx:1.10.1")
    implementation("androidx.lifecycle:lifecycle-process:2.10.0")
    implementation("androidx.startup:startup-runtime:1.2.0")
    testImplementation("junit:junit:4.13.2")
}
