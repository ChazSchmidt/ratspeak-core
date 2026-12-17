package org.ratspeak.android

import android.content.Context
import android.content.Intent
import android.os.Build
import java.io.File
import org.ratspeak.core.client.IRatspeakProfileHandover
import org.ratspeak.core.client.RatspeakCore

/** Ratspeak, as Ratspeak Core's first run sees it before its agreement. Rust calls these by name. */
object RatspeakMessenger {
    private const val FRESH_START_MARKER = "network-host.start-fresh"

    /**
     * 1 when Ratspeak holds a profile for Ratspeak Core to take, 0 when it
     * holds none, -1 when it could not say. Asked without claiming it, so
     * Ratspeak's own host keeps serving. Blocking; never the main thread.
     */
    @JvmStatic
    fun holds(context: Context): Int {
        val app = context.applicationContext
        if (!RatspeakCore.trustedSigner(app, RatspeakCore.MESSENGER_PACKAGE)) return 0
        return try {
            when (RatspeakProfileHandover.peek(app)) {
                IRatspeakProfileHandover.STATE_HOLDING, IRatspeakProfileHandover.STATE_BUSY -> 1
                else -> 0
            }
        } catch (_: Exception) {
            -1
        }
    }

    /**
     * Whether a Ratspeak older than 2.0 is installed, and where its update
     * comes from ([RatspeakHostPolicy.olderMessenger]); -1 when it could not say.
     */
    @JvmStatic
    fun older(context: Context): Int {
        val app = context.applicationContext
        return try {
            val pm = app.packageManager
            val info = try {
                pm.getPackageInfo(RatspeakCore.MESSENGER_PACKAGE, 0)
            } catch (_: android.content.pm.PackageManager.NameNotFoundException) {
                return RatspeakHostPolicy.OLDER_NONE
            }
            val installer = try {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    pm.getInstallSourceInfo(RatspeakCore.MESSENGER_PACKAGE).installingPackageName
                } else {
                    @Suppress("DEPRECATION")
                    pm.getInstallerPackageName(RatspeakCore.MESSENGER_PACKAGE)
                }
            } catch (_: Exception) {
                null
            }
            RatspeakHostPolicy.olderMessenger(
                info.longVersionCode,
                RatspeakCore.trustedSigner(app, RatspeakCore.MESSENGER_PACKAGE),
                installer,
            )
        } catch (_: Exception) {
            -1
        }
    }

    /**
     * The person chose to start fresh beside an older Ratspeak: the first
     * start runs instead of waiting for its update. 1 once recorded.
     */
    @JvmStatic
    fun startFresh(context: Context): Int = try {
        val marker = freshStartMarker(context)
        if (marker.exists() || marker.createNewFile()) 1 else 0
    } catch (_: Exception) {
        0
    }

    fun freshStartChosen(context: Context): Boolean = freshStartMarker(context).exists()

    private fun freshStartMarker(context: Context) =
        File(context.applicationContext.noBackupFilesDir, FRESH_START_MARKER)

    /** Opens Ratspeak's window; 1 when it opened. */
    @JvmStatic
    fun open(context: Context): Int {
        val app = context.applicationContext
        val launch = app.packageManager.getLaunchIntentForPackage(RatspeakCore.MESSENGER_PACKAGE) ?: return 0
        return try {
            app.startActivity(launch.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
            1
        } catch (_: Exception) {
            0
        }
    }
}
