package org.dashfoundation.example.ui.contracts.moderation

import java.io.File
import java.io.IOException
import java.security.MessageDigest

/**
 * The documents this app deleted as a moderator, as they were just before
 * (`ContractDocumentDeletion.documentData`), kept on this device so a moderator
 * can restore one: Platform keeps only the document's hash. Port of
 * `ModeratedDocumentArchive` in `ContractModerationOfferStore.swift`.
 *
 * One file per document in [directory], named by the SHA-256 of its contract,
 * type and document id, and dropped once the document is restored. Only the
 * newest [capacity] files are kept. That bound is storage housekeeping for this
 * app, not a rule about restores, which Platform alone decides.
 */
internal class ModeratedDocumentArchive(private val directory: File, private val capacity: Int = 200) {

    /**
     * Keep [data] for the document these ids name. Returns whether it is now
     * kept; false when it could not be written or did not read back the same,
     * in which case no file is left for it.
     */
    fun save(data: ByteArray, contractId: String, documentTypeName: String, documentId: String): Boolean {
        val file = file(contractId, documentTypeName, documentId)
        val kept = try {
            directory.mkdirs()
            val written = File(directory, "${file.name}.tmp")
            written.writeBytes(data)
            written.renameTo(file) && file.readBytes().contentEquals(data)
        } catch (_: IOException) {
            false
        }
        if (kept) evictOldest(file) else file.delete()
        return kept
    }

    /** The document these ids name as it was kept, null when none is. */
    fun load(contractId: String, documentTypeName: String, documentId: String): ByteArray? = try {
        file(contractId, documentTypeName, documentId).takeIf { it.isFile }?.readBytes()
    } catch (_: IOException) {
        null
    }

    fun contains(contractId: String, documentTypeName: String, documentId: String): Boolean =
        file(contractId, documentTypeName, documentId).isFile

    fun remove(contractId: String, documentTypeName: String, documentId: String) {
        file(contractId, documentTypeName, documentId).delete()
    }

    private fun file(contractId: String, documentTypeName: String, documentId: String): File {
        // NUL cannot appear in a base58 id or a document type name, so the
        // joined string names exactly one triple.
        val name = listOf(contractId, documentTypeName, documentId).joinToString("\u0000")
        val digest = MessageDigest.getInstance("SHA-256").digest(name.toByteArray())
        return File(directory, digest.joinToString("") { "%02x".format(it) } + SUFFIX)
    }

    private fun evictOldest(kept: File) {
        val files = directory.listFiles { file -> file.name.endsWith(SUFFIX) }.orEmpty()
        files.filter { it != kept }
            .sortedWith(compareBy({ it.lastModified() }, { it.name }))
            .take((files.size - capacity).coerceAtLeast(0))
            .forEach { it.delete() }
    }

    companion object {
        private const val SUFFIX = ".document"

        /** The archive the app uses, under [filesDir]. */
        fun inFilesDir(filesDir: File) = ModeratedDocumentArchive(File(filesDir, "ModeratedDocuments"))
    }
}
