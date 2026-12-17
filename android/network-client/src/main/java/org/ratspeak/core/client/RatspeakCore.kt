package org.ratspeak.core.client

import android.content.ComponentName
import android.content.Context
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Binder
import android.os.Process
import java.io.File
import java.io.IOException
import java.security.MessageDigest
import org.json.JSONObject

/**
 * What Ratspeak Core and the apps that use it agree on: its package and
 * components, the lifecycle codes, and the trust rule. An app is trusted when
 * it is signed with a pinned certificate (each app's Play app-signing key and
 * the release key, `android/trusted-signers.properties`) or with this app's
 * own; Play may give the two apps different keys, so equality alone is not it.
 */
object RatspeakCore {
    const val PACKAGE = "org.ratspeak.core"
    const val MESSENGER_PACKAGE = "org.ratspeak.android"
    const val SERVICE_CLASS = "org.ratspeak.android.RatspeakService"
    const val WINDOW_CLASS = "org.ratspeak.core.NetworkActivity"
    const val HANDOVER_SERVICE_CLASS = "org.ratspeak.android.RatspeakProfileHandoverService"
    /** Ratspeak Core's host on storage alone, while Core is off; bound, never started. */
    const val OFFLINE_SERVICE_CLASS = "org.ratspeak.android.RatspeakOfflineService"

    /** A same-signer app's service the network binds while it serves, e.g. Ratspeak's alerts. */
    const val ACTION_RESIDENT_CLIENT = "org.ratspeak.core.RESIDENT_CLIENT"

    /** Start intents: a window opened (a user's Stop holds), or Start (it clears one). */
    const val ACTION_START_UI = "org.ratspeak.core.START_UI"
    const val ACTION_START = "org.ratspeak.core.START"

    const val UNKNOWN = -1
    const val STARTING = 0
    const val SERVING = 1
    const val FAILED = 2
    const val STOPPED = 3

    /** A failure that needs space freed; the reason carries the bytes, `no_space:<bytes>`. */
    const val REASON_NO_SPACE = "no_space"
    /** The one-time update of 1.x data did not finish; the data is unchanged. */
    const val REASON_ADOPTION_FAILED = "adoption_failed"

    /** Held, not failed: Ratspeak Core's own agreement is not accepted yet, so its host never runs. */
    const val REASON_SETUP = "setup_needed"

    /** Where Ratspeak Core's window keeps its first-run agreement (`ratspeak_shell::agreement`). */
    const val PREFERENCES_FILE = "preferences.json"
    const val AGREEMENT_PREFERENCE = "agreement"
    const val AGREEMENT_DOCUMENTS = "documents"

    /** Ratspeak Core's answer to the apps that use it: whether it is set up. */
    const val SETUP_AUTHORITY = "org.ratspeak.core.setup"
    const val METHOD_SETUP = "setup"
    const val KEY_AGREED = "agreed"
    /** The person stopped Ratspeak Core and no host runs: its Stop, read by an app with no binding to ask. */
    const val KEY_STOPPED = "stopped"

    /** Whether the offline host could serve now (`ratspeak_host::offline::probe`), read without writing. */
    const val METHOD_OFFLINE = "offline"
    const val KEY_OFFLINE_OK = "ok"
    /** `ok`, `agreement`, `no_identity`, `locked`, `busy`, `schema`, or `running` while the full host runs. */
    const val KEY_OFFLINE_REASON = "reason"

    /**
     * Ratspeak Core's own processes: its agreement, as its window saved it.
     * Its host runs, and takes a profile, only once this holds.
     */
    fun agreementAccepted(dataDir: File): Boolean = try {
        val file = File(dataDir, PREFERENCES_FILE)
        file.isFile && JSONObject(file.readText())
            .optJSONObject(AGREEMENT_PREFERENCE)?.optJSONObject(AGREEMENT_DOCUMENTS) != null
    } catch (_: Exception) {
        false
    }

    /**
     * Another app's question, off the main thread: Ratspeak Core is set up.
     * Null when it could not say (not installed, or no answer).
     */
    /** Whether the person's Stop holds now; null when Ratspeak Core cannot say (an older one, or none). */
    fun stopped(context: Context): Boolean? = try {
        context.contentResolver.call(Uri.parse("content://$SETUP_AUTHORITY"), METHOD_SETUP, null, null)
            ?.takeIf { it.containsKey(KEY_STOPPED) }
            ?.getBoolean(KEY_STOPPED)
    } catch (_: Exception) {
        null
    }

    fun setUp(context: Context): Boolean? = try {
        context.contentResolver.call(Uri.parse("content://$SETUP_AUTHORITY"), METHOD_SETUP, null, null)
            ?.takeIf { it.containsKey(KEY_AGREED) }
            ?.getBoolean(KEY_AGREED)
    } catch (_: Exception) {
        null
    }

