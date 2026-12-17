package org.ratspeak.core.app

import org.ratspeak.core.client.RatspeakProfileBackupAgent

/** Ratspeak Core's backup: the profile's rule over `res/xml/backup_rules.xml`'s excludes. */
class RatspeakCoreBackupAgent : RatspeakProfileBackupAgent() {
    override val excluded = EXCLUDED

    companion object {
        val EXCLUDED = listOf(
            "shared_prefs/shared_instance_credentials.xml",
            ".handover-incoming",
            ".handover-release",
            ".handover-counts",
            ".ratspeak/backups",
        )
    }
}
