package org.ratspeak.android

import android.annotation.SuppressLint
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothGatt
import android.bluetooth.BluetoothGattCallback
import android.bluetooth.BluetoothGattCharacteristic
import android.bluetooth.BluetoothGattDescriptor
import android.bluetooth.BluetoothGattService
import android.bluetooth.BluetoothManager
import android.bluetooth.BluetoothProfile
import android.bluetooth.BluetoothStatusCodes
import android.bluetooth.le.ScanCallback
import android.bluetooth.le.ScanFilter
import android.bluetooth.le.ScanResult
import android.bluetooth.le.ScanSettings
import android.content.Context
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.ParcelUuid
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Native BLE Central / GATT client for Ratspeak's symmetric BLE mesh.
 *
 * Mirrors [RatspeakBleGatt] but for **peer-to-peer mesh connections**, not
 * RNode. Differences:
 *  - **No bonding / SMP** — Reticulum's link layer + LXMF provide end-to-end
 *    encryption, so the BLE link runs unencrypted by design (Bitchat-style).
 *  - **No TCP bridge** — inbound bytes are pushed straight into Rust via the
 *    [nativePeerClientDataReceived] JNI callback; outbound writes come back
 *    in via the static [write] dispatcher.
 *
 * Why bypass btleplug here when btleplug already implements all of this on
 * desktop platforms? On Android 14+ btleplug's Java layer uses the
 * deprecated `BluetoothAdapter.getDefaultAdapter()` + `connectGatt(null, ...)`
 * which fail at runtime. The same workaround pattern exists for [RatspeakBleGatt]
 * (RNode); this class extends it to peer connections.
 */
@SuppressLint("MissingPermission")
class RatspeakBlePeerClient(private val context: Context) {

