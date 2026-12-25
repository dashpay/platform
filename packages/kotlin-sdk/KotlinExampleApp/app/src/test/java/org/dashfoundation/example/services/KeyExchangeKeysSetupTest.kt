package org.dashfoundation.example.services

import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.identity.ContractBounds
import org.dashfoundation.dashsdk.identity.IdentityPubkey
import org.dashfoundation.dashsdk.identity.KeyExchangeKeySet
import org.dashfoundation.dashsdk.identity.KeyPurpose
import org.dashfoundation.dashsdk.identity.KeyType
import org.dashfoundation.dashsdk.identity.NewIdentityKey
import org.dashfoundation.dashsdk.identity.SecurityLevel
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * [KeyExchangeKeysSetup]: every private key Rust gave is stored and zeroed,
 * then the rows go out as they came, in that order.
 */
class KeyExchangeKeysSetupTest {

    private val walletId = ByteArray(32) { 9 }

    private fun missingKeys(): KeyExchangeKeySet {
        val bounds = ContractBounds.SingleContractDocumentType(ByteArray(32) { 0x4B }, "keyExchange")
        fun key(id: Int, type: KeyType, purpose: KeyPurpose, privateKeySize: Int) = NewIdentityKey(
            keyId = id,
            keyType = type,
            purpose = purpose,
            securityLevel = SecurityLevel.MEDIUM,
            publicKey = ByteArray(64) { id.toByte() },
            derivationPath = "m/9'/1'/5'/0'/${type.ffiValue}'/0'/$id'",
            privateKey = ByteArray(privateKeySize) { id.toByte() },
            contractBounds = bounds,
        )
        return KeyExchangeKeySet(
            listOf(
                key(7, KeyType.ML_KEM_768_ECDH_P384, KeyPurpose.DECRYPTION, 112),
                key(8, KeyType.ECDSA_P384, KeyPurpose.AUTHENTICATION, 48),
            ),
        )
    }

    @Test
    fun `should store both private keys before it adds the rows unchanged`() = runTest {
        val keys = missingKeys()
        val rows = keys.identityUpdateRows()
        val steps = mutableListOf<String>()
        var added: List<IdentityPubkey>? = null

        KeyExchangeKeysSetup.add(
            keys = keys,
            walletId = walletId,
            persister = { hex, privateKey, owner ->
                assertArrayEquals(walletId, owner)
                steps += "$hex ${privateKey.size} ${privateKey[0]}"
            },
            update = {
                assertTrue("zeroed before the update", keys.keys.all { key -> key.privateKey.all { it == 0.toByte() } })
                added = it
            },
        )

        assertEquals(listOf("${"07".repeat(64)} 112 7", "${"08".repeat(64)} 48 8"), steps)
        assertEquals(rows, added)
    }

    /** An update with no keys is refused, so none is sent. */
    @Test
    fun `should send no update when the identity lacks no key`() = runTest {
        KeyExchangeKeysSetup.add(
            keys = KeyExchangeKeySet(emptyList()),
            walletId = walletId,
            persister = { _, _, _ -> error("nothing to store") },
            update = { error("nothing to add") },
        )
    }

    @Test
    fun `should send no update and zero every key when a store fails`() = runTest {
        val keys = missingKeys()

        val failure = runCatching {
            KeyExchangeKeysSetup.add(
                keys = keys,
                walletId = walletId,
                persister = { _, _, _ -> throw IllegalStateException("keystore down") },
                update = { error("a key is not stored") },
            )
        }

        assertEquals("keystore down", failure.exceptionOrNull()?.message)
        keys.keys.forEach { assertArrayEquals(ByteArray(it.privateKey.size), it.privateKey) }
    }
}
