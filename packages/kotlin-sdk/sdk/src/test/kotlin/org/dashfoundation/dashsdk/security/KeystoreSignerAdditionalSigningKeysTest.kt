package org.dashfoundation.dashsdk.security

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.NativeSignerBridge
import org.dashfoundation.dashsdk.ffi.SignerNative
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.persistence.RoundTripKeystore
import org.dashfoundation.dashsdk.persistence.toHex
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * [KeystoreSigner.withAdditionalSigningKeys] on the JVM, with a real [WalletStorage] and a
 * stand-in for Rust's signing calls ([FakeSignerNative]), so a request goes through the
 * signer's own dispatcher ([KeystoreSigner.signWithStoredKeyForTesting]). The Kotlin side of
 * `KeychainSignerAdditionalSigningKeysTests.swift`.
 */
@RunWith(RobolectricTestRunner::class)
class KeystoreSignerAdditionalSigningKeysTest {

    private lateinit var context: Context
    private lateinit var db: DashDatabase
    private lateinit var storage: WalletStorage
    private val native = FakeSignerNative()
    private val bookkeeping = RecordingBookkeeping()

    private val appKey = ByteArray(33) { 0x21 }
    private val appPrivateKey = ByteArray(32) { 0x31 }
    private val payload = ByteArray(40) { 3 }

    @Before
    fun setUp() {
        context = ApplicationProvider.getApplicationContext()
        db = DashDatabase.createInMemory(context)
        storage = WalletStorage(context, RoundTripKeystore())
        runBlocking { storage.deleteAll() }
        native.privateKeys[ECDSA_SECP256K1 to appKey.toHex()] = appPrivateKey.copyOf()
    }

    @After
    fun tearDown() {
        db.close()
    }

    private fun identitySigner(): KeystoreSigner = KeystoreSigner.forIdentityKeys(
        storage = storage,
        network = Network.TESTNET,
        biometricGate = null,
        platformAddressDao = db.platformAddressDao(),
        bookkeeping = bookkeeping,
        native = native,
    )

    @Test
    fun shouldSignWithAnAdditionalKeyOnlyInsideItsScope() = runBlocking<Unit> {
        identitySigner().use { signer ->
            assertFalse(signer.canSignWith(appKey, ECDSA_SECP256K1))

            signer.withAdditionalSigningKeys(listOf(AdditionalSigningKey(appKey, appPrivateKey))) {
                assertTrue(signer.canSignWith(appKey, ECDSA_SECP256K1))
                val signed = signer.signWithStoredKeyForTesting(appKey, ECDSA_SECP256K1, payload)
                assertArrayEquals(payload + byteArrayOf(ECDSA_SECP256K1.toByte()), signed.signature)
            }

            assertFalse(signer.canSignWith(appKey, ECDSA_SECP256K1))
            val after = signer.signWithStoredKeyForTesting(appKey, ECDSA_SECP256K1, payload)
            assertNull(after.signature)
            assertEquals(SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE, after.code)
        }
        assertTrue("nothing is recorded about a held key", bookkeeping.calls.isEmpty())
    }

    @Test
    fun shouldCompleteAWrongPrivateKeyAsUnavailableAndRecordNothing() = runBlocking<Unit> {
        identitySigner().use { signer ->
            signer.withAdditionalSigningKeys(listOf(AdditionalSigningKey(appKey, ByteArray(32) { 0x7F }))) {
                val refused = signer.signWithStoredKeyForTesting(appKey, ECDSA_SECP256K1, payload)
                assertNull(refused.signature)
                assertEquals(SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE, refused.code)
                assertTrue(
                    refused.message,
                    refused.message!!.contains(DashSdkError.PlatformWallet.SigningKeyUnavailable.MESSAGE_MARKER),
                )
                // Still offered: no rejected marker is written for a held key.
                assertTrue(signer.canSignWith(appKey, ECDSA_SECP256K1))
            }
        }
        assertTrue(bookkeeping.calls.isEmpty())
    }