    companion object {
        private const val TAG = "RatspeakBlePeer"

        // BLE 5.0 max ATT MTU. The peer is free to negotiate down; we keep a
        // safe fallback so writes never silently truncate.
        private const val TARGET_MTU = 517
        private const val MTU_FALLBACK_PAYLOAD = 20
        private const val GATT_TIMEOUT_SEC = 15L
        // Android refuses a write while its queue is full; retry like the RNode client.
        private const val WRITE_REJECT_RETRY_MS = 20L
        private const val WRITE_ENQUEUE_TIMEOUT_MS = 1_200L
        // Not a GATT status; replaced by onDescriptorWrite's.
        private const val DESCRIPTOR_PENDING = -1

        // Service + characteristic UUIDs — must match ble_peer.rs and
        // RatspeakBleServer.kt exactly.
        val RATSPEAK_SERVICE: UUID = UUID.fromString("13370001-c7cb-4de2-98de-5d87fa06443d")
        val RATSPEAK_RX: UUID      = UUID.fromString("13370002-c7cb-4de2-98de-5d87fa06443d")
        val RATSPEAK_TX: UUID      = UUID.fromString("13370003-c7cb-4de2-98de-5d87fa06443d")
        val RATSPEAK_ID: UUID      = UUID.fromString("13370004-c7cb-4de2-98de-5d87fa06443d")

        val CCCD: UUID = UUID.fromString("00002902-0000-1000-8000-00805f9b34fb")

        // Live links by address, so Rust JNI can resolve an address to its
        // client. An address holds at most one attempt or link at a time.
        private val clients = ConcurrentHashMap<String, RatspeakBlePeerClient>()
        // Attempts still connecting, so a stop can cancel them.
        private val pending = ConcurrentHashMap<String, RatspeakBlePeerClient>()

        /**
         * Static write dispatcher called from Rust JNI. Forwards `data` to the
         * RX characteristic of the client matching `address`. Returns true if
         * the write was queued; false if the address has no live client.
         */
        @JvmStatic
        fun write(address: String, data: ByteArray): Boolean {
            return clients[address]?.writeRx(data) ?: false
        }

        /**
         * Static disconnect dispatcher (Rust JNI). Tears down the client for
         * `address` if one exists. Idempotent.
         */
        @JvmStatic
        fun disconnect(address: String) {
            pending.remove(address)?.cleanup()
            clients.remove(address)?.cleanup()
        }

        /** Rust JNI: every attempt and link, for a stop or Bluetooth going off. */
        @JvmStatic
        fun disconnectAll() {
            for (client in pending.values + clients.values) client.cleanup()
            pending.clear()
            clients.clear()
        }

        /**
         * Negotiated ATT payload size (MTU - 3) for the central connection
         * to `address`, or [MTU_FALLBACK_PAYLOAD] if unknown / not connected.
         * Used by the Rust fan-out loop to size outbound fragments per peer.
         */
        @JvmStatic
        fun getMtu(address: String): Int {
            return clients[address]?.negotiatedMtu ?: MTU_FALLBACK_PAYLOAD
        }

        /**
         * Static connect dispatcher (Rust JNI). Constructs a fresh client,
         * runs the connect+subscribe sequence, and returns true on success.
         * The client registers itself in [clients] during a successful
         * [connect], so subsequent [write]/[disconnect] dispatches resolve
         * correctly.
         *
         * Bitchat-style: no BLE-level identity exchange — identity flows in
         * later via the first signed Reticulum announce.
         *
         * Caller must invoke this off the main thread (the connect sequence
         * uses CountDownLatches that would deadlock on the GATT callback
         * thread otherwise). Rust does this via `tokio::task::spawn_blocking`.
         */
        @JvmStatic
        fun connectFromNative(context: Context, address: String): Boolean {
            val client = RatspeakBlePeerClient(context)
            val held = pending.putIfAbsent(address, client) != null
            if (!RatspeakMobilePolicy.peerConnectAdmissible(held, clients.containsKey(address))) {
                if (!held) pending.remove(address, client)
                Log.w(TAG, "connectFromNative: $address already has an attempt or link")
                return false
            }
            return try {
                client.connect(address)
            } finally {
                pending.remove(address, client)
            }
        }

        /**
         * Static scan dispatcher (Rust JNI). Scans for peers advertising
         * the Ratspeak mesh service for `timeoutMs`, returning a list of
         * `address|rssi|ratspeak` strings (pipe-delimited). Returning a flat
         * string list is the cheapest JNI shape — Rust splits client-side.
         *
         * Uses an OS-side ScanFilter so the radio firmware filters by service
         * UUID, which is dramatically more battery-efficient than software
         * filtering on every advertisement.
         */
        @JvmStatic
        fun scanMesh(context: Context, timeoutMs: Long): Array<String> {
            val bm = context.getSystemService(BluetoothManager::class.java)
                ?: return emptyArray()
            val adapter = bm.adapter ?: return emptyArray()
            if (!adapter.isEnabled) return emptyArray()
            val scanner = adapter.bluetoothLeScanner ?: return emptyArray()

            val filters = listOf(
                ScanFilter.Builder().setServiceUuid(ParcelUuid(RATSPEAK_SERVICE)).build(),
            )
            val settings = ScanSettings.Builder()
                .setScanMode(ScanSettings.SCAN_MODE_LOW_LATENCY)
                .build()

            // Latest RSSI per address.
            val hits = ConcurrentHashMap<String, Int>()
            val callback = object : ScanCallback() {
                override fun onScanResult(callbackType: Int, result: ScanResult) {
                    val addr = result.device?.address ?: return
                    val uuids = result.scanRecord?.serviceUuids?.map { it.uuid } ?: emptyList()
                    if (!uuids.contains(RATSPEAK_SERVICE)) return
                    hits[addr] = result.rssi
                }
            }

            try {
                scanner.startScan(filters, settings, callback)
                Thread.sleep(timeoutMs.coerceAtLeast(100))
            } catch (t: Throwable) {
                Log.w(TAG, "scanMesh failed: ${t.message}")
            } finally {
                try { scanner.stopScan(callback) } catch (_: Throwable) {}
            }

            return hits.entries.map { (addr, rssi) -> "$addr|$rssi|ratspeak" }.toTypedArray()
        }
    }

