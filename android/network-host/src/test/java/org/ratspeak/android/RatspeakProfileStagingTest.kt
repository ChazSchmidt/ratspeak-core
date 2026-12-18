package org.ratspeak.android

import java.io.File
import java.nio.file.Files
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class RatspeakProfileStagingTest {
    private val entries = listOf(".ratspeak", ".ratspeak-namespace-ready", ".ratspeak-namespace-witness", "browser-access")
    private val dataDir: File = Files.createTempDirectory("network-data").toFile()

    @After
    fun cleanUp() {
        dataDir.deleteRecursively()
    }

    private fun pull(staging: RatspeakProfileStaging, files: Map<String, String>) {
        staging.begin()
        files.forEach { (path, text) -> staging.stage(path, text.byteInputStream()) }
    }

    private val profile = mapOf(
        ".ratspeak/ratspeak.db" to "db",
        ".ratspeak/ratspeak.db-wal" to "wal",
        ".ratspeak/reticulum/storage/identity" to "key",
        ".ratspeak-namespace-ready" to "ready",
    )

    private val counts = """{"schema":54,"identities":2,"contacts":3,"messages":9,"attachments":1,"keys":true}"""

    @Test
    fun aSealedPullMovesIntoPlaceWithItsCredentialsAndReleaseList() {
        val staging = RatspeakProfileStaging(dataDir)
        pull(staging, profile)
        assertFalse("nothing is the authority before the seal", staging.staged())
        staging.seal(profile.keys.toList() + ".ratspeak/ratspeak.db-shm", mapOf("rpc" to "sealed-value"), counts)
        assertTrue(staging.staged())
        assertNull("nothing is released while staged", staging.dueRelease())

        var installed: Map<String, String>? = null
        staging.finish(entries) { installed = it }
        assertEquals(mapOf("rpc" to "sealed-value"), installed)
        profile.forEach { (path, text) -> assertEquals(text, File(dataDir, path).readText()) }
        assertFalse(staging.staged())
        assertFalse(File(dataDir, ".handover-incoming").exists())
        assertEquals(
            RatspeakProfileStaging.Due(profile.keys.toList() + ".ratspeak/ratspeak.db-shm", counts),
            staging.dueRelease(),
        )
        File(dataDir, ".handover-received").writeText("{}")
        staging.released()
        assertNull(staging.dueRelease())
        assertFalse(File(dataDir, ".handover-received").exists())
    }

    @Test
    fun theEmptyFoldersMarkersAndStoresStandForAreBackAfterTheSeal() {
        val used = "0123456789abcdef0123456789abcdef"
        val listed = "abcdef0123456789abcdef0123456789"
        val lost = "fedcba9876543210fedcba9876543210"
        val pulled = profile + mapOf(
            ".ratspeak/identities/$used.namespace-ready" to "marker",
            ".ratspeak/identities/$used/identity" to "key",
            ".ratspeak/identities/$used/propagation.v2/FORMAT" to "format",
            ".ratspeak/identities/$listed.namespace-ready" to "marker",
            ".ratspeak/identities/$lost.namespace-ready" to "marker",
            ".ratspeak/identities/not-a-hash.namespace-ready" to "other",
        )
        val staging = RatspeakProfileStaging(dataDir)
        pull(staging, pulled)
        // A streamed listing names an identity's folder even with nothing in it.
        staging.folder(".ratspeak/identities/$listed")
        staging.seal(pulled.keys.toList(), emptyMap(), counts)
        staging.finish(entries) {}
        val identities = File(dataDir, ".ratspeak/identities")
        for (folder in listOf("$used/lxmf", "$used/ratchets", "$used/propagation.v2/objects", "$listed/lxmf", "$listed/ratchets")) {
            assertTrue(folder, File(identities, folder).isDirectory)
        }
        assertFalse("a marker with no folder and no key is left for startup to refuse", File(identities, lost).exists())
        assertFalse(File(identities, "not-a-hash").exists())
        assertEquals(RatspeakProfileStaging.Due(pulled.keys.toList(), counts), staging.dueRelease())
    }

    @Test
    fun aStageBesideIdentitiesWaitsForTheImportAndOnlyThenIsReleased() {
        File(dataDir, ".ratspeak").mkdirs()
        File(dataDir, ".ratspeak/own").writeText("mine")
        val staging = RatspeakProfileStaging(dataDir)
        pull(staging, profile)
        staging.seal(profile.keys.toList(), emptyMap(), counts)
        staging.keepForImport()
        assertTrue("the stage stays for the host's import", staging.staged())
        assertEquals("mine", File(dataDir, ".ratspeak/own").readText())
        assertNull("Ratspeak keeps its copy until every identity is in", staging.dueRelease())
        // The host's import took every identity and removed the stage.
        File(dataDir, ".handover-incoming").deleteRecursively()
        assertEquals(RatspeakProfileStaging.Due(profile.keys.toList(), counts), staging.dueRelease())
    }

    @Test
    fun aRefusedPullLeavesNothingBehind() {
        val staging = RatspeakProfileStaging(dataDir)
        pull(staging, profile)
        staging.discard()
        assertFalse(File(dataDir, ".handover-incoming").exists())
        assertNull(staging.dueRelease())
    }

    @Test
    fun theCopyNeedsItsBytesAndAMarginFree() {
        val margin = RatspeakProfileStaging.SPACE_MARGIN
        assertEquals(0L, RatspeakProfileStaging.shortBy(1_000, 1_000 + margin))
        assertEquals(1L, RatspeakProfileStaging.shortBy(1_000, 999 + margin))
        assertEquals(1_000L + margin, RatspeakProfileStaging.shortBy(1_000, 0))
    }

    @Test
    fun aCrashBeforeTheSealStartsOver() {
        val staging = RatspeakProfileStaging(dataDir)
        pull(staging, mapOf(".ratspeak/partial" to "half"))
        // The service died here: no seal, so the next start pulls again from scratch.
        val restarted = RatspeakProfileStaging(dataDir)
        assertFalse(restarted.staged())
        assertFalse(File(dataDir, ".ratspeak").exists())
        pull(restarted, profile)
        assertFalse(File(dataDir, ".handover-incoming/.ratspeak/partial").exists())
        restarted.seal(profile.keys.toList(), emptyMap(), counts)
        restarted.finish(entries) {}
        assertFalse(File(dataDir, ".ratspeak/partial").exists())
        assertEquals("db", File(dataDir, ".ratspeak/ratspeak.db").readText())
    }

    @Test
    fun aCrashDuringTheMoveFinishesOnTheNextStart() {
        val staging = RatspeakProfileStaging(dataDir)
        pull(staging, profile)
        staging.seal(profile.keys.toList(), mapOf("rpc" to "v"), counts)
        // One entry moved before the crash.
        assertTrue(File(dataDir, ".handover-incoming/.ratspeak").renameTo(File(dataDir, ".ratspeak")))

        val restarted = RatspeakProfileStaging(dataDir)
        assertTrue("the seal outlives the crash", restarted.staged())
        var installs = 0
        restarted.finish(entries) { installs++ }
        assertEquals(1, installs)
        profile.forEach { (path, text) -> assertEquals(text, File(dataDir, path).readText()) }
        assertEquals(RatspeakProfileStaging.Due(profile.keys.toList(), counts), restarted.dueRelease())
    }

    @Test
    fun theStagedCopyReplacesAnyPartialEntryInPlace() {
        val staging = RatspeakProfileStaging(dataDir)
        pull(staging, profile)
        staging.seal(profile.keys.toList(), emptyMap(), counts)
        File(dataDir, ".ratspeak").mkdirs()
        File(dataDir, ".ratspeak/stale").writeText("stale")
        staging.finish(entries) {}
        assertFalse(File(dataDir, ".ratspeak/stale").exists())
        assertEquals("db", File(dataDir, ".ratspeak/ratspeak.db").readText())
    }

    @Test
    fun onlyRelativePathsInsideTheirEntryAreAccepted() {
        assertTrue(RatspeakProfileStaging.safeRelative(".ratspeak/ratspeak.db", ".ratspeak"))
        assertTrue(RatspeakProfileStaging.safeRelative(".ratspeak-namespace-ready", ".ratspeak-namespace-ready"))
        for (path in listOf(
            "/data/user/0/org.ratspeak.android/.ratspeak/x",
            ".ratspeak/../shared_prefs/x.xml",
            ".ratspeak/./x",
            ".ratspeak//x",
            ".ratspeak-other/x",
            "shared_prefs/x.xml",
            ".ratspeak/a\\b",
            ".ratspeak/",
        )) {
            assertFalse(path, RatspeakProfileStaging.safeRelative(path, ".ratspeak"))
        }
    }

    @Test
    fun theWalIsPulledAndItsIndexIsNot() {
        assertTrue(RatspeakProfileStaging.pulls(".ratspeak/ratspeak.db"))
        assertTrue(RatspeakProfileStaging.pulls(".ratspeak/ratspeak.db-wal"))
        assertFalse(RatspeakProfileStaging.pulls(".ratspeak/ratspeak.db-shm"))
    }

    @Test
    fun theOrphanedAnnounceFilesAreSkippedAndTheirReplacementIsNot() {
        val orphaned = ".ratspeak/reticulum/storage/cache/announces"
        assertFalse(RatspeakProfileStaging.pulls(orphaned))
        assertFalse(RatspeakProfileStaging.pulls("$orphaned/${"ab".repeat(32)}"))
        for (kept in listOf(
            ".ratspeak/reticulum/storage/cache/announces.db",
            ".ratspeak/reticulum/storage/destination_table",
            ".ratspeak/identities/${"a".repeat(32)}/reticulum/storage/cache/announces.db",
        )) {
            assertTrue(kept, RatspeakProfileStaging.pulls(kept))
        }
    }

    @Test
    fun aListedFolderArrivesEvenEmpty() {
        val staging = RatspeakProfileStaging(dataDir)
        pull(staging, profile)
        staging.folder(".ratspeak/identities/${"a".repeat(32)}/files")
        staging.seal(profile.keys.toList(), emptyMap(), counts)
        staging.finish(entries) {}
        assertTrue(File(dataDir, ".ratspeak/identities/${"a".repeat(32)}/files").isDirectory)
    }
}
