package org.dashfoundation.dashsdk.wallet

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.config.SdkConfig
import org.dashfoundation.dashsdk.ffi.SignerNative
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.security.AdditionalSigningKey
import org.dashfoundation.dashsdk.security.KeySecurityPolicy
import org.dashfoundation.dashsdk.security.KeystoreSigner
import org.dashfoundation.dashsdk.security.WalletStorage
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

/**
 * [PlatformWalletManager.withAdditionalSigningKeys] on a device, through the manager's own
 * signer factory and Rust's real signature: the block gets a signer made for the call, not
 * the manager's, which signs with the added key while the block runs; the manager's signer
 * never holds the key; and the call's signer is freed when the block returns or throws.
 *
 * The signature must equal the one Rust makes from the key directly
 * (`dashcore::signer::sign` is RFC 6979 deterministic).
 */
@RunWith(AndroidJUnit4::class)
class WithAdditionalSigningKeysTest {

    /** The secret 1 and its compressed secp256k1 public key (the generator point). */
    private val appPrivateKey = ByteArray(32).also { it[31] = 1 }
    private val appPublicKey = hex("0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")
    private val payload = "identity update payload".toByteArray()

    /** DPP `KeyType::ECDSA_SECP256K1`. */
    private val ecdsaSecp256k1 = 0

    /** The signer vtable's platform-address tag. */
    private val platformAddressKeyType = 0xFF

    private lateinit var database: DashDatabase
    private lateinit var storage: WalletStorage
    private lateinit var sdk: Sdk

    @Before
    fun setUp() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        database = DashDatabase.createInMemory(context)
        storage = WalletStorage(context, KeySecurityPolicy.DEVICE_BOUND)
        sdk = runBlocking { Sdk.create(SdkConfig(network = Network.TESTNET)) }
    }

    @After
    fun tearDown() {
        runCatching { sdk.close() }
        database.close()
    }

    @Test
    fun shouldSignWithAnAddedKeyOnlyThroughTheCallsOwnSigner() = runBlocking<Unit> {
        val expected = SignerNative.signWithIdentityPrivateKey(
            ecdsaSecp256k1,
            appPublicKey,
            appPrivateKey,
            Network.TESTNET.ffiValue,
            payload,
        )
        assertNotNull(expected)
        var escaped: KeystoreSigner? = null
        PlatformWalletManager(sdk, Network.TESTNET, database, storage).use { manager ->
            val managerSigner = manager.signerForTesting
            val keys = listOf(AdditionalSigningKey(appPublicKey, appPrivateKey))

            val result = manager.withAdditionalSigningKeysSigner(keys) { dedicated ->
                escaped = dedicated
                assertNotEquals(manager.signerHandle, dedicated.nativeHandle)
                assertTrue(dedicated.canSignWith(appPublicKey, ecdsaSecp256k1))
                // The manager's signer, which concurrent wallet operations use, does not.
                assertFalse(managerSigner.canSignWith(appPublicKey, ecdsaSecp256k1))

                val completion =
                    dedicated.signWithStoredKeyForTesting(appPublicKey, ecdsaSecp256k1, payload)
                assertNull(completion.message, completion.message)
                assertArrayEquals(expected, completion.signature)

                val refused =
                    managerSigner.signWithStoredKeyForTesting(appPublicKey, ecdsaSecp256k1, payload)
                assertNull(refused.signature)
                assertEquals(SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE, refused.code)
                "done"
            }
            assertEquals("done", result)

            // The public entry hands out that signer's handle, and nothing else.
            val handle = manager.withAdditionalSigningKeys(keys) { it }
            assertNotEquals(manager.signerHandle, handle)
            assertFalse(managerSigner.canSignWith(appPublicKey, ecdsaSecp256k1))
        }
        // The call's signer was freed with its call.
        assertThrows(IllegalStateException::class.java) { escaped!!.nativeHandle }
    }

    /**
     * A platform-address request (`0xFF`) for a held key's bytes is signed with that key through
     * Rust's single-key signer, unchecked, as Swift's `RawKeySigner.sign` does; the signature is
     * the one Rust makes from the same secret for an ECDSA_SECP256K1 identity key (both are
     * `dashcore::signer::sign` over the data). The manager's signer does not answer for the hash.
     */
    @Test
    fun shouldSignAPlatformAddressRequestWithAKeyHeldUnderItsHash() = runBlocking<Unit> {
        val addressHash = ByteArray(20) { 0x61 }
        val expected = SignerNative.signWithIdentityPrivateKey(
            ecdsaSecp256k1,
            appPublicKey,
            appPrivateKey,
            Network.TESTNET.ffiValue,
            payload,
        )
        assertNotNull(expected)
        PlatformWalletManager(sdk, Network.TESTNET, database, storage).use { manager ->
            val managerSigner = manager.signerForTesting
            val keys = listOf(AdditionalSigningKey(addressHash, appPrivateKey))
            manager.withAdditionalSigningKeysSigner(keys) { dedicated ->
                assertTrue(dedicated.canSignWith(addressHash, platformAddressKeyType))
                assertFalse(managerSigner.canSignWith(addressHash, platformAddressKeyType))
                val completion =
                    dedicated.signWithStoredKeyForTesting(addressHash, platformAddressKeyType, payload)
                assertNull(completion.message, completion.message)
                assertArrayEquals(expected, completion.signature)
            }
        }
    }

    @Test
    fun shouldFreeTheCallsSignerWhenTheBlockThrows() = runBlocking<Unit> {
        var escaped: KeystoreSigner? = null
        PlatformWalletManager(sdk, Network.TESTNET, database, storage).use { manager ->
            val keys = listOf(AdditionalSigningKey(appPublicKey, appPrivateKey))
            val thrown = assertThrows(IllegalArgumentException::class.java) {
                runBlocking {
                    manager.withAdditionalSigningKeysSigner(keys) { dedicated ->
                        escaped = dedicated
                        throw IllegalArgumentException("the operation failed")
                    }
                }
            }
            assertEquals("the operation failed", thrown.message)
            assertThrows(IllegalStateException::class.java) { escaped!!.nativeHandle }
            assertFalse(escaped!!.canSignWith(appPublicKey, ecdsaSecp256k1))
            // The manager is unaffected and serves another call.
            assertTrue(manager.withAdditionalSigningKeys(keys) { it != 0L })
        }
        assertArrayEquals("the caller's array is not zeroed", ByteArray(32).also { it[31] = 1 }, appPrivateKey)
    }

    private fun hex(s: String): ByteArray = ByteArray(s.length / 2) { s.substring(it * 2, it * 2 + 2).toInt(16).toByte() }
}
