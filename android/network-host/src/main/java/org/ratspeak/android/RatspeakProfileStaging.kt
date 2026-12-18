package org.ratspeak.android

import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.io.InputStream
import java.nio.channels.FileChannel
import java.nio.file.StandardOpenOption
import java.util.Properties

/**
 * Ratspeak's profile on its way into this data root. Files land in
 * `.handover-incoming/` first; a `.complete` marker written last makes the
 * staged copy the authority, so a crash before it starts over and one after
 * it finishes the move. With no identity here the copy moves into place
 * whole ([finish]); beside identities of this app's own it stays staged for
 * the host's import ([keepForImport]), the layout `profile_move` reads. The
 * paths to release, and what the checked copy held, wait in
 * `.handover-release` and `.handover-counts` until Ratspeak deleted its copy.
 */
class RatspeakProfileStaging(private val dataDir: File) {
    private val incoming = File(dataDir, INCOMING)
    private val complete = File(incoming, ".complete")
    private val credentials = File(incoming, ".credentials")
    private val stagedRelease = File(incoming, ".release")
    private val stagedCounts = File(incoming, ".counts")
    private val release = File(dataDir, ".handover-release")
    private val counts = File(dataDir, ".handover-counts")
    private val receipt = File(dataDir, ".handover-received")

    /** Where the pull lands, for the copy's check. */
    val root: File get() = incoming

    fun staged(): Boolean = complete.isFile

    /** A fresh staging folder; whatever an interrupted pull left goes. */
    fun begin() {
        incoming.deleteRecursively()
        if (!incoming.mkdirs()) throw IOException("cannot create the staging folder")
    }

    /** An unfinished pull goes; nothing outside the staging folder changed. */
    fun discard() {
        if (!staged()) incoming.deleteRecursively()
    }

    fun stage(relativePath: String, input: InputStream) {
        val target = File(incoming, relativePath)
        target.parentFile?.let { if (!it.isDirectory && !it.mkdirs()) throw IOException("cannot create $it") }
        FileOutputStream(target).use { output ->
            input.copyTo(output)
            output.fd.sync()
        }
    }

    /** A folder Ratspeak listed, empty or not, as it has it. */
    fun folder(relativePath: String) = makeDirs(File(incoming, relativePath))

    /**
     * Ends the pull: every listed path, what the checked copy holds, the
     * sealed credentials, then the marker.
     */
    fun seal(listed: List<String>, sealedCredentials: Map<String, String>, summary: String) {
        restoreEmptyFolders()
        syncTree(incoming)
        writeDurably(stagedRelease) { it.write(listed.joinToString("\n").toByteArray(Charsets.UTF_8)) }
        writeDurably(stagedCounts) { it.write(summary.toByteArray(Charsets.UTF_8)) }
        writeDurably(credentials) { output ->
            Properties().apply { sealedCredentials.forEach { (id, value) -> setProperty(id, value) } }
                .store(output, null)
        }
        writeDurably(complete) {}
        syncDir(incoming)
    }

    /**
     * Moves the staged entries into place (each a rename, skipping one an
     * earlier attempt moved), installs the credentials, and keeps the release
     * list. Safe to repeat until it returns.
     */
    fun finish(entries: List<String>, installCredentials: (Map<String, String>) -> Unit) {
        check(staged()) { "nothing staged" }
        for (entry in entries) {
            val source = File(incoming, entry)
            if (!source.exists()) continue
            val target = File(dataDir, entry)
            if (target.exists() && !target.deleteRecursively()) throw IOException("cannot replace $entry")
            if (!source.renameTo(target)) throw IOException("cannot move $entry")
        }
        syncDir(dataDir)
        val sealed = Properties()
        if (credentials.isFile) credentials.inputStream().use(sealed::load)
        installCredentials(sealed.stringPropertyNames().associateWith(sealed::getProperty))
        keepRelease()
        incoming.deleteRecursively()
        syncDir(dataDir)
    }

    /** Beside identities of this app's own: the stage waits for the host's import. */
    fun keepForImport() {
        check(staged()) { "nothing staged" }
        keepRelease()
    }