    @Test
    fun shouldZeroHeldKeysWhenTheScopeEndsAndWhenItThrows() = runBlocking<Unit> {
        identitySigner().use { signer ->
            signer.withAdditionalSigningKeys(listOf(AdditionalSigningKey(appKey, appPrivateKey))) {
                signer.signWithStoredKeyForTesting(appKey, ECDSA_SECP256K1, payload)
            }
            val returned = native.lastPrivateKey!!
            assertTrue("zeroed after the scope returned", returned.all { it == 0.toByte() })

            val failure = assertThrows(IllegalStateException::class.java) {
                runBlocking {
                    signer.withAdditionalSigningKeys(listOf(AdditionalSigningKey(appKey, appPrivateKey))) {
                        signer.signWithStoredKeyForTesting(appKey, ECDSA_SECP256K1, payload)
                        error("the operation failed")
                    }
                }
            }
            assertEquals("the operation failed", failure.message)
            assertTrue("zeroed after the scope threw", native.lastPrivateKey!!.all { it == 0.toByte() })
            assertFalse(signer.canSignWith(appKey, ECDSA_SECP256K1))
        }
    }

    @Test
    fun shouldCopyTheKeysAndLeaveTheCallersArraysAlone() = runBlocking<Unit> {
        val callerPrivateKey = appPrivateKey.copyOf()
        identitySigner().use { signer ->
            signer.withAdditionalSigningKeys(listOf(AdditionalSigningKey(appKey, callerPrivateKey))) {
                callerPrivateKey.fill(0)
                val signed = signer.signWithStoredKeyForTesting(appKey, ECDSA_SECP256K1, payload)
                assertTrue("the scope signs with its own copy", signed.signature != null)
            }
        }
        val untouched = appPrivateKey.copyOf()
        identitySigner().use { signer ->
            signer.withAdditionalSigningKeys(listOf(AdditionalSigningKey(appKey, untouched))) {}
        }
        assertArrayEquals("the caller's array is not zeroed by the scope", appPrivateKey, untouched)
    }

    @Test
    fun shouldLetTheInnermostScopeWinForTheSameKeyUntilItEnds() = runBlocking<Unit> {
        identitySigner().use { signer ->
            signer.withAdditionalSigningKeys(listOf(AdditionalSigningKey(appKey, appPrivateKey))) {
                signer.withAdditionalSigningKeys(listOf(AdditionalSigningKey(appKey, ByteArray(32) { 0x7F }))) {
                    val inner = signer.signWithStoredKeyForTesting(appKey, ECDSA_SECP256K1, payload)
                    assertEquals(SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE, inner.code)
                }
                val outer = signer.signWithStoredKeyForTesting(appKey, ECDSA_SECP256K1, payload)
                assertTrue("the outer scope's key signs again", outer.signature != null)
            }
            assertFalse(signer.canSignWith(appKey, ECDSA_SECP256K1))
        }
    }

    @Test
    fun shouldKeepSigningWithAStoredWalletKeyInsideAScope() = runBlocking<Unit> {
        val walletKey = ByteArray(33) { 0x41 }
        val walletPrivateKey = ByteArray(32) { 0x51 }
        storage.storePrivateKey(walletKey.toHex(), walletPrivateKey, ownerWalletId = ByteArray(32) { 1 })
        native.privateKeys[ECDSA_SECP256K1 to walletKey.toHex()] = walletPrivateKey.copyOf()
        identitySigner().use { signer ->
            signer.withAdditionalSigningKeys(listOf(AdditionalSigningKey(appKey, appPrivateKey))) {
                val wallet = signer.signWithStoredKeyForTesting(walletKey, ECDSA_SECP256K1, payload)
                assertTrue(wallet.signature != null)
                val app = signer.signWithStoredKeyForTesting(appKey, ECDSA_SECP256K1, payload)
                assertTrue(app.signature != null)
            }
        }
    }

