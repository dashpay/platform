package org.dashfoundation.dashsdk.security

import android.security.keystore.UserNotAuthenticatedException
import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.IdentityPrivateKeyMatch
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
 * match, which answers without signing whether a private key is the key's.
 *
 * Covers the outcomes the review of dashpay/platform#6572 asked for: a stale
 * entry for another key is replaced by the key Rust derived and checked
 * (never reported usable on its blob's shape and fingerprint); a valid
 * imported entry is kept when the slot derives another key, or when writing
 * the derived key fails; an entry Rust refuses is kept but marked rejected
 * for the key's type, and the key reported refused; an entry Rust cannot
 * check, or one that cannot be read now, is left unresolved (not usable, not
 * replaced, not deleted, not marked rejected, the key left as it was), and
 * reported left for a later check, while one that cannot be read at all any
 * more is not. The deriver records nothing about the identity key: that is
 * the persistence handler's, on the key's own row. Plus the rollback
 * signal: a replaced entry is never "newly created".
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
        assertEquals("no stored key to check", 0, native.matchChecks)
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
        assertEquals(1, native.matchChecks)
        // Rust is asked about this key: its own data, its type, the network.
        assertArrayEquals(publicKey, native.lastMatchPublicKey)
        assertEquals(keyType, native.lastMatchKeyType)
        assertEquals(Network.TESTNET.ffiValue, native.lastMatchNetworkOrd)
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
     * derives another key is not reported usable, and the key is reported
     * refused, which the persist path records as needing a repair, on the
     * key's own row with its round. Its ciphertext is kept (not replaced, not
     * deleted), and nothing is recorded next to it: a rejected marker would
     * outlive a round that rolls back. The signer still offers it until a
     * sign Rust refuses records the refusal on the rows and marks it.
     */
    @Test
    fun refusedEntryIsReportedRefused() = runBlocking {
        val wrongKey = ByteArray(32) { 0x44 }
        storage.storePrivateKey(pubkeyHex, wrongKey)
        assertTrue(storage.isPrivateKeyDecryptable(pubkeyHex))
        native.derive = { throw notFound() }
        native.acceptedPrivateKey = null

        assertThrows(IdentityKeyStoredEntryRefusedException::class.java) { store() }

        assertArrayEquals(wrongKey, stored())
        assertEquals(1, native.matchChecks)
        assertFalse(storage.ownedPrivateKeyAliases(walletId).contains(pubkeyHex))
        assertFalse("no marker at persist time", storage.isPrivateKeyRejected(pubkeyHex, keyType))
        assertTrue(storage.isPrivateKeyDecryptable(pubkeyHex, keyType))
    }

    /**
     * A stored entry Rust cannot check is not reported usable either, but it
     * is not a mismatch: the key is left unresolved, reported left for a
     * later check, and nothing is recorded: no rejected marker, and the entry
     * does not change. The signer still offers the entry.
     */
    @Test
    fun uncheckableEntryIsLeftUnresolved() = runBlocking {
        val storedKey = ByteArray(32) { 0x45 }
        storage.storePrivateKey(pubkeyHex, storedKey)
        native.derive = { throw notFound() }
        native.cannotCheck = true
        val writesBefore = keystore.writes
        val entryBefore = storage.privateKeyEntryForTesting(pubkeyHex)

        val unresolved = assertThrows(IdentityKeyStoredEntryUnresolvedException::class.java) { store() }

        assertTrue("left for a later check", unresolved.leftUnchecked)
        assertEquals(1, native.matchChecks)
        assertEquals("the entry is not rewritten", writesBefore, keystore.writes)
        assertEquals("nothing is recorded", entryBefore, storage.privateKeyEntryForTesting(pubkeyHex))
        assertFalse(storage.isPrivateKeyRejected(pubkeyHex, keyType))
        assertTrue(storage.isPrivateKeyDecryptable(pubkeyHex, keyType))
        assertFalse(storage.ownedPrivateKeyAliases(walletId).contains(pubkeyHex))
        assertArrayEquals(storedKey, stored())
    }

    /**
     * An entry that cannot be read now (an auth-gated key with its
     * authentication window closed; a locked device reads alike) is left
     * unresolved: not reported usable, not replaced, not deleted, and its
     * private key never reaches Rust. It is reported left for a later check;
     * no rejected marker is recorded.
     */
    @Test
    fun unreadableEntryIsLeftUnresolved() = runBlocking {
        val storedKey = ByteArray(32) { 0x55 }
        storage.storePrivateKey(pubkeyHex, storedKey)
        native.derive = { throw notFound() }
        native.acceptedPrivateKey = storedKey
        keystore.throwAuthOnDecrypt = true
        val writesBefore = keystore.writes

        val unresolved = assertThrows(IdentityKeyStoredEntryUnresolvedException::class.java) { store() }

        assertTrue("left for a later check", unresolved.leftUnchecked)
        assertEquals(0, native.matchChecks)
        assertEquals("the entry is not rewritten", writesBefore, keystore.writes)
        assertTrue(storage.hasPrivateKey(pubkeyHex))
        assertFalse(storage.ownedPrivateKeyAliases(walletId).contains(pubkeyHex))
        assertFalse("an unreadable entry is not marked rejected", storage.isPrivateKeyRejected(pubkeyHex, keyType))
        keystore.throwAuthOnDecrypt = false
        assertArrayEquals("the entry is unchanged", storedKey, stored())
    }

    /**
     * An entry that cannot be read at all any more (here no present key opens
     * it) leaves the key unresolved too, but it is not left for a later
     * check: the persist path then records nothing that would keep a restart
     * from asking for the key's repair. Nothing is recorded in the storage.
     */
    @Test
    fun aPermanentlyUnreadableEntryIsUnresolvedButNotLeftForALaterCheck() = runBlocking {
        val storedKey = ByteArray(32) { 0x56 }
        storage.storePrivateKey(pubkeyHex, storedKey)
        native.derive = { throw notFound() }
        native.acceptedPrivateKey = storedKey
        keystore.failDecryptWith = javax.crypto.BadPaddingException("no present key opens it")
        val entryBefore = storage.privateKeyEntryForTesting(pubkeyHex)

        val unresolved = assertThrows(IdentityKeyStoredEntryUnresolvedException::class.java) { store() }

        assertFalse("not left for a later check", unresolved.leftUnchecked)
        assertEquals(0, native.matchChecks)
        assertEquals("nothing is recorded", entryBefore, storage.privateKeyEntryForTesting(pubkeyHex))
        keystore.failDecryptWith = null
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
        assertEquals(0, native.matchChecks)
        assertFalse(runBlocking { storage.hasPrivateKey(pubkeyHex) })
    }

    /**
     * Writing the key Rust derived and checked fails: an entry already stored
     * that Rust matches to the key is kept and reported usable, as it was
     * (not newly created, so a rolled-back round never deletes it).
     */
    @Test
    fun matchingEntryIsKeptWhenWritingTheVerifiedKeyFails() = runBlocking {
        val importedKey = ByteArray(32) { 0x35 }
        storage.storePrivateKey(pubkeyHex, importedKey)
        native.derive = { arrayOf(derivedKey.copyOf(), publicKey.copyOf()) }
        native.acceptedPrivateKey = importedKey
        keystore.failEncryptWith = IllegalStateException("the identity-keys alias cannot encrypt")

        val result = store()

        assertEquals(identifier, result.identifier)
        assertFalse(result.wasNewlyCreated)
        assertEquals(1, native.matchChecks)
        assertArrayEquals(importedKey, stored())
        assertTrue(storage.ownedPrivateKeyAliases(walletId).contains(pubkeyHex))
    }

    /**
     * Writing the verified key fails and the stored entry is not shown
     * usable. With no entry, the write's failure is what the caller sees (the
     * key needs a repair). With one Rust refuses, the key is reported refused,
     * the write's failure as the cause, so the persist path records the
     * refusal on the key's own row. With one Rust cannot check, or one that
     * cannot be read now, the key is left unresolved, the write's failure as
     * the cause.
     */
    @Test
    fun writeFailureStandsWhenTheStoredEntryIsNotUsable() = runBlocking {
        val writeFailure = IllegalStateException("the identity-keys alias cannot encrypt")
        native.derive = { arrayOf(derivedKey.copyOf(), publicKey.copyOf()) }

        // No entry stored.
        keystore.failEncryptWith = writeFailure
        assertEquals(writeFailure, assertThrows(IllegalStateException::class.java) { store() })
        assertEquals(0, native.matchChecks)

        // An entry Rust refuses: reported refused, the write's failure as the
        // cause, and nothing is recorded next to the entry.
        keystore.failEncryptWith = null
        storage.storePrivateKey(pubkeyHex, ByteArray(32) { 0x46 })
        keystore.failEncryptWith = writeFailure
        native.acceptedPrivateKey = null
        val refused = assertThrows(IdentityKeyStoredEntryRefusedException::class.java) { store() }
        assertEquals(writeFailure, refused.cause)
        assertEquals(1, native.matchChecks)
        assertFalse(storage.isPrivateKeyRejected(pubkeyHex, keyType))

        // An entry Rust cannot check.
        keystore.failEncryptWith = null
        storage.storePrivateKey(pubkeyHex, ByteArray(32) { 0x47 })
        keystore.failEncryptWith = writeFailure
        native.cannotCheck = true
        val uncheckable = assertThrows(IdentityKeyStoredEntryUnresolvedException::class.java) { store() }
        assertEquals(writeFailure, uncheckable.cause)
        assertTrue(uncheckable.leftUnchecked)
        assertEquals(2, native.matchChecks)
        assertFalse(storage.isPrivateKeyRejected(pubkeyHex, keyType))

        // An entry that cannot be read now.
        keystore.throwAuthOnDecrypt = true
        val locked = assertThrows(IdentityKeyStoredEntryUnresolvedException::class.java) { store() }
        assertEquals(writeFailure, locked.cause)
        assertTrue(locked.leftUnchecked)
        assertEquals("nothing decrypted, nothing checked", 2, native.matchChecks)
        assertFalse(storage.ownedPrivateKeyAliases(walletId).contains(pubkeyHex))
    }

    /**
     * The repair path stays strict: a failed write of the key it derived is
     * its outcome, whatever is stored, and the stored entry is not checked.
     */
    @Test
    fun repairPathThrowsTheWriteFailureWhateverIsStored() = runBlocking {
        val importedKey = ByteArray(32) { 0x67 }
        storage.storePrivateKey(pubkeyHex, importedKey)
        native.derive = { arrayOf(derivedKey.copyOf(), publicKey.copyOf()) }
        native.acceptedPrivateKey = importedKey
        val writeFailure = IllegalStateException("the identity-keys alias cannot encrypt")
        keystore.failEncryptWith = writeFailure

        val thrown = assertThrows(IllegalStateException::class.java) {
            deriver.deriveAndStore(walletId, publicKey, 0, 3, keyType, force = true)
        }

        assertEquals(writeFailure, thrown)
        assertEquals(0, native.matchChecks)
        keystore.failEncryptWith = null
        assertArrayEquals(importedKey, stored())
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
        assertEquals(0, native.matchChecks)
        assertArrayEquals(importedKey, stored())
    }

    private fun notFound() = DashSDKException(
        DashSDKException.CODE_PLATFORM_WALLET_NOT_FOUND,
        "the key the wallet derives at the slot is not the expected key",
    )
}

