package org.dashfoundation.dashsdk.security

import android.security.keystore.UserNotAuthenticatedException
import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.persistence.toHex
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * [IdentityKeyPrivateKeyDeriver]'s store path (`force = false`) against an
 * entry already stored for the key, over a real [WalletStorage] whose
 * Keystore crypto is a reversible in-memory stand-in and with the two Rust
 * calls ([IdentityKeyNative]) faked: the checked derive, and the stored-key
 * signer whose `NotFound` means "not this key's private key".
 *
 * Covers the three outcomes the review of dashpay/platform#6572 asked for:
 * a stale entry for another key is replaced by the key Rust derived and
 * checked (never reported usable on its blob's shape and fingerprint); a
 * valid imported entry is kept when the slot derives another key; an entry
 * that cannot be read now is left unresolved (not usable, not replaced, not
 * deleted). Plus the rollback signal: a replaced entry is never "newly
 * created".
 */
@RunWith(RobolectricTestRunner::class)
class IdentityKeyPrivateKeyDeriverStoreTest {

    private val walletId = ByteArray(32) { 0x5A }
    private val publicKey = ByteArray(33) { (0x40 + it).toByte() }
    private val pubkeyHex = publicKey.toHex()
    private val identifier = "privkey.$pubkeyHex"
    private val keyType = 8 // SLH_DSA_SHA2_128S; the fakes route nothing by it.

    /** The private key Rust derives at the slot for [publicKey]. */
    private val derivedKey = ByteArray(32) { 0x11 }

    private lateinit var keystore: RoundTripIdentityKeysKeystore
    private lateinit var storage: WalletStorage
    private lateinit var native: FakeIdentityKeyNative
    private lateinit var deriver: IdentityKeyPrivateKeyDeriver

    @Before
    fun setUp() = runBlocking {
        keystore = RoundTripIdentityKeysKeystore()
        storage = WalletStorage(ApplicationProvider.getApplicationContext(), keystore)
        storage.deleteAll()
        native = FakeIdentityKeyNative()
        deriver = IdentityKeyPrivateKeyDeriver(Network.TESTNET, 7L, storage, native)
    }

    private fun store(): org.dashfoundation.dashsdk.persistence.DerivedKeyStoreResult =
        deriver.deriveAndStore(walletId, publicKey, identityIndex = 0, keyIndex = 3, keyType = keyType)

    private fun stored(): ByteArray? = runBlocking { storage.retrievePrivateKey(pubkeyHex) }

    /**
     * An entry an older, unchecked derive left for another key decrypts fine
     * and carries a current fingerprint, so a shape check would call it
     * usable. The derive comes first: Rust hands back the key's own private
     * key, which replaces the stale entry. The entry existed before, so the
     * round does not count it as created (a rollback must not delete it).
     */
    @Test
    fun staleMismatchedEntryIsReplacedByTheVerifiedKey() = runBlocking {
        val staleKey = ByteArray(32) { 0x22 }
        storage.storePrivateKey(pubkeyHex, staleKey, ownerWalletId = walletId)
        assertTrue(storage.isPrivateKeyDecryptable(pubkeyHex)) // the cheap check is fooled
        native.derive = { arrayOf(derivedKey.copyOf(), publicKey.copyOf()) }

        val result = store()

        assertEquals(identifier, result.identifier)
        assertFalse("a replaced entry is not newly created", result.wasNewlyCreated)
        assertArrayEquals(derivedKey, stored())
        assertEquals(1, native.deriveCalls)
        assertArrayEquals("Rust checks the key's own data", publicKey, native.lastExpectedData)
        assertEquals("nothing to check against Rust's signer", 0, native.signChecks)
        assertTrue(storage.ownedPrivateKeyAliases(walletId).contains(pubkeyHex))
    }

    /** With nothing stored, the verified key is stored and counted as created. */
    @Test
    fun verifiedKeyWithNoEntryIsStoredAsNewlyCreated() = runBlocking {
        native.derive = { arrayOf(derivedKey.copyOf(), publicKey.copyOf()) }

        val result = store()

        assertTrue(result.wasNewlyCreated)
        assertArrayEquals(derivedKey, stored())
    }

    /**
     * A key imported with its private key: the slot derives another key
     * (Rust's `NotFound`), but Rust accepts the stored private key for the
     * key's type and data, so the entry is reported usable, as it was, and
     * the wallet's claim on it recorded. It is neither replaced nor counted
     * as created.
     */
    @Test
    fun validImportedEntryIsPreservedWhenTheSlotDerivesAnotherKey() = runBlocking {
        val importedKey = ByteArray(32) { 0x33 }
        storage.storePrivateKey(pubkeyHex, importedKey)
        native.derive = { throw notFound() }
        native.acceptedPrivateKey = importedKey
        val writesBefore = keystore.writes

        val result = store()

        assertEquals(identifier, result.identifier)
        assertFalse(result.wasNewlyCreated)
        assertArrayEquals(importedKey, stored())
        assertEquals("the entry is not rewritten", writesBefore, keystore.writes)
        assertEquals(1, native.signChecks)
        assertTrue(storage.ownedPrivateKeyAliases(walletId).contains(pubkeyHex))
    }

    /**
     * The same holds when the derive fails for another reason (the mnemonic
     * cannot be read): a stored private key Rust accepts is usable.
     */
    @Test
    fun validEntryIsUsableWhenTheDeriveCannotRun() = runBlocking {
        val importedKey = ByteArray(32) { 0x34 }
        storage.storePrivateKey(pubkeyHex, importedKey)
        native.derive = { throw DashSDKException(1_007, "the resolver holds no mnemonic") }
        native.acceptedPrivateKey = importedKey

        val result = store()

        assertFalse(result.wasNewlyCreated)
        assertArrayEquals(importedKey, stored())
    }

    /**
     * A stored entry Rust refuses (not this key's private key) while the slot
     * derives another key is not reported usable, and it is left as it is:
     * not replaced, not deleted.
     */
    @Test
    fun refusedEntryIsLeftUnresolved() = runBlocking {
        val wrongKey = ByteArray(32) { 0x44 }
        storage.storePrivateKey(pubkeyHex, wrongKey)
        native.derive = { throw notFound() }
        native.acceptedPrivateKey = null

        assertThrows(IdentityKeyStoredEntryUnresolvedException::class.java) { store() }

        assertArrayEquals(wrongKey, stored())
        assertEquals(1, native.signChecks)
        assertFalse(storage.ownedPrivateKeyAliases(walletId).contains(pubkeyHex))
    }

    /**
     * An entry that cannot be read now (an auth-gated key with its
     * authentication window closed; a locked device reads alike) is left
     * unresolved: not reported usable, not replaced, not deleted, and its
     * private key never reaches Rust.
     */
    @Test
    fun unreadableEntryIsLeftUnresolved() = runBlocking {
        val storedKey = ByteArray(32) { 0x55 }
        storage.storePrivateKey(pubkeyHex, storedKey)
        native.derive = { throw notFound() }
        native.acceptedPrivateKey = storedKey
        keystore.throwAuthOnDecrypt = true
        val writesBefore = keystore.writes

        assertThrows(IdentityKeyStoredEntryUnresolvedException::class.java) { store() }

        assertEquals(0, native.signChecks)
        assertEquals("the entry is not rewritten", writesBefore, keystore.writes)
        assertTrue(storage.hasPrivateKey(pubkeyHex))
        assertFalse(storage.ownedPrivateKeyAliases(walletId).contains(pubkeyHex))
        keystore.throwAuthOnDecrypt = false
        assertArrayEquals("the entry is unchanged", storedKey, stored())
    }

    /**
     * With no entry stored the outcome is the derive's, as before: Rust
     * deriving another key is a mismatch, any other failure propagates.
     */
    @Test
    fun withNoEntryTheDeriveFailureStands() {
        native.derive = { throw notFound() }
        assertThrows(IdentityKeyDerivationMismatchException::class.java) { store() }

        val unavailable = DashSDKException(1_007, "the resolver holds no mnemonic")
        native.derive = { throw unavailable }
        val thrown = assertThrows(DashSDKException::class.java) { store() }
        assertEquals(unavailable, thrown)
        assertEquals(0, native.signChecks)
        assertFalse(runBlocking { storage.hasPrivateKey(pubkeyHex) })
    }

    /** The repair path never falls back to the stored entry. */
    @Test
    fun repairPathThrowsTheMismatchWhateverIsStored() = runBlocking {
        val importedKey = ByteArray(32) { 0x66 }
        storage.storePrivateKey(pubkeyHex, importedKey)
        native.derive = { throw notFound() }
        native.acceptedPrivateKey = importedKey

        assertThrows(IdentityKeyDerivationMismatchException::class.java) {
            deriver.deriveAndStore(walletId, publicKey, 0, 3, keyType, force = true)
        }
        assertEquals(0, native.signChecks)
        assertArrayEquals(importedKey, stored())
    }

    private fun notFound() = DashSDKException(
        DashSDKException.CODE_PLATFORM_WALLET_NOT_FOUND,
        "the key the wallet derives at the slot is not the expected key",
    )
}

/**
 * The two Rust calls, faked: [derive] stands in for the checked derive, and
 * the stored-key signer accepts exactly [acceptedPrivateKey] (Rust's
 * `NotFound`, [DashSDKException.CODE_NOT_FOUND], for any other private key).
 */
private class FakeIdentityKeyNative : IdentityKeyNative {
    var derive: () -> Array<ByteArray> = { error("no derive expected") }
    var acceptedPrivateKey: ByteArray? = null
    var deriveCalls = 0
    var signChecks = 0
    var lastExpectedData: ByteArray? = null

    override fun deriveIdentityKeyOfType(
        networkOrd: Int,
        walletId: ByteArray,
        resolverHandle: Long,
        keyType: Int,
        identityIndex: Int,
        keyIndex: Int,
        expectedPublicKeyData: ByteArray?,
    ): Array<ByteArray> {
        deriveCalls++
        lastExpectedData = expectedPublicKeyData?.copyOf()
        return derive()
    }

    override fun signWithIdentityPrivateKey(
        keyType: Int,
        publicKey: ByteArray,
        privateKey: ByteArray,
        networkOrd: Int,
        data: ByteArray,
    ): ByteArray? {
        signChecks++
        if (acceptedPrivateKey?.contentEquals(privateKey) == true) return ByteArray(65) { 1 }
        throw DashSDKException(DashSDKException.CODE_NOT_FOUND, "not the key's private key")
    }
}

/**
 * Identity-key "encryption" that round-trips: an RSA-shaped (256-byte,
 * empty-IV) blob holding the plaintext, under the auth-gated policy alias
 * with a fixed fingerprint, so [WalletStorage.retrievePrivateKey] takes its
 * fast path. [throwAuthOnDecrypt] models a closed authentication window.
 */
private class RoundTripIdentityKeysKeystore : KeystoreManager(KeySecurityPolicy.AUTH_GATED) {
    var throwAuthOnDecrypt = false
    var writes = 0

    override val keysAlias: String get() = KEYS_ALIAS_AUTH_GATED

    override fun effectiveKeySecurityPolicy(): KeySecurityPolicy = keySecurityPolicy

    override fun keysAliasFingerprintOrNull(alias: String): String? =
        if (alias == KEYS_ALIAS_AUTH_GATED) FINGERPRINT else null

    override fun hasIdentityKeysKey(alias: String): Boolean = alias == KEYS_ALIAS_AUTH_GATED

    override fun encryptForIdentityKeys(plaintext: ByteArray): KeysAliasEncryptedBlob {
        writes++
        val ciphertext = ByteArray(BLOB_BYTES)
        ciphertext[0] = plaintext.size.toByte()
        plaintext.copyInto(ciphertext, 1)
        return KeysAliasEncryptedBlob(
            EncryptedBlob(iv = ByteArray(0), ciphertext = ciphertext),
            keyFingerprint = FINGERPRINT,
            alias = KEYS_ALIAS_AUTH_GATED,
        )
    }

    override fun decrypt(blob: EncryptedBlob, alias: String): ByteArray {
        if (throwAuthOnDecrypt) throw UserNotAuthenticatedException()
        assertEquals(KEYS_ALIAS_AUTH_GATED, alias)
        val length = blob.ciphertext[0].toInt() and 0xFF
        assertNotNull(blob)
        return blob.ciphertext.copyOfRange(1, 1 + length)
    }

    private companion object {
        const val FINGERPRINT = "round-trip-test"
        const val BLOB_BYTES = 2048 / 8
    }
}