    /**
     * Another app's question, off the main thread: whether Ratspeak Core's
     * offline host could serve now, and why not. Null when it could not say.
     */
    fun offlineProbe(context: Context): Pair<Boolean, String>? = try {
        context.contentResolver.call(Uri.parse("content://$SETUP_AUTHORITY"), METHOD_OFFLINE, null, null)
            ?.takeIf { it.containsKey(KEY_OFFLINE_OK) }
            ?.let { it.getBoolean(KEY_OFFLINE_OK) to (it.getString(KEY_OFFLINE_REASON) ?: "") }
    } catch (_: Exception) {
        null
    }

    /** A connection comes from the offline host while it is bound and the full host does not serve. */
    fun offlineFirst(fullState: Int, offlineBound: Boolean): Boolean = offlineBound && fullState != SERVING

    fun noSpace(shortBy: Long): String = "$REASON_NO_SPACE:${shortBy.coerceAtLeast(0L)}"

    /** A failure's reason, without the bytes a `no_space` carries. */
    fun failureReason(raw: String?): String? = raw?.substringBefore(':')

    /** The bytes a `no_space` failure still needs freed, when it says. */
    fun failureShortBy(raw: String?): Long? =
        raw?.takeIf { failureReason(it) == REASON_NO_SPACE }?.substringAfter(':', "")?.toLongOrNull()

    private const val STOP_MARKER = "network-host.stopped"
    private const val NO_BOOT_START_MARKER = "network-host.no-boot-start"

    fun service() = ComponentName(PACKAGE, SERVICE_CLASS)

    fun window() = ComponentName(PACKAGE, WINDOW_CLASS)

    fun handover() = ComponentName(MESSENGER_PACKAGE, HANDOVER_SERVICE_CLASS)

    fun offlineService() = ComponentName(PACKAGE, OFFLINE_SERVICE_CLASS)

    /** The pinned certificate digests this build carries, from `BuildConfig`. */
    val PINNED_SIGNERS: Set<String> = pins(BuildConfig.TRUSTED_SIGNERS)

    /** Lowercase SHA-256 hex digests from a comma-separated list; colons allowed, anything else dropped. */
    fun pins(raw: String): Set<String> =
        raw.split(',').map { it.trim().lowercase().replace(":", "") }
            .filter { it.length == 64 && it.all { c -> c in '0'..'9' || c in 'a'..'f' } }
            .toSet()

    /** A signer is trusted when one of its certificates is pinned or is one of this app's own. */
    fun trusted(signer: Collection<String>, own: Collection<String>, pinned: Set<String>): Boolean =
        signer.any { it in pinned || it in own }

    /**
     * A package's signing certificates as SHA-256 hex: every current signer,
     * and with one signer its rotation history, since only the key's holder
     * can sign or rotate from it. Empty when it is not installed.
     */
    fun signerDigests(packageManager: PackageManager, packageName: String): List<String> {
        val info = try {
            packageManager.getPackageInfo(packageName, PackageManager.GET_SIGNING_CERTIFICATES).signingInfo
        } catch (_: PackageManager.NameNotFoundException) {
            null
        } ?: return emptyList()
        val certificates = if (info.hasMultipleSigners()) info.apkContentsSigners else info.signingCertificateHistory
        return certificates.orEmpty().map { digest(it.toByteArray()) }
    }

    fun digest(certificate: ByteArray): String =
        MessageDigest.getInstance("SHA-256").digest(certificate).joinToString("") { "%02x".format(it) }

    /** `packageName` is installed and signed with a trusted key. */
    fun trustedSigner(context: Context, packageName: String): Boolean {
        if (packageName == context.packageName) return true
        val pm = context.packageManager
        return trusted(signerDigests(pm, packageName), signerDigests(pm, context.packageName), PINNED_SIGNERS)
    }

    /** The binder call in progress comes from this app or one signed with a trusted key. */
    fun callerTrusted(context: Context): Boolean {
        val caller = Binder.getCallingUid()
        if (caller == Process.myUid()) return true
        return context.packageManager.getPackagesForUid(caller).orEmpty().any { trustedSigner(context, it) }
    }

    /** The user's Stop, held in the network's no-backup folder until a Start. */
    fun stopMarker(dir: File) = File(dir, STOP_MARKER)

    /**
     * Start at boot, on by default: a marker file like the Stop marker, since
     * the service and the window run in different processes. Answers the
     * state after.
     */
    fun startAtBoot(dir: File): Boolean = !File(dir, NO_BOOT_START_MARKER).exists()

    fun setStartAtBoot(dir: File, on: Boolean): Boolean {
        val marker = File(dir, NO_BOOT_START_MARKER)
        try {
            if (on) marker.delete() else marker.createNewFile()
        } catch (_: IOException) {
        }
        return startAtBoot(dir)
    }

    /**
     * What a client knows once its binding is gone: a stop or a failure
     * stands, since the service ends after either; anything else is unknown
     * until it binds again.
     */
    fun stateAfterDisconnect(state: Int): Int =
        if (state == STOPPED || state == FAILED) state else UNKNOWN
}
