package org.dashfoundation.dashsdk.wallet

import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.persistence.PlatformWalletPersistenceHandler
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.dashsdk.persistence.entities.PublicKeyEntity
import org.dashfoundation.dashsdk.persistence.entities.WalletEntity
import org.dashfoundation.dashsdk.persistence.toBase58String
import org.dashfoundation.dashsdk.security.KeySecurityPolicy
import org.dashfoundation.dashsdk.security.KeystoreManager
import org.dashfoundation.dashsdk.security.WalletStorage
import org.dashfoundation.dashsdk.security.WalletTombstonedException
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * [removeWalletFromDevice] over an in-memory [DashDatabase] and a
 * [WalletStorage] on a test keystore that keeps bytes as they are: a wallet
 * another network stores, or whose stored row records no network, is refused
 * before anything is removed; a wallet of the manager's own network is
 * removed with its keys and mnemonic; a wallet with no stored row is still
 * removed, as a retry of an interrupted removal needs; and a removal waits for
 * a create holding [walletLifecycleLock], then sees the row it stored. The
 * native unregistration is faked; it only counts calls.
 * Swift counterpart: `WalletDeletionNetworkTests.swift`.
 */
@RunWith(RobolectricTestRunner::class)
class WalletRemovalTest {

    private lateinit var db: DashDatabase
    private lateinit var handler: PlatformWalletPersistenceHandler
    private lateinit var storage: WalletStorage

    private val walletId = ByteArray(32) { 0x5A }
    private val identityId = ByteArray(32) { 0x6B }
    private val publicKey = ByteArray(33) { 0x7C }
    @Volatile private var unregisterCalls = 0

    @Before
    fun setUp() = runBlocking {
        db = DashDatabase.createInMemory(ApplicationProvider.getApplicationContext())
        handler = PlatformWalletPersistenceHandler(db, Dispatchers.Unconfined)
        storage = WalletStorage(ApplicationProvider.getApplicationContext(), PlaintextKeystore())
        storage.deleteAll()
    }

    @After
    fun tearDown() {
        db.close()
    }

    /**
     * A stored wallet of [network] with one identity, its key's secret, and
     * the mnemonic; a `null` [network] leaves the wallet row's network unrecorded.
     */
    private suspend fun storeWallet(network: Network?) {
        db.walletDao().upsert(WalletEntity(walletId = walletId, networkRaw = network?.ffiValue))
        db.identityDao().upsert(
            IdentityEntity(
                identityId = identityId,
                networkRaw = (network ?: Network.MAINNET).ffiValue,
                walletId = walletId,
            ),
        )
        db.publicKeyDao().insert(
            PublicKeyEntity(
                keyId = 0,
                purpose = "AUTHENTICATION",
                securityLevel = "MASTER",
                keyType = "ECDSA_SECP256K1",
                publicKeyData = publicKey,
                identityId = identityId.toBase58String(),
                identityIdData = identityId,
            ),
        )
        storage.storePrivateKey(publicKey.hex(), ByteArray(32) { 1 }, ownerWalletId = walletId)
        storage.storeMnemonic(walletId, MNEMONIC)
        storage.storeKeyExchangeWrappingKey(walletId, ByteArray(32) { 3 })
    }

    private suspend fun remove(managerNetwork: Network) =
        removeWalletFromDevice(walletId, managerNetwork, handler, db, storage) { unregisterCalls++ }

    @Test
    fun `should refuse a wallet another network stores and remove nothing`() = runBlocking {
        storeWallet(Network.MAINNET)

        val refusal = assertThrows(IllegalArgumentException::class.java) {
            runBlocking { remove(Network.TESTNET) }
        }

        assertTrue(refusal.message!!, refusal.message!!.contains("mainnet"))
        assertNothingRemoved()
        // Not tombstoned either: the wallet's own manager can still store its keys.
        storage.storePrivateKey(ByteArray(33) { 0x7D }.hex(), ByteArray(32) { 2 }, ownerWalletId = walletId)
    }

    /** The wallet [storeWallet] stored is all still there, and Rust was not asked to remove it. */
    private suspend fun assertNothingRemoved() {
        assertEquals("the native manager was asked to remove the wallet", 0, unregisterCalls)
        assertNotNull(db.walletDao().getByWalletId(walletId))
        assertNotNull(db.identityDao().getByIdentityId(identityId))
        assertEquals(1, db.publicKeyDao().getByIdentityId(identityId.toBase58String()).size)
        assertTrue(storage.hasPrivateKey(publicKey.hex()))
        assertEquals(setOf(publicKey.hex()), storage.ownedPrivateKeyAliases(walletId))
        assertTrue(storage.hasMnemonic(walletId))
        assertTrue(hasWrappingKey())
    }

    /** By its entry: this keystore decrypts nothing. */
    private suspend fun hasWrappingKey(): Boolean =
        "keyexchangekey.${walletId.hex()}" in storage.listEntryNames()

