# Rust finds these by name (rsReticulum's BLE, the runtime's secrets, this
# repo's host bridge), and JNI binds their natives by name.
-keep class org.ratspeak.android.RatspeakHost { *; }
-keep class org.ratspeak.android.RatspeakHostBridge { *; }
-keep class org.ratspeak.android.RatspeakPlatformSupervisor { *; }
-keep class org.ratspeak.android.RatspeakBle* { *; }
-keep class org.ratspeak.android.RatspeakBleAvailability { *; }
-keep class org.ratspeak.android.RatspeakBleServer { *; }
-keep class org.ratspeak.android.RatspeakBlePeerClient { *; }
-keep class org.ratspeak.android.RatspeakGattCallback { *; }
-keep class org.ratspeak.android.RatspeakAdvertiseCallback { *; }
-keep class org.ratspeak.android.RatspeakSharedSecrets { *; }
# The window's library calls these by name (ratspeak-shell).
-keep class org.ratspeak.android.RatspeakUiBridge { *; }
-keep class org.ratspeak.android.RatspeakMessenger { *; }
-keep class com.nonpolynomial.btleplug.** { *; }
-keep class io.github.gedgygedgy.rust.** { *; }
