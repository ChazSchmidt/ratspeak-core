package org.ratspeak.android

import android.app.ForegroundServiceStartNotAllowedException
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.ComponentCallbacks2
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.content.pm.PackageManager
import android.content.pm.ResolveInfo
import android.content.pm.ServiceInfo
import android.net.wifi.WifiManager
import android.os.Binder
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.os.Process
import android.os.RemoteCallbackList
import android.os.SystemClock
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import androidx.core.content.edit
import android.annotation.SuppressLint
import java.io.File
import java.util.concurrent.Executors
import org.ratspeak.core.client.IRatspeakHost
import org.ratspeak.core.client.IRatspeakHostListener
import org.ratspeak.core.client.RatspeakCore
import org.ratspeak.core.host.BuildConfig
import org.ratspeak.core.host.R

/**
 * Ratspeak Core on Android: a sticky foreground service in `:network`
 * running the host. Its own window reaches the host over the socket file;
 * other apps signed with its key get a socket pair through the binder. A
 * user's Stop holds until a Start in any app.
 */
class RatspeakService : Service(), RatspeakHost.Listener {
    companion object {
        private const val TAG = "RatspeakService"
        const val CHANNEL_ID = "ratspeak_service"
        const val NETWORK_CHANNEL_ID = "ratspeak_core"
        const val NOTIFICATION_ID = 1
        private const val STATUS_NOTIFICATION_ID = 2

        const val ACTION_START_UI = RatspeakCore.ACTION_START_UI
        const val ACTION_START = RatspeakCore.ACTION_START
        const val ACTION_USB_ATTACHED = "org.ratspeak.core.USB_ATTACHED"
        const val ACTION_BOOT = "org.ratspeak.core.BOOT"
        /** Binder only: an intent names no sender (see RatspeakHostPolicy.intentAction). */
        const val ACTION_STOP = "org.ratspeak.core.STOP"
        const val ACTION_RESTART = "org.ratspeak.core.RESTART"
        private const val PREFS = "network-host"
        private const val PREF_WAS_RUNNING = "was_running"

        // One thread for every service instance in the process, so a profile
        // handover never runs twice at once.
        private val worker = Executors.newSingleThreadExecutor { task ->
            Thread(task, "ratspeak-core-worker").apply { isDaemon = true }
        }

        /**
         * Starts the service for `action`. From the background Android 12+
         * may refuse; the user then gets a notification whose tap resumes it.
         */
        fun start(context: Context, action: String): Boolean {
            val app = context.applicationContext
            return try {
                ContextCompat.startForegroundService(
                    app,
                    Intent(app, RatspeakService::class.java).setAction(action),
                )
                true
            } catch (error: IllegalStateException) {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S &&
                    error is ForegroundServiceStartNotAllowedException
                ) {
                    notifyResume(app)
                }
                false
            } catch (_: SecurityException) {
                false
            }
        }

        fun stopMarker(context: Context): File =
            RatspeakCore.stopMarker(context.applicationContext.noBackupFilesDir)

        fun startAtBoot(context: Context): Boolean =
            RatspeakCore.startAtBoot(context.applicationContext.noBackupFilesDir)

        /** What a boot does, decided before any service starts. */
        fun bootPlan(context: Context): RatspeakHostPolicy.Start =
            RatspeakHostPolicy.startPlan(ACTION_BOOT, stopMarker(context).exists(), startAtBoot(context), agreed(context))

        /** Ratspeak Core's own agreement, as its window saved it; the host runs only once it holds. */
        fun agreed(context: Context): Boolean =
            RatspeakCore.agreementAccepted(context.applicationContext.dataDir)

        fun wasRunning(context: Context): Boolean =
            prefs(context).getBoolean(PREF_WAS_RUNNING, false)

        private fun prefs(context: Context) =
            context.applicationContext.getSharedPreferences(PREFS, Context.MODE_PRIVATE)

        private fun notifyResume(context: Context) {
            val manager = context.getSystemService(NotificationManager::class.java) ?: return
            createChannel(manager, NETWORK_CHANNEL_ID, "Alerts", NotificationManager.IMPORTANCE_DEFAULT)
            val resume = PendingIntent.getForegroundService(
                context,
                0,
                Intent(context, RatspeakService::class.java).setAction(ACTION_START_UI),
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )
            manager.notify(
                STATUS_NOTIFICATION_ID,
                NotificationCompat.Builder(context, NETWORK_CHANNEL_ID)
                    .setContentTitle("Ratspeak Core stopped")
                    .setContentText("Tap to resume")
                    .setSmallIcon(R.drawable.ic_notification)
                    .setContentIntent(resume)
                    .setAutoCancel(true)
                    .build(),
            )
        }

