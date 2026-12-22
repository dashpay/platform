package org.dashfoundation.example.services

import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.identity.ContractBounds
import org.dashfoundation.dashsdk.identity.KeyPurpose
import org.dashfoundation.dashsdk.identity.KeyType
import org.dashfoundation.dashsdk.identity.NewIdentityKey
import org.dashfoundation.dashsdk.identity.NewIdentityKeySet
import org.dashfoundation.dashsdk.identity.RegistrationKeys
import org.dashfoundation.dashsdk.identity.SecurityLevel
import org.dashfoundation.example.ui.identity.CreateIdentityFundingSource
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Lifecycle + placement coverage for [DashpayKeyProvisioning] and the
 * funding-source DashPay-provisioning gate. The new identity's own keys are
 * Rust's answer ([NewIdentityKeySet]): each private key is stored under its
 * public key's hex and zeroed, each row is registered as it came, and the
 * DashPay pair is derived and placed at the key ids after them.
 */
class DashpayKeyProvisioningTest {

    private val walletId = ByteArray(32) { 9 }

    /** Rust's post-quantum answer for identity 5: [count] ML_DSA_65 keys. */
    private fun postQuantumKeys(count: Int = 4): NewIdentityKeySet = NewIdentityKeySet(
        identityIndex = 5,
        keys = (0 until count).map { keyId ->
            NewIdentityKey(
                keyId = keyId,
                keyType = KeyType.ML_DSA_65,
                // Arbitrary roles: whatever Rust gives is registered as it is.
                purpose = if (keyId == 3) KeyPurpose.TRANSFER else KeyPurpose.AUTHENTICATION,
                securityLevel = SecurityLevel.entries[keyId % SecurityLevel.entries.size],
                publicKey = ByteArray(1952) { (keyId + 2).toByte() },
                derivationPath = "m/9'/1'/5'/0'/5'/5'/$keyId'",
                privateKey = ByteArray(32) { (keyId + 1).toByte() },
            )
        },
        fundingMinimumCredits = 366_788_001L,
        takesClassicalDashPayKeys = true,
    )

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

    /** Derives a recognisable secp256k1 key at each slot and records the slots asked for. */
    private class RecordingDeriver : IdentityKeyAdditionFlow.SlotKeyDeriver {
        val asked = mutableListOf<Triple<Int, Int, KeyType>>()
        val handedOut = mutableListOf<ByteArray>()

        override suspend fun derive(identityIndex: Int, keyId: Int, keyType: KeyType): IdentityKeyAdditionFlow.DerivedKey {
            asked += Triple(identityIndex, keyId, keyType)
            val privateKey = ByteArray(32) { (keyId + 0x60).toByte() }
            handedOut += privateKey
            return IdentityKeyAdditionFlow.DerivedKey(
                publicKeyData = ByteArray(33) { (keyId + 0x20).toByte() },
                privateKey = privateKey,
            )
        }
    }

    private fun hex(bytes: ByteArray) = bytes.joinToString("") { "%02x".format(it) }

