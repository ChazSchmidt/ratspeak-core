package org.ratspeak.android

import android.content.Context
import android.os.Handler
import android.os.Looper
import java.lang.ref.WeakReference
import java.util.concurrent.atomic.AtomicLong

/**
 * The host's platform boundary inside `:network`: Android state in, native
 * requests out. Rust owns protocol state; Android owns the OS handles. Nothing
 * here needs a window.
 */
object RatspeakHostBridge {
    const val USB_ATTACHED = 1
    const val USB_DETACHED = 2
    const val USB_PERMISSION = 3
    const val USB_SNAPSHOT = 4

    const val BLE_CONNECTING = 0
    const val BLE_WAITING_FOR_RADIO = 1
    const val BLE_LISTENER_READY = 2
    const val BLE_INITIALIZING = 3
    const val BLE_FAILED = 4
    const val BLE_DISABLED = 5

    private const val TAG = "RatspeakHostBridge"
    private val lock = Any()
    private var contextRef = WeakReference<Context>(null)
    private val platformSequence = AtomicLong(0)
    private val mainHandler = Handler(Looper.getMainLooper())

    @JvmStatic
    fun initialize(context: Context) {
        synchronized(lock) {
            contextRef = WeakReference(context.applicationContext)
        }
        RatspeakClipboard.initialize(context.applicationContext)
    }

    private fun context(): Context? = synchronized(lock) { contextRef.get() }

    /** From the host thread: its lifecycle, handed to the main thread. */
    @JvmStatic
    fun onHostState(state: Int, reason: String?) {
        mainHandler.post { RatspeakHost.publish(state, reason) }
    }

    /** From the host thread: the offline host's lifecycle, never the full host's listeners'. */
    @JvmStatic
    fun onOfflineState(state: Int, reason: String?) {
        mainHandler.post { RatspeakHost.publishOffline(state, reason) }
    }

    /** A window came on screen: refresh what the platform may have missed. */
    @JvmStatic
    fun onUiVisible() {
        RatspeakPlatformSupervisor.refreshUsb()
        RatspeakBleRnodeSupervisor.wake()
    }

    @JvmStatic
    fun startOrReplaceBleRnode(
        address: String,
        localPort: Int,
        operationToken: String,
        installedGeneration: Long,
    ): Boolean {
        val context = context() ?: return false
        return RatspeakBleRnodeSupervisor.startOrReplace(
            context,
            address,
            localPort,
            operationToken,
            installedGeneration,
        )
    }

    @JvmStatic
    fun disconnectBleRnode(operationToken: String?, installedGeneration: Long): Boolean =
        RatspeakBleRnodeSupervisor.disconnect(operationToken, installedGeneration)

    /** From the host: a PIN the network app collected for this exact operation. */
    @JvmStatic
    fun submitBleRnodePin(operationToken: String, installedGeneration: Long, pin: String): Boolean {
        if (installedGeneration < 0 || !RatspeakMobilePolicy.validBleRnodePin(pin)) return false
        return RatspeakBleRnodeSupervisor.submitPin(operationToken, installedGeneration, pin)
    }

    @JvmStatic
    fun setBleRnodeAutoResume(enabled: Boolean): Boolean {
        RatspeakBleRnodeSupervisor.setAutoResume(enabled)
        return true
    }

    internal fun publishNetworkType(networkType: String) {
        val sequence = platformSequence.incrementAndGet()
        try {
            nativeSetNetworkType(networkType, sequence)
        } catch (error: UnsatisfiedLinkError) {
            Log.d(TAG, "network bridge unavailable: ${error.message}")
        }
    }

    internal fun publishUsbDevice(
        action: Int,
        deviceName: String?,
        vendorId: Int,
        productId: Int,
        serial: String?,
        permission: Boolean,
    ) {
        val sequence = platformSequence.incrementAndGet()
        try {
            nativeUsbDeviceEvent(action, deviceName, vendorId, productId, serial, permission, sequence)
        } catch (error: UnsatisfiedLinkError) {
            Log.d(TAG, "USB bridge unavailable: ${error.message}")
        }
    }

    internal fun publishEmptyUsbInventory() {
        publishUsbDevice(USB_SNAPSHOT, null, 0, 0, null, false)
    }

    internal fun publishBleState(
        operationToken: String,
        installedGeneration: Long,
        state: Int,
        localPort: Int,
        errorCode: String?,
    ) {
        try {
            nativeBleRnodeState(operationToken, installedGeneration, state, localPort, errorCode)
        } catch (error: UnsatisfiedLinkError) {
            Log.d(TAG, "BLE bridge unavailable: ${error.message}")
        }
    }

    internal fun publishMemoryPressure(critical: Boolean) {
        try {
            nativeMemoryPressure(critical)
        } catch (error: UnsatisfiedLinkError) {
            Log.d(TAG, "memory-pressure bridge unavailable: ${error.message}")
        }
    }

    internal fun publishBleProgress(token: String, generation: Long, phase: String) {
        try {
            nativeBleProgress(token, generation, phase)
        } catch (error: UnsatisfiedLinkError) {
            Log.d(TAG, "BLE progress bridge unavailable: ${error.message}")
        }
    }

    internal fun publishUsbPermission(deviceName: String, granted: Boolean, error: String?) {
        try {
            nativeUsbPermissionResult(deviceName, granted, error)
        } catch (linkError: UnsatisfiedLinkError) {
            Log.d(TAG, "USB permission bridge unavailable: ${linkError.message}")
        }
    }

    internal fun publishUsbSelectorPermission(granted: Boolean, errorCode: String?) {
        try {
            nativeUsbSelectorPermissionResult(granted, errorCode)
        } catch (error: UnsatisfiedLinkError) {
            Log.d(TAG, "USB permission bridge unavailable: ${error.message}")
        }
    }

    /** True when a visible Ratspeak Core window will ask for the PIN. */
    internal fun requestBlePin(token: String, generation: Long): Boolean =
        try {
            nativeBlePinRequest(token, generation)
        } catch (error: UnsatisfiedLinkError) {
            Log.d(TAG, "BLE PIN bridge unavailable: ${error.message}")
            false
        }

    private external fun nativeBleProgress(token: String, generation: Long, phase: String)
    private external fun nativeBlePinRequest(token: String, generation: Long): Boolean
    private external fun nativeUsbPermissionResult(deviceName: String, granted: Boolean, error: String?)
    private external fun nativeUsbSelectorPermissionResult(granted: Boolean, errorCode: String?)
    private external fun nativeSetNetworkType(networkType: String, sequence: Long)
    private external fun nativeUsbDeviceEvent(
        action: Int,
        deviceName: String?,
        vendorId: Int,
        productId: Int,
        serial: String?,
        permission: Boolean,
        sequence: Long,
    )
    private external fun nativeBleRnodeState(
        operationToken: String,
        installedGeneration: Long,
        state: Int,
        localPort: Int,
        errorCode: String?,
    )
    private external fun nativeMemoryPressure(critical: Boolean)
}