    @Volatile private var gatt: BluetoothGatt? = null
    @Volatile private var rxChar: BluetoothGattCharacteristic? = null
    @Volatile private var txChar: BluetoothGattCharacteristic? = null
    @Volatile internal var negotiatedMtu = MTU_FALLBACK_PAYLOAD
    @Volatile private var address: String = ""
    private val running = AtomicBoolean(false)

    // One client per attempt, so its waits exist before any callback can fire.
    private val connectLatch = CountDownLatch(1)
    private val servicesLatch = CountDownLatch(1)
    private val descriptorLatch = CountDownLatch(1)
    private val mtuLatch = CountDownLatch(1)

    private val connectStatus = AtomicBoolean(false)
    private val servicesStatus = AtomicBoolean(false)
    @Volatile private var descriptorStatus = DESCRIPTOR_PENDING
    // Set by cleanup(), and by a link lost before setup finished. Either
    // releases every wait, so connect() never reports a dead link as up.
    private val cancelled = AtomicBoolean(false)
    private val lost = AtomicBoolean(false)

    private fun aborted(): Boolean = cancelled.get() || lost.get()

    private fun releaseWaits() {
        connectLatch.countDown()
        servicesLatch.countDown()
        descriptorLatch.countDown()
        mtuLatch.countDown()
    }

    private fun failSetup(msg: String): Boolean {
        cleanup()
        return errFalse(if (lost.get()) "$msg (link lost)" else msg)
    }

    private val handler = Handler(Looper.getMainLooper())

    /**
     * Connect to a peer at `address`. On success, subscribes to TX
     * notifications and returns true. On failure, returns false and emits
     * an error log line; cleanup() is run automatically.
     *
     * Bitchat-style: no BLE-level identity exchange. Identity is learned
     * later from the first signed Reticulum announce that flows over the
     * link — the GATT-level ID characteristic is no longer read here.
     */
    fun connect(address: String): Boolean {
        this.address = address
        try {
            Log.i(TAG, "=== PEER CONNECT START === $address")

            val bm = context.getSystemService(BluetoothManager::class.java)
                ?: return errFalse("BluetoothManager unavailable")
            val adapter = bm.adapter
                ?: return errFalse("No Bluetooth adapter")
            if (!adapter.isEnabled) return errFalse("Bluetooth disabled")

            val device: BluetoothDevice = try { adapter.getRemoteDevice(address) }
            catch (e: Exception) { return errFalse("Invalid address $address: ${e.message}") }

            // ── Phase 1: GATT connect (no bonding, no auto-connect) ──
            connectStatus.set(false)
            handler.post {
                if (!aborted()) {
                    gatt = device.connectGatt(context, false, gattCallback, BluetoothDevice.TRANSPORT_LE)
                }
            }
            if (!connectLatch.await(GATT_TIMEOUT_SEC, TimeUnit.SECONDS) || !connectStatus.get() || aborted()) {
                return failSetup("GATT connect timeout/failure")
            }

            // ── Phase 2: Service discovery ──
            servicesStatus.set(false)
            handler.post { if (!aborted()) gatt?.discoverServices() }
            if (!servicesLatch.await(15, TimeUnit.SECONDS) || !servicesStatus.get() || aborted()) {
                return failSetup("Service discovery failed")
            }

            // ── Phase 3: Find the Ratspeak service ──
            if (!discoverAndPickService()) return failSetup("Ratspeak service not found")

            // ── Phase 4: Subscribe to TX notifications ──
            val activeGatt = gatt ?: return failSetup("GATT closed")
            val tx = txChar ?: return failSetup("TX characteristic missing")
            val desc = tx.getDescriptor(CCCD) ?: return failSetup("CCCD descriptor missing")
            descriptorStatus = DESCRIPTOR_PENDING
            val notifySet = activeGatt.setCharacteristicNotification(tx, true)
            // A refusal from Android fails now rather than after the wait.
            val enqueued = notifySet &&
                writeDescriptorCompat(activeGatt, desc, BluetoothGattDescriptor.ENABLE_NOTIFICATION_VALUE)
            val latched = enqueued && descriptorLatch.await(10, TimeUnit.SECONDS) && !aborted()
            if (!RatspeakMobilePolicy.peerSubscribeConfirmed(notifySet, enqueued, latched, descriptorStatus)) {
                return failSetup(
                    "TX subscribe refused (notify=$notifySet enqueued=$enqueued confirmed=$latched status=$descriptorStatus)"
                )
            }

            // ── Phase 5: MTU negotiation (best-effort), last and alone: Android
            // 13 and older drop a GATT command queued behind another one ──
            handler.post { if (!aborted()) gatt?.requestMtu(TARGET_MTU) }
            mtuLatch.await(5, TimeUnit.SECONDS)
            if (aborted()) return failSetup("Link ended during MTU exchange")

            running.set(true)
            clients[address] = this
            // A stop that ran between the check above and the registry insert.
            if (aborted()) return failSetup("Cancelled while connecting")
            Log.i(TAG, "=== PEER CONNECT SUCCESS === mtu=$negotiatedMtu")
            return true

        } catch (e: Exception) {
            cleanup()
            return errFalse("Exception: ${e.javaClass.simpleName}: ${e.message}")
        }
    }

