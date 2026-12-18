package org.dashfoundation.dashsdk.queries

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.identity.KeyPurpose
import org.dashfoundation.dashsdk.identity.KeyType
import org.dashfoundation.dashsdk.identity.SecurityLevel
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Decodes the BLOB `rs-unified-sdk-jni/src/identity_public_keys.rs` writes into
 * [FetchedIdentityPublicKeys]. The Kotlin side of `FetchedIdentityPublicKeysTests.swift`.
 */
class FetchedIdentityPublicKeysDecodingTest {

    /**
     * Mirrors `FETCHED_KEYS_GOLDEN_HEX` in `identity_public_keys.rs`: a found identity at block
     * time 1_700_000_000_000 with key 0 (AUTHENTICATION / MASTER / ECDSA_SECP256K1, `aabbcc`, no
     * limits) and key 7 (AUTHENTICATION / HIGH / ECDSA_HASH160, read-only, disabled at 5, budget
     * 1000, expiring at 1_699_999_999_999 and expired at the proof's time, `ddee`). Change both
     * together.
     */
    private val goldenHex = "01" + "0000018bcfe56800" + "00000002" +
        "00000000" + "00" + "00" + "00" + "00" +
        "00" + "0000000000000000" + "00" + "0000000000000000" + "00" + "0000000000000000" +
        "00" + "00000003" + "aabbcc" +
        "00000007" + "00" + "02" + "02" + "01" +
        "01" + "0000000000000005" + "01" + "00000000000003e8" + "01" + "0000018bcfe567ff" +
        "01" + "00000002" + "ddee"

    private fun bytes(hex: String): ByteArray =
        ByteArray(hex.length / 2) { hex.substring(it * 2, it * 2 + 2).toInt(16).toByte() }

    /** The golden BLOB with [hex] put in place of the bytes at [offset] (in bytes). */
    private fun goldenWith(offset: Int, hex: String): ByteArray =
        bytes(goldenHex.substring(0, offset * 2) + hex + goldenHex.substring(offset * 2 + hex.length))

    @Test
    fun shouldDecodeAFoundIdentityWithItsKeysAndBlockTime() {
        val answer = decodeFetchedIdentityPublicKeys(bytes(goldenHex))
        assertEquals(1_700_000_000_000L, answer.blockTimeMs)
        val keys = answer.keys!!
        assertEquals(2, keys.size)

        assertEquals(
            IdentityPublicKeyInfo(
                keyId = 0,
                purpose = KeyPurpose.AUTHENTICATION,
                securityLevel = SecurityLevel.MASTER,
                keyType = KeyType.ECDSA_SECP256K1,
                readOnly = false,
                disabledAt = null,
                data = bytes("aabbcc"),
                totalBudget = null,
                expiresAt = null,
            ),
            keys[0].key,
        )
        assertFalse(keys[0].expiredAtProofTime)

        val limited = keys[1]
        assertEquals(7, limited.key.keyId)
        assertEquals(SecurityLevel.HIGH, limited.key.securityLevel)
        assertEquals(KeyType.ECDSA_HASH160, limited.key.keyType)
        assertTrue(limited.key.readOnly)
        assertEquals(5L, limited.key.disabledAt)
        assertEquals(1_000L, limited.key.totalBudget)
        assertEquals(1_699_999_999_999L, limited.key.expiresAt)
        assertTrue(limited.key.data.contentEquals(bytes("ddee")))
        assertTrue(limited.expiredAtProofTime)
    }

    /** Key 7 starts at byte 56; its totalBudget value is at byte 74 and its expiresAt value at 83. */
    @Test
    fun shouldKeepAKeyIdPastIntAndLimitsPastLongAsTheirBitPatterns() {
        val blob = bytes(
            goldenHex.substring(0, 56 * 2) + "80000000" +
                goldenHex.substring(60 * 2, 74 * 2) + "ffffffffffffffff" +
                goldenHex.substring(82 * 2, 83 * 2) + "8000000000000000" +
                goldenHex.substring(91 * 2),
        )
        val key = decodeFetchedIdentityPublicKeys(blob).keys!![1].key
        assertEquals(Int.MIN_VALUE, key.keyId)
        assertEquals(2_147_483_648u, key.keyId.toUInt())
        assertEquals(ULong.MAX_VALUE, key.totalBudget!!.toULong())
        assertEquals(9_223_372_036_854_775_808uL, key.expiresAt!!.toULong())
        assertEquals(5L, key.disabledAt)
    }

    @Test
    fun shouldDecodeAnAbsentIdentityAsNullKeysWithItsBlockTime() {
        val answer = decodeFetchedIdentityPublicKeys(bytes("00" + "0000018bcfe56800" + "00000000"))
        assertNull(answer.keys)
        assertEquals(1_700_000_000_000L, answer.blockTimeMs)
    }

    @Test
    fun shouldRefuseAFoundIdentityWithoutKeys() {
        assertThrows(DashSdkError.SerializationError::class.java) {
            decodeFetchedIdentityPublicKeys(bytes("01" + "0000018bcfe56800" + "00000000"))
        }
    }

    @Test
    fun shouldRefuseKeysForAnIdentityThatWasNotFound() {
        assertThrows(DashSdkError.SerializationError::class.java) {
            decodeFetchedIdentityPublicKeys(goldenWith(0, "00"))
        }
    }

    @Test
    fun shouldRefuseAKeyWithAnUnknownPurposeLevelOrTypeNamingItsIndex() {
        // Key 0's purpose, security level and key type sit at bytes 17, 18 and 19.
        for ((offset, field) in listOf(17 to "purpose", 18 to "security level", 19 to "key type")) {
            val error = assertThrows(DashSdkError.SerializationError::class.java) {
                decodeFetchedIdentityPublicKeys(goldenWith(offset, "ff"))
            }
            assertTrue(error.message, error.message!!.contains("key 0: unknown $field 255"))
        }
    }

    @Test
    fun shouldRefuseABooleanThatIsNeitherZeroNorOne() {
        assertThrows(DashSdkError.SerializationError::class.java) {
            decodeFetchedIdentityPublicKeys(goldenWith(0, "02"))
        }
        // Key 0's readOnly flag.
        assertThrows(DashSdkError.SerializationError::class.java) {
            decodeFetchedIdentityPublicKeys(goldenWith(20, "02"))
        }
    }

    @Test
    fun shouldRefuseATruncatedOrOverlongBlob() {
        val golden = bytes(goldenHex)
        for (length in listOf(0, 1, 9, 13, golden.size - 1)) {
            assertThrows("length $length", DashSdkError.SerializationError::class.java) {
                decodeFetchedIdentityPublicKeys(golden.copyOf(length))
            }
        }
        assertThrows(DashSdkError.SerializationError::class.java) {
            decodeFetchedIdentityPublicKeys(golden + byteArrayOf(0))
        }
    }

    @Test
    fun shouldRefuseABlockTimePastALong() {
        assertThrows(DashSdkError.SerializationError::class.java) {
            decodeFetchedIdentityPublicKeys(bytes("00" + "ffffffffffffffff" + "00000000"))
        }
    }

    @Test
    fun shouldCopyKeyDataInAndOut() {
        val data = bytes("0102")
        val info = IdentityPublicKeyInfo(
            1, KeyPurpose.AUTHENTICATION, SecurityLevel.HIGH, KeyType.ECDSA_SECP256K1,
            false, null, data, null, null,
        )
        data[0] = 9
        info.data[1] = 9
        assertTrue(info.data.contentEquals(bytes("0102")))
    }
}
