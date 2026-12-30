package com.spruceid.sprucekit_mobile

import android.content.Context
import android.util.Log
import java.io.ByteArrayOutputStream
import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.EOFException
import java.io.File
import java.io.FileOutputStream
import java.nio.channels.FileChannel
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.nio.file.StandardOpenOption

/**
 * The trusted verifier roots (PEM) that [GetCredentialActivity] uses, stored by
 * `DcApi.setTrustedVerifierRoots`. The system starts that activity without Flutter, so it reads
 * them from here.
 *
 * The file is in [Context.getNoBackupFilesDir], so restoring a backup can't bring back an older
 * list. [write] replaces the file atomically: a reader sees the old list or the new one, never
 * part of one. [read] never throws.
 */
internal class TrustedVerifierRootsStore(private val directory: File) {

    constructor(context: Context) : this(context.noBackupFilesDir)

    private val file: File get() = File(directory, FILE_NAME)

    /**
     * Replaces the stored list with [roots]. An empty list clears it. Throws when it can't write, or
     * when the list is over the limits [read] accepts; the stored list then stays as it was.
     */
    fun write(roots: List<String>) {
        require(roots.size <= MAX_ROOTS) { "too many roots" }
        val bytes = ByteArrayOutputStream().use { buffer ->
            DataOutputStream(buffer).use { out ->
                out.writeInt(MAGIC)
                out.writeInt(roots.size)
                for (root in roots) {
                    val utf8 = root.toByteArray(Charsets.UTF_8)
                    require(utf8.size <= MAX_ROOT_BYTES) { "root too large" }
                    out.writeInt(utf8.size)
                    out.write(utf8)
                }
            }
            buffer.toByteArray()
        }
        synchronized(lock) {
            directory.mkdirs()
            val temp = File.createTempFile(FILE_NAME, ".tmp", directory)
            try {
                FileOutputStream(temp).use { out ->
                    out.write(bytes)
                    out.fd.sync()
                }
                Files.move(
                    temp.toPath(),
                    file.toPath(),
                    StandardCopyOption.ATOMIC_MOVE,
                    StandardCopyOption.REPLACE_EXISTING
                )
                syncDirectory()
            } finally {
                temp.delete()
            }
        }
    }

    /** Makes the rename durable. Not every file system can sync a directory, so it may fail. */
    private fun syncDirectory() {
        try {
            FileChannel.open(directory.toPath(), StandardOpenOption.READ).use { it.force(true) }
        } catch (e: Exception) {
            Log.w(TAG, "Directory sync failed (${e.javaClass.simpleName})")
        }
    }

    /**
     * The stored list. A missing file is an empty list; an unreadable or corrupt one is an empty
     * list and a warning in the log (without the file's content).
     */
    fun read(): List<String> {
        val current = file
        if (!current.exists()) return emptyList()
        return try {
            DataInputStream(current.inputStream().buffered()).use { input ->
                if (input.readInt() != MAGIC) throw CorruptFileException()
                val count = input.readInt()
                if (count < 0 || count > MAX_ROOTS) throw CorruptFileException()
                val roots = List(count) {
                    val size = input.readInt()
                    if (size < 0 || size > MAX_ROOT_BYTES) throw CorruptFileException()
                    val utf8 = ByteArray(size)
                    input.readFully(utf8)
                    String(utf8, Charsets.UTF_8)
                }
                if (input.read() != -1) throw CorruptFileException()
                roots
            }
        } catch (e: Exception) {
            val reason = if (e is EOFException) "truncated" else e.javaClass.simpleName
            Log.w(TAG, "Stored trusted verifier roots can't be read ($reason); using none")
            emptyList()
        }
    }

    private class CorruptFileException : Exception()

    companion object {
        private const val TAG = "TrustedVerifierRoots"
        internal const val FILE_NAME = "sprucekit_trusted_verifier_roots"

        /** "SKVR": marks the file format. */
        private const val MAGIC = 0x534B5652
        private const val MAX_ROOTS = 10_000
        internal const val MAX_ROOT_BYTES = 1 shl 20

        /** Orders writes from all instances in this process. */
        private val lock = Any()
    }
}