    @Test
    fun shouldRefuseAKeyTypeRustDoesNotSignEvenWhenHeld() = runBlocking<Unit> {
        identitySigner().use { signer ->
            signer.withAdditionalSigningKeys(listOf(AdditionalSigningKey(appKey, appPrivateKey))) {
                assertFalse(signer.canSignWith(appKey, BLS12_381))
                val refused = signer.signWithStoredKeyForTesting(appKey, BLS12_381, payload)
                assertNull(refused.signature)
                assertEquals(SignerNative.SIGNER_ERROR_CODE_GENERIC, refused.code)
            }
        }
        assertNull("no private key reached Rust", native.lastPrivateKey)
    }

    @Test
    fun shouldRefuseToHoldKeysOnASignerOfOneBoundKey() = runBlocking<Unit> {
        KeystoreSigner.forBoundKey(
            storage, Network.TESTNET, null, db.platformAddressDao(),
            KeystoreSigner.BoundKey(ByteArray(20) { 9 }, KeystoreSigner.KEY_TYPE_ECDSA_HASH160, "mnvoting.x"),
            native,
        ).use { bound ->
            assertThrows(IllegalStateException::class.java) {
                runBlocking { bound.withAdditionalSigningKeys(listOf(AdditionalSigningKey(appKey, appPrivateKey))) {} }
            }
        }
    }

    @Test
    fun shouldZeroKeysStillHeldWhenTheSignerCloses() = runBlocking<Unit> {
        val signer = identitySigner()
        signer.withAdditionalSigningKeys(listOf(AdditionalSigningKey(appKey, appPrivateKey))) {
            signer.signWithStoredKeyForTesting(appKey, ECDSA_SECP256K1, payload)
            val held = native.lastPrivateKey!!
            assertFalse(held.all { it == 0.toByte() })
            signer.close()
            assertTrue("zeroed when the signer closed", held.all { it == 0.toByte() })
        }
    }

    @Test
    fun shouldRefuseToStartAScopeOnAClosedSigner() = runBlocking<Unit> {
        val signer = identitySigner()
        signer.close()
        var ran = false
        assertThrows(IllegalStateException::class.java) {
            runBlocking {
                signer.withAdditionalSigningKeys(listOf(AdditionalSigningKey(appKey, appPrivateKey))) { ran = true }
            }
        }
        assertFalse("the block did not run", ran)
        assertFalse(signer.canSignWith(appKey, ECDSA_SECP256K1))
        val refused = signer.signWithStoredKeyForTesting(appKey, ECDSA_SECP256K1, payload)
        assertNull(refused.signature)
        assertNull("no copied key reached Rust", native.lastPrivateKey)
    }

    @Test
    fun shouldSignAPlatformAddressRequestWithAKeyHeldUnderItsHashOnlyInsideItsScope() = runBlocking<Unit> {
        val addressHash = ByteArray(20) { 0x61 }
        identitySigner().use { signer ->
            assertFalse(signer.canSignWith(addressHash, PLATFORM_ADDRESS))
            signer.withAdditionalSigningKeys(listOf(AdditionalSigningKey(addressHash, appPrivateKey))) {
                assertTrue(signer.canSignWith(addressHash, PLATFORM_ADDRESS))
                val signed = signer.signWithStoredKeyForTesting(addressHash, PLATFORM_ADDRESS, payload)
                assertNull(signed.message, signed.message)
                assertArrayEquals(payload + appPrivateKey.copyOf(1), signed.signature)
                assertNull("the identity-key check is not asked", native.lastPrivateKey)
            }
            assertTrue("the copy is zeroed when the scope ends", native.lastRawPrivateKey!!.all { it == 0.toByte() })
            assertFalse(signer.canSignWith(addressHash, PLATFORM_ADDRESS))
            // Out of scope the request goes to the wallet's addresses, where nothing matches.
            val unserved = signer.signWithStoredKeyForTesting(addressHash, PLATFORM_ADDRESS, payload)
            assertNull(unserved.signature)
        }
        assertTrue("nothing recorded", bookkeeping.calls.isEmpty())
    }

