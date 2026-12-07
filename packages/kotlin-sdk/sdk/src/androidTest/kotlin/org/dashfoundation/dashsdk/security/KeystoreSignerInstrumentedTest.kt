package org.dashfoundation.dashsdk.security

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.ffi.NativeLoader
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.junit.After
import org.dashfoundation.dashsdk.ffi.SignerNative
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import java.security.KeyStore
import java.security.MessageDigest

/**
 * Native/device coverage for [KeystoreSigner]'s synchronous capability
 * boundary. Constructing the signer creates a Rust handle immediately, and
 * identity-key health depends on AndroidKeyStore, so a local JVM fixture
 * would hide both dependencies this check must coexist with in production.
 */
@RunWith(AndroidJUnit4::class)
class KeystoreSignerInstrumentedTest {

    private lateinit var database: DashDatabase
    private lateinit var storage: WalletStorage

    @Before
    fun setUp() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        database = DashDatabase.createInMemory(context)
        storage = WalletStorage(context)
        NativeLoader.ensureLoaded()
    }

    @After
    fun tearDown() {
        database.close()
    }

    @Test
    fun canSignWithRejectsAKeyEncryptedUnderAReplacedKeysAlias() = runBlocking {
        val publicKey = ByteArray(33) { index -> if (index == 0) 0x02 else index.toByte() }
        val publicKeyHex = publicKey.joinToString("") { "%02x".format(it) }
        storage.storePrivateKey(publicKeyHex, ByteArray(32) { 7 })

        KeystoreSigner(
            storage = storage,
            network = Network.TESTNET,
            biometricGate = null,
            platformAddressDao = database.platformAddressDao(),
        ).use { signer ->
            assertTrue(signer.canSignWith(publicKey, keyType = 0))

            // The DataStore entry still exists after a Keystore replacement,
            // but the replacement private key can never decrypt it. Capability
            // must describe signability, not mere ciphertext presence. The
            // default-policy storage writes under KEYS_ALIAS_AUTH_GATED.
            val keyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
            keyStore.deleteEntry(KeystoreManager.KEYS_ALIAS_AUTH_GATED)

            assertFalse(signer.canSignWith(publicKey, keyType = 0))
        }
    }

    /**
     * Rust decides which key types a stored private key signs
     * ([SignerNative.identityPrivateKeySignsKeyType]). An entry stored under
     * a key of a type it does not sign (BLS, BIP13 script hash, EdDSA,
     * ML-KEM, ECDSA P-384, ML-DSA-65 ECDSA P-384) is neither reported
     * signable nor signed, before it is decrypted. Under a post-quantum
     * signing type (ML-DSA-65, SLH-DSA-SHA2-128s, ML-DSA-65 Hash256,
     * ML-DSA-44) the
     * entry is reported signable, but the stored bytes are not the private
     * key of this 32-byte key, so Rust refuses to sign and the request
     * completes as key unavailable rather than with a signature of any
     * scheme. The entry itself is stored and decryptable throughout.
     */
    /**
     * Storage whose identity keys decrypt without the device-unlock window. CI unlocks the
     * emulator once for the whole run, and auth-gated keys decrypt only within 30 s of that, so a
     * test that checks what the signer does with a stored key must not depend on the window.
     */
    private fun deviceBoundStorage(): WalletStorage =
        WalletStorage(
            InstrumentationRegistry.getInstrumentation().targetContext,
            KeySecurityPolicy.DEVICE_BOUND,
        )

    @Test
    fun signsAStoredKeyOnlyForATypeRustSignsAndOnlyWhenItIsTheKeys() = runBlocking {
        val deviceBound = deviceBoundStorage()
        val publicKey = ByteArray(32) { index -> (index + 1).toByte() }
        val publicKeyHex = publicKey.joinToString("") { "%02x".format(it) }
        deviceBound.storePrivateKey(publicKeyHex, ByteArray(32) { 7 })
        val payload = ByteArray(40) { 3 }

        KeystoreSigner(
            storage = deviceBound,
            network = Network.TESTNET,
            biometricGate = null,
            platformAddressDao = database.platformAddressDao(),
        ).use { signer ->
            // BLS12_381, BIP13_SCRIPT_HASH, EDDSA_25519_HASH160, ML_KEM_768,
            // ML_KEM_1024, ECDSA_P384, ML_DSA_65_ECDSA_P384.
            for (keyType in listOf(1, 3, 4, 6, 7, 10, 11)) {
                assertFalse("key type $keyType", signer.canSignWith(publicKey, keyType))
                val refused = signer.signWithStoredKeyForTesting(publicKey, keyType, payload)
                assertNull("key type $keyType", refused.signature)
                assertEquals(
                    "key type $keyType",
                    SignerNative.SIGNER_ERROR_CODE_GENERIC,
                    refused.code,
                )
                assertNotNull("key type $keyType", refused.message)
            }

            // ML_DSA_65, SLH_DSA_SHA2_128S, ML_DSA_65_HASH256, ML_DSA_44.
            for (keyType in listOf(5, 8, 9, 12)) {
                assertTrue("key type $keyType", signer.canSignWith(publicKey, keyType))
            }
            // Signing decrypts the auth-gated entry, which the CI emulator allows only within
            // KeystoreManager.AUTH_VALIDITY_SECONDS (30 s) of its single unlock, for every
            // Keystore test after this one too. Rust's check of an SLH_DSA_SHA2_128S seed
            // generates its key pair, which takes seconds in a debug build, so the refusal is
            // exercised with the two ML-DSA-65 forms and ML-DSA-44 only; it is the same Rust
            // check.
            for (keyType in listOf(5, 9, 12)) {
                val refused = signer.signWithStoredKeyForTesting(publicKey, keyType, payload)
                assertNull("key type $keyType", refused.signature)
                assertEquals(
                    "key type $keyType",
                    SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE,
                    refused.code,
                )
            }

            // Not for want of an entry: the stored key is kept. Rust's refusal
            // is recorded for each refused type, against the blob that was
            // decrypted, so the signer no longer offers the key as those
            // types; a type that was not refused is still offered.
            assertTrue(deviceBound.hasPrivateKey(publicKeyHex))
            for (keyType in listOf(5, 9)) {
                assertTrue("key type $keyType", deviceBound.isPrivateKeyRejected(publicKeyHex, keyType))
                assertFalse("key type $keyType", signer.canSignWith(publicKey, keyType))
            }
            assertFalse(deviceBound.isPrivateKeyRejected(publicKeyHex, 8))
            assertTrue(signer.canSignWith(publicKey, 8))
        }
        deviceBound.deletePrivateKey(publicKeyHex)
    }

    /**
     * A request a stale [KeystoreSigner.registerAlias] mapping sends to
     * another key's entry is refused: Rust compares that entry's private key
     * with the requested key, which it is not, and the request completes as
     * key unavailable. The refusal is not kept against the entry it read,
     * which holds its own key's valid private key: a direct request for that
     * key, through this signer or one that never registered the alias, is
     * still offered and signs.
     */
    @Test
    fun aRefusalThroughAStaleAliasLeavesTheAliasDestinationUsable() = runBlocking {
        val deviceBound = deviceBoundStorage()
        fun hex(value: String) = ByteArray(value.length / 2) { index ->
            value.substring(index * 2, index * 2 + 2).toInt(16).toByte()
        }
        // The secp256k1 private key 1 and its public key (the generator,
        // compressed), and the public key of the private key 2.
        val privateKeyOne = ByteArray(32).also { it[31] = 1 }
        val keyOneHex = "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798"
        val keyTwoHex = "02c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5"
        val keyOne = hex(keyOneHex)
        val keyTwo = hex(keyTwoHex)
        val ecdsaSecp256k1 = 0
        val payload = ByteArray(40) { 3 }
        // The shared DataStore outlives a run.
        deviceBound.deletePrivateKeys(listOf(keyOneHex, keyTwoHex))
        deviceBound.storePrivateKey(keyOneHex, privateKeyOne)

        fun signer() = KeystoreSigner(
            storage = deviceBound,
            network = Network.TESTNET,
            biometricGate = null,
            platformAddressDao = database.platformAddressDao(),
        )
        signer().use { aliased ->
            aliased.registerAlias(keyTwoHex, keyOneHex)
            val refused = aliased.signWithStoredKeyForTesting(keyTwo, ecdsaSecp256k1, payload)
            assertNull(refused.signature)
            assertEquals(SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE, refused.code)

            assertFalse(
                "the refusal is not kept against key one's entry",
                deviceBound.isPrivateKeyRejected(keyOneHex, ecdsaSecp256k1),
            )
            assertTrue(aliased.canSignWith(keyOne, ecdsaSecp256k1))
            val signed = aliased.signWithStoredKeyForTesting(keyOne, ecdsaSecp256k1, payload)
            assertNotNull("no signature: ${signed.message}", signed.signature)
        }
        signer().use { direct ->
            assertTrue(direct.canSignWith(keyOne, ecdsaSecp256k1))
        }
        deviceBound.deletePrivateKey(keyOneHex)
    }

    /**
     * A refusal of the entry stored under the requested bytes, which
     * WalletStorage keeps, is handed to the refusal callback with the
     * storage key and the requested key type: here key one's entry holds the
     * secp256k1 private key 2, which is not key one's. The request still
     * completes as key unavailable when the callback fails. A refusal through
     * a stale [KeystoreSigner.registerAlias] mapping is not kept and is not
     * handed over.
     */
    @Test
    fun aKeptRefusalOfTheRequestedKeysOwnEntryIsHandedToTheRefusalCallback() = runBlocking {
        val deviceBound = deviceBoundStorage()
        fun hex(value: String) = ByteArray(value.length / 2) { index ->
            value.substring(index * 2, index * 2 + 2).toInt(16).toByte()
        }
        // The secp256k1 private keys 1 and 2, and their public keys
        // (compressed).
        val privateKeyOne = ByteArray(32).also { it[31] = 1 }
        val privateKeyTwo = ByteArray(32).also { it[31] = 2 }
        val keyOneHex = "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798"
        val keyTwoHex = "02c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5"
        val keyOne = hex(keyOneHex)
        val keyTwo = hex(keyTwoHex)
        val ecdsaSecp256k1 = 0
        val payload = ByteArray(40) { 3 }
        // The shared DataStore outlives a run.
        deviceBound.deletePrivateKeys(listOf(keyOneHex, keyTwoHex))
        deviceBound.storePrivateKey(keyOneHex, privateKeyTwo)

        val handedOver = mutableListOf<Pair<String, Int>>()
        var failCallback = false
        fun signer() = KeystoreSigner(
            storage = deviceBound,
            network = Network.TESTNET,
            biometricGate = null,
            platformAddressDao = database.platformAddressDao(),
            onSigningKeyInvalidated = null,
            onSigningKeyRefused = { pubkeyHex, keyType ->
                handedOver += pubkeyHex to keyType
                if (failCallback) throw IllegalStateException("bookkeeping failed")
            },
        )
        signer().use { direct ->
            val refused = direct.signWithStoredKeyForTesting(keyOne, ecdsaSecp256k1, payload)
            assertNull(refused.signature)
            assertEquals(SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE, refused.code)
            assertTrue(deviceBound.isPrivateKeyRejected(keyOneHex, ecdsaSecp256k1))
            assertEquals(listOf(keyOneHex to ecdsaSecp256k1), handedOver)

            failCallback = true
            val again = direct.signWithStoredKeyForTesting(keyOne, ecdsaSecp256k1, payload)
            assertEquals(
                "a failing callback does not eat the completion",
                SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE,
                again.code,
            )
            assertEquals(2, handedOver.size)
        }

        // Key one's entry now holds its own private key; a request for key
        // two through a stale alias reads it and is refused, but the refusal
        // is not kept and not handed over.
        failCallback = false
        handedOver.clear()
        deviceBound.storePrivateKey(keyOneHex, privateKeyOne)
        signer().use { aliased ->
            aliased.registerAlias(keyTwoHex, keyOneHex)
            val refused = aliased.signWithStoredKeyForTesting(keyTwo, ecdsaSecp256k1, payload)
            assertEquals(SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE, refused.code)
            assertTrue("nothing is handed over through an alias", handedOver.isEmpty())
        }
        deviceBound.deletePrivateKey(keyOneHex)
        privateKeyOne.fill(0)
        privateKeyTwo.fill(0)
    }

    /**
     * A post-quantum key whose seed is stored signs through the ordinary
     * signer path: an ML-DSA-65 Hash256 key (type 9), whose data is the
     * SHA-256 of the 1,952-byte ML-DSA-65 public key of the seed, signs with
     * that public key in front of the 3,309-byte signature, 5,261 bytes in
     * all. The public key Rust puts in front hashes to the key's data.
     * ML-DSA-65 keeps the test inside the CI emulator's 30 s Keystore auth
     * window (see the test above); SLH-DSA-SHA2-128s would not.
     */
    @Test
    fun signsAStoredMlDsa65Hash256SeedWithThePublicKeyInFront() = runBlocking {
        val deviceBound = deviceBoundStorage()
        val seed = ByteArray(32) { 0x2a }
        // `KeyType::ML_DSA_65_HASH256.public_key_data_from_private_key_data(&[0x2a; 32])`.
        val publicKeyHex = "b7acce2ddb11f8cc1aa46e2bafac6eacfa2b732ef192bd636ad8d3a56d649c66"
        val publicKey = ByteArray(32) { index ->
            publicKeyHex.substring(index * 2, index * 2 + 2).toInt(16).toByte()
        }
        deviceBound.storePrivateKey(publicKeyHex, seed)
        val payload = ByteArray(40) { 3 }

        KeystoreSigner(
            storage = deviceBound,
            network = Network.TESTNET,
            biometricGate = null,
            platformAddressDao = database.platformAddressDao(),
        ).use { signer ->
            val signed = signer.signWithStoredKeyForTesting(publicKey, keyType = 9, payload)
            assertEquals(SignerNative.SIGNER_ERROR_CODE_GENERIC, signed.code)
            val signature = signed.signature
            assertNotNull("no signature: ${signed.message}", signature)
            assertEquals(5261, signature!!.size)
            assertArrayEquals(
                publicKey,
                MessageDigest.getInstance("SHA-256").digest(signature.copyOfRange(0, 1952)),
            )
        }
        deviceBound.deletePrivateKey(publicKeyHex)
    }
}
