package org.ratspeak.android

import android.app.Application
import android.webkit.WebView

/**
 * Ratspeak Core's processes: its window (`:netui`) and the network itself
 * (`:network`). The window keeps its WebView data in its own folder, so
 * `:network` never touches Tauri or a WebView.
 */
class RatspeakApplication : Application() {
    override fun onCreate() {
        super.onCreate()
        if (getProcessName().endsWith(":netui")) {
            WebView.setDataDirectorySuffix("netui")
        }
    }
}
