package org.dashfoundation.example.services

import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.identity.ContractBounds
import org.dashfoundation.dashsdk.identity.KeyPurpose
import org.dashfoundation.dashsdk.identity.KeyType
import org.dashfoundation.dashsdk.identity.NewIdentityKey
import org.dashfoundation.dashsdk.identity.NewIdentityKeySet
import org.dashfoundation.dashsdk.identity.SecurityLevel
import org.dashfoundation.example.ui.identity.CreateIdentityFundingSource
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * [NewIdentityKeyStore] and the funding-source DashPay gate. The new
 * identity's slot and keys are Rust's answer ([NewIdentityKeySet], from
 * `IdentityRegistration.provisionNewIdentity` or, for a resume,
 * `IdentityRegistration.newIdentityKeys`): each private key is stored under
 * its public key's hex and zeroed, and each row is registered as it came at
 * the slot Rust gave. Nothing is added or derived here.
 */
class NewIdentityKeyStoreTest {

    private val walletId = ByteArray(32) { 9 }

    /** A stored private key: its storage name, a copy of its bytes, its owner. */
    private class StoredKey(val hex: String, val privateKey: ByteArray, val owner: ByteArray)

    /** Records what it stores, copying each private key before the caller zeroes it. */
    private class RecordingPersister : IdentityKeyPersistence.PrivateKeyPersister {
        val stored = mutableListOf<StoredKey>()
        var failAt: Int? = null

        override suspend fun persist(publicKeyHex: String, privateKey: ByteArray, ownerWalletId: ByteArray) {
            if (stored.size == failAt) throw IllegalStateException("keystore down")
            stored += StoredKey(publicKeyHex, privateKey.copyOf(), ownerWalletId.copyOf())
        }
    }

    /**
     * Rust's provisioning answer at slot 5 before protocol version 16, with
     * the pair asked for: four classical keys, then the classical DashPay
     * ENCRYPTION and DECRYPTION keys bound to `contactRequest`.
     */
    private fun withClassicalPair(): NewIdentityKeySet {
        val contactRequest = ContractBounds.SingleContractDocumentType(ByteArray(32) { 0x2A }, "contactRequest")
        val roles = listOf(
            KeyPurpose.AUTHENTICATION to SecurityLevel.MASTER,
            KeyPurpose.AUTHENTICATION to SecurityLevel.CRITICAL,
            KeyPurpose.AUTHENTICATION to SecurityLevel.HIGH,
            KeyPurpose.TRANSFER to SecurityLevel.CRITICAL,
            KeyPurpose.ENCRYPTION to SecurityLevel.MEDIUM,
            KeyPurpose.DECRYPTION to SecurityLevel.MEDIUM,
        )
        return NewIdentityKeySet(
            identityIndex = 5,
            keys = roles.mapIndexed { keyId, (purpose, level) ->
                NewIdentityKey(
                    keyId = keyId,
                    keyType = KeyType.ECDSA_SECP256K1,
                    purpose = purpose,
                    securityLevel = level,
                    publicKey = ByteArray(33) { (keyId + 2).toByte() },
                    derivationPath = "m/9'/1'/5'/0'/0'/5'/$keyId'",
                    privateKey = ByteArray(32) { (keyId + 1).toByte() },
                    contractBounds = if (keyId >= 4) contactRequest else null,
                )
            },
            fundingMinimumCredits = 434_953_100L,
            takesClassicalDashPayKeys = true,
            includesClassicalDashPayKeys = true,
        )
    }

    /**
     * Rust's answer at slot 5 where the network has the key exchange
     * contract: a composite master, ML_DSA_44, two ML_DSA_65 keys, and the two
     * keys for key exchanges bound to `keyExchange`, with each type's private
     * key size (80 bytes for the composite, 112 for the ML-KEM hybrid, 48 for
     * the ECDSA P-384 key that signs the exchanges).
     */
    private fun keyExchangeKeys(): NewIdentityKeySet {
        val keyExchange = ContractBounds.SingleContractDocumentType(ByteArray(32) { 0x4B }, "keyExchange")
        val roles = listOf(
            Triple(KeyType.ML_DSA_65_ECDSA_P384, KeyPurpose.AUTHENTICATION, SecurityLevel.MASTER),
            Triple(KeyType.ML_DSA_44, KeyPurpose.AUTHENTICATION, SecurityLevel.HIGH),
            Triple(KeyType.ML_DSA_65, KeyPurpose.AUTHENTICATION, SecurityLevel.CRITICAL),
            Triple(KeyType.ML_DSA_65, KeyPurpose.TRANSFER, SecurityLevel.CRITICAL),
            Triple(KeyType.ML_KEM_768_ECDH_P384, KeyPurpose.DECRYPTION, SecurityLevel.MEDIUM),
            Triple(KeyType.ECDSA_P384, KeyPurpose.AUTHENTICATION, SecurityLevel.MEDIUM),
        )
        val privateKeySizes = listOf(80, 32, 32, 32, 112, 48)
        return NewIdentityKeySet(
            identityIndex = 5,
            keys = roles.mapIndexed { keyId, (keyType, purpose, level) ->
                NewIdentityKey(
                    keyId = keyId,
                    keyType = keyType,
                    purpose = purpose,
                    securityLevel = level,
                    publicKey = ByteArray(64) { (keyId + 2).toByte() },
                    derivationPath = "m/9'/1'/5'/0'/${keyType.ffiValue}'/5'/$keyId'",
                    privateKey = ByteArray(privateKeySizes[keyId]) { (keyId + 1).toByte() },
                    contractBounds = if (keyId >= 4) keyExchange else null,
                )
            },
            fundingMinimumCredits = 601_350_070L,
            takesClassicalDashPayKeys = false,
        )
    }

