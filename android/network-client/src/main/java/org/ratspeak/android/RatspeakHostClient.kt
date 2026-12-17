package org.ratspeak.android

import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.os.ConditionVariable
import android.os.IBinder
import android.os.Looper
import android.os.RemoteException
import org.ratspeak.core.client.IRatspeakHost
import org.ratspeak.core.client.IRatspeakHostListener
import org.ratspeak.core.client.RatspeakCore

/**
 * An app's view of Ratspeak Core's service, in any of its processes: it
 * starts, stops and watches the network, and hands out host connections
 * (`openConnection`) for apps outside the network's package. While Ratspeak
 * Core is off, [openOffline] binds its offline host, which serves storage
 * alone until the full host serves. Only a service signed with this app's
 * key is ever trusted.
 */
object RatspeakHostClient {
    /** Bound, but no state heard yet; or not bound at all. */
    const val UNKNOWN = RatspeakCore.UNKNOWN
    private const val CONNECT_WAIT_MS = 3_000L

    private val lock = Any()
    private var appContext: Context? = null
    private var host: IRatspeakHost? = null
    private var bound = false
    private val connected = ConditionVariable()
    @Volatile var state: Int = UNKNOWN
        private set
    @Volatile var failure: String? = null
        private set
    private var offlineHost: IRatspeakHost? = null
    private var offlineBound = false
    private val offlineConnected = ConditionVariable()
    /** The offline host's state while bound; [UNKNOWN] otherwise. */
    @Volatile var offlineState: Int = UNKNOWN
        private set
    @Volatile var offlineFailure: String? = null
        private set

    private val offlineListener = object : IRatspeakHostListener.Stub() {
        override fun onHostState(state: Int, reason: String?) {
            offlineState = state
            offlineFailure = reason
        }
    }

    private val offlineConnection = object : ServiceConnection {
        override fun onServiceConnected(name: ComponentName, binder: IBinder) {
            val app = synchronized(lock) { appContext } ?: return
            if (!RatspeakCore.trustedSigner(app, name.packageName)) {
                closeOffline(app)
                return
            }
            val service = IRatspeakHost.Stub.asInterface(binder)
            synchronized(lock) { offlineHost = service }
            offlineConnected.open()
            try {
                service.addListener(offlineListener)
            } catch (_: RemoteException) {
                offlineState = UNKNOWN
            }
        }

        // Core's process died: the next follow binds again.
        override fun onServiceDisconnected(name: ComponentName) {
            synchronized(lock) { offlineHost = null }
            offlineConnected.close()
            offlineState = UNKNOWN
        }

        override fun onBindingDied(name: ComponentName) {
            val app = synchronized(lock) { appContext } ?: return
            closeOffline(app)
        }
    }

    private val listener = object : IRatspeakHostListener.Stub() {
        override fun onHostState(state: Int, reason: String?) {
            publish(state, reason)
        }
    }

    private val connection = object : ServiceConnection {
        override fun onServiceConnected(name: ComponentName, binder: IBinder) {
            val app = synchronized(lock) { appContext } ?: return
            if (!RatspeakCore.trustedSigner(app, name.packageName)) {
                unbind(app)
                return
            }
            val service = IRatspeakHost.Stub.asInterface(binder)
            synchronized(lock) { host = service }
            connected.open()
            try {
                service.addListener(listener)
            } catch (_: RemoteException) {
                publish(UNKNOWN, null)
            }
        }

        override fun onServiceDisconnected(name: ComponentName) {
            synchronized(lock) { host = null }
            connected.close()
            publish(RatspeakCore.stateAfterDisconnect(state), failure)
        }

        // A stopped or updated service ends the binding; the next start needs a new one.
        override fun onBindingDied(name: ComponentName) {
            val app = synchronized(lock) { appContext } ?: return
            unbind(app)
            bind(app)
        }
    }

    /** A window opened: start the network unless the user stopped it, and watch it. */
    @JvmStatic
    fun open(context: Context) {
        val app = remember(context)
        if (stoppedByUser(app)) {
            publish(RatspeakCore.STOPPED, null)
        } else {
            startService(app, RatspeakCore.ACTION_START_UI)
        }
        bind(app)
    }

    /** Watch the network without starting it, as a client the network itself started. */
    @JvmStatic
    fun attach(context: Context) {
        bind(remember(context))
    }

    /**
     * Continue anyway: bind Ratspeak Core's offline host, which starts on
     * storage alone unless the full host runs, and hand out connections
     * through it while the full host does not serve. Only while this app's
     * window is seen; [closeOffline] on hide.
     */
    @JvmStatic
    fun openOffline(context: Context): Boolean {
        val app = remember(context)
        synchronized(lock) {
            if (offlineBound) return true
            offlineBound = try {
                app.bindService(
                    Intent().setComponent(RatspeakCore.offlineService()),
                    offlineConnection,
                    Context.BIND_AUTO_CREATE,
                )
            } catch (_: SecurityException) {
                false
            }
            if (!offlineBound) runCatching { app.unbindService(offlineConnection) }
            return offlineBound
        }
    }

