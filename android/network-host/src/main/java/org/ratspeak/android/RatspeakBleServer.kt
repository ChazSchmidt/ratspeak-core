package org.ratspeak.android

import android.annotation.SuppressLint
import android.bluetooth.*
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.os.Build
import android.os.SystemClock
import androidx.core.content.ContextCompat
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Semaphore
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Singleton helper that creates and manages the BluetoothGattServer for
 * Bluetooth Peer communication. Called from Rust via JNI.
 *
 * Registers the Ratspeak GATT service with RX and TX characteristics.
 *
 * Tracks connected centrals + their TX-characteristic subscriptions so
 * the Rust outbound fan-out can push notifications back to peers
 * that connected to *us* as Central. Without this state, the mesh is
 * one-way: we receive their writes but cannot reply through the same
 * connection.
 */
@SuppressLint("MissingPermission")
object RatspeakBleServer {
    private const val TAG = "Ratspeak"

    @Volatile private var gattServer: BluetoothGattServer? = null

    // Open and close run under this lock. Binder callbacks never take it:
    // onServiceAdded must reach the latch openGattServer waits on.
    private val serverLock = Any()
    @Volatile private var serviceLatch: CountDownLatch? = null
    @Volatile private var serviceStatus = -1
    private const val SERVICE_ADD_TIMEOUT_MS = 2_000L

    private val adapterObserved = AtomicBoolean(false)

    // Client Configuration Descriptor (required for NOTIFY characteristics)
    private val CCCD_UUID = UUID.fromString("00002902-0000-1000-8000-00805f9b34fb")

    // Ratspeak service UUIDs
    private val RATSPEAK_SERVICE = UUID.fromString("13370001-c7cb-4de2-98de-5d87fa06443d")
    private val RATSPEAK_RX     = UUID.fromString("13370002-c7cb-4de2-98de-5d87fa06443d")
    private val RATSPEAK_TX     = UUID.fromString("13370003-c7cb-4de2-98de-5d87fa06443d")

    // ── Per-device tracking, populated by RatspeakGattCallback ───────────────
    //
    // connectedDevices keys by BluetoothDevice.address so notifyTx can resolve
    // a string address back to the live device handle. ConcurrentHashMap because
    // GATT callbacks run on a binder thread while notifyTx is called from
    // tokio worker threads via JNI.
    private val connectedDevices = ConcurrentHashMap<String, BluetoothDevice>()

    // Per-device subscription set: address → which TX char UUIDs the peer has
    // enabled notifications for. Populated
    // when the peer writes the CCCD descriptor with [0x01, 0x00].
    private val connectedCentrals = ConcurrentHashMap<String, MutableSet<UUID>>()

    // TX characteristics indexed by UUID, populated at openGattServer time.
    // notifyTx looks up the characteristic to call notifyCharacteristicChanged on.
    private val txCharacteristics = ConcurrentHashMap<UUID, BluetoothGattCharacteristic>()

    // Per-central negotiated ATT payload size (MTU - 3). Populated by
    // RatspeakGattCallback.onMtuChanged. Defaults to 20 until ATT MTU negotiation succeeds
    // if unknown so notifyTx can size fragments without waiting for the
    // exchange.
    private val centralMtu = ConcurrentHashMap<String, Int>()
    private const val DEFAULT_PAYLOAD = 20
    // ATT MTU 517 minus the three-byte header.
    private const val MAX_PAYLOAD = 514

    // Per-device notify gate. Android accepts only one outstanding
    // notification per device and confirms delivery via onNotificationSent;
    // firing the next notify before then silently drops it, corrupting a
    // multi-fragment packet. Each device holds a 1-permit semaphore: notifyTx
    // waits for the previous send's onNotificationSent before issuing the next.
    // A connection starts with an open gate, and a callback outstanding past
    // the lost-callback limit is presumed lost, so one missed callback can't
    // shut the device out for the rest of its connection.
    private val notifyGate = ConcurrentHashMap<String, Semaphore>()
    private val notifyQueuedAt = ConcurrentHashMap<String, Long>()
    private const val NOTIFY_GATE_TIMEOUT_MS = 250L

    private fun notifyGate(deviceAddress: String): Semaphore =
        notifyGate.getOrPut(deviceAddress) { Semaphore(1, true) }

    private fun openNotifyGate(gate: Semaphore) {
        synchronized(gate) {
            if (gate.availablePermits() == 0) gate.release()
        }
    }

    private fun resetNotifyGate(deviceAddress: String) {
        notifyGate.remove(deviceAddress)
        notifyQueuedAt.remove(deviceAddress)
    }

