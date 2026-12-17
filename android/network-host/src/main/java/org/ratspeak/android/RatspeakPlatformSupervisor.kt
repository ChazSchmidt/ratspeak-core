package org.ratspeak.android

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.hardware.usb.UsbDevice
import android.hardware.usb.UsbManager
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.os.Build
import android.annotation.SuppressLint
import androidx.core.content.ContextCompat

/** Service-owned Android network and USB observation. */
@SuppressLint("StaticFieldLeak") // Service/application ownership is explicit and released in stop().
object RatspeakPlatformSupervisor {
    private const val USB_PERMISSION_ACTION = "org.ratspeak.android.USB_PERMISSION"
    private const val USB_SELECTOR_PERMISSION_ACTION =
        "org.ratspeak.android.USB_SELECTOR_PERMISSION"
    private const val USB_REQUESTED_DEVICE = "requested_device"
    private val lock = Any()
    private var context: Context? = null
    private var service: RatspeakService? = null
    private var connectivityManager: ConnectivityManager? = null
    private var networkCallback: ConnectivityManager.NetworkCallback? = null
    private var usbSystemReceiver: BroadcastReceiver? = null
    private var usbPermissionReceiver: BroadcastReceiver? = null
    private var lastNetworkType: String? = null
    // A new Wi-Fi network (another access point) changes the handle, not the type.
    private var lastNetworkHandle: Long? = null
    // Mirrors Rust's runtime, so it outlives a service restart.
    private var localNetworkActive = false
    private var pendingUsbSelector: PendingUsbSelector? = null
    private var pendingLegacyUsbRecovery: String? = null
    private var nextUsbSelectorSequence = 0L

    private data class PendingUsbSelector(
        val deviceName: String,
        val identity: RatspeakMobilePolicy.UsbIdentity,
        val sequence: Long,
    )

    fun start(service: RatspeakService) {
        synchronized(lock) {
            if (this.service === service) return
            stopLocked()
            this.context = service.applicationContext
            this.service = service
            RatspeakHostBridge.initialize(service.applicationContext)
            registerNetworkLocked()
            registerUsbLocked()
            seedUsbLocked()
        }
    }

    fun stop(service: RatspeakService) {
        synchronized(lock) {
            if (this.service !== service) return
            stopLocked()
        }
    }

    // Called by the host over JNI once its bridge is installed.
    @JvmStatic
    fun replay() {
        synchronized(lock) {
            lastNetworkType?.let(RatspeakHostBridge::publishNetworkType)
            seedUsbLocked()
        }
    }

    /** A window came on screen: USB devices again, never the network, whose replay respawns Local Network. */
    @JvmStatic
    fun refreshUsb() {
        synchronized(lock) { seedUsbLocked() }
    }

    /** Rust reports whether Local Network (an AutoInterface) runs. */
    @JvmStatic
    fun setLocalNetworkActive(active: Boolean) {
        synchronized(lock) {
            if (localNetworkActive == active) return
            localNetworkActive = active
            service?.setMulticastNeeded(multicastNeededLocked())
        }
    }

    // Only Local Network joins multicast; otherwise the lock just keeps the
    // Wi-Fi chip waking the phone for LAN chatter.
    private fun multicastNeededLocked() = lastNetworkType == "wifi" && localNetworkActive

    /** Attached devices for the add-radio sheet, as the host's `android_usb_devices`. */
    @JvmStatic
    fun listUsbDevices(): String {
        val appContext = synchronized(lock) { context } ?: return "[]"
        val manager = appContext.getSystemService(Context.USB_SERVICE) as? UsbManager ?: return "[]"
        val devices = org.json.JSONArray()
        for ((name, device) in manager.deviceList) {
            devices.put(
                org.json.JSONObject()
                    .put("device_name", name)
                    .put("vid", device.vendorId)
                    .put("pid", device.productId)
                    .put("manufacturer", device.manufacturerName ?: "")
                    .put("product", device.productName ?: "")
                    .put("has_permission", manager.hasPermission(device)),
            )
        }
        return devices.toString()
    }

    @JvmStatic
    fun requestUsbPermission(deviceName: String) {
        requestUsbPermissionByPath(deviceName, false)
    }

    @JvmStatic
    fun requestUsbPermissionForLegacyPath(deviceName: String) {
        requestUsbPermissionByPath(deviceName, true)
    }

