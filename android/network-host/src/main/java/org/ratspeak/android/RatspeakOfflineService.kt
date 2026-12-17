package org.ratspeak.android

import android.app.Service
import android.content.Intent
import android.os.Binder
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.os.Process
import android.os.RemoteCallbackList
import android.os.SystemClock
import java.util.concurrent.Executors
import org.ratspeak.core.client.IRatspeakHost
import org.ratspeak.core.client.IRatspeakHostListener
import org.ratspeak.core.client.RatspeakCore
import org.ratspeak.core.host.BuildConfig

/**
 * Ratspeak while Ratspeak Core is off: Core's host on storage alone, in
 * `:network`, for as long as an app holds a binding. Bound, never started,
 * and never in the foreground: Ratspeak binds it only while its window is
 * seen, which raises this process's importance. It starts nothing while a
 * full host runs, and a full start stops it first ([RatspeakService]).
 */
class RatspeakOfflineService : Service(), RatspeakHost.Listener {
    private companion object {
        // Stops block on the native slot; never on the main thread.
        val worker = Executors.newSingleThreadExecutor { task ->
            Thread(task, "ratspeak-offline").apply { isDaemon = true }
        }
    }

    private val main = Handler(Looper.getMainLooper())
    private val listeners = RemoteCallbackList<IRatspeakHostListener>()

    private val binder = object : IRatspeakHost.Stub() {
        private fun requireTrusted() {
            if (!RatspeakCore.callerTrusted(this@RatspeakOfflineService)) {
                throw SecurityException("not signed with Ratspeak Core's key")
            }
        }

        override fun state(): Int {
            requireTrusted()
            return RatspeakHost.offlineState
        }

        override fun failure(): String? {
            requireTrusted()
            return RatspeakHost.offlineFailure
        }

        override fun addListener(listener: IRatspeakHostListener) {
            requireTrusted()
            listeners.register(listener)
            listener.onHostState(RatspeakHost.offlineState, RatspeakHost.offlineFailure)
        }

        override fun removeListener(listener: IRatspeakHostListener) {
            requireTrusted()
            listeners.unregister(listener)
        }

        // Turning the network on or off is the full service's.
        override fun start() = requireTrusted()

        override fun stop() = requireTrusted()

        override fun restart() = requireTrusted()

        override fun scheduleSecretClear(copiedAt: Long, deadline: Long) {
            requireTrusted()
            val delay = (deadline - SystemClock.elapsedRealtime()).coerceIn(0L, 120_000L)
            main.postDelayed({ RatspeakClipboard.clearCopiedAt(applicationContext, copiedAt) }, delay)
        }

        override fun openConnection(): ParcelFileDescriptor? {
            requireTrusted()
            val caller = Binder.getCallingUid()
            val kind = RatspeakHostPolicy.clientKind(
                caller == Process.myUid(),
                packageManager.getPackagesForUid(caller),
            )
            if (RatspeakHost.offlineState != RatspeakHost.SERVING) {
                // A full host that served and stopped again leaves the binding: start once more.
                main.post { startIfIdle() }
                return null
            }
            val (host, client) = ParcelFileDescriptor.createSocketPair()
            if (RatspeakHost.adopt(host.detachFd(), kind)) return client
            client.close()
            return null
        }
    }

    override fun onCreate() {
        super.onCreate()
        RatspeakHost.addOfflineListener(this)
    }

    override fun onBind(intent: Intent?): IBinder {
        startIfIdle()
        return binder
    }

    private fun startIfIdle() {
        val agreed = RatspeakService.agreed(this)
        if (!RatspeakHostPolicy.startsOffline(RatspeakHost.state, RatspeakHost.offlineState, agreed)) {
            if (!agreed) RatspeakHost.publishOffline(RatspeakHost.FAILED, RatspeakCore.REASON_SETUP)
            return
        }
        RatspeakHost.startOffline(dataDir.absolutePath, BuildConfig.NETWORK_VERSION)
    }

    // The last binding went (hidden, closed or crashed): the offline host goes with it.
    override fun onUnbind(intent: Intent?): Boolean {
        worker.execute { RatspeakHost.stopOffline() }
        return false
    }

    override fun onHostState(state: Int, reason: String?) {
        val count = listeners.beginBroadcast()
        try {
            for (index in 0 until count) {
                try {
                    listeners.getBroadcastItem(index).onHostState(state, reason)
                } catch (_: Exception) {
                }
            }
        } finally {
            listeners.finishBroadcast()
        }
    }

    override fun onDestroy() {
        worker.execute { RatspeakHost.stopOffline() }
        RatspeakHost.removeOfflineListener(this)
        listeners.kill()
        super.onDestroy()
    }
}
