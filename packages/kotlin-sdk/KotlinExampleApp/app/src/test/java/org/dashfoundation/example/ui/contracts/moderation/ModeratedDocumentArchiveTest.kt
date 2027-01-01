package org.dashfoundation.example.ui.contracts.moderation

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.File

/** The documents kept for a restore. */
class ModeratedDocumentArchiveTest {

    @get:Rule
    val folder = TemporaryFolder()

    private fun archive(capacity: Int = 200) =
        ModeratedDocumentArchive(File(folder.root, "ModeratedDocuments"), capacity)

    @Test
    fun `should keep a document until it is restored`() {
        assertTrue(archive().save(byteArrayOf(1, 2), "c", "post", "d"))
        // Another instance, as after a relaunch.
        assertTrue(archive().contains("c", "post", "d"))
        assertArrayEquals(byteArrayOf(1, 2), archive().load("c", "post", "d"))
        assertNull("another type's document of that id", archive().load("c", "note", "d"))

        archive().remove("c", "post", "d")
        assertFalse(archive().contains("c", "post", "d"))
    }

    @Test
    fun `should say that a document was not kept when it cannot be written`() {
        File(folder.root, "ModeratedDocuments").writeText("a file where the folder should be")
        assertFalse(archive().save(byteArrayOf(1), "c", "post", "d"))
        assertFalse(archive().contains("c", "post", "d"))
    }

    @Test
    fun `should drop the oldest documents past its capacity, never the one just saved`() {
        val archive = archive(capacity = 2)
        for (id in listOf("first", "second")) assertTrue(archive.save(byteArrayOf(1), "c", "post", id))
        File(folder.root, "ModeratedDocuments").listFiles()!!.forEach { it.setLastModified(4_000_000_000_000) }
        assertTrue(archive.save(byteArrayOf(2), "c", "post", "third"))
        assertTrue(archive.contains("c", "post", "third"))
        assertTrue(listOf("first", "second").count { archive.contains("c", "post", it) } == 1)
    }
}
