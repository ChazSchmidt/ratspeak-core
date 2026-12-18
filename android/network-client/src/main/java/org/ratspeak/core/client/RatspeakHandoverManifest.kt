package org.ratspeak.core.client

import android.os.ParcelFileDescriptor
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import kotlin.concurrent.thread

/**
 * The hand-over's listing from version 2: every folder and regular file under
 * a profile entry, so empty folders come across too. One UTF-8 line each,
 * `d <path>` or `f <path>`, then `end <count>`; a listing without its end
 * line was cut short.
 */
object RatspeakHandoverManifest {
    const val VERSION = 2

    data class Entry(val path: String, val folder: Boolean)

    fun write(entries: List<Entry>, output: OutputStream) {
        val writer = output.bufferedWriter(Charsets.UTF_8)
        for (entry in entries) {
            if ('\n' in entry.path) throw IOException("a listed path holds a line break")
            writer.write(if (entry.folder) "d " else "f ")
            writer.write(entry.path)
            writer.write("\n")
        }
        writer.write("end ${entries.size}\n")
        writer.flush()
    }

    fun read(input: InputStream): List<Entry> {
        val entries = mutableListOf<Entry>()
        val reader = input.bufferedReader(Charsets.UTF_8)
        while (true) {
            val line = reader.readLine() ?: throw IOException("the listing was cut short")
            when {
                line.startsWith("d ") -> entries += Entry(line.substring(2), folder = true)
                line.startsWith("f ") -> entries += Entry(line.substring(2), folder = false)
                line == "end ${entries.size}" -> return entries
                else -> throw IOException("the listing is malformed")
            }
        }
    }

    /** Ratspeak's side: the read end of a pipe [write] fills from a thread of its own. */
    fun serve(entries: List<Entry>): ParcelFileDescriptor {
        val (read, write) = ParcelFileDescriptor.createPipe()
        thread(name = "handover-manifest") {
            try {
                ParcelFileDescriptor.AutoCloseOutputStream(write).use { write(entries, it) }
            } catch (_: Exception) {
                // Core stopped reading; without the end line it refuses the listing.
            }
        }
        return read
    }
}