    private fun discoverAndPickService(): Boolean {
        val g = gatt ?: return false
        val ratspeak = g.getService(RATSPEAK_SERVICE) ?: return false
        rxChar = ratspeak.getCharacteristic(RATSPEAK_RX)
        txChar = ratspeak.getCharacteristic(RATSPEAK_TX)
        return rxChar != null && txChar != null
    }

    /**
     * Write `data` to the peer's RX characteristic. Caller is responsible for
     * fragmentation — we forward the bytes verbatim. Returns true on
     * successful enqueue. Runs on the caller's worker thread: a write Android
     * refuses because its queue is full is retried, not treated as a dead link.
     */
    fun writeRx(data: ByteArray): Boolean {
        val deadline = System.nanoTime() + TimeUnit.MILLISECONDS.toNanos(WRITE_ENQUEUE_TIMEOUT_MS)
        var attempts = 0
        while (true) {
            if (!running.get()) return false
            val rx = rxChar ?: return false
            val g = gatt ?: return false
            attempts++
            val accepted = try {
                // Use no-response writes for throughput; the protocol layer above
                // (LXMF / Reticulum) handles delivery acknowledgement.
                writeCharacteristicCompat(
                    g,
                    rx,
                    data,
                    BluetoothGattCharacteristic.WRITE_TYPE_NO_RESPONSE
                )
            } catch (t: Throwable) {
                Log.w(TAG, "writeRx failed: ${t.message}")
                return false
            }
            if (accepted) {
                if (attempts > 1) Log.i(TAG, "writeRx accepted after $attempts attempts len=${data.size}")
                return true
            }
            if (System.nanoTime() >= deadline) {
                Log.w(TAG, "writeRx rejected $attempts times len=${data.size}; giving up")
                return false
            }
            Thread.sleep(WRITE_REJECT_RETRY_MS)
        }
    }

    /** Disconnect and free GATT resources. Idempotent. */
    fun cleanup() {
        Log.i(TAG, "cleanup() $address")
        cancelled.set(true)
        releaseWaits()
        // Closing a live link ourselves gets no disconnect callback, so report it here.
        if (running.getAndSet(false) && address.isNotEmpty()) nativePeerClientDisconnected(address)
        if (address.isNotEmpty()) clients.remove(address, this)
        handler.post {
            try { txChar?.let { gatt?.setCharacteristicNotification(it, false) } } catch (_: Exception) {}
            try { gatt?.disconnect() } catch (_: Exception) {}
            try { gatt?.close() } catch (_: Exception) {}
            gatt = null
        }
        rxChar = null; txChar = null
    }

