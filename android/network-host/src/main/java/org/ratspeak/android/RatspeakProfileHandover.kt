package org.ratspeak.android

import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.content.pm.PackageManager
import android.os.IBinder
import android.os.ParcelFileDescriptor
import android.os.StatFs
import java.io.IOException
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference
import org.json.JSONObject
import org.ratspeak.core.client.IRatspeakProfileHandover
import org.ratspeak.core.client.RatspeakCore

/**
 * Moves Ratspeak's profile here: one owner at a time. With no identity
 * here it is pulled before this host's first start and moved in whole; beside
 * identities of this app's own it is pulled while the host serves and staged
 * for the import sheet. Either way the pulled copy is checked before it is
 * sealed, and Ratspeak deletes its copy only once the profile this host serves
 * keeps everything the copy held. Blocking; runs on the service's worker
 * thread, never the main one.
 */
internal object RatspeakProfileHandover {
    private const val TAG = "RatspeakHandover"
    private const val BIND_WAIT_SECONDS = 10L
    private const val BUSY_POLL_MS = 1_000L

    sealed class Outcome {
        object Ready : Outcome()
        object UpdateMessenger : Outcome()
        object Failed : Outcome()
        /** Ratspeak's data is from a newer build; it stays with Ratspeak. */
        object Newer : Outcome()
        data class NoSpace(val shortBy: Long) : Outcome()
        /** Ratspeak Core's agreement is not accepted: nothing moved, and the host holds. */
        object Setup : Outcome()

        /** The service's failure reason, or null to start the host. */
        fun reason(): String? = when (this) {
            Ready -> null
            Setup -> RatspeakCore.REASON_SETUP
            UpdateMessenger -> RatspeakHost.REASON_UPDATE_MESSENGER
            Failed -> RatspeakHost.REASON_HANDOVER
            Newer -> RatspeakHost.REASON_NEWER_SCHEMA
            is NoSpace -> RatspeakCore.noSpace(shortBy)
        }
    }

    /** One pull at a time: a start's and a serving host's never overlap. */
    private val lock = Any()

    fun prepare(context: Context): Outcome = synchronized(lock) {
        // Without the host library the start itself reports it.
        val entries = RatspeakHost.profileEntries() ?: return Outcome.Ready
        val staging = RatspeakProfileStaging(context.dataDir)
        try {
            val agreed = RatspeakCore.agreementAccepted(context.dataDir)
            val own = RatspeakHost.hasIdentity(context.dataDir)
            val fresh = RatspeakMessenger.freshStartChosen(context)
            when (RatspeakHostPolicy.handoverPlan(agreed, staging.staged(), own, fresh) { messengerProfile(context) }) {
                RatspeakHostPolicy.Handover.HOLD_SETUP -> Outcome.Setup
                RatspeakHostPolicy.Handover.RUN -> Outcome.Ready
                RatspeakHostPolicy.Handover.BLOCK -> Outcome.UpdateMessenger
                RatspeakHostPolicy.Handover.RETRY -> Outcome.Failed
                RatspeakHostPolicy.Handover.FINISH_MOVE -> {
                    finish(context, staging, entries)
                    Outcome.Ready
                }
                RatspeakHostPolicy.Handover.PULL -> {
                    val refused = pull(context, staging, entries)
                    if (refused == null) finish(context, staging, entries)
                    refused ?: Outcome.Ready
                }
            }
        } catch (error: Exception) {
            staging.discard()
            Log.w(TAG, "handover_failed ${error.javaClass.simpleName}")
            Outcome.Failed
        }
    }

    /**
     * Once this host serves: Ratspeak's copy goes if the served profile keeps
     * everything it held, and a profile Ratspeak still holds beside this
     * app's identities is staged for the import sheet. True when one was.
     */
    fun afterServing(context: Context): Boolean {
        releaseIfDue(context)
        val entries = RatspeakHost.profileEntries() ?: return false
        synchronized(lock) {
            val stage = RatspeakProfileStaging(context.dataDir)
            return try {
                val wanted = RatspeakHostPolicy.importPlan(
                    RatspeakCore.agreementAccepted(context.dataDir),
                    stage.staged(),
                    RatspeakHost.hasIdentity(context.dataDir),
                ) { messengerProfile(context) }
                if (!wanted) return false
                // Asked again each time this host serves; Ratspeak's copy stays whole meanwhile.
                pull(context, stage, entries)?.let { refused ->
                    Log.w(TAG, "import_pull_refused ${refused.reason()}")
                    return false
                }
                stage.keepForImport()
                true
            } catch (error: Exception) {
                stage.discard()
                Log.w(TAG, "import_pull_failed ${error.javaClass.simpleName}")
                false
            }
        }
    }

    private fun releaseIfDue(context: Context) {
        val staging = RatspeakProfileStaging(context.dataDir)
        val due = staging.dueRelease() ?: return
        if (!RatspeakHost.keeps(context.dataDir, due.counts)) {
            // Never delete Ratspeak's copy of something this host does not hold.
            Log.w(TAG, "release_held")
            return
        }
        if (!RatspeakCore.trustedSigner(context, RatspeakCore.MESSENGER_PACKAGE)) {
            staging.released()
            return
        }
        try {
            withHandover(context) { it.release(due.paths.toTypedArray()) }
            staging.released()
        } catch (error: Exception) {
            // Kept for the next time this host serves.
            Log.w(TAG, "release_failed ${error.javaClass.simpleName}")
        }
    }

