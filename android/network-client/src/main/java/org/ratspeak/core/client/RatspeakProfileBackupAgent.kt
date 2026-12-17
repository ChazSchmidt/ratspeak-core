package org.ratspeak.core.client

import android.app.backup.BackupAgent
import android.app.backup.BackupDataInput
import android.app.backup.BackupDataOutput
import android.app.backup.FullBackupDataOutput
import android.content.Context
import android.os.ParcelFileDescriptor
import java.io.File
import java.io.IOException
import java.nio.file.Files
import java.nio.file.LinkOption
import java.nio.file.attribute.BasicFileAttributes

/**
 * Backs up an app that keeps a Ratspeak profile as Auto Backup would, under
 * the app's XML rules, with one more: the key and
 * recovery phrase of an identity without a PIN, and a channel hub's key, which
 * lie in the clear, go only into a backup encrypted end to end with the screen
 * lock or a direct phone-to-phone transfer. A PIN identity's are sealed and
 * always go.
 * Restores are Auto Backup's, under the same XML rules.
 */
abstract class RatspeakProfileBackupAgent : BackupAgent() {
    /** The XML rules' excludes, as paths under the data directory. */
    protected abstract val excluded: List<String>

    override fun onBackup(oldState: ParcelFileDescriptor?, data: BackupDataOutput?, newState: ParcelFileDescriptor?) = Unit

    override fun onRestore(data: BackupDataInput?, appVersionCode: Int, newState: ParcelFileDescriptor?) = Unit

    override fun onFullBackup(data: FullBackupDataOutput) {
        val deviceProtected = createDeviceProtectedStorageContext()
        val skip = excluded.map { File(dataDir, it).canonicalPath }.toSet() +
            systemExcludes(this) + systemExcludes(deviceProtected)
        val clearSecrets = RatspeakProfileBackup.carriesClearSecrets(data.transportFlags)
        for (root in listOfNotNull(dataDir, deviceProtected.dataDir, getExternalFilesDir(null))) {
            RatspeakProfileBackup.files(root, dataDir, skip, clearSecrets).forEach { fullBackupFile(it, data) }
        }
    }

    private fun systemExcludes(context: Context) =
        listOf(context.cacheDir, context.codeCacheDir, context.noBackupFilesDir).map { it.canonicalPath }
}

object RatspeakProfileBackup {
    private const val KEY = "identity"
    private const val PHRASE = "identity.seed"
    private const val HUB_KEY = "hub_identity_"

    /** A backup encrypted end to end, or a direct transfer, may carry what lies in the clear. */
    fun carriesClearSecrets(transportFlags: Int): Boolean =
        transportFlags and (BackupAgent.FLAG_CLIENT_SIDE_ENCRYPTION_ENABLED or BackupAgent.FLAG_DEVICE_TO_DEVICE_TRANSFER) != 0

    /**
     * A key or phrase the host keeps in the clear, by its path under the data
     * directory: each identity's (`.ratspeak/identities/<hash>/`, a removal's
     * retired copy too), the oldest profiles' own key (`.ratspeak/identity`)
     * and any copy of them under `.ratspeak/backups/` (adoption's before-2 copy),
     * with the host's temporary files for them (`<name>.tmp-…`); and each
     * channel hub's key (`.ratspeak/channel_hub/hub_identity_<hash>`, its
     * temporary files too).
     */
    fun isClearSecret(relative: String?): Boolean {
        val parts = relative?.split('/') ?: return false
        val name = parts.last()
        if (parts.size == 3 && parts[0] == ".ratspeak" && parts[1] == "channel_hub") return name.startsWith(HUB_KEY)
        val clear = listOf(KEY, PHRASE).any { name == it || name.startsWith("$it.tmp-") }
        return clear && parts[0] == ".ratspeak" &&
            (parts.size == 2 || (parts.size == 4 && parts[1] == "identities") || (parts.size > 2 && parts[1] == "backups"))
    }

    /**
     * What goes from `root`, as Auto Backup walks it: regular files and
     * directories, never links, nothing under `skip` (canonical paths), and
     * no clear secret under `dataDir` unless `clearSecrets`.
     */
    fun files(root: File, dataDir: File, skip: Set<String>, clearSecrets: Boolean): Sequence<File> = sequence {
        val base = dataDir.canonicalPath
        val queue = ArrayDeque(listOf(root))
        while (queue.isNotEmpty()) {
            val file = queue.removeFirst()
            val (path, directory) = try {
                val attributes = Files.readAttributes(file.toPath(), BasicFileAttributes::class.java, LinkOption.NOFOLLOW_LINKS)
                if (!attributes.isRegularFile && !attributes.isDirectory) continue
                file.canonicalPath to attributes.isDirectory
            } catch (e: IOException) {
                continue
            }
            if (path in skip) continue
            if (!clearSecrets && isClearSecret(path.takeIf { it.startsWith("$base/") }?.substring(base.length + 1))) continue
            if (directory) file.listFiles()?.sortedBy { it.name }?.let { queue.addAll(it) }
            yield(file)
        }
    }
}
