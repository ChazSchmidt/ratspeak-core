package org.ratspeak.android

import java.io.IOException
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Test
import org.ratspeak.core.client.RatspeakHandoverManifest.Entry

class RatspeakProfileHandoverTest {
    private val entries = listOf(".ratspeak", ".ratspeak-namespace-ready")
    private val unused = ".ratspeak/identities/${"a".repeat(32)}"

    @Test
    fun ratspeak201StreamsItsListingWithFoldersAndNeverAsksForOneReply() {
        val streamed = mapOf(
            ".ratspeak" to listOf(Entry("$unused/lxmf", folder = true)) +
                (0 until 6_000).map { Entry(".ratspeak/reticulum/storage/cache/announces/$it", folder = false) },
            ".ratspeak-namespace-ready" to listOf(Entry(".ratspeak-namespace-ready", folder = false)),
        )
        val found = RatspeakProfileHandover.listing(entries, 2, { streamed.getValue(it) }) {
            error("a streaming Ratspeak is never asked for one reply")
        }!!
        assertEquals(6_002, found.size)
        assertEquals(listOf("$unused/lxmf"), found.filter { it.folder }.map { it.path })
    }

    @Test
    fun ratspeak200sOverflowingReplyAsksForRatspeaksUpdate() {
        val found = RatspeakProfileHandover.listing(entries, 1, { error("2.0.0 streams nothing") }) { entry ->
            if (entry == ".ratspeak") null else arrayOf(entry)
        }
        assertNull(found)
        assertEquals(
            RatspeakHost.REASON_UPDATE_MESSENGER,
            RatspeakProfileHandover.Outcome.UpdateMessenger.reason(),
        )
        val small = RatspeakProfileHandover.listing(entries, 1, { error("2.0.0 streams nothing") }) { arrayOf(it) }
        assertEquals(entries.map { Entry(it, folder = false) }, small)
    }

    @Test
    fun aPathOutsideItsEntryRefusesTheListing() {
        assertThrows(IOException::class.java) {
            RatspeakProfileHandover.listing(entries, 2, { listOf(Entry("shared_prefs/x.xml", folder = true)) }) { null }
        }
    }
}