    @Test
    fun `should store and register the six keys of a key exchange network as Rust gave them`() = runTest {
        val keys = keyExchangeKeys()
        val rows = keys.registrationRows()
        val expectedPrivateKeys = keys.keys.map { it.privateKey.copyOf() }
        val persister = RecordingPersister()

        val keySet = NewIdentityKeyStore.store(keys, walletId, persister)

        // The six rows, bounds included, exactly as Rust gave them, at its slot.
        assertEquals(5, keySet.identityIndex)
        assertEquals(rows, keySet.rows)
        assertEquals(listOf(null, null, null, null), keySet.rows.take(4).map { it.contractBounds })
        assertTrue(keySet.rows.drop(4).all { it.contractBounds != null })
        // Every private key is stored whole under its public key's hex: the
        // 80-byte composite key, the 112-byte ML-KEM hybrid key and the
        // 48-byte ECDSA P-384 key included.
        assertEquals(keys.keys.map { it.publicKeyHex }, persister.stored.map { it.hex })
        assertEquals(listOf(80, 32, 32, 32, 112, 48), persister.stored.map { it.privateKey.size })
        persister.stored.forEachIndexed { index, stored ->
            assertArrayEquals(expectedPrivateKeys[index], stored.privateKey)
            assertArrayEquals(walletId, stored.owner)
        }
        // And zeroed once stored.
        assertTrue(keys.keys.all { key -> key.privateKey.all { it == 0.toByte() } })
    }

    @Test
    fun `should store the classical pair Rust provisioned like every other key`() = runTest {
        val keys = withClassicalPair()
        val rows = keys.registrationRows()
        val privateKeys = keys.keys.map { it.privateKey }
        val persister = RecordingPersister()

        val keySet = NewIdentityKeyStore.store(keys, walletId, persister)

        // The pair is Rust's: its rows reach the registration unchanged.
        assertEquals(5, keySet.identityIndex)
        assertEquals(rows, keySet.rows)
        assertEquals(listOf(KeyPurpose.ENCRYPTION, KeyPurpose.DECRYPTION), keySet.rows.drop(4).map { it.purpose })
        assertEquals(6, persister.stored.size)
        for ((index, key) in keys.keys.withIndex()) {
            assertEquals(key.publicKeyHex, persister.stored[index].hex)
            assertArrayEquals(ByteArray(32) { (index + 1).toByte() }, persister.stored[index].privateKey)
        }
        privateKeys.forEach { assertArrayEquals(ByteArray(32), it) }
    }

    @Test
    fun `should zero every private key when a store fails`() = runTest {
        val keys = withClassicalPair()
        val privateKeys = keys.keys.map { it.privateKey }
        // Fail on the 3rd key: keys 0 and 1 stored, 2 refused, 3 to 5 never reached.
        val persister = RecordingPersister().apply { failAt = 2 }

        val failure = runCatching { NewIdentityKeyStore.store(keys, walletId, persister) }

        assertTrue(failure.exceptionOrNull() is IllegalStateException)
        assertEquals(2, persister.stored.size)
        privateKeys.forEach { assertArrayEquals(ByteArray(32), it) }
    }

    @Test
    fun `should refuse an empty answer before anything is stored`() = runTest {
        val persister = RecordingPersister()
        val failure = runCatching {
            NewIdentityKeyStore.store(
                NewIdentityKeySet(
                    identityIndex = 5,
                    keys = emptyList(),
                    fundingMinimumCredits = 0L,
                    takesClassicalDashPayKeys = true,
                ),
                walletId,
                persister,
            )
        }
        assertTrue(failure.exceptionOrNull() is IllegalArgumentException)
        assertTrue(persister.stored.isEmpty())
    }

    @Test
    fun `should give the provisioned slot back when a store fails`() = runTest {
        val keys = withClassicalPair()
        val released = mutableListOf<Int>()
        val persister = RecordingPersister().apply { failAt = 1 }

        val failure = runCatching {
            NewIdentityKeyStore.storeProvisioned(keys, walletId, persister) { released += it }
        }

        // The store's own failure, after the slot went back; every key zeroed.
        assertTrue(failure.exceptionOrNull() is IllegalStateException)
        assertEquals(listOf(5), released)
        assertTrue(keys.keys.all { key -> key.privateKey.all { it == 0.toByte() } })
    }

    @Test
    fun `should keep the provisioned slot when every key is stored`() = runTest {
        val released = mutableListOf<Int>()
        val keySet = NewIdentityKeyStore.storeProvisioned(withClassicalPair(), walletId, RecordingPersister()) {
            released += it
        }
        assertEquals(5, keySet.identityIndex)
        assertTrue(released.isEmpty())
    }

    @Test
    fun `should keep the store's failure when giving the slot back fails too`() = runTest {
        val failure = runCatching {
            NewIdentityKeyStore.storeProvisioned(
                withClassicalPair(),
                walletId,
                RecordingPersister().apply { failAt = 0 },
            ) { throw IllegalArgumentException("wallet gone") }
        }
        assertTrue(failure.exceptionOrNull() is IllegalStateException)
    }

    @Test
    fun `should ask for the DashPay pair on every fresh funding source and never on a resume`() {
        assertTrue(CreateIdentityFundingSource.CoreBalance.includesDashPayKeys)
        assertTrue(CreateIdentityFundingSource.PlatformAddress.includesDashPayKeys)
        assertTrue(CreateIdentityFundingSource.ShieldedBalance.includesDashPayKeys)
        assertFalse(CreateIdentityFundingSource.AssetLockResume.includesDashPayKeys)
    }
}