/**
 * The two Rust calls, faked: [derive] stands in for the checked derive, and
 * the stored-key match accepts exactly [acceptedPrivateKey]
 * ([IdentityPrivateKeyMatch.DOES_NOT_MATCH] for any other private key), or
 * answers [IdentityPrivateKeyMatch.CANNOT_CHECK] for every key while
 * [cannotCheck] is set. The match records the key it was asked about
 * ([lastMatchPublicKey], [lastMatchKeyType], [lastMatchNetworkOrd]), so a
 * test can show the deriver forwards the key's own data, type and network.
 */
private class FakeIdentityKeyNative : IdentityKeyNative {
    var derive: () -> Array<ByteArray> = { error("no derive expected") }
    var acceptedPrivateKey: ByteArray? = null
    var cannotCheck = false
    var deriveCalls = 0
    var matchChecks = 0
    var lastExpectedData: ByteArray? = null
    var lastMatchPublicKey: ByteArray? = null
    var lastMatchKeyType: Int? = null
    var lastMatchNetworkOrd: Int? = null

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

    override fun identityPrivateKeyMatch(
        keyType: Int,
        publicKey: ByteArray,
        privateKey: ByteArray,
        networkOrd: Int,
    ): IdentityPrivateKeyMatch {
        matchChecks++
        lastMatchPublicKey = publicKey.copyOf()
        lastMatchKeyType = keyType
        lastMatchNetworkOrd = networkOrd
        if (cannotCheck) return IdentityPrivateKeyMatch.CANNOT_CHECK
        return if (acceptedPrivateKey?.contentEquals(privateKey) == true) {
            IdentityPrivateKeyMatch.MATCHES
        } else {
            IdentityPrivateKeyMatch.DOES_NOT_MATCH
        }
    }
}