    private fun keepRelease() {
        if (stagedCounts.isFile && !stagedCounts.renameTo(counts)) throw IOException("cannot keep the copy's counts")
        if (stagedRelease.isFile && !stagedRelease.renameTo(release)) throw IOException("cannot keep the release list")
        syncDir(dataDir)
    }

    /** What waits for release once the served profile is checked. */
    data class Due(val paths: List<String>, val counts: String)

    /**
     * Ratspeak's copies to delete, with what the checked copy held, once
     * nothing is staged any more (moved whole, or every identity imported);
     * null otherwise.
     */
    fun dueRelease(): Due? {
        if (staged() || !release.isFile || !counts.isFile) return null
        return Due(
            release.readText(Charsets.UTF_8).lines().filter(String::isNotEmpty),
            counts.readText(Charsets.UTF_8),
        )
    }

    fun released() {
        release.delete()
        counts.delete()
        receipt.delete()
        syncDir(dataDir)
    }

    /**
     * Ratspeak 2.0.0 lists files only: the empty folders its markers and
     * stores stand for come back, for an identity whose folder came across
     * (a file in it, or the listing named it). One with no folder and no key
     * is left for startup to refuse.
     */
    private fun restoreEmptyFolders() {
        val identities = File(incoming, ".ratspeak/identities")
        if (File(incoming, ".ratspeak-namespace-ready").isFile) makeDirs(identities)
        for (entry in identities.listFiles().orEmpty()) {
            val hash = entry.name.removeSuffix(".namespace-ready")
            if (entry.isFile && hash != entry.name && IDENTITY_HASH.matches(hash) && File(identities, hash).isDirectory) {
                makeDirs(File(identities, "$hash/lxmf"))
                makeDirs(File(identities, "$hash/ratchets"))
            }
        }
        for (identity in identities.listFiles().orEmpty()) {
            if (File(identity, "propagation.v2/FORMAT").isFile) makeDirs(File(identity, "propagation.v2/objects"))
        }
    }

    private fun makeDirs(dir: File) {
        if (!dir.isDirectory && !dir.mkdirs()) throw IOException("cannot create a folder")
    }

    private fun writeDurably(file: File, write: (FileOutputStream) -> Unit) {
        FileOutputStream(file).use { output ->
            write(output)
            output.fd.sync()
        }
    }

    companion object {
        const val INCOMING = ".handover-incoming"
        /** Room left free beyond the copy itself. */
        const val SPACE_MARGIN = 64L * 1024 * 1024
        private val IDENTITY_HASH = Regex("[0-9a-f]{32}")

        /**
         * A path Ratspeak listed under `entry`: relative, inside it, with no
         * `.` or `..` part. Anything else is refused, never written.
         */
        fun safeRelative(path: String, entry: String): Boolean {
            if (path != entry && !path.startsWith("$entry/")) return false
            if (path.startsWith("/") || path.contains('\\') || path.contains('\u0000')) return false
            return path.split('/').none { it.isEmpty() || it == "." || it == ".." }
        }

        /** Builds before 1.1 kept announces one file each here; `announces.db` replaced them. */
        const val ORPHANED_ANNOUNCES = ".ratspeak/reticulum/storage/cache/announces"

        /**
         * What is copied of what Ratspeak listed: not a WAL's index, which
         * SQLite rebuilds and a copy could leave stale, nor the orphaned
         * announce files, which nothing reads any more.
         */
        fun pulls(path: String): Boolean =
            !path.endsWith("-shm") && path != ORPHANED_ANNOUNCES && !path.startsWith("$ORPHANED_ANNOUNCES/")

        /** Bytes the pull still needs freed, 0 when the copy and its margin fit. */
        fun shortBy(copyBytes: Long, available: Long): Long =
            (copyBytes + SPACE_MARGIN - available).coerceAtLeast(0L)

        /** A folder's entries, as a rename or a new file changed them, reach the disk. */
        fun syncDir(dir: File) {
            FileChannel.open(dir.toPath(), StandardOpenOption.READ).use { it.force(true) }
        }

        private fun syncTree(dir: File) {
            dir.listFiles().orEmpty().filter(File::isDirectory).forEach(::syncTree)
            syncDir(dir)
        }
    }
}
