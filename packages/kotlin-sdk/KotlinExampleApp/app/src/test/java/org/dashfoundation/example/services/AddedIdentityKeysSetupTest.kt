package org.dashfoundation.example.services

import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.identity.AddedIdentityKeySet
import org.dashfoundation.dashsdk.identity.ClassicalDashPayKeySet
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
 * [AddedIdentityKeysSetup]: every private key Rust gave is stored and zeroed,
 * then the rows go out as they came, in that order.
 */
class AddedIdentityKeysSetupTest {

    private val walletId = ByteArray(32) { 9 }

    private fun key(
        id: Int,
        type: KeyType,
        purpose: KeyPurpose,
        privateKeySize: Int,
        documentType: String,
    ) = NewIdentityKey(
        keyId = id,
        keyType = type,
        purpose = purpose,
        securityLevel = SecurityLevel.MEDIUM,
        publicKey = ByteArray(64) { id.toByte() },
        derivationPath = "m/9'/1'/5'/0'/${type.ffiValue}'/0'/$id'",
        privateKey = ByteArray(privateKeySize) { id.toByte() },
        contractBounds = ContractBounds.SingleContractDocumentType(ByteArray(32) { 0x4B }, documentType),
    )

    private fun keyExchangeKeys() = KeyExchangeKeySet(
        listOf(
            key(7, KeyType.ML_KEM_768_ECDH_P384, KeyPurpose.DECRYPTION, 112, "keyExchange"),
            key(8, KeyType.ECDSA_P384, KeyPurpose.AUTHENTICATION, 48, "keyExchange"),
        ),
    )

    private fun classicalKeys() = ClassicalDashPayKeySet(
        listOf(
            key(7, KeyType.ECDSA_SECP256K1, KeyPurpose.ENCRYPTION, 32, "contactRequest"),
            key(8, KeyType.ECDSA_SECP256K1, KeyPurpose.DECRYPTION, 32, "contactRequest"),
        ),
    )

    @Test
    fun `should store both private keys before it adds the key exchange rows unchanged`() =
        storesThenAdds(keyExchangeKeys(), privateKeySizes = 112 to 48)

    @Test
    fun `should store both private keys before it adds the classical rows unchanged`() =
        storesThenAdds(classicalKeys(), privateKeySizes = 32 to 32)

    private fun storesThenAdds(keys: AddedIdentityKeySet, privateKeySizes: Pair<Int, Int>) = runTest {
        val rows = keys.identityUpdateRows()
        val steps = mutableListOf<String>()
        var added: List<IdentityPubkey>? = null

        AddedIdentityKeysSetup.add(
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

        val (first, second) = privateKeySizes
        assertEquals(listOf("${"07".repeat(64)} $first 7", "${"08".repeat(64)} $second 8"), steps)
        assertEquals(rows, added)
    }

    /** An update with no keys is refused, so none is sent. */
    @Test
    fun `should send no update when the identity lacks no key`() = runTest {
        AddedIdentityKeysSetup.add(
            keys = KeyExchangeKeySet(emptyList()),
            walletId = walletId,
            persister = { _, _, _ -> error("nothing to store") },
            update = { error("nothing to add") },
        )
    }

    @Test
    fun `should send no update and zero every key when a store fails`() = runTest {
        val keys = classicalKeys()

        val failure = runCatching {
            AddedIdentityKeysSetup.add(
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