    /**
     * A key exchange read still running when its wallet is removed cannot
     * leave a wrapping key behind that nothing would delete.
     */
    @Test
    fun `should remove the key exchange wrapping key and take none for a removed wallet`() = runBlocking {
        storeWallet(Network.TESTNET)

        assertTrue(hasWrappingKey())

        remove(Network.TESTNET)

        assertFalse(hasWrappingKey())
        assertThrows(WalletTombstonedException::class.java) {
            runBlocking { storage.storeKeyExchangeWrappingKey(walletId, ByteArray(32) { 4 }) }
        }
        assertFalse(hasWrappingKey())
    }

    @Test
    fun `should refuse a stored wallet whose network is not recorded and remove nothing`() = runBlocking {
        storeWallet(network = null)

        val refusal = assertThrows(IllegalArgumentException::class.java) {
            runBlocking { remove(Network.TESTNET) }
        }

        assertTrue(refusal.message!!, refusal.message!!.contains("not recorded"))
        assertNothingRemoved()
    }

    @Test
    fun `should wait for a create holding the lifecycle lock and then refuse the wallet it stored`() =
        runBlocking {
            // Another manager's createWallet holds the lock while its native
            // create writes the wallet's rows and it stores the mnemonic.
            walletLifecycleLock.lock()
            val removal = async(Dispatchers.Default) { runCatching { remove(Network.TESTNET) } }
            try {
                delay(300)
                assertEquals("the removal ran while a create held the lock", 0, unregisterCalls)
                storeWallet(Network.MAINNET)
            } finally {
                walletLifecycleLock.unlock()
            }

            val refusal = removal.await().exceptionOrNull()
            assertTrue("expected a refusal, got $refusal", refusal is IllegalArgumentException)
            assertNothingRemoved()
        }

    @Test
    fun `should remove a wallet of the manager's network with its keys and mnemonic`() = runBlocking {
        storeWallet(Network.TESTNET)

        remove(Network.TESTNET)

        assertEquals(1, unregisterCalls)
        assertNull(db.walletDao().getByWalletId(walletId))
        assertNull(db.identityDao().getByIdentityId(identityId))
        assertTrue(db.publicKeyDao().getByIdentityId(identityId.toBase58String()).isEmpty())
        assertFalse(storage.hasPrivateKey(publicKey.hex()))
        assertTrue(storage.ownedPrivateKeyAliases(walletId).isEmpty())
        assertFalse(storage.hasMnemonic(walletId))
    }

    @Test
    fun `should forget a held mnemonic even when the removal fails after unregistering`() = runBlocking {
        storeWallet(Network.TESTNET)
        storage.holdMnemonic(walletId, MNEMONIC)

        // The database goes away once the wallet is unregistered, so the row
        // and key cleanup that follows fails.
        val failure = runCatching {
            removeWalletFromDevice(walletId, Network.TESTNET, handler, db, storage) {
                unregisterCalls++
                db.close()
            }
        }.exceptionOrNull()

        assertTrue("expected the removal to fail, got $failure", failure != null)
        // No loaded wallet owns the phrase any more, so it is not left in
        // memory for a later load to read without a new hand-over. The stored
        // copy is the last step's to delete and is still there for a retry.
        assertFalse(storage.holdsMnemonic(walletId))
        assertTrue(storage.hasMnemonic(walletId))
    }

    @Test
    fun `should remove a wallet with no stored row, again and again`() = runBlocking {
        // What a removal that stopped before its last step leaves: no rows,
        // the mnemonic still stored.
        storage.storeMnemonic(walletId, MNEMONIC)

        remove(Network.TESTNET)
        assertFalse(storage.hasMnemonic(walletId))

        remove(Network.TESTNET)
        assertEquals(2, unregisterCalls)
        assertNull(db.walletDao().getByWalletId(walletId))
    }

    /** Keeps every "encrypted" value as it is; nothing here is decrypted. */
    private class PlaintextKeystore : KeystoreManager(KeySecurityPolicy.AUTH_GATED) {
        override fun encryptForIdentityKeys(plaintext: ByteArray): KeysAliasEncryptedBlob =
            KeysAliasEncryptedBlob(
                EncryptedBlob(iv = ByteArray(0), ciphertext = plaintext.copyOf()),
                keyFingerprint = "plaintext-test",
                alias = KEYS_ALIAS_AUTH_GATED,
            )

        override fun encrypt(plaintext: ByteArray, alias: String): EncryptedBlob =
            EncryptedBlob(iv = ByteArray(0), ciphertext = plaintext.copyOf())
    }

    private fun ByteArray.hex(): String = joinToString("") { "%02x".format(it) }

    private companion object {
        const val MNEMONIC = "a fixture phrase for the wallet removal tests"
    }
}
