package org.ratspeak.android

/**
 * Native progress the windows show. The network service has no window, so
 * each result goes to the host, which sends it to the apps as an event.
 */
object RatspeakAndroidObservers {
    fun bleProgress(token: String, generation: Long, phase: String) {
        RatspeakHostBridge.publishBleProgress(token, generation, phase)
    }

    /** True only when a visible Ratspeak Core window took over the PIN entry. */
    fun blePinRequest(token: String, generation: Long): Boolean =
        RatspeakHostBridge.requestBlePin(token, generation)

    fun usbPermission(deviceName: String, granted: Boolean, error: String?) {
        RatspeakHostBridge.publishUsbPermission(deviceName, granted, error)
    }

    fun usbSelectorPermission(granted: Boolean, errorCode: String?) {
        RatspeakHostBridge.publishUsbSelectorPermission(granted, errorCode)
    }
}