    /** The window was hidden, or the full host serves: the offline host stops once no app holds it. */
    @JvmStatic
    fun closeOffline(context: Context) {
        val app = context.applicationContext
        synchronized(lock) {
            offlineHost = null
            if (offlineBound) runCatching { app.unbindService(offlineConnection) }
            offlineBound = false
        }
        offlineConnected.close()
        offlineState = UNKNOWN
        offlineFailure = null
    }

    /** Whether the offline host could serve now, and why not; off the main thread. Null when Core cannot say. */
    @JvmStatic
    fun offlineProbe(context: Context): Pair<Boolean, String>? = RatspeakCore.offlineProbe(context.applicationContext)

    /** Ratspeak Core is installed and signed with a trusted key. */
    @JvmStatic
    fun installed(context: Context): Boolean =
        RatspeakCore.trustedSigner(context.applicationContext, RatspeakCore.PACKAGE)

    /**
     * A new connection to the host for this app, as a detached descriptor, or
     * -1 while none can be had. Waits briefly for the binder off the main
     * thread; needs [open] or [attach] first.
     */
    @JvmStatic
    fun openConnection(): Int {
        val app = synchronized(lock) { appContext } ?: return -1
        bind(app)
        val offMain = Looper.myLooper() != Looper.getMainLooper()
        if (RatspeakCore.offlineFirst(state, synchronized(lock) { offlineBound })) {
            if (offMain) offlineConnected.block(CONNECT_WAIT_MS)
            val fd = connect(synchronized(lock) { offlineHost })
            if (fd >= 0) return fd
        }
        if (offMain) connected.block(CONNECT_WAIT_MS)
        return connect(synchronized(lock) { host })
    }

    private fun connect(service: IRatspeakHost?): Int {
        service ?: return -1
        return try {
            service.openConnection()?.detachFd() ?: -1
        } catch (_: RemoteException) {
            -1
        } catch (_: SecurityException) {
            -1
        }
    }

    @JvmStatic
    fun currentState(): Int = state

    @JvmStatic
    fun currentFailure(): String? = failure

    /**
     * The person's Stop while this app has no state from the service: a
     * stopped service ends itself before a binding without auto-create can
     * reach it, so after a restart only the provider knows. 1 stopped, 0 not,
     * -1 it cannot say.
     */
    @JvmStatic
    fun stoppedByPerson(): Int {
        val app = synchronized(lock) { appContext } ?: return -1
        return when (RatspeakCore.stopped(app)) {
            true -> 1
            false -> 0
            null -> -1
        }
    }

    /** Only the network's own package can read its Stop. */
    @JvmStatic
    fun stoppedByUser(context: Context): Boolean =
        ownPackage(context) && RatspeakCore.stopMarker(context.noBackupFilesDir).exists()

    @JvmStatic
    fun start(): Boolean {
        val app = synchronized(lock) { appContext } ?: return false
        val started = startService(app, RatspeakCore.ACTION_START)
        bind(app)
        return started
    }

    /** A running network restarts through the binder; a stopped one just starts. */
    @JvmStatic
    fun restart(): Boolean {
        val service = synchronized(lock) { host } ?: return start()
        return try {
            service.restart()
            true
        } catch (_: RemoteException) {
            false
        }
    }

    @JvmStatic
    fun stop(): Boolean {
        val service = synchronized(lock) { host } ?: return false
        return try {
            service.stop()
            true
        } catch (_: RemoteException) {
            false
        }
    }

    /** The network's own processes read or set it, the network running or not. */
    @JvmStatic
    fun startAtBoot(context: Context): Boolean =
        ownPackage(context) && RatspeakCore.startAtBoot(context.applicationContext.noBackupFilesDir)

    @JvmStatic
    fun setStartAtBoot(context: Context, on: Boolean): Boolean =
        ownPackage(context) && RatspeakCore.setStartAtBoot(context.applicationContext.noBackupFilesDir, on)

    @JvmStatic
    fun scheduleSecretClear(copiedAt: Long, deadline: Long): Boolean {
        val service = synchronized(lock) { host } ?: return false
        return try {
            service.scheduleSecretClear(copiedAt, deadline)
            true
        } catch (_: RemoteException) {
            false
        }
    }

    private fun ownPackage(context: Context) = context.packageName == RatspeakCore.PACKAGE

    private fun remember(context: Context): Context {
        val app = context.applicationContext
        synchronized(lock) { appContext = app }
        return app
    }

    /** Allowed while the caller is on screen; the service itself holds a user's Stop. */
    private fun startService(app: Context, action: String): Boolean = try {
        app.startForegroundService(Intent(action).setComponent(RatspeakCore.service()))
        true
    } catch (_: IllegalStateException) {
        false
    } catch (_: SecurityException) {
        false
    }

    private fun bind(app: Context) {
        synchronized(lock) {
            if (bound) return
            // Flag 0: bind once the service runs, never create it unstarted.
            bound = try {
                app.bindService(Intent().setComponent(RatspeakCore.service()), connection, 0)
            } catch (_: SecurityException) {
                false
            }
            // Not installed: release the connection the attempt registered.
            if (!bound) runCatching { app.unbindService(connection) }
        }
    }

    private fun unbind(app: Context) {
        synchronized(lock) {
            host = null
            if (bound) runCatching { app.unbindService(connection) }
            bound = false
        }
        connected.close()
    }

    private fun publish(state: Int, reason: String?) {
        this.state = state
        failure = reason
    }
}