    /**
     * Open the GATT server and register the Ratspeak service, replacing any
     * server already open. True only once Android has added the service.
     */
    @JvmStatic
    // identityHash is retained in the JNI signature for ABI stability but is no
    // longer surfaced over GATT (the static ID characteristic was removed as a
    // tracking vector); identity is exchanged via signed announces.
    @Suppress("UNUSED_PARAMETER")
    fun openGattServer(context: Context, identityHash: ByteArray): Boolean {
        synchronized(serverLock) { return openGattServerLocked(context) }
    }

    private fun openGattServerLocked(context: Context): Boolean {
        closeGattServerLocked()
        val btManager = context.getSystemService(Context.BLUETOOTH_SERVICE) as? BluetoothManager
        if (btManager == null) {
            Log.e(TAG, "GATT server: BluetoothManager not available")
            return false
        }
        if (btManager.adapter?.isEnabled != true) {
            Log.w(TAG, "GATT server: Bluetooth is off")
            return false
        }

        val latch = CountDownLatch(1)
        serviceStatus = -1
        serviceLatch = latch
        val server = btManager.openGattServer(context, RatspeakGattCallback({ gattServer }))
        if (server == null) {
            Log.e(TAG, "GATT server: openGattServer returned null")
            serviceLatch = null
            return false
        }
        gattServer = server

        val enqueued = server.addService(createService(RATSPEAK_SERVICE, RATSPEAK_RX, RATSPEAK_TX))
        val latched = enqueued && latch.await(SERVICE_ADD_TIMEOUT_MS, TimeUnit.MILLISECONDS)
        serviceLatch = null
        if (!RatspeakMobilePolicy.gattServiceReady(enqueued, latched, serviceStatus)) {
            Log.e(TAG, "GATT server: service not added (enqueued=$enqueued confirmed=$latched status=$serviceStatus)")
            closeGattServerLocked()
            return false
        }
        Log.i(TAG, "GATT server: opened with the Ratspeak service")
        return true
    }

    /** RatspeakGattCallback.onServiceAdded, on a binder thread. */
    @JvmStatic
    fun onServiceAdded(status: Int, serviceUuid: UUID) {
        if (serviceUuid != RATSPEAK_SERVICE) return
        serviceStatus = status
        serviceLatch?.countDown()
    }

    /**
     * Close the GATT server and release resources.
     */
    @JvmStatic
    fun closeGattServer() {
        synchronized(serverLock) { closeGattServerLocked() }
    }

    private fun closeGattServerLocked() {
        val server = gattServer
        gattServer = null
        // close() alone leaves the radio links up: a connected central keeps
        // a link with no service behind it and never reconnects.
        if (server != null) {
            for (device in connectedDevices.values) {
                try { server.cancelConnection(device) } catch (t: Throwable) { Log.w(TAG, "GATT server cancelConnection: ${t.message}") }
            }
        }
        try { server?.close() } catch (t: Throwable) { Log.w(TAG, "GATT server close: ${t.message}") }
        connectedDevices.clear()
        connectedCentrals.clear()
        centralMtu.clear()
        txCharacteristics.clear()
        notifyGate.clear()
        notifyQueuedAt.clear()
        if (server != null) Log.i(TAG, "GATT server: closed")
    }

    /**
     * Rust JNI, once per session: Bluetooth on/off changes reach
     * [nativeAdapterStateChanged]. The broadcast isn't sticky, so the current
     * state is returned for a session that starts with Bluetooth off.
     */
    @JvmStatic
    fun observeAdapter(context: Context): Boolean {
        val app = context.applicationContext ?: context
        if (adapterObserved.compareAndSet(false, true)) {
            val receiver = object : BroadcastReceiver() {
                override fun onReceive(ctx: Context, intent: Intent) {
                    if (intent.action != BluetoothAdapter.ACTION_STATE_CHANGED) return
                    val state = intent.getIntExtra(BluetoothAdapter.EXTRA_STATE, BluetoothAdapter.ERROR)
                    nativeAdapterStateChanged(state)
                }
            }
            try {
                ContextCompat.registerReceiver(
                    app,
                    receiver,
                    IntentFilter(BluetoothAdapter.ACTION_STATE_CHANGED),
                    ContextCompat.RECEIVER_EXPORTED,
                )
            } catch (t: Throwable) {
                adapterObserved.set(false)
                Log.w(TAG, "Bluetooth adapter observer unavailable: ${t.javaClass.simpleName}")
            }
        }
        val manager = app.getSystemService(Context.BLUETOOTH_SERVICE) as? BluetoothManager
        return manager?.adapter?.isEnabled == true
    }

