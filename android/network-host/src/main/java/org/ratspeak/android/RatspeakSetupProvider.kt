package org.ratspeak.android

import android.content.ContentProvider
import android.content.ContentValues
import android.database.Cursor
import android.net.Uri
import android.os.Bundle
import org.json.JSONObject
import org.ratspeak.core.client.RatspeakCore

/**
 * Tells the apps that use Ratspeak Core whether it is set up, without
 * starting it: Ratspeak waits behind "Open Ratspeak Core to finish setting it
 * up" until Core's own agreement is accepted, and only then starts or binds
 * its service; and whether its offline host could serve while it is off.
 * Trusted signers only.
 */
class RatspeakSetupProvider : ContentProvider() {
    override fun onCreate(): Boolean = true

    override fun call(method: String, arg: String?, extras: Bundle?): Bundle? {
        if (method != RatspeakCore.METHOD_SETUP && method != RatspeakCore.METHOD_OFFLINE) return null
        val context = context ?: return null
        val caller = callingPackage ?: throw SecurityException("no caller")
        if (!RatspeakCore.trustedSigner(context, caller)) throw SecurityException("untrusted caller")
        if (method == RatspeakCore.METHOD_OFFLINE) {
            val (ok, reason) = RatspeakHostPolicy.offlineVerdict(RatspeakHost.state, offlineProbe(context))
            if (reason != lastVerdict) {
                lastVerdict = reason
                Log.i(TAG, "offline_probe ok=$ok reason=$reason")
            }
            return Bundle().apply {
                putBoolean(RatspeakCore.KEY_OFFLINE_OK, ok)
                putString(RatspeakCore.KEY_OFFLINE_REASON, reason)
            }
        }
        val stopped = RatspeakHostPolicy.stoppedForApps(RatspeakService.stopMarker(context).exists(), RatspeakHost.state)
        return Bundle().apply {
            putBoolean(RatspeakCore.KEY_AGREED, RatspeakService.agreed(context))
            putBoolean(RatspeakCore.KEY_STOPPED, stopped)
        }
    }

    /** The host's own read of the profile, which writes nothing. */
    private fun offlineProbe(context: android.content.Context): Pair<Boolean, String>? = try {
        RatspeakHost.offlineProbe(context.dataDir, RatspeakService.agreed(context))
            ?.let { JSONObject(it) }
            ?.let { it.getBoolean("ok") to it.getString("reason") }
    } catch (e: Exception) {
        Log.w(TAG, "offline_probe_failed ${e.javaClass.simpleName}")
        null
    }

    /** The last verdict logged, so the 2 s follower logs each change once. */
    @Volatile private var lastVerdict: String? = null

    override fun query(
        uri: Uri,
        projection: Array<out String>?,
        selection: String?,
        selectionArgs: Array<out String>?,
        sortOrder: String?,
    ): Cursor? = null

    override fun getType(uri: Uri): String? = null

    override fun insert(uri: Uri, values: ContentValues?): Uri? = null

    override fun delete(uri: Uri, selection: String?, selectionArgs: Array<out String>?): Int = 0

    override fun update(uri: Uri, values: ContentValues?, selection: String?, selectionArgs: Array<out String>?): Int = 0

    private companion object {
        const val TAG = "RatspeakSetup"
    }
}