    @Test
    fun shouldCompleteAPlatformAddressRequestGenericWhenTheHeldKeyCannotSign() = runBlocking<Unit> {
        val addressHash = ByteArray(20) { 0x62 }
        identitySigner().use { signer ->
            signer.withAdditionalSigningKeys(listOf(AdditionalSigningKey(addressHash, ByteArray(31) { 1 }))) {
                val refused = signer.signWithStoredKeyForTesting(addressHash, PLATFORM_ADDRESS, payload)
                assertNull(refused.signature)
                assertEquals(SignerNative.SIGNER_ERROR_CODE_GENERIC, refused.code)
            }
        }
    }

    /** Rust's signing calls: a private key signs only for the key [privateKeys] holds it for. */
    private class FakeSignerNative : KeystoreSignerNative {
        val privateKeys = HashMap<Pair<Int, String>, ByteArray>()

        /** The array the last signature request was given (the signer's own buffer). */
        var lastPrivateKey: ByteArray? = null
        private var nextHandle = 1L

        override fun createSigner(bridge: NativeSignerBridge): Long = nextHandle++

        override fun destroySigner(handle: Long) = Unit

        override fun completeSign(token: Long, signature: ByteArray?, errorCode: Int, errorMessage: String?) =
            Unit

        override fun identityPrivateKeySignsKeyType(keyType: Int): Boolean = keyType in SIGNING_TYPES

        override fun signWithIdentityPrivateKey(
            keyType: Int,
            publicKey: ByteArray,
            privateKey: ByteArray,
            network: Int,
            data: ByteArray,
        ): ByteArray? {
            lastPrivateKey = privateKey
            val own = privateKeys[keyType to publicKey.toHex()]
            if (own == null || !own.contentEquals(privateKey)) {
                throw DashSDKException(DashSDKException.CODE_NOT_FOUND, "not this key's private key")
            }
            return data + byteArrayOf(keyType.toByte())
        }

        /** The array the last raw signature was made with (the signer's own buffer). */
        var lastRawPrivateKey: ByteArray? = null

        override fun signWithRawPrivateKey(privateKey: ByteArray, network: Int, data: ByteArray): ByteArray? {
            lastRawPrivateKey = privateKey
            if (privateKey.size != 32) {
                throw DashSDKException(1, "Private key must be 32 bytes")
            }
            return data + privateKey.copyOf(1)
        }
    }

    /** Records every report a signer makes about a stored entry. */
    private class RecordingBookkeeping : IdentityKeySignBookkeeping {
        val calls = mutableListOf<String>()

        override suspend fun signingKeyInvalidated(pubkeyHex: String) {
            calls += "invalidated $pubkeyHex"
        }

        override suspend fun signingKeyRefused(
            pubkeyHex: String,
            keyType: Int,
            recordInStorage: suspend (whileRecorded: suspend () -> Unit) -> Boolean,
        ): Boolean {
            calls += "refused $pubkeyHex"
            return recordInStorage {}
        }

        override suspend fun signingKeyAccepted(
            pubkeyHex: String,
            keyType: Int,
            isStillStored: suspend () -> Boolean,
        ) {
            calls += "accepted $pubkeyHex"
        }
    }

    private companion object {
        const val ECDSA_SECP256K1 = 0
        const val BLS12_381 = 1

        /** The signer vtable's platform-address tag. */
        const val PLATFORM_ADDRESS = 0xFF

        /** The key types Rust signs from a stored private key. */
        val SIGNING_TYPES = setOf(0, 2, 5, 8, 9, 12)
    }
}
