rootProject.name = "ratspeak-core-android"

// The app (`org.ratspeak.core`) and its modules. `:network-client` is also
// what other apps include to reach the network.
include(":network-client")
include(":network-host")
include(":network-ui")
include(":network-app")

// Tauri's Android library from the crate the window links, as Cargo resolved it.
val tauriAndroidDir = providers.gradleProperty("tauriAndroidDir").orNull?.let(::file) ?: run {
    val metadata = providers.exec {
        commandLine(
            "cargo", "metadata", "--format-version", "1", "--locked",
            "--manifest-path", file("../src-tauri/Cargo.toml").path,
        )
    }.standardOutput.asText.get()
    @Suppress("UNCHECKED_CAST")
    val packages = (groovy.json.JsonSlurper().parseText(metadata) as Map<String, Any>)["packages"] as List<Map<String, Any>>
    val tauri = packages.single { it["name"] == "tauri" }
    file(tauri["manifest_path"] as String).resolveSibling("mobile/android")
}
include(":tauri-android")
project(":tauri-android").projectDir = tauriAndroidDir
