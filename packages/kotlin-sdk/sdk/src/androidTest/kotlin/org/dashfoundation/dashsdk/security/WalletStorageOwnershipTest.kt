package org.dashfoundation.dashsdk.security

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.ffi.IdentityPrivateKeyMatch
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import java.security.KeyStore

/**
 * Instrumented coverage for the [WalletStorage] cross-wallet ownership /
 * tombstone additions (PR #3999 review findings @ `PlatformWalletManager.kt:778`
 * and `:783`) — requires real Android Keystore, same tier as
 * [org.dashfoundation.dashsdk.wallet.WalletManagerRoundTripTest]. Do NOT run
 * in the JVM unit suite; `AndroidKeyStore` has no JVM/Robolectric provider
 * (confirmed empirically: `KeyStore.getInstance("AndroidKeyStore")` throws
 * `NoSuchAlgorithmException` there).
 *
 * Any test here that reaches [WalletStorage.storePrivateKey] generates the
 * default policy's `KEYS_ALIAS_AUTH_GATED` RSA keypair, which requires
 * `setUserAuthenticationRequired(true)` — Android Keystore refuses to
 * create that key without a secure lock screen enrolled on the device
 * (a lockless device would degrade the write to the DEVICE_BOUND alias).
 * This is the first androidTest in this module to exercise that code path
 * (every existing androidTest avoids identity-key storage), so CI's
 * emulator setup enrolls one (`adb shell locksettings set-pin` in
 * `.github/workflows/kotlin-sdk-build.yml`) before running this suite.
 */
@RunWith(AndroidJUnit4::class)
class WalletStorageOwnershipTest {

    private lateinit var storage: WalletStorage
    private val walletA = ByteArray(32) { 0xA0.toByte() }
    private val walletB = ByteArray(32) { 0xB0.toByte() }

