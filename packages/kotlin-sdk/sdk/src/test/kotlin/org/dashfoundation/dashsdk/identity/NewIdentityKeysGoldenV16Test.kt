package org.dashfoundation.dashsdk.identity

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Cross-language pins for protocol version 16's six new identity keys. Rust
 * writes both fixtures from the wallet's own key set at that version (a fixed
 * test seed, testnet, identity index 0) and checks them byte for byte
 * (`rs-unified-sdk-jni/src/golden_v16.rs`), so a format change on either side
 * fails on both:
 *
 * - `new_identity_keys_v16.bin`: the `IdentityNative.newIdentityKeys` blob
 *   [NewIdentityKeySet.decode] reads;
 * - `registration_pubkeys_v16.bin`: the same keys as the registration rows
 *   [IdentityPubkeyCodec.encode] writes.
 *
 * `registration_pubkeys_v2.bin` stays the set below protocol version 16
 * (`RegistrationKeysTest`). Never edit the fixtures by hand: Rust rewrites
 * them with `UPDATE_GOLDEN_FIXTURES=1` after a deliberate format change.
 */
class NewIdentityKeysGoldenV16Test {

    private fun golden(name: String): ByteArray =
        javaClass.getResourceAsStream("/golden/$name")
            .use { requireNotNull(it) { "golden fixture $name missing" }.readBytes() }

    /** One key's expected role, key sizes and whether it is bound to `keyExchange`. */
    private data class Expected(
        val keyType: KeyType,
        val purpose: KeyPurpose,
        val securityLevel: SecurityLevel,
        val publicKeySize: Int,
        val privateKeySize: Int,
        val boundToKeyExchange: Boolean,
    )

    private val expected = listOf(
        Expected(KeyType.ML_DSA_65_ECDSA_P384, KeyPurpose.AUTHENTICATION, SecurityLevel.MASTER, 2001, 80, false),
        Expected(KeyType.ML_DSA_44, KeyPurpose.AUTHENTICATION, SecurityLevel.HIGH, 1312, 32, false),
        Expected(KeyType.ML_DSA_65, KeyPurpose.AUTHENTICATION, SecurityLevel.CRITICAL, 1952, 32, false),
        Expected(KeyType.ML_DSA_65, KeyPurpose.TRANSFER, SecurityLevel.CRITICAL, 1952, 32, false),
        Expected(KeyType.ML_KEM_768_ECDH_P384, KeyPurpose.DECRYPTION, SecurityLevel.MEDIUM, 1233, 112, true),
        Expected(KeyType.ML_DSA_65_ECDSA_P384, KeyPurpose.AUTHENTICATION, SecurityLevel.HIGH, 2001, 80, true),
    )

    @Test
    fun `should decode Rust's protocol version 16 key set with every role, size and bound`() {
        NewIdentityKeySet.decode(identityIndex = 0, blob = golden("new_identity_keys_v16.bin")).use { keys ->
            // A fixed figure in the fixture, not the pinned funding minimum.
            assertEquals(514_610_140L, keys.fundingMinimumCredits)
            // Rust's answer: this network takes no classical DashPay pair.
            assertFalse(keys.takesClassicalDashPayKeys)
            assertEquals(6, keys.size)
            val keyExchange = ContractBounds.SingleContractDocumentType(
                contractId = KEY_EXCHANGE_CONTRACT_ID,
                documentTypeName = "keyExchange",
            )
            keys.keys.forEachIndexed { index, key ->
                val want = expected[index]
                assertEquals("key $index id", index, key.keyId)
                assertEquals("key $index type", want.keyType, key.keyType)
                assertEquals("key $index purpose", want.purpose, key.purpose)
                assertEquals("key $index level", want.securityLevel, key.securityLevel)
                assertEquals("key $index public key", want.publicKeySize, key.publicKey.size)
                assertEquals("key $index private key", want.privateKeySize, key.privateKey.size)
                assertTrue("key $index private key is not empty", key.privateKey.any { it != 0.toByte() })
                assertTrue("key $index path", key.derivationPath.startsWith("m/"))
                if (want.boundToKeyExchange) {
                    assertEquals("key $index bounds", keyExchange, key.contractBounds)
                } else {
                    assertNull("key $index bounds", key.contractBounds)
                }
            }
            // No secp256k1 ENCRYPTION or DECRYPTION key: the classical pair is gone.
            assertTrue(keys.keys.none { it.keyType == KeyType.ECDSA_SECP256K1 })
        }
    }

    @Test
    fun `should encode the decoded keys as exactly Rust's protocol version 16 registration rows`() {
        val rows = NewIdentityKeySet.decode(0, golden("new_identity_keys_v16.bin")).use { keys ->
            // The rows a create registers: Rust's, unchanged, and no pair added.
            RegistrationKeys.buildRegistrationRows(keys.registrationRows())
        }

        assertArrayEquals(
            "Kotlin's registration rows drifted from Rust's protocol version 16 fixture: the " +
                "Rust parser would misread the registration blob",
            golden("registration_pubkeys_v16.bin"),
            IdentityPubkeyCodec.encode(rows),
        )
    }

    private companion object {
        /**
         * The key exchange system contract's id, `key_exchange_contract::ID_BYTES`. Kept in this
         * test only, to check the bounds Rust wrote into the fixture; the SDK takes the id from
         * Rust's rows and holds no copy of it.
         */
        val KEY_EXCHANGE_CONTRACT_ID: ByteArray = intArrayOf(
            114, 110, 248, 108, 81, 133, 62, 67, 139, 251, 141, 63, 142, 90, 197, 13, 72, 180, 199, 66, 10,
            224, 23, 6, 239, 72, 42, 187, 83, 69, 94, 166,
        ).map { it.toByte() }.toByteArray()
    }
}