    @JvmStatic
    private external fun nativeAdapterStateChanged(state: Int)

    private fun createService(
        serviceUuid: UUID, rxUuid: UUID, txUuid: UUID
    ): BluetoothGattService {
        val service = BluetoothGattService(
            serviceUuid, BluetoothGattService.SERVICE_TYPE_PRIMARY
        )

        // RX: remote peers write data to us
        val rx = BluetoothGattCharacteristic(
            rxUuid,
            BluetoothGattCharacteristic.PROPERTY_WRITE or
                BluetoothGattCharacteristic.PROPERTY_WRITE_NO_RESPONSE,
            BluetoothGattCharacteristic.PERMISSION_WRITE
        )
        service.addCharacteristic(rx)

        // TX: we send notifications to connected peers
        val tx = BluetoothGattCharacteristic(
            txUuid,
            BluetoothGattCharacteristic.PROPERTY_READ or
                BluetoothGattCharacteristic.PROPERTY_NOTIFY,
            BluetoothGattCharacteristic.PERMISSION_READ
        )
        // CCCD descriptor required for the peer to enable notifications
        val cccd = BluetoothGattDescriptor(
            CCCD_UUID,
            BluetoothGattDescriptor.PERMISSION_READ or
                BluetoothGattDescriptor.PERMISSION_WRITE
        )
        tx.addDescriptor(cccd)
        service.addCharacteristic(tx)
        // Stash the TX characteristic so notifyTx can resolve UUID → live char
        txCharacteristics[txUuid] = tx

        // No static ID characteristic: it exposed a MAC-rotation-stable
        // identity read to any connecting scanner (a tracking vector) and was
        // never read by this stack — identity is learned from signed announces.

        return service
    }

    // ── Connection tracking (called from RatspeakGattCallback) ───────────────

    /** Record a newly connected central so notifyTx can address it later. */
    @JvmStatic
    fun recordConnection(device: BluetoothDevice) {
        val addr = device.address ?: return
        connectedDevices[addr] = device
        resetNotifyGate(addr)
    }

    /** Drop a disconnected central and any subscription it had. */
    @JvmStatic
    fun removeConnection(deviceAddress: String) {
        connectedDevices.remove(deviceAddress)
        connectedCentrals.remove(deviceAddress)
        centralMtu.remove(deviceAddress)
        resetNotifyGate(deviceAddress)
    }

    /** Stash the negotiated ATT payload size for a connected central. */
    @JvmStatic
    fun recordMtu(deviceAddress: String, payloadSize: Int) {
        if (payloadSize > 0) {
            centralMtu[deviceAddress] = payloadSize.coerceIn(DEFAULT_PAYLOAD, MAX_PAYLOAD)
        }
    }

    /** Negotiated payload size for `deviceAddress`, or the safe default. */
    @JvmStatic
    fun getMtu(deviceAddress: String): Int {
        return centralMtu[deviceAddress] ?: DEFAULT_PAYLOAD
    }

    /** Mark this central as having enabled notifications on a TX characteristic. */
    @JvmStatic
    fun recordSubscription(deviceAddress: String, characteristicUuidStr: String) {
        val charUuid = try { UUID.fromString(characteristicUuidStr) } catch (_: Throwable) { return }
        val set = connectedCentrals.getOrPut(deviceAddress) { java.util.concurrent.ConcurrentHashMap.newKeySet() }
        set.add(charUuid)
        Log.i(TAG, "GATT: $deviceAddress subscribed to $charUuid")
    }

    /** Mark this central as having disabled notifications on a TX characteristic. */
    @JvmStatic
    fun removeSubscription(deviceAddress: String, characteristicUuidStr: String) {
        val charUuid = try { UUID.fromString(characteristicUuidStr) } catch (_: Throwable) { return }
        connectedCentrals[deviceAddress]?.remove(charUuid)
        Log.i(TAG, "GATT: $deviceAddress unsubscribed from $charUuid")
    }

    // ── Outbound notify path (called from Rust via JNI) ──────────────────────

