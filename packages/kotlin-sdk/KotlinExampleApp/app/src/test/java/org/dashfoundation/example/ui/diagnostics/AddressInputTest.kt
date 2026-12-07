package org.dashfoundation.example.ui.diagnostics

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The address query forms read hex of the storage bytes whatever its length, so a 33-byte
 * post-quantum address reaches Rust, which judges it. A bech32m line goes to Rust through
 * JNI and is covered by the SDK's instrumented `PlatformAddressTextBindingTest`.
 */
class AddressInputTest {

    private val p2pqkhHex = "02" + "33".repeat(32)
    private val p2pkhHex = "00" + "11".repeat(20)

    @Test
    fun shouldReadHexOfAnyLengthAsTheStorageBytes() {
        assertArrayEquals(p2pqkhHex.hex(), addressStorageBytes(p2pqkhHex))
        assertArrayEquals(p2pkhHex.hex(), addressStorageBytes("  ${p2pkhHex.uppercase()} "))
        // Rust, not the form, refuses a length that is no address.
        assertArrayEquals("0011".hex(), addressStorageBytes("0011"))
    }

    @Test
    fun shouldRefuseInputThatIsNeitherBech32mNorHex() {
        assertThrows(IllegalArgumentException::class.java) { addressStorageBytes("00112") }
        assertThrows(IllegalArgumentException::class.java) { addressStorageBytes("xyz") }
    }

    @Test
    fun shouldReadMixedLinesInOrderAndNameTheFirstBadLine() {
        val addresses = addressLinesStorageBytes("$p2pqkhHex\n\n $p2pkhHex \n").getOrThrow()
        assertEquals(2, addresses.size)
        assertArrayEquals(p2pqkhHex.hex(), addresses[0])
        assertArrayEquals(p2pkhHex.hex(), addresses[1])

        val failure = addressLinesStorageBytes("$p2pkhHex\nnope").exceptionOrNull()
        assertTrue(failure?.message.orEmpty(), failure?.message.orEmpty().startsWith("Line 2:"))

        val commaSeparated = addressLinesStorageBytes("$p2pkhHex,$p2pqkhHex", arrayOf("\n", ",")).getOrThrow()
        assertEquals(listOf(21, 33), commaSeparated.map { it.size })
    }

    @Test
    fun shouldNameABadEntryWhereItStandsWithBlankEntriesCounted() {
        val afterBlankLine = addressLinesStorageBytes("$p2pkhHex\n\nxyz").exceptionOrNull()
        assertTrue(afterBlankLine?.message.orEmpty(), afterBlankLine?.message.orEmpty().startsWith("Line 3:"))

        val afterBlankEntry = addressLinesStorageBytes("$p2pkhHex,,xyz", arrayOf("\n", ",")).exceptionOrNull()
        assertTrue(afterBlankEntry?.message.orEmpty(), afterBlankEntry?.message.orEmpty().startsWith("Entry 3:"))
    }

    private fun String.hex(): ByteArray = chunked(2).map { it.toInt(16).toByte() }.toByteArray()
}
