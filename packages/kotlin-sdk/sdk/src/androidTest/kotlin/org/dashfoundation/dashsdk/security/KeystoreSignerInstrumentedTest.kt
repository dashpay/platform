package org.dashfoundation.dashsdk.security

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.ffi.NativeLoader
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.junit.After
import org.dashfoundation.dashsdk.ffi.SignerNative
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import java.security.KeyStore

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
     * The stored-key path signs ECDSA whatever it is handed, so an entry
     * stored under a key of another type (here the 32-byte public key of an
     * SLH_DSA_SHA2_128S key, type 8) is neither reported signable nor
     * signed: it would come back as a 65-byte ECDSA signature Platform
     * refuses. The entry itself is stored and decryptable, so the refusal is
     * about the key type alone, and it is Rust's
     * ([SignerNative.storedKeySignerSupportsKeyType]).
     */
    @Test
    fun refusesAStoredKeyOfATypeTheEcdsaHelperDoesNotSignFor() = runBlocking {
        val publicKey = ByteArray(32) { index -> (index + 1).toByte() }
        val publicKeyHex = publicKey.joinToString("") { "%02x".format(it) }
        storage.storePrivateKey(publicKeyHex, ByteArray(32) { 7 })
        val payload = ByteArray(40) { 3 }

        KeystoreSigner(
            storage = storage,
            network = Network.TESTNET,
            biometricGate = null,
            platformAddressDao = database.platformAddressDao(),
        ).use { signer ->
            // BLS12_381, ML_DSA_65, ML_KEM_768, ML_KEM_1024, SLH_DSA_SHA2_128S,
            // ML_DSA_65_HASH256, ECDSA_P384, ML_DSA_65_ECDSA_P384.
            for (keyType in listOf(1, 5, 6, 7, 8, 9, 10, 11)) {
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

            // Not for want of an entry: the stored key is there and decrypts.
            assertTrue(storage.isPrivateKeyDecryptable(publicKeyHex))
        }
        storage.deletePrivateKey(publicKeyHex)
    }
}
