package org.dashfoundation.dashsdk.security

import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.ffi.NativeKeyExchangeSecretStoreBridge.Companion.STORE_FAILED
import org.dashfoundation.dashsdk.ffi.NativeKeyExchangeSecretStoreBridge.Companion.STORE_FOUND
import org.dashfoundation.dashsdk.ffi.NativeKeyExchangeSecretStoreBridge.Companion.STORE_LOCKED
import org.dashfoundation.dashsdk.ffi.NativeKeyExchangeSecretStoreBridge.Companion.STORE_NOT_FOUND
import org.dashfoundation.dashsdk.ffi.NativeKeyExchangeSecretStoreBridge.Companion.STORE_STORED
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import javax.crypto.AEADBadTagException

/**
 * [WalletStorageWrappingKeys], the answers Rust gets for a wallet's key
 * exchange wrapping key, over a [WalletStorage] on a scripted keystore.
 * Swift counterpart: the storage tests of `KeyExchangeTests.swift`.
 */
@RunWith(RobolectricTestRunner::class)
class KeyExchangeWrappingKeysTest {

    private val walletId = ByteArray(32) { 0x31 }
    private val otherWalletId = ByteArray(32) { 0x32 }
    private val key = ByteArray(32) { (it + 1).toByte() }

    private lateinit var keystore: ScriptedKeystore
    private lateinit var storage: WalletStorage
    private lateinit var wrappingKeys: WalletStorageWrappingKeys

    /** Flips every bit as its encryption, records the alias, and refuses as told. */
    private class ScriptedKeystore : KeystoreManager() {
        var refusal: (() -> Exception)? = null
        var unboundKeyExists = false
        var unboundFails = false
        val encryptedUnder = mutableListOf<String>()
        var lastDecrypted: ByteArray? = null

        override fun hasUnboundMasterKey(): Boolean = unboundKeyExists

        override fun encrypt(plaintext: ByteArray, alias: String): EncryptedBlob {
            if (alias == MASTER_ALIAS) refusal?.let { throw it() }
            if (alias == MASTER_ALIAS_UNBOUND) {
                check(!unboundFails) { "the unbound alias cannot be made" }
                unboundKeyExists = true
            }
            encryptedUnder += alias
            return EncryptedBlob(iv = alias.encodeToByteArray(), ciphertext = flip(plaintext))
        }

        override fun decrypt(blob: EncryptedBlob, alias: String): ByteArray {
            if (alias == MASTER_ALIAS) refusal?.let { throw it() }
            check(blob.iv.decodeToString() == alias) { "decrypted under another alias" }
            return flip(blob.ciphertext).also { lastDecrypted = it }
        }

        private fun flip(bytes: ByteArray) = ByteArray(bytes.size) { bytes[it].toInt().inv().toByte() }
    }

    @Before
    fun setUp() = runBlocking {
        keystore = ScriptedKeystore()
        storage = WalletStorage(ApplicationProvider.getApplicationContext(), keystore)
        storage.deleteAll()
        wrappingKeys = WalletStorageWrappingKeys(storage)
    }

    private fun deviceLocked(genuinely: Boolean) = {
        KeystoreDeviceLockedException(
            KeystoreManager.MASTER_ALIAS,
            "test",
            DeviceLockState(isDeviceLocked = genuinely, isKeyguardLocked = genuinely),
        )
    }

    @Test
    fun `should give back the key it kept, for its wallet only`() = runBlocking {
        val out = ByteArray(32)
        assertEquals(STORE_NOT_FOUND, wrappingKeys.readWrappingKey(walletId, out))

        assertEquals(STORE_STORED, wrappingKeys.writeWrappingKey(walletId, key))

        assertEquals(STORE_FOUND, wrappingKeys.readWrappingKey(walletId, out))
        assertArrayEquals(key, out)
        assertArrayEquals("its own copy is zeroed", ByteArray(32), keystore.lastDecrypted)
        assertEquals(STORE_NOT_FOUND, wrappingKeys.readWrappingKey(otherWalletId, ByteArray(32)))
        assertTrue("it is no mnemonic", storage.listWalletIdsWithMnemonic().isEmpty())
    }

    /** Another caller stored one since the read that found none: replacing it would lose its exchanges. */
    @Test
    fun `should never replace a key`() {
        wrappingKeys.writeWrappingKey(walletId, key)

        assertEquals(STORE_FAILED, wrappingKeys.writeWrappingKey(walletId, ByteArray(32) { 9 }))

        val out = ByteArray(32)
        wrappingKeys.readWrappingKey(walletId, out)
        assertArrayEquals(key, out)
    }