    /**
     * Rust's answer for identity 5 where the network has the key exchange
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
    fun `stores and registers the six keys of a key exchange network as Rust gave them`() = runTest {
        val keys = keyExchangeKeys()
        val ownRows = keys.registrationRows()
        val expectedPrivateKeys = keys.keys.map { it.privateKey.copyOf() }
        val persister = RecordingPersister()
        val deriver = RecordingDeriver()

        // The flow wants the pair (a fresh-funding create, an invitation
        // claim), but Rust says this network takes none: none is added.
        val keySet = DashpayKeyProvisioning.provision(
            keys = keys,
            includeDashPayKeys = true,
            walletId = walletId,
            persister = persister,
            dashPayKeyDeriver = deriver,
        )

        // The six rows, bounds included, exactly as Rust gave them; no pair.
        assertEquals(ownRows, keySet.rows)
        assertEquals(listOf(null, null, null, null), keySet.rows.take(4).map { it.contractBounds })
        assertTrue(keySet.rows.drop(4).all { it.contractBounds != null })
        assertTrue(deriver.asked.isEmpty())
        // Every private key is stored whole under its public key's hex: the
        // 80-byte composite key, the 112-byte ML-KEM hybrid key and the
        // 48-byte ECDSA P-384 key included.
        assertEquals(keys.keys.map { it.publicKeyHex }, persister.stored.map { it.hex })
        assertEquals(listOf(80, 32, 32, 32, 112, 48), persister.stored.map { it.privateKey.size })
        persister.stored.forEachIndexed { index, stored ->
            assertArrayEquals(expectedPrivateKeys[index], stored.privateKey)
        }
        // And zeroed once stored.
        assertTrue(keys.keys.all { key -> key.privateKey.all { it == 0.toByte() } })
    }

    @Test
    fun `fresh funding stores Rust's keys and places the DashPay pair after them`() = runTest {
        val keys = postQuantumKeys()
        val ownRows = keys.registrationRows()
        val privateKeys = keys.keys.map { it.privateKey }
        val persister = RecordingPersister()
        val deriver = RecordingDeriver()

        val keySet = DashpayKeyProvisioning.provision(
            keys = keys,
            includeDashPayKeys = true,
            walletId = walletId,
            persister = persister,
            dashPayKeyDeriver = deriver,
        )
        val rows = keySet.rows

        assertEquals(5, keySet.identityIndex)
        assertEquals(6, rows.size)
        // Rust's rows are registered as they came: nothing is stamped.
        assertEquals(ownRows, rows.take(4))
        // The pair takes the two key ids after the own keys, derived as
        // secp256k1 keys at those slots of the same identity.
        assertEquals(
            listOf(Triple(5, 4, KeyType.ECDSA_SECP256K1), Triple(5, 5, KeyType.ECDSA_SECP256K1)),
            deriver.asked,
        )
        assertEquals(listOf(4, 5), rows.drop(4).map { it.keyId })
        assertEquals(KeyPurpose.ENCRYPTION, rows[4].purpose)
        assertEquals(KeyPurpose.DECRYPTION, rows[5].purpose)
        for (row in rows.drop(4)) {
            assertEquals(SecurityLevel.MEDIUM, row.securityLevel)
            assertEquals(KeyType.ECDSA_SECP256K1, row.keyType)
            assertFalse(row.readOnly)
            val bounds = row.contractBounds
            assertTrue(bounds is ContractBounds.SingleContractDocumentType)
            bounds as ContractBounds.SingleContractDocumentType
            assertArrayEquals(RegistrationKeys.DASHPAY_CONTRACT_ID, bounds.contractId)
            assertEquals(RegistrationKeys.DASHPAY_CONTACT_REQUEST_DOCUMENT_TYPE, bounds.documentTypeName)
        }
        assertArrayEquals(ByteArray(33) { 0x24 }, rows[4].pubkeyBytes)
        assertArrayEquals(ByteArray(33) { 0x25 }, rows[5].pubkeyBytes)

        // Every key is stored under its public key's hex while its private
        // key is still whole, owned by this wallet, then zeroed.
        assertEquals(6, persister.stored.size)
        for ((index, key) in keys.keys.withIndex()) {
            assertEquals(key.publicKeyHex, persister.stored[index].hex)
            assertArrayEquals(ByteArray(32) { (index + 1).toByte() }, persister.stored[index].privateKey)
            assertArrayEquals(walletId, persister.stored[index].owner)
        }
        assertEquals(hex(rows[4].pubkeyBytes), persister.stored[4].hex)
        assertEquals(hex(rows[5].pubkeyBytes), persister.stored[5].hex)
        assertArrayEquals(ByteArray(32) { 0x64 }, persister.stored[4].privateKey)
        assertArrayEquals(ByteArray(32) { 0x65 }, persister.stored[5].privateKey)
        (privateKeys + deriver.handedOut).forEach { assertArrayEquals(ByteArray(32), it) }
    }

    @Test
    fun `the DashPay pair follows however many keys Rust gave`() = runTest {
        val deriver = RecordingDeriver()
        val rows = DashpayKeyProvisioning.provision(
            keys = postQuantumKeys(count = 5),
            includeDashPayKeys = true,
            walletId = walletId,
            persister = RecordingPersister(),
            dashPayKeyDeriver = deriver,
        ).rows
        assertEquals(listOf(5, 6), deriver.asked.map { it.second })
        assertEquals(listOf(0, 1, 2, 3, 4, 5, 6), rows.map { it.keyId })
    }

    @Test
    fun `resume and reclaim register Rust's keys only`() = runTest {
        val keys = postQuantumKeys()
        val ownRows = keys.registrationRows()
        val deriver = RecordingDeriver()
        val persister = RecordingPersister()
        val keySet = DashpayKeyProvisioning.provision(
            keys = keys,
            includeDashPayKeys = false,
            walletId = walletId,
            persister = persister,
            dashPayKeyDeriver = deriver,
        )
        assertEquals(ownRows, keySet.rows)
        assertTrue(keySet.rows.none { it.contractBounds != null })
        assertTrue(deriver.asked.isEmpty())
        assertEquals(4, persister.stored.size)
    }

    @Test
    fun `a persist failure still zeroes every private key`() = runTest {
        val keys = postQuantumKeys()
        val privateKeys = keys.keys.map { it.privateKey }
        val deriver = RecordingDeriver()
        // Fail on the 3rd key: keys 0 and 1 stored, 2 refused, 3 never reached.
        val persister = RecordingPersister().apply { failAt = 2 }

        val failure = runCatching {
            DashpayKeyProvisioning.provision(keys, true, walletId, persister, deriver)
        }

        assertTrue(failure.exceptionOrNull() is IllegalStateException)
        privateKeys.forEach { assertArrayEquals(ByteArray(32), it) }
        // Nothing past the failure: no DashPay key was derived.
        assertTrue(deriver.asked.isEmpty())
    }

    @Test
    fun `a DashPay store failure zeroes the DashPay private key`() = runTest {
        val deriver = RecordingDeriver()
        // The four own keys are stored, the first DashPay key is refused.
        val persister = RecordingPersister().apply { failAt = 4 }

        val failure = runCatching {
            DashpayKeyProvisioning.provision(postQuantumKeys(), true, walletId, persister, deriver)
        }

        assertTrue(failure.exceptionOrNull() is IllegalStateException)
        assertEquals(1, deriver.handedOut.size)
        assertArrayEquals(ByteArray(32), deriver.handedOut.single())
    }

    @Test
    fun `an empty answer is refused before anything is stored`() = runTest {
        val persister = RecordingPersister()
        val deriver = RecordingDeriver()
        val failure = runCatching {
            DashpayKeyProvisioning.provision(
                NewIdentityKeySet(
                    identityIndex = 5,
                    keys = emptyList(),
                    fundingMinimumCredits = 0L,
                    takesClassicalDashPayKeys = true,
                ),
                true,
                walletId,
                persister,
                deriver,
            )
        }
        assertTrue(failure.exceptionOrNull() is IllegalArgumentException)
        assertTrue(persister.stored.isEmpty())
        assertTrue(deriver.asked.isEmpty())
    }

    @Test
    fun `only asset-lock resume excludes DashPay provisioning`() {
        assertTrue(CreateIdentityFundingSource.CoreBalance.includesDashPayKeys)
        assertTrue(CreateIdentityFundingSource.PlatformAddress.includesDashPayKeys)
        assertTrue(CreateIdentityFundingSource.ShieldedBalance.includesDashPayKeys)
        assertFalse(CreateIdentityFundingSource.AssetLockResume.includesDashPayKeys)
    }
}
