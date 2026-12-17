plugins {
    id("com.android.library")
    id("org.jetbrains.kotlin.android")
}

// The host's version is Ratspeak Core's, not the package's.
val networkVersion = project.file("../../VERSION").readText().trim()

android {
    namespace = "org.ratspeak.core.host"
    compileSdk = 36
    defaultConfig {
        minSdk = 28
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
        buildConfigField("String", "NETWORK_VERSION", "\"$networkVersion\"")
        consumerProguardFiles("consumer-rules.pro")
    }
    // libratspeak_host.so per ABI, built from this repo by build-android-libs.sh.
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
        disable += setOf("AndroidGradlePluginVersion", "GradleDependency")
        // The Kotlin comes from Ratspeak 1.x, which still supports Android 7: its
        // version guards stay so it remains comparable with that code.
        disable += "ObsoleteSdkInt"
    }
}

dependencies {
    implementation(project(":network-client"))
    implementation("androidx.core:core-ktx:1.13.1")
    testImplementation("junit:junit:4.13.2")
    androidTestImplementation("androidx.test:core:1.5.0")
    androidTestImplementation("androidx.test.ext:junit:1.1.4")
    androidTestImplementation("androidx.test:runner:1.5.2")
}
