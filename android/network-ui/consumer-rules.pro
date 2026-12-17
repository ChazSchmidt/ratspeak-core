# Ratspeak Core's window. Its Tauri lib binds natives and calls these
# members by name; the page reaches the bridge as window.RatspeakAndroid.
-keep class org.ratspeak.core.NetworkActivity { *; }
-keep class org.ratspeak.core.NetUiStartupProvider { *; }
-keepclassmembers class org.ratspeak.core.NetworkActivity$NetworkBridge {
    @android.webkit.JavascriptInterface <methods>;
}
