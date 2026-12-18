package org.ratspeak.core.client

import java.io.ByteArrayOutputStream
import java.io.IOException
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test

class RatspeakHandoverManifestTest {
    private fun bytes(entries: List<RatspeakHandoverManifest.Entry>): ByteArray =
        ByteArrayOutputStream().also { RatspeakHandoverManifest.write(entries, it) }.toByteArray()

    @Test
    fun aListingFarPastOneBinderReplyComesBackWholeWithItsFolders() {
        val announces = ".ratspeak/reticulum/storage/cache/announces"
        val entries = listOf(
            RatspeakHandoverManifest.Entry(".ratspeak/identities/${"a".repeat(32)}/lxmf", folder = true),
            RatspeakHandoverManifest.Entry(announces, folder = true),
        ) + (0 until 12_000).map { RatspeakHandoverManifest.Entry("$announces/${"%064x".format(it)}", folder = false) }
        val sent = bytes(entries)
        assert(sent.size > 1_040_384) { "more than a Binder reply holds" }
        assertEquals(entries, RatspeakHandoverManifest.read(sent.inputStream()))
    }

    @Test
    fun aListingCutShortOrMalformedIsRefused() {
        val entries = (0 until 3).map { RatspeakHandoverManifest.Entry(".ratspeak/f$it", folder = false) }
        val whole = bytes(entries).toString(Charsets.UTF_8)
        for (broken in listOf(
            whole.substringBefore("end "),
            whole.replace("end 3", "end 4"),
            whole.replace("f .ratspeak/f1", "x .ratspeak/f1"),
        )) {
            assertThrows(IOException::class.java) { RatspeakHandoverManifest.read(broken.byteInputStream()) }
        }
        for (broken in listOf(".ratspeak/a\nf .ratspeak/b", ".ratspeak/a\rf .ratspeak/b")) {
            assertThrows(IOException::class.java) {
                bytes(listOf(RatspeakHandoverManifest.Entry(broken, folder = false)))
            }
        }
    }

    @Test
    fun aListingThatGoesQuietFailsInsteadOfWaitingForever() {
        val entries = (0 until 3).map { RatspeakHandoverManifest.Entry(".ratspeak/f$it", folder = false) }
        val whole = bytes(entries)
        val waits = mutableListOf<Int>()
        val flowing = RatspeakHandoverManifest.QuietInputStream(whole.inputStream(), 60_000) { waits += it; true }
        assertEquals(entries, RatspeakHandoverManifest.read(flowing))
        assertEquals(60_000, waits.first())
        var reads = 0
        val stalls = RatspeakHandoverManifest.QuietInputStream(whole.inputStream(), 60_000) { reads++ == 0 }
        val reader = stalls.bufferedReader()
        reader.read(CharArray(4))
        assertThrows(IOException::class.java) { stalls.read() }
    }
}