    private fun requestUsbPermissionByPath(deviceName: String, recovery: Boolean) {
        val appContext: Context
        val manager: UsbManager
        val device: UsbDevice
        synchronized(lock) {
            appContext = context ?: run {
                RatspeakAndroidObservers.usbPermission(deviceName, false, "USB service unavailable")
                if (recovery) RatspeakAndroidObservers.usbSelectorPermission(false, "service_unavailable")
                return
            }
            manager = appContext.getSystemService(Context.USB_SERVICE) as? UsbManager ?: run {
                RatspeakAndroidObservers.usbPermission(deviceName, false, "USB service unavailable")
                if (recovery) RatspeakAndroidObservers.usbSelectorPermission(false, "service_unavailable")
                return
            }
            device = manager.deviceList[deviceName] ?: run {
                RatspeakAndroidObservers.usbPermission(deviceName, false, "USB device is not connected")
                if (recovery) RatspeakAndroidObservers.usbSelectorPermission(false, "no_match")
                return
            }
            if (manager.hasPermission(device)) {
                publishUsb(RatspeakHostBridge.USB_PERMISSION, device, true)
                RatspeakAndroidObservers.usbPermission(deviceName, true, null)
                if (recovery) RatspeakAndroidObservers.usbSelectorPermission(true, null)
                return
            }
            if (recovery) pendingLegacyUsbRecovery = deviceName
        }
        val intent = Intent(USB_PERMISSION_ACTION)
            .setPackage(appContext.packageName)
            .putExtra(USB_REQUESTED_DEVICE, deviceName)
        val pending = PendingIntent.getBroadcast(appContext, 0, intent, usbPermissionFlags())
        try {
            manager.requestPermission(device, pending)
        } catch (_: Throwable) {
            synchronized(lock) {
                if (recovery && pendingLegacyUsbRecovery == deviceName) {
                    pendingLegacyUsbRecovery = null
                }
            }
            RatspeakAndroidObservers.usbPermission(deviceName, false, "USB permission request failed")
            if (recovery) RatspeakAndroidObservers.usbSelectorPermission(false, "request_failed")
        }
    }

    /** Visible-user recovery action using persisted identity, never a stale Android path. */
    @JvmStatic
    fun requestUsbPermissionForSelector(vendorId: Int, productId: Int, serial: String?) {
        if (vendorId !in 0..0xffff || productId !in 0..0xffff ||
            serial != null && (serial.length > 256 || serial.any { it.isISOControl() })
        ) {
            RatspeakAndroidObservers.usbSelectorPermission(false, "invalid_selector")
            return
        }
        val appContext: Context
        val manager: UsbManager
        val selected: UsbDevice
        val requestSequence: Long
        val wanted = RatspeakMobilePolicy.UsbIdentity(
            vendorId,
            productId,
            serial?.trim()?.takeIf { it.isNotEmpty() },
        )
        synchronized(lock) {
            appContext = context ?: run {
                RatspeakAndroidObservers.usbSelectorPermission(false, "service_unavailable")
                return
            }
            manager = usbManager() ?: run {
                RatspeakAndroidObservers.usbSelectorPermission(false, "service_unavailable")
                return
            }
            // A new visible recovery action supersedes any older permission
            // dialog callback, even when this request resolves immediately.
            pendingUsbSelector = null
            val devices = manager.deviceList.values.sortedBy { it.deviceName }
            val candidates = devices.map { device ->
                RatspeakMobilePolicy.UsbIdentity(
                    device.vendorId,
                    device.productId,
                    safeSerial(device, manager.hasPermission(device)),
                )
            }
            val plan = RatspeakMobilePolicy.usbPermissionPlan(wanted, candidates)
            val index = plan.candidateIndex
            if (index == null) {
                RatspeakAndroidObservers.usbSelectorPermission(
                    false,
                    plan.errorCode ?: "no_match",
                )
                return
            }
            selected = devices[index]
            if (manager.hasPermission(selected)) {
                if (!selectorMatchesAfterPermission(wanted, selected)) {
                    RatspeakAndroidObservers.usbSelectorPermission(false, "selector_mismatch")
                    return
                }
                publishUsb(RatspeakHostBridge.USB_PERMISSION, selected, true)
                RatspeakAndroidObservers.usbSelectorPermission(true, null)
                return
            }
            nextUsbSelectorSequence = if (nextUsbSelectorSequence == Long.MAX_VALUE) {
                1L
            } else {
                nextUsbSelectorSequence + 1L
            }
            requestSequence = nextUsbSelectorSequence
            pendingUsbSelector = PendingUsbSelector(selected.deviceName, wanted, requestSequence)
        }
        val intent = Intent(USB_SELECTOR_PERMISSION_ACTION)
            .setPackage(appContext.packageName)
            .putExtra("selector_request", requestSequence)
        val pending = PendingIntent.getBroadcast(
            appContext,
            (requestSequence and 0x7fff_ffffL).toInt(),
            intent,
            usbPermissionFlags(),
        )
        try {
            manager.requestPermission(selected, pending)
        } catch (_: Throwable) {
            synchronized(lock) {
                if (pendingUsbSelector?.sequence == requestSequence) {
                    pendingUsbSelector = null
                }
            }
            RatspeakAndroidObservers.usbSelectorPermission(false, "request_failed")
        }
    }