/**
 * Identity-key "encryption" that round-trips: an RSA-shaped (256-byte,
 * empty-IV) blob holding the plaintext, under the auth-gated policy alias
 * with a fixed fingerprint, so [WalletStorage.retrievePrivateKey] takes its
 * fast path. [throwAuthOnDecrypt] models a closed authentication window,
 * [failDecryptWith] a blob no present key opens, and [failEncryptWith] a
 * write that fails.
 */
private class RoundTripIdentityKeysKeystore : KeystoreManager(KeySecurityPolicy.AUTH_GATED) {
    var throwAuthOnDecrypt = false
    var failDecryptWith: Exception? = null
    var failEncryptWith: Exception? = null
    var writes = 0

    override val keysAlias: String get() = KEYS_ALIAS_AUTH_GATED

    override fun effectiveKeySecurityPolicy(): KeySecurityPolicy = keySecurityPolicy

    override fun keysAliasFingerprintOrNull(alias: String): String? =
        if (alias == KEYS_ALIAS_AUTH_GATED) FINGERPRINT else null

    override fun hasIdentityKeysKey(alias: String): Boolean = alias == KEYS_ALIAS_AUTH_GATED

    override fun encryptForIdentityKeys(plaintext: ByteArray): KeysAliasEncryptedBlob {
        failEncryptWith?.let { throw it }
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
        failDecryptWith?.let { throw it }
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