    /**
     * Push `data` to one subscribed central as a NOTIFY on the named TX
     * characteristic. Returns a [RatspeakMobilePolicy] NOTIFY_* outcome:
     * sent, backpressure (drop the rest of this packet), or gone.
     *
     * Uses the API 33 value-carrying notify overload where available and keeps
     * the older setValue/notify pair for API 24-32 compatibility.
     */
    @JvmStatic
    fun notifyTx(deviceAddress: String, characteristicUuidStr: String, data: ByteArray): Int {
        val server = gattServer
        val device = connectedDevices[deviceAddress]
        val charUuid = try { UUID.fromString(characteristicUuidStr) } catch (_: Throwable) { null }
        val char = charUuid?.let { txCharacteristics[it] }
        // A central that has not enabled notifications would only draw
        // BluetoothGattServer error logs.
        val live = server != null && device != null && char != null &&
            connectedCentrals[deviceAddress]?.contains(charUuid) == true
        if (!live) return RatspeakMobilePolicy.notifyOutcome(false, false, false)

        // Wait for the previous notification to be taken by the stack. Android
        // requires onNotificationSent before another server notification is
        // queued. A timeout is therefore backpressure, not permission to send
        // concurrently: Rust stops this fragmented packet and Reticulum can
        // retry it intact.
        val gate = notifyGate(deviceAddress)
        var acquired = gate.tryAcquire(NOTIFY_GATE_TIMEOUT_MS, TimeUnit.MILLISECONDS)
        if (!acquired) {
            val queuedAt = notifyQueuedAt[deviceAddress]
            if (queuedAt != null && RatspeakMobilePolicy.gattNotificationCallbackLost(
                    SystemClock.elapsedRealtime() - queuedAt
                )
            ) {
                // Take over the lost notification's permit.
                Log.w(TAG, "notifyTx: onNotificationSent lost for $deviceAddress, reopening gate")
                acquired = true
            }
        }
        if (!RatspeakMobilePolicy.mayQueueGattNotification(acquired)) {
            Log.w(TAG, "notifyTx backpressure timeout for $deviceAddress")
            return RatspeakMobilePolicy.notifyOutcome(true, false, false)
        }

        val ok = try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                server!!.notifyCharacteristicChanged(device!!, char!!, false, data) == BluetoothStatusCodes.SUCCESS
            } else {
                setCharacteristicValueCompat(char!!, data)
                @Suppress("DEPRECATION")
                server!!.notifyCharacteristicChanged(device!!, char, false)
            }
        } catch (t: Throwable) {
            Log.w(TAG, "notifyTx failed for $deviceAddress: ${t.message}")
            false
        }

        if (ok) {
            notifyQueuedAt[deviceAddress] = SystemClock.elapsedRealtime()
        } else {
            openNotifyGate(gate)
        }
        return RatspeakMobilePolicy.notifyOutcome(true, true, ok)
    }

    /**
     * Called from RatspeakGattCallback.onNotificationSent to release the
     * per-device notify gate so the next fragment can be sent. Capped at one
     * permit so a duplicate/spurious callback can't over-release.
     */
    @JvmStatic
    fun onNotifySent(deviceAddress: String) {
        val gate = notifyGate[deviceAddress] ?: return
        openNotifyGate(gate)
    }

    /**
     * Snapshot of central addresses currently subscribed to the named TX
     * characteristic. The Rust fan-out enumerates this list and filters per
     * peer through the in-process anti-loop map before issuing
     * individual `notifyTx` calls.
     *
     * Returns a newline-separated string (empty when no subscribers) so the
     * JNI layer can move it across as a single jstring without juggling a
     * Java array reference.
     */
    @JvmStatic
    fun subscribedAddressesFor(characteristicUuidStr: String): String {
        val charUuid = try { UUID.fromString(characteristicUuidStr) } catch (_: Throwable) { return "" }
        val sb = StringBuilder()
        for ((addr, subs) in connectedCentrals) {
            if (!subs.contains(charUuid)) continue
            if (sb.isNotEmpty()) sb.append('\n')
            sb.append(addr)
        }
        return sb.toString()
    }

    /**
     * Snapshot every remote central currently attached to our local GATT server,
     * including devices that have connected but not yet completed CCCD
     * subscription. Rust uses this to avoid initiating an opposite-direction
     * GATT client connection to the same phone, which triggers flaky Android
     * dual-role collision behavior on some devices.
     */
    @JvmStatic
    fun connectedOrSubscribedAddresses(): String {
        val addresses = linkedSetOf<String>()
        addresses.addAll(connectedDevices.keys)
        addresses.addAll(connectedCentrals.keys)
        return addresses.joinToString("\n")
    }

    @Suppress("DEPRECATION")
    private fun setCharacteristicValueCompat(
        characteristic: BluetoothGattCharacteristic,
        value: ByteArray
    ) {
        characteristic.value = value
    }
}