    private fun messengerProfile(context: Context): RatspeakHostPolicy.MessengerProfile {
        // Another signer's package is not ours to take data from or trust.
        if (!RatspeakCore.trustedSigner(context, RatspeakCore.MESSENGER_PACKAGE)) {
            return RatspeakHostPolicy.MessengerProfile.ABSENT
        }
        try {
            context.packageManager.getServiceInfo(RatspeakCore.handover(), 0)
        } catch (_: PackageManager.NameNotFoundException) {
            return RatspeakHostPolicy.MessengerProfile.OLD
        }
        // Asking claims the profile: Ratspeak's own host stops and never starts on it again.
        val deadline = System.currentTimeMillis() + RatspeakHostPolicy.BUSY_WAIT_MS
        while (true) {
            val answer = try {
                RatspeakHostPolicy.messengerProfile(withHandover(context) { it.state() })
            } catch (_: Exception) {
                RatspeakHostPolicy.MessengerProfile.UNREACHABLE
            }
            if (answer != RatspeakHostPolicy.MessengerProfile.BUSY || System.currentTimeMillis() >= deadline) {
                return answer
            }
            Thread.sleep(BUSY_POLL_MS)
        }
    }

    /** Pulls, checks and seals a copy; null once sealed, else why not (nothing outside staging changed). */
    private fun pull(context: Context, staging: RatspeakProfileStaging, entries: List<String>): Outcome? =
        withHandover(context) { remote ->
            staging.begin()
            val listed = mutableListOf<String>()
            for (entry in entries) {
                for (path in remote.list(entry).orEmpty()) {
                    if (!RatspeakProfileStaging.safeRelative(path, entry)) throw IOException("refused a listed path")
                    listed += path
                }
            }
            val pulled = listed.filter(RatspeakProfileStaging::pulls)
            var bytes = 0L
            for (path in pulled) {
                val file = remote.open(path) ?: throw IOException("Ratspeak could not open a file")
                file.use { bytes += it.statSize.coerceAtLeast(0L) }
            }
            val shortBy = RatspeakProfileStaging.shortBy(bytes, StatFs(context.dataDir.path).availableBytes)
            if (shortBy > 0) {
                staging.discard()
                return@withHandover Outcome.NoSpace(shortBy)
            }
            for (path in pulled) {
                val file = remote.open(path) ?: throw IOException("Ratspeak could not open a file")
                ParcelFileDescriptor.AutoCloseInputStream(file).use { staging.stage(path, it) }
            }
            // The copy opens, passes SQLite's check, and is from a build this one reads.
            val summary = RatspeakHost.profileSummary(staging.root, integrity = true)
                ?: throw IOException("the copy could not be read")
            when (JSONObject(summary).optString("error")) {
                "" -> Unit
                RatspeakHost.REASON_NEWER_SCHEMA -> {
                    staging.discard()
                    return@withHandover Outcome.Newer
                }
                else -> throw IOException("the copy is damaged")
            }
            val plain = remote.credentials()
            val sealed = plain?.keySet().orEmpty().mapNotNull { id ->
                plain?.getByteArray(id)?.let { secret -> id to RatspeakSharedSecrets.seal(id, secret) }
            }.toMap()
            staging.seal(listed, sealed, summary)
            null
        }

    private fun finish(context: Context, staging: RatspeakProfileStaging, entries: List<String>) {
        staging.finish(entries) { sealed ->
            sealed.forEach { (id, value) -> RatspeakSharedSecrets.installSealed(context, id, value) }
        }
    }

    /** What Ratspeak holds, asked without claiming it. Blocking. */
    fun peek(context: Context): Int = withHandover(context) { it.peek() }

    /** Binds Ratspeak's handover service for one call, after checking its signer. */
    private fun <T> withHandover(context: Context, call: (IRatspeakProfileHandover) -> T): T {
        val binder = AtomicReference<IBinder?>()
        val ready = CountDownLatch(1)
        val connection = object : ServiceConnection {
            override fun onServiceConnected(name: ComponentName, service: IBinder) {
                binder.set(service)
                ready.countDown()
            }

            override fun onServiceDisconnected(name: ComponentName) {
                binder.set(null)
            }

            override fun onBindingDied(name: ComponentName) {
                ready.countDown()
            }

            override fun onNullBinding(name: ComponentName) {
                ready.countDown()
            }
        }
        val intent = Intent().setComponent(RatspeakCore.handover())
        try {
            if (!context.bindService(intent, connection, Context.BIND_AUTO_CREATE)) {
                throw IOException("Ratspeak's handover service is unavailable")
            }
            if (!ready.await(BIND_WAIT_SECONDS, TimeUnit.SECONDS)) throw IOException("Ratspeak did not answer")
            val service = binder.get() ?: throw IOException("Ratspeak's handover service went away")
            return call(IRatspeakProfileHandover.Stub.asInterface(service))
        } finally {
            runCatching { context.unbindService(connection) }
        }
    }
}