    private fun registerNetworkLocked() {
        val appContext = context ?: return
        val manager = appContext.getSystemService(ConnectivityManager::class.java) ?: return
        connectivityManager = manager
        val callback = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) = publishNetwork(network, manager.getNetworkCapabilities(network))
            override fun onCapabilitiesChanged(network: Network, caps: NetworkCapabilities) = publishNetwork(network, caps)
            override fun onLost(network: Network) = publishActive(manager)
        }
        try {
            manager.registerDefaultNetworkCallback(callback)
            networkCallback = callback
            publishActive(manager)
        } catch (error: Throwable) {
            Log.w("RatspeakPlatform", "network callback unavailable: ${error.message}")
        }
    }

    private fun publishActive(manager: ConnectivityManager) {
        val network = manager.activeNetwork
        publishNetwork(network, network?.let(manager::getNetworkCapabilities))
    }

    private fun publishNetwork(network: Network?, capabilities: NetworkCapabilities?) {
        val type = RatspeakMobilePolicy.networkType(
            available = capabilities != null,
            wifi = capabilities?.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) == true,
            cellular = capabilities?.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) == true,
            ethernet = capabilities?.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) == true,
        )
        val handle = network?.takeIf { capabilities != null }?.networkHandle
        synchronized(lock) {
            if (lastNetworkType == type && lastNetworkHandle == handle) return
            lastNetworkType = type
            lastNetworkHandle = handle
            service?.setMulticastNeeded(multicastNeededLocked())
        }
        RatspeakHostBridge.publishNetworkType(type)
    }

    private fun registerUsbLocked() {
        val appContext = context ?: return
        val systemReceiver = object : BroadcastReceiver() {
            override fun onReceive(context: Context, intent: Intent) {
                val device = usbDevice(intent) ?: return
                when (intent.action) {
                    UsbManager.ACTION_USB_DEVICE_ATTACHED -> publishUsb(
                        RatspeakHostBridge.USB_ATTACHED,
                        device,
                        usbManager()?.hasPermission(device) == true,
                    )
                    UsbManager.ACTION_USB_DEVICE_DETACHED -> publishUsb(
                        RatspeakHostBridge.USB_DETACHED,
                        device,
                        false,
                    )
                }
            }
        }
        val systemFilter = IntentFilter().apply {
            addAction(UsbManager.ACTION_USB_DEVICE_ATTACHED)
            addAction(UsbManager.ACTION_USB_DEVICE_DETACHED)
        }
        ContextCompat.registerReceiver(
            appContext,
            systemReceiver,
            systemFilter,
            // These are protected framework broadcasts. Some vendor USB
            // services are separate privileged packages, so NOT_EXPORTED can
            // incorrectly hide their delivery.
            ContextCompat.RECEIVER_EXPORTED,
        )
        usbSystemReceiver = systemReceiver

        val permissionReceiver = object : BroadcastReceiver() {
            override fun onReceive(context: Context, intent: Intent) {
                if ((intent.action != USB_PERMISSION_ACTION &&
                    intent.action != USB_SELECTOR_PERMISSION_ACTION) ||
                    (intent.`package` != null && intent.`package` != context.packageName)
                ) return
                val manager = usbManager()
                // The system's own extras can be missing; the requested device still has its answer.
                val requested = if (intent.action == USB_SELECTOR_PERMISSION_ACTION) {
                    val requestSequence = intent.getLongExtra("selector_request", 0L)
                    synchronized(lock) {
                        pendingUsbSelector?.takeIf { it.sequence == requestSequence }?.deviceName
                    }
                } else {
                    intent.getStringExtra(USB_REQUESTED_DEVICE)
                }
                val device = usbDevice(intent) ?: requested?.let { manager?.deviceList?.get(it) }
                if (device == null) {
                    if (intent.action == USB_SELECTOR_PERMISSION_ACTION) {
                        val requestSequence = intent.getLongExtra("selector_request", 0L)
                        val removed = synchronized(lock) {
                            if (pendingUsbSelector?.sequence == requestSequence) {
                                pendingUsbSelector = null
                                true
                            } else {
                                false
                            }
                        }
                        if (removed) {
                            RatspeakAndroidObservers.usbSelectorPermission(false, "request_failed")
                        }
                    }
                    return
                }
                val granted = intent.getBooleanExtra(UsbManager.EXTRA_PERMISSION_GRANTED, false) ||
                    manager?.hasPermission(device) == true
                if (intent.action == USB_SELECTOR_PERMISSION_ACTION) {
                    val requestSequence = intent.getLongExtra("selector_request", 0L)
                    val selector = synchronized(lock) {
                        pendingUsbSelector?.takeIf {
                            it.deviceName == device.deviceName && it.sequence == requestSequence
                        }
                            .also { if (it != null) pendingUsbSelector = null }
                    } ?: return
                    val exact = granted && selectorMatchesAfterPermission(selector.identity, device)
                    publishUsb(RatspeakHostBridge.USB_PERMISSION, device, exact)
                    RatspeakAndroidObservers.usbSelectorPermission(
                        exact,
                        when {
                            !granted -> "permission_denied"
                            !exact -> "selector_mismatch"
                            else -> null
                        },
                    )
                } else {
                    publishUsb(RatspeakHostBridge.USB_PERMISSION, device, granted)
                    RatspeakAndroidObservers.usbPermission(device.deviceName, granted, null)
                    val legacyRecovery = synchronized(lock) {
                        if (pendingLegacyUsbRecovery == device.deviceName) {
                            pendingLegacyUsbRecovery = null
                            true
                        } else {
                            false
                        }
                    }
                    if (legacyRecovery) {
                        RatspeakAndroidObservers.usbSelectorPermission(
                            granted,
                            if (granted) null else "permission_denied",
                        )
                    }
                }
            }
        }
        val permissionFilter = IntentFilter().apply {
            addAction(USB_PERMISSION_ACTION)
            addAction(USB_SELECTOR_PERMISSION_ACTION)
        }
        ContextCompat.registerReceiver(
            appContext,
            permissionReceiver,
            permissionFilter,
            ContextCompat.RECEIVER_NOT_EXPORTED,
        )
        usbPermissionReceiver = permissionReceiver
    }

    private fun seedUsbLocked() {
        val manager = usbManager() ?: return
        val devices = manager.deviceList.values.sortedBy { it.deviceName }
        if (devices.isEmpty()) {
            RatspeakHostBridge.publishEmptyUsbInventory()
            return
        }
        devices.forEach { device ->
            publishUsb(RatspeakHostBridge.USB_SNAPSHOT, device, manager.hasPermission(device))
        }
    }

    private fun publishUsb(action: Int, device: UsbDevice, permission: Boolean) {
        RatspeakHostBridge.publishUsbDevice(
            action,
            device.deviceName,
            device.vendorId,
            device.productId,
            safeSerial(device, permission),
            permission,
        )
    }

    private fun safeSerial(device: UsbDevice, permission: Boolean): String? {
        if (!permission) return null
        return try { device.serialNumber?.trim()?.takeIf { it.isNotEmpty() } } catch (_: Throwable) { null }
    }

    private fun selectorMatchesAfterPermission(
        wanted: RatspeakMobilePolicy.UsbIdentity,
        device: UsbDevice,
    ): Boolean {
        if (device.vendorId != wanted.vendorId || device.productId != wanted.productId) return false
        val wantedSerial = wanted.serial?.trim()?.takeIf { it.isNotEmpty() } ?: return true
        return safeSerial(device, permission = true) == wantedSerial
    }

    // Mutable so the system can add EXTRA_DEVICE and EXTRA_PERMISSION_GRANTED; the intent names our package.
    private fun usbPermissionFlags(): Int = PendingIntent.FLAG_UPDATE_CURRENT or
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) PendingIntent.FLAG_MUTABLE else 0

    private fun usbManager(): UsbManager? = context?.getSystemService(Context.USB_SERVICE) as? UsbManager

    @Suppress("DEPRECATION")
    private fun usbDevice(intent: Intent): UsbDevice? {
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            intent.getParcelableExtra(UsbManager.EXTRA_DEVICE, UsbDevice::class.java)
        } else {
            intent.getParcelableExtra(UsbManager.EXTRA_DEVICE)
        }
    }

    private fun stopLocked() {
        networkCallback?.let { callback ->
            try { connectivityManager?.unregisterNetworkCallback(callback) } catch (_: Throwable) {}
        }
        usbSystemReceiver?.let { receiver ->
            try { context?.unregisterReceiver(receiver) } catch (_: Throwable) {}
        }
        usbPermissionReceiver?.let { receiver ->
            try { context?.unregisterReceiver(receiver) } catch (_: Throwable) {}
        }
        networkCallback = null
        connectivityManager = null
        usbSystemReceiver = null
        usbPermissionReceiver = null
        service = null
        context = null
        lastNetworkType = null
        lastNetworkHandle = null
        pendingUsbSelector = null
        pendingLegacyUsbRecovery = null
    }
}