    private fun errFalse(msg: String): Boolean { Log.e(TAG, msg); return false }

    @SuppressLint("MissingPermission")
    private fun writeDescriptorCompat(
        activeGatt: BluetoothGatt,
        descriptor: BluetoothGattDescriptor,
        value: ByteArray
    ): Boolean {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            return activeGatt.writeDescriptor(descriptor, value) == BluetoothStatusCodes.SUCCESS
        }

        @Suppress("DEPRECATION")
        descriptor.value = value
        @Suppress("DEPRECATION")
        return activeGatt.writeDescriptor(descriptor)
    }

    @SuppressLint("MissingPermission")
    private fun writeCharacteristicCompat(
        activeGatt: BluetoothGatt,
        characteristic: BluetoothGattCharacteristic,
        value: ByteArray,
        writeType: Int
    ): Boolean {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            return activeGatt.writeCharacteristic(characteristic, value, writeType) == BluetoothStatusCodes.SUCCESS
        }

        characteristic.writeType = writeType
        @Suppress("DEPRECATION")
        characteristic.value = value
        @Suppress("DEPRECATION")
        return activeGatt.writeCharacteristic(characteristic)
    }

    private fun handleCharacteristicChanged(ch: BluetoothGattCharacteristic, data: ByteArray) {
        if (ch.uuid == RATSPEAK_TX) {
            // Push straight through to Rust; the per-peer reassembler there
            // will tag by address and recombine fragments.
            nativePeerClientDataReceived(address, data)
        }
    }

    private val gattCallback = object : BluetoothGattCallback() {
        override fun onConnectionStateChange(g: BluetoothGatt, status: Int, newState: Int) {
            Log.i(TAG, "GATT $address: status=$status state=$newState")
            when (newState) {
                BluetoothProfile.STATE_CONNECTED -> {
                    connectStatus.set(true)
                    connectLatch.countDown()
                }
                BluetoothProfile.STATE_DISCONNECTED -> {
                    connectStatus.set(false)
                    if (running.getAndSet(false)) {
                        // Notify Rust the peer dropped so the central mesh-state
                        // can prune it without waiting for a keepalive miss.
                        nativePeerClientDisconnected(address)
                    } else {
                        lost.set(true)
                    }
                    releaseWaits()
                }
            }
        }

        override fun onMtuChanged(g: BluetoothGatt, mtu: Int, status: Int) {
            if (status == BluetoothGatt.GATT_SUCCESS) negotiatedMtu = (mtu - 3).coerceIn(20, TARGET_MTU - 3)
            mtuLatch.countDown()
        }

        override fun onServicesDiscovered(g: BluetoothGatt, status: Int) {
            servicesStatus.set(status == BluetoothGatt.GATT_SUCCESS)
            servicesLatch.countDown()
        }

        override fun onDescriptorWrite(g: BluetoothGatt, desc: BluetoothGattDescriptor, status: Int) {
            if (desc.uuid == CCCD) descriptorStatus = status
            descriptorLatch.countDown()
        }

        override fun onCharacteristicChanged(
            g: BluetoothGatt,
            ch: BluetoothGattCharacteristic,
            value: ByteArray
        ) {
            handleCharacteristicChanged(ch, value)
        }

        @Suppress("DEPRECATION", "OVERRIDE_DEPRECATION")
        override fun onCharacteristicChanged(g: BluetoothGatt, ch: BluetoothGattCharacteristic) {
            handleCharacteristicChanged(ch, ch.value ?: return)
        }
    }

    // Native methods registered by Rust in JNI_OnLoad. The Rust extern fns
    // live in ble_peer.rs::android_peripheral.
    private external fun nativePeerClientDataReceived(address: String, data: ByteArray)
    private external fun nativePeerClientDisconnected(address: String)
}