    @Before
    fun setUp() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        storage = WalletStorage(context)
    }

    @Test
    fun isOwnedByAnotherWalletSeesASiblingsDurableOwnerIndexEntry() = runBlocking {
        // Wallet B pre-stores an alias (e.g. an in-flight registration key)
        // before any public_keys row for it commits — exactly the state
        // removeWallet's committed-row-only check used to miss.
        storage.storePrivateKey("cafef00d", ByteArray(32) { 7 }, ownerWalletId = walletB)

        val ownedFromA = storage.withPrivateKeyExclusion {
            isOwnedByAnotherWallet("cafef00d", excludingWalletId = walletA)
        }
        assertTrue("wallet A must see B's durable claim", ownedFromA)

        val ownedFromB = storage.withPrivateKeyExclusion {
            isOwnedByAnotherWallet("cafef00d", excludingWalletId = walletB)
        }
        assertFalse("a wallet's own claim must not count as 'another wallet'", ownedFromB)
    }

    @Test
    fun isOwnedByAnotherWalletIsFalseWhenNoOwnerIndexClaimsTheAlias() = runBlocking {
        val owned = storage.withPrivateKeyExclusion {
            isOwnedByAnotherWallet("neverstored", excludingWalletId = walletA)
        }
        assertFalse(owned)
    }

    @Test
    fun storeVerifiedPrivateKeyTellsWhetherAnEntryExistedAndRecordsEveryOwner() = runBlocking {
        val privateKey = ByteArray(32) { 3 }
        // The shared DataStore outlives a run: start from no entry and no claims.
        storage.deletePrivateKeys(listOf("beefcafe"))

        assertFalse(
            "nothing was stored for the alias before the first store",
            storage.storeVerifiedPrivateKey("beefcafe", walletA, privateKey),
        )
        assertTrue(
            "the second store replaces an entry that existed",
            storage.storeVerifiedPrivateKey("beefcafe", walletB, privateKey),
        )

        // Both wallets are now discoverable owners of the shared alias.
        assertTrue(storage.ownedPrivateKeyAliases(walletA).contains("beefcafe"))
        assertTrue(storage.ownedPrivateKeyAliases(walletB).contains("beefcafe"))
    }

    @Test
    fun checkStoredPrivateKeyRecordsAClaimOnlyForAKeyTheCheckAccepts() = runBlocking {
        // Decrypting needs the DEVICE_BOUND policy: the auth-gated alias
        // would ask for a user authentication no test can give.
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val deviceBound = WalletStorage(context, KeySecurityPolicy.DEVICE_BOUND)
        val stored = ByteArray(32) { 8 }
        // The shared DataStore outlives a run: start from no entry and no claims.
        deviceBound.deletePrivateKeys(listOf("racealias", "neverstored"))
        deviceBound.storePrivateKey("racealias", stored, ownerWalletId = walletB)

        assertEquals(
            WalletStorage.StoredPrivateKeyCheck.REFUSED,
            deviceBound.checkStoredPrivateKey("racealias", ECDSA_SECP256K1, walletA) {
                IdentityPrivateKeyMatch.DOES_NOT_MATCH
            },
        )
        assertFalse(deviceBound.ownedPrivateKeyAliases(walletA).contains("racealias"))
        // A refusal at persist time records nothing next to the entry: the
        // key's own row records it, with its round.
        assertFalse(deviceBound.isPrivateKeyRejected("racealias", ECDSA_SECP256K1))
        assertTrue(deviceBound.isPrivateKeyDecryptable("racealias", ECDSA_SECP256K1))
        // A refusal at signing marks it, so the match below has a marker to clear.
        val read = requireNotNull(deviceBound.retrievePrivateKeyForSigning("racealias"))
        read.privateKey.fill(0)
        assertTrue(deviceBound.recordSignTimeRefusal("racealias", ECDSA_SECP256K1, read.storedBlob))
        assertTrue(deviceBound.isPrivateKeyRejected("racealias", ECDSA_SECP256K1))

        assertEquals(
            WalletStorage.StoredPrivateKeyCheck.USABLE,
            deviceBound.checkStoredPrivateKey("racealias", ECDSA_SECP256K1, walletA) {
                if (it.contentEquals(stored)) {
                    IdentityPrivateKeyMatch.MATCHES
                } else {
                    IdentityPrivateKeyMatch.DOES_NOT_MATCH
                }
            },
        )
        assertTrue(deviceBound.ownedPrivateKeyAliases(walletA).contains("racealias"))
        assertTrue(deviceBound.ownedPrivateKeyAliases(walletB).contains("racealias"))
        assertFalse("a match clears the marker", deviceBound.isPrivateKeyRejected("racealias", ECDSA_SECP256K1))
        assertArrayEquals("the entry is never rewritten", stored, deviceBound.retrievePrivateKey("racealias"))

        assertEquals(
            WalletStorage.StoredPrivateKeyCheck.ABSENT,
            deviceBound.checkStoredPrivateKey("neverstored", ECDSA_SECP256K1, walletA) {
                IdentityPrivateKeyMatch.MATCHES
            },
        )
    }

    // NOTE: a present-but-undecryptable legacy blob is not planted here.
    // WalletStorage's public API has no seam to write a raw legacy-shaped
    // blob (storePrivateKeyEntryLocked hardcodes the current RSA scheme), so
    // checkStoredPrivateKey's UNREADABLE outcome for it is covered on the JVM
    // tier (WalletStorageUpgradeMatrixTest, with a fake Keystore) and for a
    // replaced keypair below.

    @Test
    fun storePrivateKeyRejectsATombstonedWalletUntilCleared() = runBlocking {
        storage.withPrivateKeyExclusion { tombstoneWallet(walletA) }

        assertThrows(WalletTombstonedException::class.java) {
            runBlocking {
                storage.storePrivateKey("aa11bb22", ByteArray(32) { 5 }, ownerWalletId = walletA)
            }
        }
        assertFalse(
            "the rejected store must not have written anything",
            storage.hasPrivateKey("aa11bb22"),
        )

        storage.clearTombstone(walletA)
        // Re-import of the same (deterministic) wallet id must work again.
        storage.storePrivateKey("aa11bb22", ByteArray(32) { 5 }, ownerWalletId = walletA)
        assertTrue(storage.hasPrivateKey("aa11bb22"))
    }

    @Test
    fun checkStoredPrivateKeyLeavesAnEntryOfAReplacedKeysAliasUnresolved() = runBlocking {
        storage.storePrivateKey("d15ca4d3", ByteArray(32) { 4 }, ownerWalletId = walletA)
        assertTrue(storage.isPrivateKeyDecryptable("d15ca4d3"))

        // Simulate the POLICY alias being replaced (Keystore data loss + a
        // fresh key generated on next use, or a DataStore-only backup
        // restore reintroducing this exact blob onto a device with its own
        // key) — delete the entry directly so the old RSA-shaped blob now
        // sits under a keypair that never encrypted it. The default-policy
        // storage writes under KEYS_ALIAS_AUTH_GATED (the legacy KEYS_ALIAS
        // is read-only and never wrote this blob).
        val keyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        keyStore.deleteEntry(KeystoreManager.KEYS_ALIAS_AUTH_GATED)

        assertFalse(
            "an RSA-shaped blob encrypted under a replaced keypair must not be trusted by shape alone",
            storage.isPrivateKeyDecryptable("d15ca4d3"),
        )

        var keyChecks = 0
        val check = storage.checkStoredPrivateKey("d15ca4d3", ECDSA_SECP256K1, ownerWalletId = walletA) {
            keyChecks++
            IdentityPrivateKeyMatch.MATCHES
        }
        assertEquals(WalletStorage.StoredPrivateKeyCheck.UNREADABLE, check)
        assertEquals("nothing decrypted, nothing to check", 0, keyChecks)
        assertTrue("an unreadable entry is left as it is", storage.hasPrivateKey("d15ca4d3"))

        // A key Rust derived and checked replaces it, and the store reports
        // that an entry existed.
        assertTrue(storage.storeVerifiedPrivateKey("d15ca4d3", walletA, ByteArray(32) { 6 }))
        assertTrue(storage.isPrivateKeyDecryptable("d15ca4d3"))
    }

    @Test
    fun retrievePrivateKeyRejectsBlobFromReplacedKeysAlias() = runBlocking {
        storage.storePrivateKey("57a1eb10", ByteArray(32) { 5 }, ownerWalletId = walletA)

        // The ciphertext remains RSA-shaped after alias replacement, but it
        // belongs to the deleted keypair. A stable mismatch is a re-derive
        // signal, not an invitation to attempt OAEP with the replacement
        // private key and surface a provider-specific decryption failure.
        val keyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        keyStore.deleteEntry(KeystoreManager.KEYS_ALIAS_AUTH_GATED)

        assertNull(storage.retrievePrivateKey("57a1eb10"))
    }

    @Test
    fun capabilityProbeDoesNotRegenerateAMissingKeysAlias() = runBlocking {
        storage.storePrivateKey("9c0ffee0", ByteArray(32) { 4 }, ownerWalletId = walletA)

        // Deleting the policy alias is exactly what invalidation cleanup
        // does. The signer capability probe reaches this through canSignWith
        // on a Rust callback thread, so it must stay read-only: report the
        // blob unusable WITHOUT falling through to key generation for a
        // fresh RSA-2048 pair under the process-wide lock (which would block
        // that thread and mutate Keystore state on a mere probe).
        val keyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        keyStore.deleteEntry(KeystoreManager.KEYS_ALIAS_AUTH_GATED)

        assertFalse(storage.isPrivateKeyDecryptable("9c0ffee0"))
        assertNull(
            "capability probe must not regenerate the policy alias",
            keyStore.getCertificate(KeystoreManager.KEYS_ALIAS_AUTH_GATED),
        )
    }

    @Test
    fun keysAliasEncryptionCarriesTheFingerprintOfItsEncryptionKey() {
        val keystore = KeystoreManager()
        val alias = KeystoreManager.KEYS_ALIAS_AUTH_GATED

        val encrypted = keystore.encryptForIdentityKeysAlias(alias, ByteArray(32) { 6 })

        // The returned fingerprint (and producing alias) is a snapshot of
        // the exact key the ciphertext was produced with, not a live
        // re-read of the alias.
        assertEquals(keystore.keysAliasFingerprint(alias), encrypted.keyFingerprint)
        assertEquals(alias, encrypted.alias)

        // Rotating the alias afterward must not retroactively change what the
        // blob claims: were the fingerprint re-derived from the current alias
        // instead of captured at encrypt time, this would still match the new
        // key and the mislabel race (old-key ciphertext, new-key fingerprint)
        // would be reachable. It must stay bound to the retired key.
        val keyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        keyStore.deleteEntry(alias)

        assertNotEquals(keystore.keysAliasFingerprint(alias), encrypted.keyFingerprint)
    }

    @Test
    fun staleInvalidationCleanupDoesNotDeleteAReplacementKeysAlias() {
        val keystore = KeystoreManager()
        val alias = KeystoreManager.KEYS_ALIAS_AUTH_GATED
        val invalidatedGeneration = keystore.keysAliasFingerprint(alias)

        // Model another invalidated decryptor winning the cleanup race, then
        // a writer regenerating the policy alias before this stale decryptor
        // gets the lock. Its cleanup must not orphan ciphertext written
        // under the replacement generation.
        val keyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        keyStore.deleteEntry(alias)
        val replacementGeneration = keystore.keysAliasFingerprint(alias)
        assertNotEquals(invalidatedGeneration, replacementGeneration)

        assertFalse(
            keystore.deleteIdentityKeysAliasIfCurrentGeneration(alias, invalidatedGeneration),
        )
        assertEquals(replacementGeneration, keystore.keysAliasFingerprint(alias))
    }

    @Test
    fun verifiedStoreAndStoredKeyCheckRejectATombstonedWallet() {
        // Block body, not `= runBlocking { ... }`: assertThrows returns the
        // caught exception (not Unit), so an expression-body function ending
        // in it infers a non-Unit return type — JUnit's runtime validator
        // rejects @Test methods that aren't void (caught this the hard way:
        // it compiles fine but fails at connectedDebugAndroidTest time).
        runBlocking {
            storage.withPrivateKeyExclusion { tombstoneWallet(walletB) }

            assertThrows(WalletTombstonedException::class.java) {
                runBlocking {
                    storage.storeVerifiedPrivateKey("11223344", walletB, ByteArray(32) { 2 })
                }
            }
            assertThrows(WalletTombstonedException::class.java) {
                runBlocking {
                    storage.checkStoredPrivateKey("11223344", ECDSA_SECP256K1, walletB) {
                        IdentityPrivateKeyMatch.MATCHES
                    }
                }
            }
            assertFalse(storage.hasPrivateKey("11223344"))
        }
    }

    private companion object {
        /** The key type the stored-key checks here are made for. */
        const val ECDSA_SECP256K1 = 0
    }
}
