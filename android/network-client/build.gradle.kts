// What an app needs to use Ratspeak Core on Android: the service's binder
// interfaces and its client, and the backup rule for an app that keeps a
// profile. Ratspeak includes this module from the network's checkout, so it
// holds no host classes.
import java.util.Properties
import org.gradle.api.GradleException

plugins {
    id("com.android.library")
    id("org.jetbrains.kotlin.android")
}

// The certificates both apps trust besides their own (RatspeakCore.trustedSigner).
val trustedSigners = Properties().apply { file("../trusted-signers.properties").inputStream().use(::load) }
val signerDigest = Regex("^[0-9a-f]{64}$")
fun signerValue(key: String) = trustedSigners.getProperty(key).trim().lowercase().replace(":", "")
val pinnedSigners = trustedSigners.stringPropertyNames().sorted().map(::signerValue).filter(signerDigest::matches)
val unfilledSigners = trustedSigners.stringPropertyNames().sorted().filterNot { signerDigest.matches(signerValue(it)) }
// A throwaway- or debug-key test build trusts only its own key.
val testSigning = System.getenv("RATSPEAK_TEST_SIGNING") == "1"

android {
    namespace = "org.ratspeak.core.client"
    compileSdk = 36
    defaultConfig {
        minSdk = 28
        consumerProguardFiles("consumer-rules.pro")
        buildConfigField("String", "TRUSTED_SIGNERS", "\"${if (testSigning) "" else pinnedSigners.joinToString(",")}\"")
    }
    buildFeatures {
        aidl = true
        buildConfig = true
    }
    kotlinOptions {
        jvmTarget = "1.8"
    }
    lint {
        abortOnError = true
        warningsAsErrors = true
        disable += setOf("AndroidGradlePluginVersion", "GradleDependency")
    }
}

// Each app's release packaging depends on this: a store build never ships without the pins.
tasks.register("checkTrustedSigners") {
    doLast {
        if (unfilledSigners.isNotEmpty() && !testSigning) {
            throw GradleException(
                "android/trusted-signers.properties: fill in ${unfilledSigners.joinToString()} " +
                    "(SHA-256 certificate digests), or set RATSPEAK_TEST_SIGNING=1 for a test build",
            )
        }
    }
}

dependencies {
    testImplementation("junit:junit:4.13.2")
}
