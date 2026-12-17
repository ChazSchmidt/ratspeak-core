package org.ratspeak.android

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

/**
 * Starts the network at boot when start at boot is on, and again after an
 * update if it was running; never over a user's Stop. Never at
 * LOCKED_BOOT_COMPLETED, before the user's keys are unlocked.
 */
class RatspeakBootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        when (intent.action) {
            // Off, or stopped: no service at all, not one that starts and stops at once.
            Intent.ACTION_BOOT_COMPLETED ->
                if (RatspeakService.bootPlan(context) == RatspeakHostPolicy.Start.RUN) {
                    RatspeakService.start(context, RatspeakService.ACTION_BOOT)
                }
            Intent.ACTION_MY_PACKAGE_REPLACED ->
                if (RatspeakService.wasRunning(context)) {
                    RatspeakService.start(context, RatspeakService.ACTION_START_UI)
                }
        }
    }
}