        private fun createChannel(manager: NotificationManager, id: String, name: String, importance: Int) {
            manager.createNotificationChannel(NotificationChannel(id, name, importance))
        }
    }

    private val main = Handler(Looper.getMainLooper())
    private val listeners = RemoteCallbackList<IRatspeakHostListener>()
    private val residents = mutableMapOf<ComponentName, ServiceConnection>()
    private var multicastLock: WifiManager.MulticastLock? = null
    private var running = false
    // Moves with every start and stop, so a late handover result is dropped.
    private var startGeneration = 0
    private var hostLaunched = false

    private val binder = object : IRatspeakHost.Stub() {
        private fun requireTrusted() {
            if (!RatspeakCore.callerTrusted(this@RatspeakService)) {
                throw SecurityException("not signed with Ratspeak Core's key")
            }
        }

        override fun state(): Int {
            requireTrusted()
            return RatspeakHost.state
        }

        override fun failure(): String? {
            requireTrusted()
            return RatspeakHost.failure
        }

        override fun addListener(listener: IRatspeakHostListener) {
            requireTrusted()
            listeners.register(listener)
            listener.onHostState(RatspeakHost.state, RatspeakHost.failure)
        }

        override fun removeListener(listener: IRatspeakHostListener) {
            requireTrusted()
            listeners.unregister(listener)
        }

        override fun start() {
            requireTrusted()
            main.post { onAction(ACTION_START) }
        }

        override fun stop() {
            requireTrusted()
            main.post { onAction(ACTION_STOP) }
        }

        override fun restart() {
            requireTrusted()
            main.post { onAction(ACTION_RESTART) }
        }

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
            if (RatspeakHost.state != RatspeakHost.SERVING) return null
            val (host, client) = ParcelFileDescriptor.createSocketPair()
            if (RatspeakHost.adopt(host.detachFd(), kind)) {
                if (kind != "network_app") {
                    main.post { if (RatspeakHost.state == RatspeakHost.SERVING) startResidents() }
                }
                // Ratspeak installed or updated while this host serves may still hold a profile.
                if (kind == "messenger") main.post { if (RatspeakHost.state == RatspeakHost.SERVING) afterServing() }
                return client
            }
            client.close()
            return null
        }
    }

    override fun onCreate() {
        super.onCreate()
        val manager = getSystemService(NotificationManager::class.java)
        createChannel(manager, CHANNEL_ID, "Ratspeak Core", NotificationManager.IMPORTANCE_LOW)
        createChannel(manager, NETWORK_CHANNEL_ID, "Alerts", NotificationManager.IMPORTANCE_DEFAULT)
        // Every start owes Android the foreground promotion first.
        startForegroundConnected()
        RatspeakHost.addListener(this)
        // The supervisor seeds the network type and USB devices at once, and their natives live in the host library.
        RatspeakHost.load()
        RatspeakPlatformSupervisor.start(this)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        onAction(RatspeakHostPolicy.intentAction(intent?.action))
        // A card posted before notifications were allowed was dropped: post it again.
        if (running) startForegroundConnected()
        return START_STICKY
    }

    private fun onAction(action: String?) {
        if (action == ACTION_STOP) {
            stopMarker(this).createNewFile()
            stopHost()
            prefs(this).edit { putBoolean(PREF_WAS_RUNNING, false) }
            stopForeground(STOP_FOREGROUND_REMOVE)
            stopSelf()
            return
        }
        if (action == ACTION_RESTART) {
            // One service run: a stop and a start apart could meet its stopSelf.
            stopMarker(this).delete()
            stopHost()
            startHost()
            return
        }
        if (action == ACTION_START) stopMarker(this).delete()
        when (RatspeakHostPolicy.startPlan(action, stopMarker(this).exists(), startAtBoot(this), agreed(this))) {
            RatspeakHostPolicy.Start.RUN -> startHost()
            RatspeakHostPolicy.Start.HOLD_SETUP -> holdForSetup()
            RatspeakHostPolicy.Start.HOLD_STOPPED -> if (!running) {
                stopForeground(STOP_FOREGROUND_REMOVE)
                stopSelf()
            }
        }
    }

    /** Before Ratspeak Core's agreement: no host, no profile taken, no service left running. */
    private fun holdForSetup() {
        if (running) return
        RatspeakHost.publish(RatspeakHost.STOPPED, RatspeakCore.REASON_SETUP)
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    /** Ratspeak's profile comes over first if it holds one; then the host starts. */
    private fun startHost() {
        if (running) return
        if (!agreed(this)) return holdForSetup()
        running = true
        hostLaunched = false
        val generation = ++startGeneration
        getSystemService(NotificationManager::class.java).cancel(STATUS_NOTIFICATION_ID)
        RatspeakHost.publish(RatspeakHost.STARTING, null)
        val app = applicationContext
        worker.execute {
            // One writer: the offline host gives the profile back before the hand-over or the start.
            RatspeakHost.stopOffline()
            val outcome = RatspeakProfileHandover.prepare(app) {
                main.post {
                    if (running && generation == startGeneration && RatspeakHost.state == RatspeakHost.STARTING) {
                        RatspeakHost.publish(RatspeakHost.STARTING, RatspeakHost.REASON_MOVING)
                    }
                }
            }
            main.post { if (running && generation == startGeneration) begin(outcome) }
        }
    }

    private fun begin(outcome: RatspeakProfileHandover.Outcome) {
        if (outcome == RatspeakProfileHandover.Outcome.Setup) {
            running = false
            holdForSetup()
            return
        }
        val failure = outcome.reason()
        if (failure != null) {
            RatspeakHost.fail(failure)
            return
        }
        hostLaunched = true
        RatspeakHost.start(dataDir.absolutePath, BuildConfig.NETWORK_VERSION)
    }

    /** Ratspeak's copy goes once checked; one it still holds is staged for the import sheet. */
    private fun afterServing() {
        val app = applicationContext
        worker.execute {
            if (RatspeakProfileHandover.afterServing(app)) main.post { notifyImport() }
        }
    }

    private fun stopHost() {
        stopResidents()
        startGeneration++
        if (!running) return
        running = false
        // A start still moving the profile never reached the host; it ends here.
        if (hostLaunched) RatspeakHost.stop() else RatspeakHost.publish(RatspeakHost.STOPPED, null)
    }

    override fun onHostState(state: Int, reason: String?) {
        broadcast(state, reason)
        when (state) {
            RatspeakHost.SERVING -> {
                prefs(this).edit { putBoolean(PREF_WAS_RUNNING, true) }
                refreshCard()
                startResidents()
                afterServing()
            }
            RatspeakHost.FAILED -> {
                // A failure never sticky-loops: say why, then stop.
                running = false
                stopResidents()
                notifyFailure(reason)
                stopForeground(STOP_FOREGROUND_REMOVE)
                stopSelf()
            }
            // A client's stop request stops the network for every app.
            RatspeakHost.STOPPED ->
                if (reason == RatspeakHost.REASON_CLIENT_STOP) onAction(ACTION_STOP) else stopResidents()
            else -> refreshCard()
        }
    }

    private fun broadcast(state: Int, reason: String?) {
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

    /**
     * Binds every same-signer app's resident client, e.g. Ratspeak's alerts, while the host serves:
     * once it serves, and again when an app connects, so one installed or reinstalled since is bound.
     */
    private fun startResidents() {
        val found = queryResidents().mapNotNull { it.serviceInfo }
            .map { RatspeakHostPolicy.Resident(it.packageName, it.name) }
        val bound = residents.keys.map { RatspeakHostPolicy.Resident(it.packageName, it.className) }.toSet()
        for (resident in RatspeakHostPolicy.residentTargets(found, bound) { RatspeakCore.trustedSigner(this, it) }) {
            bindResident(ComponentName(resident.packageName, resident.className))
        }
    }

    private fun queryResidents(): List<ResolveInfo> {
        val intent = Intent(RatspeakCore.ACTION_RESIDENT_CLIENT)
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            packageManager.queryIntentServices(intent, PackageManager.ResolveInfoFlags.of(0))
        } else {
            @Suppress("DEPRECATION")
            packageManager.queryIntentServices(intent, 0)
        }
    }

    private fun bindResident(component: ComponentName) {
        val connection = object : ServiceConnection {
            // A resident that crashes is restarted by Android; nothing to do.
            override fun onServiceConnected(name: ComponentName, service: IBinder) {}
            override fun onServiceDisconnected(name: ComponentName) {}

            // Its app was updated or force-stopped: bind it again while serving.
            override fun onBindingDied(name: ComponentName) {
                main.post {
                    if (residents[component] !== this) return@post
                    residents.remove(component)
                    runCatching { unbindService(this) }
                    if (RatspeakHost.state == RatspeakHost.SERVING) bindResident(component)
                }
            }
        }
        val bound = try {
            bindService(
                Intent(RatspeakCore.ACTION_RESIDENT_CLIENT).setComponent(component),
                connection,
                Context.BIND_AUTO_CREATE,
            )
        } catch (_: SecurityException) {
            false
        }
        if (bound) {
            residents[component] = connection
        } else {
            runCatching { unbindService(connection) }
            Log.w(TAG, "resident_client_failed")
        }
    }

    private fun stopResidents() {
        residents.values.forEach { connection -> runCatching { unbindService(connection) } }
        residents.clear()
    }

    override fun onBind(intent: Intent?): IBinder = binder

    override fun onTrimMemory(level: Int) {
        super.onTrimMemory(level)
        if (level >= ComponentCallbacks2.TRIM_MEMORY_RUNNING_CRITICAL) {
            RatspeakHostBridge.publishMemoryPressure(true)
        }
    }

    @Deprecated("Deprecated in Java")
    override fun onLowMemory() {
        @Suppress("DEPRECATION")
        super.onLowMemory()
        RatspeakHostBridge.publishMemoryPressure(true)
    }

    override fun onDestroy() {
        stopHost()
        RatspeakHost.removeListener(this)
        RatspeakPlatformSupervisor.stop(this)
        releaseMulticastLock()
        listeners.kill()
        super.onDestroy()
    }

    internal fun setMulticastNeeded(enable: Boolean) {
        if (enable) acquireMulticastLock() else releaseMulticastLock()
    }

    private fun acquireMulticastLock() {
        if (multicastLock?.isHeld == true) return
        try {
            val wifi = applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
            multicastLock = wifi?.createMulticastLock("ratspeak-multicast")?.apply {
                setReferenceCounted(false)
                acquire()
            }
        } catch (e: Exception) {
            Log.w(TAG, "MulticastLock acquire failed: ${e.message}")
        }
    }

    private fun releaseMulticastLock() {
        try {
            multicastLock?.takeIf { it.isHeld }?.release()
        } catch (_: Exception) {
        }
        multicastLock = null
    }

    private fun networkWindow(): PendingIntent? {
        val open = Intent(Intent.ACTION_MAIN)
            .setClassName(this, RatspeakCore.WINDOW_CLASS)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        if (packageManager.resolveActivity(open, 0) == null) return null
        return PendingIntent.getActivity(
            this, 0, open,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
    }

    private fun notifyFailure(reason: String?) {
        getSystemService(NotificationManager::class.java).notify(
            STATUS_NOTIFICATION_ID,
            NotificationCompat.Builder(this, NETWORK_CHANNEL_ID)
                .setContentTitle("Ratspeak Core")
                .setContentText(RatspeakHostPolicy.failureText(reason))
                .setSmallIcon(R.drawable.ic_notification)
                .setContentIntent(networkWindow())
                .setAutoCancel(true)
                .build(),
        )
    }

    /** Ratspeak's identities wait in the import sheet, which opens at the window's next foreground. */
    private fun notifyImport() {
        getSystemService(NotificationManager::class.java).notify(
            STATUS_NOTIFICATION_ID,
            NotificationCompat.Builder(this, NETWORK_CHANNEL_ID)
                .setContentTitle("Add your identities from Ratspeak")
                .setContentText("Open Ratspeak Core to add them beside yours.")
                .setSmallIcon(R.drawable.ic_notification)
                .setContentIntent(networkWindow())
                .setAutoCancel(true)
                .build(),
        )
    }

    private fun buildNotification(): Notification =
        NotificationCompat.Builder(this, CHANNEL_ID)
            .setContentTitle("Ratspeak Core")
            .setContentText(RatspeakHostPolicy.cardText(RatspeakHost.state, RatspeakHost.failure))
            .setSmallIcon(R.drawable.ic_notification)
            .setPriority(NotificationCompat.PRIORITY_LOW)
            .setOngoing(true)
            .setContentIntent(networkWindow())
            .build()

    private fun refreshCard() {
        getSystemService(NotificationManager::class.java).notify(NOTIFICATION_ID, buildNotification())
    }

    // ServiceCompat drops the type below Android 10, where it does not exist.
    @SuppressLint("InlinedApi")
    private fun startForegroundConnected() {
        ServiceCompat.startForeground(
            this,
            NOTIFICATION_ID,
            buildNotification(),
            ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE,
        )
    }
}
