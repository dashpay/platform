package org.dashfoundation.dashsdk.queries

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test

/**
 * The address rows Kotlin writes and the stored-key BLOB it reads, pinned to the bytes the JNI
 * layer reads and writes: `ADDRESS_PUBLIC_KEYS_GOLDEN_HEX` mirrors the constant of the same
 * name in `rs-unified-sdk-jni/src/address_public_keys.rs`, whose test asserts the encoder
 * writes exactly those bytes. Change both together.
 */
class AddressPublicKeysDecodingTest {

    @Test
    fun `should decode a stored key and an address without one in Rust's order`() {
        val entries = decodeAddressPublicKeys(ADDRESS_PUBLIC_KEYS_GOLDEN_HEX.hex())

        assertEquals(
            listOf(
                AddressPublicKeyEntry(
                    ("02" + "11".repeat(32)).hex(),
                    AddressStoredPublicKey(5, "aabbcc".hex()),
                ),
                AddressPublicKeyEntry(("00" + "22".repeat(20)).hex(), null),
            ),
            entries,
        )
    }

    @Test
    fun `should decode an empty answer`() {
        assertEquals(emptyList<AddressPublicKeyEntry>(), decodeAddressPublicKeys("00000000".hex()))
    }

    @Test
    fun `should refuse an unknown flag, a truncated blob and bytes left over`() {
        val bytes = ADDRESS_PUBLIC_KEYS_GOLDEN_HEX.hex()
        // count, address length, address.
        val flagAt = 4 + 4 + 33
        assertThrows(DashSdkError.SerializationError::class.java) {
            decodeAddressPublicKeys(bytes.copyOf().also { it[flagAt] = 2 })
        }
        assertThrows(DashSdkError.SerializationError::class.java) {
            decodeAddressPublicKeys(bytes.copyOf(bytes.size - 1))
        }
        assertThrows(DashSdkError.SerializationError::class.java) {
            decodeAddressPublicKeys(bytes + 0)
        }
    }

    /** A 21-byte and a 33-byte address go whole with their lengths, in the caller's order. */
    @Test
    fun `should frame addresses of any length the way the JNI layer reads them`() {
        val p2pqkh = ("02" + "33".repeat(32)).hex()
        val p2pkh = ("00" + "44".repeat(20)).hex()

        val rows = encodeAddressRows(listOf(p2pqkh, p2pkh))

        assertArrayEquals(("00000002" + "21" + "02" + "33".repeat(32) + "15" + "00" + "44".repeat(20)).hex(), rows)
        assertArrayEquals("00000000".hex(), encodeAddressRows(emptyList()))
    }

    @Test
    fun `should refuse an address its one-byte length cannot carry`() {
        assertThrows(IllegalArgumentException::class.java) {
            encodeAddressRows(listOf(ByteArray(256)))
        }
    }

    private fun String.hex(): ByteArray = chunked(2).map { it.toInt(16).toByte() }.toByteArray()

    private companion object {
        const val ADDRESS_PUBLIC_KEYS_GOLDEN_HEX =
            "0000000200000021021111111111111111111111111111111111111111111111111111111111111111" +
                "010500000003aabbcc00000015002222222222222222222222222222222222222222000000000000"
    }
}