    @Test
    fun `should answer locked while the Keystore holds the device to be locked`() {
        keystore.refusal = deviceLocked(genuinely = true)
        assertEquals(STORE_LOCKED, wrappingKeys.writeWrappingKey(walletId, key))
        keystore.refusal = null
        assertEquals(STORE_NOT_FOUND, wrappingKeys.readWrappingKey(walletId, ByteArray(32)))
        assertEquals(STORE_STORED, wrappingKeys.writeWrappingKey(walletId, key))

        keystore.refusal = deviceLocked(genuinely = true)
        assertEquals(STORE_LOCKED, wrappingKeys.readWrappingKey(walletId, ByteArray(32)))
        keystore.refusal = null
        assertEquals(STORE_FOUND, wrappingKeys.readWrappingKey(walletId, ByteArray(32)))
    }

    @Test
    fun `should answer failed for any other error and for a key of another length`() {
        wrappingKeys.writeWrappingKey(walletId, key)
        assertEquals(STORE_FAILED, wrappingKeys.readWrappingKey(walletId, ByteArray(31)))
        keystore.refusal = { IllegalStateException("the Keystore is broken") }
        assertEquals(STORE_FAILED, wrappingKeys.readWrappingKey(walletId, ByteArray(32)))
        assertEquals(STORE_FAILED, wrappingKeys.writeWrappingKey(otherWalletId, key))
    }

    /**
     * A device whose Keystore denies lock-bound keys although it is unlocked,
     * for good: a key it can no longer read is given up, and the new one goes
     * under the alias no lock state can deny.
     */
    @Test
    fun `should give up a key the false-locked defect keeps shut and take one it can read`() {
        wrappingKeys.writeWrappingKey(walletId, ByteArray(32) { 9 })
        keystore.refusal = deviceLocked(genuinely = false)

        assertEquals(STORE_NOT_FOUND, wrappingKeys.readWrappingKey(walletId, ByteArray(32)))
        assertEquals(STORE_STORED, wrappingKeys.writeWrappingKey(walletId, key))

        assertReadsBackUnderTheUnboundAlias()
    }

    /** The wallet of a host that holds the mnemonic itself may meet the defect here first. */
    @Test
    fun `should write the first key under the unbound alias when the write meets the defect`() {
        keystore.refusal = deviceLocked(genuinely = false)

        assertEquals(STORE_STORED, wrappingKeys.writeWrappingKey(walletId, key))

        assertReadsBackUnderTheUnboundAlias()
        assertTrue(runBlocking { storage.isMasterKeyLockBindingDefectObserved() })
    }

    private fun assertReadsBackUnderTheUnboundAlias() {
        assertEquals(KeystoreManager.MASTER_ALIAS_UNBOUND, keystore.encryptedUnder.last())
        val out = ByteArray(32)
        assertEquals(STORE_FOUND, wrappingKeys.readWrappingKey(walletId, out))
        assertArrayEquals(key, out)
    }

    /** Nothing is given up unless the defect is on record: the next read tries again. */
    @Test
    fun `should keep a denied key when the defect cannot be recorded`() {
        wrappingKeys.writeWrappingKey(walletId, key)
        keystore.refusal = deviceLocked(genuinely = false)
        keystore.unboundFails = true
        assertEquals(STORE_LOCKED, wrappingKeys.readWrappingKey(walletId, ByteArray(32)))
        keystore.refusal = null

        val out = ByteArray(32)
        assertEquals(STORE_FOUND, wrappingKeys.readWrappingKey(walletId, out))
        assertArrayEquals(key, out)
    }

    /** A backup restored to another device: the entry is there, the Keystore key that opens it is not. */
    @Test
    fun `should answer not found for a key another device encrypted, and take a new one`() {
        wrappingKeys.writeWrappingKey(walletId, ByteArray(32) { 9 })
        keystore.refusal = { AEADBadTagException() }
        assertEquals(STORE_NOT_FOUND, wrappingKeys.readWrappingKey(walletId, ByteArray(32)))
        keystore.refusal = null

        assertEquals(STORE_STORED, wrappingKeys.writeWrappingKey(walletId, key))

        val out = ByteArray(32)
        assertEquals(STORE_FOUND, wrappingKeys.readWrappingKey(walletId, out))
        assertArrayEquals(key, out)
    }

    @Test
    fun `should delete a wallet's key and nothing else`() = runBlocking {
        wrappingKeys.writeWrappingKey(walletId, key)
        wrappingKeys.writeWrappingKey(otherWalletId, key)

        storage.deleteKeyExchangeWrappingKey(walletId)
        storage.deleteKeyExchangeWrappingKey(walletId)

        assertNull(storage.keyExchangeWrappingKey(walletId))
        assertArrayEquals(key, storage.keyExchangeWrappingKey(otherWalletId))
        assertEquals(1, storage.listEntryNames().count { it.startsWith("keyexchangekey.") })
        assertEquals(1, storage.listEntryNames().count { it.startsWith("keyexchangekeyalias.") })
    }
}
