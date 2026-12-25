package org.dashfoundation.dashsdk.wallet

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertThrows
import org.junit.Test
import java.nio.ByteBuffer

/**
 * Pins the host side of the typed Platform-address destinations: the bytes
 * cross the wire whole, with their length, whatever their type. Which
 * addresses are well formed and which may be credited is Rust's to decide,
 * so a destination of any bytes is marshalled here; only what the one-byte
 * length cannot carry is refused.
 */
class PlatformAddressDestinationTest {

    /** P2PKH storage form: type byte 0x00 and a 20-byte hash. */
    private val p2pkh = byteArrayOf(0x00) + ByteArray(20) { 0x11 }

    /** P2PQKH storage form: type byte 0x02 and a 32-byte hash. */
    private val p2pqkh = byteArrayOf(0x02) + ByteArray(32) { 0x33 }

    private data class CreditRow(val address: ByteArray, val credits: Long)

    private fun decodeCredits(blob: ByteArray): List<CreditRow> {
        val buffer = ByteBuffer.wrap(blob)
        val rows = List(buffer.int) {
            val address = ByteArray(buffer.get().toInt() and 0xFF).also { buffer.get(it) }
            CreditRow(address, buffer.long)
        }
        assertEquals("trailing bytes after the last row", 0, buffer.remaining())
        return rows
    }

    private data class FundingRow(val address: ByteArray, val hasCredits: Boolean, val credits: Long)

    private fun decodeFundings(blob: ByteArray): List<FundingRow> {
        val buffer = ByteBuffer.wrap(blob)
        val rows = List(buffer.int) {
            val address = ByteArray(buffer.get().toInt() and 0xFF).also { buffer.get(it) }
            FundingRow(address, buffer.get().toInt() != 0, buffer.long)
        }
        assertEquals("trailing bytes after the last row", 0, buffer.remaining())
        return rows
    }

    @Test
    fun shouldEncodeA21AndA33ByteDestinationWholeInCallerOrder() {
        val rows = decodeCredits(
            encodeDestinationCredits(
                listOf(
                    PlatformAddressDestinationCredit(PlatformAddressDestination(p2pqkh), 700),
                    PlatformAddressDestinationCredit(PlatformAddressDestination(p2pkh), 500),
                ),
            ),
        )

        assertEquals(2, rows.size)
        assertArrayEquals(p2pqkh, rows[0].address)
        assertEquals(700L, rows[0].credits)
        assertArrayEquals(p2pkh, rows[1].address)
        assertEquals(500L, rows[1].credits)
    }

    @Test
    fun shouldEncodeTheRemainderByItsFlagAlone() {
        val rows = decodeFundings(
            encodeDestinationFundings(
                listOf(
                    PlatformAddressDestinationFunding(PlatformAddressDestination(p2pkh), 500),
                    PlatformAddressDestinationFunding(PlatformAddressDestination(p2pqkh), null),
                ),
            ),
        )

        assertEquals(listOf(true, false), rows.map { it.hasCredits })
        assertEquals(listOf(500L, 0L), rows.map { it.credits })
        assertArrayEquals(p2pqkh, rows[1].address)
    }

    /**
     * The recipients a lock recorded come back in the rows a funding sends:
     * each address whole, 21 or 33 bytes, with its credits, and the remainder
     * as no credits.
     */
    @Test
    fun shouldReadBackFundingRowsOfBothAddressLengths() {
        val fundings = listOf(
            PlatformAddressDestinationFunding(PlatformAddressDestination(p2pkh), 500),
            PlatformAddressDestinationFunding(PlatformAddressDestination(p2pqkh), 7),
            PlatformAddressDestinationFunding(PlatformAddressDestination(p2pqkh), null),
        )
        assertEquals(fundings, decodeDestinationFundings(encodeDestinationFundings(fundings)))
        assertEquals(
            emptyList<PlatformAddressDestinationFunding>(),
            decodeDestinationFundings(encodeDestinationFundings(emptyList())),
        )
    }

    @Test
    fun shouldNotReadACutOrPaddedBlobAsFewerRecipients() {
        val blob = encodeDestinationFundings(
            listOf(
                PlatformAddressDestinationFunding(PlatformAddressDestination(p2pkh), 500),
                PlatformAddressDestinationFunding(PlatformAddressDestination(p2pqkh), null),
            ),
        )
        for (size in 0 until blob.size) {
            assertThrows("cut at $size", IllegalArgumentException::class.java) {
                decodeDestinationFundings(blob.copyOf(size))
            }
        }
        assertThrows(IllegalArgumentException::class.java) { decodeDestinationFundings(blob + 0) }
        // A count far past the rows fails at the first missing one.
        assertThrows(IllegalArgumentException::class.java) {
            decodeDestinationFundings(byteArrayOf(-1, -1, -1, -1) + blob.copyOfRange(4, blob.size))
        }
    }

    @Test
    fun shouldMarshalBytesItDoesNotUnderstand() {
        // A type byte 0x02 with a 20-byte hash is no address, and an unknown
        // type byte is none either: Rust refuses both. Kotlin passes them on.
        for (bytes in listOf(byteArrayOf(0x02) + ByteArray(20), ByteArray(33) { 0x04 }, ByteArray(0))) {
            val rows = decodeCredits(
                encodeDestinationCredits(
                    listOf(PlatformAddressDestinationCredit(PlatformAddressDestination(bytes), 1)),
                ),
            )
            assertArrayEquals(bytes, rows.single().address)
        }
    }

    @Test
    fun shouldNotConstructADestinationItsLengthByteCannotCarry() {
        PlatformAddressDestination(ByteArray(255))
        assertThrows(IllegalArgumentException::class.java) {
            PlatformAddressDestination(ByteArray(256))
        }
    }

    @Test
    fun shouldKeepItsOwnCopyOfTheBytes() {
        val bytes = p2pqkh.copyOf()
        val destination = PlatformAddressDestination(bytes)
        bytes[1] = 0x7F
        destination.storageBytes[2] = 0x7F
        assertArrayEquals(p2pqkh, destination.storageBytes)
        assertEquals(PlatformAddressDestination(p2pqkh), destination)
        assertNotEquals(PlatformAddressDestination(p2pkh), destination)
    }

    @Test
    fun shouldNotPrintTheAddressOrTheAmount() {
        val destination = PlatformAddressDestination(p2pqkh)
        assertEquals("PlatformAddressDestination(33 bytes)", destination.toString())
        assertEquals(
            "PlatformAddressDestinationCredit",
            PlatformAddressDestinationCredit(destination, 700).toString(),
        )
        assertEquals(
            "PlatformAddressDestinationFunding",
            PlatformAddressDestinationFunding(destination, null).toString(),
        )
    }
}
