package org.ratspeak.core.client

import java.io.File
import java.nio.file.Files
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class RatspeakCoreTest {
    private val core = "a".repeat(64)
    private val messenger = "b".repeat(64)
    private val stranger = "c".repeat(64)

    @Test
    fun aSignerIsTrustedByAPinnedDigestOrThisAppsOwnKeyAndNothingElse() {
        val pinned = setOf(core, messenger)
        // Play gave the two apps different keys: each trusts the other's pin.
        assertTrue(RatspeakCore.trusted(listOf(messenger), own = listOf(core), pinned = pinned))
        assertTrue(RatspeakCore.trusted(listOf(core), own = listOf(messenger), pinned = pinned))
        // A test build signed with one key trusts that key.
        assertTrue(RatspeakCore.trusted(listOf(stranger), own = listOf(stranger), pinned = emptySet()))
        // A rotated key's history counts; any certificate in it must be ours.
        assertTrue(RatspeakCore.trusted(listOf(stranger, messenger), own = listOf(core), pinned = pinned))
        assertFalse(RatspeakCore.trusted(listOf(stranger), own = listOf(core), pinned = pinned))
        assertFalse(RatspeakCore.trusted(emptyList(), own = listOf(core), pinned = pinned))
    }

    @Test
    fun pinsAreLowercaseSha256DigestsAndPlaceholdersAreDropped() {
        val colons = "AB:".repeat(31) + "AB"
        assertEquals(
            setOf("ab".repeat(32), core),
            RatspeakCore.pins("$colons, $core,OWNER-INPUT-play-app-signing, ${"d".repeat(63)},,${"g".repeat(64)}"),
        )
        assertEquals(emptySet<String>(), RatspeakCore.pins(""))
    }

    @Test
    fun aNoSpaceFailureCarriesTheBytesToFree() {
        assertEquals("no_space:1400000000", RatspeakCore.noSpace(1_400_000_000))
        assertEquals("no_space", RatspeakCore.failureReason("no_space:1400000000"))
        assertEquals(1_400_000_000L, RatspeakCore.failureShortBy("no_space:1400000000"))
        assertEquals(null, RatspeakCore.failureShortBy("no_space"))
        assertEquals(null, RatspeakCore.failureShortBy("storage:12"))
        assertEquals("adoption_failed", RatspeakCore.failureReason("adoption_failed"))
        assertEquals(null, RatspeakCore.failureReason(null))
    }

    @Test
    fun aStopOrAFailureOutlivesTheBindingAndNothingElseDoes() {
        assertEquals(RatspeakCore.STOPPED, RatspeakCore.stateAfterDisconnect(RatspeakCore.STOPPED))
        assertEquals(RatspeakCore.FAILED, RatspeakCore.stateAfterDisconnect(RatspeakCore.FAILED))
        for (state in listOf(RatspeakCore.SERVING, RatspeakCore.STARTING, RatspeakCore.UNKNOWN)) {
            assertEquals(RatspeakCore.UNKNOWN, RatspeakCore.stateAfterDisconnect(state))
        }
    }

    @Test
    fun theOfflineHostHandsOutConnectionsOnlyWhileBoundAndTheFullHostDoesNotServe() {
        assertTrue(RatspeakCore.offlineFirst(RatspeakCore.STOPPED, offlineBound = true))
        assertTrue(RatspeakCore.offlineFirst(RatspeakCore.UNKNOWN, offlineBound = true))
        assertTrue(RatspeakCore.offlineFirst(RatspeakCore.STARTING, offlineBound = true))
        // Turn on: once the full host serves, connections come through the main binder.
        assertFalse(RatspeakCore.offlineFirst(RatspeakCore.SERVING, offlineBound = true))
        assertFalse(RatspeakCore.offlineFirst(RatspeakCore.STOPPED, offlineBound = false))
    }

    @Test
    fun startAtBootIsOnUntilTurnedOffAndHoldsEitherWay() {
        val dir = Files.createTempDirectory("boot").toFile()
        try {
            assertTrue(RatspeakCore.startAtBoot(dir))
            assertFalse(RatspeakCore.setStartAtBoot(dir, false))
            assertFalse("a second process reads it from the file", RatspeakCore.startAtBoot(dir))
            assertFalse(RatspeakCore.setStartAtBoot(dir, false))
            assertTrue(RatspeakCore.setStartAtBoot(dir, true))
            assertTrue(RatspeakCore.startAtBoot(dir))
            assertTrue(RatspeakCore.setStartAtBoot(dir, true))
        } finally {
            dir.deleteRecursively()
        }
        // A folder it cannot write answers what holds, never the request.
        assertTrue(RatspeakCore.setStartAtBoot(File(dir, "gone"), false))
    }

    @Test
    fun theStopMarkerLivesInTheGivenFolder() {
        val dir = Files.createTempDirectory("stop").toFile()
        try {
            assertFalse(RatspeakCore.stopMarker(dir).exists())
            assertTrue(RatspeakCore.stopMarker(dir).createNewFile())
            assertEquals(dir, RatspeakCore.stopMarker(dir).parentFile)
        } finally {
            dir.deleteRecursively()
        }
    }
}
